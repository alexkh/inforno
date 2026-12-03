//! Just enough IMAP (RFC 9051, and 3501 before it) to count unread mail:
//! connect over TLS, log in, ask for the inbox's STATUS, log out.
//!
//! TLS is checked against Mozilla's roots built into the binary
//! (`webpki-roots`), never the system's or a file named by the
//! environment, and only implicit TLS (port 993) is spoken: no STARTTLS,
//! so the password is never one step from plain text.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use zeroize::Zeroizing;

use crate::store::Account;

/// How many messages the inbox holds, and how many are unread.
#[derive(Debug, PartialEq, Eq)]
pub struct Count {
    pub messages: u64,
    pub unseen: u64,
}

#[derive(Debug)]
pub enum ImapError {
    /// No connection: DNS, TCP or a timeout.
    Connect(String),
    /// The TLS handshake failed: often the certificate.
    Tls(String),
    /// The server refused the user name and password.
    LoginRefused(String),
    /// The password can't be sent in IMAP's quoted form.
    Unsendable(&'static str),
    /// The server said something this client doesn't understand, or hung up.
    Protocol(String),
}

impl fmt::Display for ImapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImapError::Connect(e) => write!(f, "couldn't connect: {e}"),
            ImapError::Tls(e) => write!(f, "TLS failed: {e}"),
            ImapError::LoginRefused(e) => write!(f, "login refused: {e}"),
            ImapError::Unsendable(what) => write!(
                f,
                "the {what} has a character IMAP can't carry in quotes \
                 (non-ASCII, or a line break)"
            ),
            ImapError::Protocol(e) => write!(f, "unexpected answer: {e}"),
        }
    }
}

const TIMEOUT: Duration = Duration::from_secs(20);
/// The longest line read from a server.
const MAX_LINE: u64 = 64 * 1024;

/// Logs in to `account` over TLS and counts its inbox.
pub fn count(account: &Account) -> Result<Count, ImapError> {
    let tcp = connect(&account.host, account.port)?;
    let name = ServerName::try_from(account.host.clone())
        .map_err(|e| ImapError::Connect(format!("{}: {e}", account.host)))?;
    let conn =
        ClientConnection::new(tls_config(), name).map_err(|e| ImapError::Tls(e.to_string()))?;
    let mut tls = StreamOwned::new(conn, tcp);
    // Finish the handshake here, so a certificate problem is reported as one.
    while tls.conn.is_handshaking() {
        tls.conn
            .complete_io(&mut tls.sock)
            .map_err(|e| ImapError::Tls(e.to_string()))?;
    }
    session(tls, &account.user, &account.password)
}

fn connect(host: &str, port: u16) -> Result<TcpStream, ImapError> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| ImapError::Connect(format!("{host}: {e}")))?;
    let mut last = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(s) => {
                s.set_read_timeout(Some(TIMEOUT))
                    .and_then(|()| s.set_write_timeout(Some(TIMEOUT)))
                    .map_err(|e| ImapError::Connect(e.to_string()))?;
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(ImapError::Connect(match last {
        Some(e) => format!("{host}:{port}: {e}"),
        None => format!("{host}: no address"),
    }))
}

fn tls_config() -> Arc<ClientConfig> {
    let roots: RootCertStore = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect();
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
    Arc::new(config)
}

/// The IMAP conversation, over any stream (TLS here, plain TCP in tests).
fn session<S: Read + Write>(stream: S, user: &str, password: &str) -> Result<Count, ImapError> {
    let mut c = Conn {
        stream: BufReader::new(stream),
        tag: 0,
    };
    let greeting = c.line()?;
    if greeting.starts_with("* BYE") {
        return Err(ImapError::Protocol(format!(
            "the server hung up: {greeting}"
        )));
    }
    if !greeting.starts_with("* OK") {
        return Err(ImapError::Protocol(format!("greeting: {greeting}")));
    }
    let user = quote(user).ok_or(ImapError::Unsendable("user name"))?;
    let password = quote(password).ok_or(ImapError::Unsendable("password"))?;
    let login = Zeroizing::new(format!("LOGIN {} {}", user.as_str(), password.as_str()));
    let (status, text, _) = c.command(&login)?;
    if status != "OK" {
        return Err(ImapError::LoginRefused(text));
    }
    let (status, text, untagged) = c.command("STATUS INBOX (MESSAGES UNSEEN)")?;
    if status != "OK" {
        return Err(ImapError::Protocol(format!("STATUS {status} {text}")));
    }
    let count = untagged
        .iter()
        .find_map(|l| parse_status(l))
        .ok_or_else(|| ImapError::Protocol("no STATUS line".into()))?;
    // Polite, but its answer doesn't matter.
    let _ = c.command("LOGOUT");
    Ok(count)
}

struct Conn<S> {
    stream: BufReader<S>,
    tag: u32,
}

impl<S: Read + Write> Conn<S> {
    fn line(&mut self) -> Result<String, ImapError> {
        let mut buf = Vec::new();
        let n = (&mut self.stream)
            .take(MAX_LINE)
            .read_until(b'\n', &mut buf)
            .map_err(io_error)?;
        if n == 0 {
            return Err(ImapError::Protocol(
                "the server closed the connection".into(),
            ));
        }
        if !buf.ends_with(b"\n") {
            return Err(ImapError::Protocol("a line too long".into()));
        }
        Ok(String::from_utf8_lossy(&buf).trim_end().to_owned())
    }

