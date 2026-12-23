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
    /// Also certify this name and redirect it permanently to --domain, for
    /// example www.example.org. Its DNS must reach this server too
    #[arg(long, requires = "domain", conflicts_with_all = ["offline", "cert"])]
    redirect_from: Option<String>,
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
    // systemd's DynamicUser= state directories are symlinks into
    // /var/lib/private. Resolve once, then check and use the real directory.
    let path = fs::canonicalize(&path)?;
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

fn dns_name(name: &str) -> Result<String> {
    let name = name.to_ascii_lowercase();
    if !name.contains('.')
        || name.ends_with('.')
        || name.contains('_')
        || name.parse::<IpAddr>().is_ok()
        || tokio_rustls::rustls::pki_types::DnsName::try_from(name.as_str()).is_err()
    {
        return Err("Use a DNS name without a scheme, port or path".into());
    }
    Ok(name)
}

/// Requests for `from` get a permanent redirect to the same path on `to`.
struct Redirect {
    from: String,
    to: String,
}

fn redirect(args: &Args) -> Result<Option<Arc<Redirect>>> {
    let (Some(domain), Some(from)) = (&args.domain, &args.redirect_from) else {
        return Ok(None);
    };
    let (to, from) = (dns_name(domain)?, dns_name(from)?);
    if from == to {
        return Err("--redirect-from must name a different host than --domain".into());
    }
    Ok(Some(Arc::new(Redirect { from, to })))
}

#[derive(Clone)]
struct Tls {
    normal: Arc<ServerConfig>,
    challenge: Option<Arc<ServerConfig>>,
}

fn tls(args: Args) -> Result<Option<Tls>> {
    if let Some(name) = args.domain {
        // One certificate covers the main name and the redirected one.
        let mut names = vec![dns_name(&name)?];
        if let Some(from) = &args.redirect_from {
            names.push(dns_name(from)?);
        }
        let cache = cache_dir(args.cache)?;
        eprintln!(
            "Let's Encrypt {} for {}. Route public TCP 443 to this listener. Cache: {}",
            if args.staging {
                "staging"
            } else {
                "production"
            },
            match &names[..] {
                [main, from] => format!("{main}, redirecting {from}"),
                _ => names[0].clone(),
            },
            cache.display()
        );
        let mut state = AcmeConfig::new(names)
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

async fn http(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    redirect: Option<Arc<Redirect>>,
) -> Result<()> {
    http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(32768)
        .serve_connection(
            TokioIo::new(socket),
            service_fn(move |req| {
                let redirect = redirect.clone();
                async move {
                    match redirect.as_deref() {
                        Some(r) if site::host_is(&req, &r.from) => site::redirect(&r.to, &req),
                        _ => site::serve(req),
                    }
                }
            }),
        )
        .await?;
    Ok(())
}

async fn connection(
    socket: TcpStream,
    tls: Option<Tls>,
    redirect: Option<Arc<Redirect>>,
) -> Result<()> {
    let Some(config) = tls else {
        return http(socket, redirect).await;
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
        http(stream, redirect).await
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let addr = args.address();
    let redirect = redirect(&args)?;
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
        let redirect = redirect.clone();
        tokio::spawn(async move {
            let _permit = permit;
            // Bound slow transfers and idle connections. Browsers can reconnect.
            let _ = timeout(
                Duration::from_secs(180),
                connection(socket, config, redirect),
            )
            .await;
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
            "server --offline --redirect-from www.example.org",
            "server --cert chain --key key --redirect-from www.example.org",
        ] {
            assert!(
                Args::try_parse_from(input.split_whitespace()).is_err(),
                "{input}"
            );
        }
    }

    /// The layout systemd makes for DynamicUser= with StateDirectory=:
    /// a symlink to a private directory. A symlink to a shared one fails.
    #[cfg(unix)]
    #[test]
    fn cache_behind_a_symlink() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = env::temp_dir().join(format!("inforno_cache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (private, shared) = (root.join("private/state"), root.join("shared"));
        fs::create_dir_all(&private).unwrap();
        fs::create_dir_all(&shared).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&private, root.join("state")).unwrap();
        symlink(&shared, root.join("open")).unwrap();

        assert_eq!(
            cache_dir(Some(root.join("state"))).unwrap(),
            fs::canonicalize(&private).unwrap()
        );
        assert!(cache_dir(Some(root.join("private/state"))).is_ok());
        assert!(cache_dir(Some(root.join("open"))).is_err());
        assert!(
            cache_dir(Some(root.join("new"))).is_ok(),
            "created with mode 0700"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn redirect_names() {
        let parse = |s: &str| Args::try_parse_from(s.split_whitespace()).unwrap();
        let r = redirect(&parse(
            "server --domain Example.org --redirect-from WWW.example.org",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            (r.from.as_str(), r.to.as_str()),
            ("www.example.org", "example.org")
        );
        assert!(
            redirect(&parse("server --domain example.org"))
                .unwrap()
                .is_none()
        );
        for input in [
            "server --domain example.org --redirect-from example.org",
            "server --domain example.org --redirect-from https://www.example.org",
            "server --domain example.org --redirect-from www",
        ] {
            assert!(redirect(&parse(input)).is_err(), "{input}");
        }
    }

    /// The whole HTTP exchange, without TLS: only the extra name redirects.
    #[tokio::test]
    async fn redirects_only_the_extra_name() {
        use tokio::io::AsyncReadExt;
        let rule = Some(Arc::new(Redirect {
            from: "www.example.org".into(),
            to: "example.org".into(),
        }));
        for (host, status) in [("www.example.org", "308"), ("example.org:443", "200")] {
            let (client, server) = tokio::io::duplex(1 << 16);
            let task = tokio::spawn(http(server, rule.clone()));
            let (mut read, mut write) = tokio::io::split(client);
            let request =
                format!("HEAD /?tab=1 HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            write.write_all(request.as_bytes()).await.unwrap();
            let mut reply = String::new();
            read.read_to_string(&mut reply).await.unwrap();
            let reply = reply.to_ascii_lowercase();
            assert!(reply.starts_with(&format!("http/1.1 {status}")), "{reply}");
            assert_eq!(
                reply.contains("location: https://example.org/?tab=1\r\n"),
                status == "308"
            );
            task.await.unwrap().unwrap();
        }
    }
}
