mod site;
use clap::{ArgGroup, Parser};
use futures_util::StreamExt;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls_acme::{AcmeConfig, caches::DirCache, is_tls_alpn_challenge};
use std::{env, fs, io, net::IpAddr, num::NonZeroU16, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_rustls::{
    LazyConfigAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Parser)]
#[command(version, about="Serve the embedded Inforno Web site. No filesystem routes or uploads.",
    group(ArgGroup::new("mode").args(["domain","offline","cert"]).required(true)))]
struct Args {
    /// Use Let's Encrypt TLS-ALPN-01 for this DNS name (public TCP 443 required)
    #[arg(long)]
    domain: Option<String>,
    /// Plain HTTP without ACME. Use only on a trusted network
    #[arg(long)]
    offline: bool,
    /// PEM certificate chain for offline HTTPS
    #[arg(long, requires = "key")]
    cert: Option<PathBuf>,
    /// PEM private key matching --cert
    #[arg(long, requires = "cert", conflicts_with_all = ["offline", "domain"])]
    key: Option<PathBuf>,
    /// Listen address (default 0.0.0.0 for --domain, otherwise 127.0.0.1)
    #[arg(long)]
    bind: Option<IpAddr>,
    /// Listening port (default 443 for --domain, 8080 for HTTP, 8443 for --cert)
    #[arg(short, long)]
    port: Option<NonZeroU16>,
    /// Use Let's Encrypt staging (untrusted test certificates)
    #[arg(long, requires = "domain", conflicts_with_all = ["offline", "cert"])]
    staging: bool,
    /// Private persistent ACME directory (default ~/.local/state/inforno_server)
    #[arg(long, requires = "domain", conflicts_with_all = ["offline", "cert"])]
    cache: Option<PathBuf>,
}

impl Args {
    fn address(&self) -> (IpAddr, u16) {
        let ip = if self.domain.is_some() {
            [0, 0, 0, 0]
        } else {
            [127, 0, 0, 1]
        };
        let port = if self.offline {
            8080
        } else if self.cert.is_some() {
            8443
        } else {
            443
        };
        (
            self.bind.unwrap_or_else(|| ip.into()),
            self.port.map_or(port, NonZeroU16::get),
        )
    }
}

fn cache_dir(path: Option<PathBuf>) -> Result<PathBuf> {
    let path = match path {
        Some(path) => path,
        None => PathBuf::from(env::var_os("HOME").ok_or("Specify --cache when HOME is unset")?)
            .join(".local/state/inforno_server"),
    };
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(&path)?;
    let info = fs::symlink_metadata(&path)?;
    if !info.is_dir() {
        return Err("Expected a private ACME directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o077 != 0 {
            return Err("ACME directory must be private (chmod 700)".into());
        }
    }
    if info.permissions().readonly() {
        return Err("ACME directory is read-only".into());
    }
    Ok(path)
}

#[derive(Clone)]
struct Tls {
    normal: Arc<ServerConfig>,
    challenge: Option<Arc<ServerConfig>>,
}

fn tls(args: Args) -> Result<Option<Tls>> {
    if let Some(name) = args.domain {
        let domain = name.to_ascii_lowercase();
        if !domain.contains('.')
            || domain.ends_with('.')
            || domain.contains('_')
            || domain.parse::<IpAddr>().is_ok()
            || tokio_rustls::rustls::pki_types::DnsName::try_from(domain.as_str()).is_err()
        {
            return Err("Use a DNS name without a scheme, port or path".into());
        }
        let cache = cache_dir(args.cache)?;
        eprintln!(
            "Let's Encrypt {} for {domain}. Route public TCP 443 to this listener. Cache: {}",
            if args.staging {
                "staging"
            } else {
                "production"
            },
            cache.display()
        );
        let mut state = AcmeConfig::new([domain])
            .directory_lets_encrypt(!args.staging)
            .cache(DirCache::new(cache))
            .state();
        let config = Tls {
            normal: state.default_rustls_config(),
            challenge: Some(state.challenge_rustls_config()),
        };
        tokio::spawn(async move {
            while let Some(event) = state.next().await {
                match event {
                    Ok(status) => eprintln!("ACME: {status:?}"),
                    Err(err) => eprintln!("ACME error: {err}"),
                }
            }
        });
        Ok(Some(config))
    } else if let (Some(chain), Some(key)) = (args.cert, args.key) {
        let certs =
            CertificateDer::pem_file_iter(chain)?.collect::<std::result::Result<Vec<_>, _>>()?;
        let key = PrivateKeyDer::from_pem_file(key)?;
        let config = ServerConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
        Ok(Some(Tls {
            normal: Arc::new(config),
            challenge: None,
        }))
    } else {
        Ok(None)
    }
}

async fn http(socket: impl AsyncRead + AsyncWrite + Unpin) -> Result<()> {
    http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(32768)
        .serve_connection(
            TokioIo::new(socket),
            service_fn(|req| async move { site::serve(req) }),
        )
        .await?;
    Ok(())
}

async fn connection(socket: TcpStream, tls: Option<Tls>) -> Result<()> {
    let Some(config) = tls else {
        return http(socket).await;
    };
    let (mut stream, acme) = timeout(Duration::from_secs(10), async move {
        let hello = LazyConfigAcceptor::new(Default::default(), socket).await?;
        let acme = is_tls_alpn_challenge(&hello.client_hello());
        let cfg = if acme {
            config
                .challenge
                .ok_or_else(|| io::Error::other("ACME disabled"))?
        } else {
            config.normal
        };
        Ok::<_, io::Error>((hello.into_stream(cfg).await?, acme))
    })
    .await??;
    if acme {
        stream.shutdown().await?;
        Ok(())
    } else {
        http(stream).await
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let addr = args.address();
    let listener = TcpListener::bind(addr).await?;
    let tls = tls(args)?;
    if tls.is_none() && !addr.0.is_loopback() {
        eprintln!("Warning: unencrypted HTTP is visible to other hosts. Use a trusted LAN only.")
    }
    eprintln!(
        "Listening on {}://{}/",
        if tls.is_some() { "https" } else { "http" },
        listener.local_addr()?
    );
    let slots = Arc::new(Semaphore::new(256));
    loop {
        let permit = slots.clone().acquire_owned().await?;
        let socket = match listener.accept().await {
            Ok((socket, _)) => socket,
            Err(e) => {
                eprintln!("Accept: {e}");
                sleep(Duration::from_millis(250)).await;
                continue;
            }
        };
        let config = tls.clone();
        tokio::spawn(async move {
            let _permit = permit;
            // Bound slow transfers and idle connections. Browsers can reconnect.
            let _ = timeout(Duration::from_secs(180), connection(socket, config)).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modes_and_ports() {
        let parse = |s: &str| {
            Args::try_parse_from(s.split_whitespace())
                .unwrap()
                .address()
        };
        assert_eq!(parse("server --offline"), ([127, 0, 0, 1].into(), 8080));
        assert_eq!(
            parse("server --domain example.org"),
            ([0, 0, 0, 0].into(), 443)
        );
        assert_eq!(
            parse("server --offline --port 9123 --bind ::1"),
            ("::1".parse().unwrap(), 9123)
        );
        assert_eq!(parse("server --cert chain --key key").1, 8443);
        for input in [
            "server",
            "server --offline --domain example.org",
            "server --offline --staging",
            "server --key key",
            "server --cert chain",
            "server --offline --port 0",
            "server --offline --port 65536",
        ] {
            assert!(
                Args::try_parse_from(input.split_whitespace()).is_err(),
                "{input}"
            );
        }
    }
}