    /// Sends a command; returns the tagged status (OK, NO or BAD), its text,
    /// and the untagged lines that came before it.
    fn command(&mut self, command: &str) -> Result<(String, String, Vec<String>), ImapError> {
        self.tag += 1;
        let tag = format!("a{}", self.tag);
        let line = Zeroizing::new(format!("{tag} {command}\r\n"));
        let s = self.stream.get_mut();
        s.write_all(line.as_bytes())
            .and_then(|()| s.flush())
            .map_err(io_error)?;
        let mut untagged = Vec::new();
        loop {
            let l = self.line()?;
            if let Some(rest) = l.strip_prefix(&format!("{tag} ")) {
                let (status, text) = rest.split_once(' ').unwrap_or((rest, ""));
                return Ok((status.to_ascii_uppercase(), text.to_owned(), untagged));
            }
            if l.starts_with("* BYE") && !command.eq_ignore_ascii_case("LOGOUT") {
                return Err(ImapError::Protocol(format!("the server hung up: {l}")));
            }
            if untagged.len() < 1000 {
                untagged.push(l);
            }
        }
    }
}

fn io_error(e: io::Error) -> ImapError {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            ImapError::Protocol("the server stopped answering".into())
        }
        _ => ImapError::Protocol(e.to_string()),
    }
}

/// `s` as an IMAP quoted string, or `None` if it can't be one: quoted
/// strings carry 7-bit text without CR, LF or NUL.
fn quote(s: &str) -> Option<Zeroizing<String>> {
    if s.bytes()
        .any(|b| b >= 0x80 || matches!(b, b'\r' | b'\n' | 0))
    {
        return None;
    }
    let mut out = Zeroizing::new(String::with_capacity(s.len() + 2));
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Some(out)
}

/// Reads `* STATUS INBOX (MESSAGES 12 UNSEEN 3)`.
fn parse_status(line: &str) -> Option<Count> {
    if !line.to_ascii_uppercase().starts_with("* STATUS ") {
        return None;
    }
    let inside = &line[line.rfind('(')? + 1..line.rfind(')')?];
    let words: Vec<&str> = inside.split_whitespace().collect();
    let (mut messages, mut unseen) = (None, None);
    for pair in words.chunks(2) {
        if let [name, value] = pair {
            let value = value.parse().ok();
            match name.to_ascii_uppercase().as_str() {
                "MESSAGES" => messages = value,
                "UNSEEN" => unseen = value,
                _ => {}
            }
        }
    }
    Some(Count {
        messages: messages?,
        unseen: unseen?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn quotes_as_imap_does() {
        assert_eq!(
            quote("me@example.com").unwrap().as_str(),
            "\"me@example.com\""
        );
        assert_eq!(quote(r#"a"b\c"#).unwrap().as_str(), r#""a\"b\\c""#);
        assert!(quote("pässword").is_none());
        assert!(quote("a\r\nb").is_none());
    }

    #[test]
    fn reads_status() {
        let c = |m, u| {
            Some(Count {
                messages: m,
                unseen: u,
            })
        };
        assert_eq!(
            parse_status("* STATUS INBOX (MESSAGES 12 UNSEEN 3)"),
            c(12, 3)
        );
        assert_eq!(
            parse_status("* status \"INBOX\" (UNSEEN 0 MESSAGES 7)"),
            c(7, 0)
        );
        assert_eq!(parse_status("* STATUS INBOX (MESSAGES 12)"), None);
        assert_eq!(parse_status("* OK done"), None);
    }

    /// A pretend server: answers each command from a script, and records
    /// what it was sent.
    fn fake(script: &'static [&'static str]) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut w = s;
            let mut got = Vec::new();
            w.write_all(b"* OK IMAP4rev1 ready\r\n").unwrap();
            for reply in script {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let tag = line.split(' ').next().unwrap().to_owned();
                got.push(line.trim_end().to_owned());
                w.write_all(reply.replace("TAG", &tag).as_bytes()).unwrap();
            }
            got
        });
        (port, server)
    }

    #[test]
    fn counts_the_inbox() {
        let (port, server) = fake(&[
            "TAG OK LOGIN completed\r\n",
            "* STATUS INBOX (MESSAGES 42 UNSEEN 5)\r\nTAG OK STATUS completed\r\n",
            "* BYE\r\nTAG OK LOGOUT completed\r\n",
        ]);
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let count = session(s, "me", r#"p"w"#).unwrap();
        assert_eq!(
            count,
            Count {
                messages: 42,
                unseen: 5
            }
        );
        let sent = server.join().unwrap();
        assert_eq!(sent[0], r#"a1 LOGIN "me" "p\"w""#);
        assert_eq!(sent[1], "a2 STATUS INBOX (MESSAGES UNSEEN)");
        assert_eq!(sent[2], "a3 LOGOUT");
    }

    #[test]
    fn reports_a_refused_login() {
        let (port, server) = fake(&["TAG NO [AUTHENTICATIONFAILED] Invalid credentials\r\n"]);
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let err = session(s, "me", "wrong").unwrap_err();
        assert!(
            matches!(&err, ImapError::LoginRefused(t) if t.contains("Invalid credentials")),
            "{err}"
        );
        server.join().unwrap();
    }

    #[test]
    fn builds_a_tls_config() {
        // Mozilla's roots, and the ring provider, are all there is.
        let _ = tls_config();
        assert!(!webpki_roots::TLS_SERVER_ROOTS.is_empty());
    }
}
