//! OpenRouter's sign-in page, with PKCE (RFC 7636), and the one-request web
//! server on localhost that the page sends the user back to.
//!
//! PKCE: this run makes a random `verifier` and sends only its SHA-256, the
//! `challenge`, to the sign-in page. The page sends back a one-time code,
//! and only the holder of `verifier` can trade that code for a key. So a
//! program that reads the code on its way back (it travels in a URL) gets
//! nothing it can use.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// The sign-in page's prefilled key expiries (OpenRouter's `expiration`).
pub const EXPIRATIONS: &[&str] = &[
    "1-hour", "1-day", "7-days", "30-days", "90-days", "180-days", "1-year", "never",
];

/// A PKCE verifier, and the challenge derived from it.
pub struct Pkce {
    pub verifier: Zeroizing<String>,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> io::Result<Pkce> {
        // 32 random bytes are 43 base64url characters, within RFC 7636's 43 to 128.
        Ok(Pkce::from_verifier(random_text()?))
    }

    fn from_verifier(verifier: Zeroizing<String>) -> Pkce {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Pkce {
            verifier,
            challenge,
        }
    }
}

/// 32 random bytes as base64url: a PKCE verifier, or a `state`.
pub fn random_text() -> io::Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut bytes[..]).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(&bytes[..])))
}

/// What the sign-in page is asked to prefill.
pub struct Request<'a> {
    pub port: u16,
    pub challenge: &'a str,
    pub state: &'a str,
    pub label: &'a str,
    /// A credit limit in US dollars, as typed, or none.
    pub limit: Option<&'a str>,
    /// One of [`EXPIRATIONS`].
    pub expiration: &'a str,
}

/// The sign-in page's address. It holds nothing secret: the challenge is
/// a hash, and the state only has to be unguessable.
pub fn auth_url(r: &Request<'_>) -> String {
    let callback = format!("http://localhost:{}/callback", r.port);
    let mut url = format!(
        "https://openrouter.ai/auth?callback_url={}&code_challenge={}\
         &code_challenge_method=S256&state={}&key_label={}&expiration={}",
        encode(&callback),
        r.challenge,
        r.state,
        encode(r.label),
        r.expiration,
    );
    if let Some(limit) = r.limit {
        url.push_str("&limit=");
        url.push_str(limit);
    }
    url
}

/// Checks a credit limit as the sign-in page takes it: a positive amount
/// below 1,000,000 with at most two decimals.
pub fn valid_limit(limit: &str) -> bool {
    let (whole, cents) = limit.split_once('.').unwrap_or((limit, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    !whole.is_empty()
        && whole.len() <= 6
        && digits(whole)
        && cents.len() <= 2
        && digits(cents)
        && (limit.contains('.') <= !cents.is_empty())
        && limit.bytes().any(|b| (b'1'..=b'9').contains(&b))
}

/// Where the sign-in page sends the user back to: one port, on both
/// 127.0.0.1 and ::1, since a browser may use either for "localhost".
pub struct Listener {
    sockets: Vec<TcpListener>,
    pub port: u16,
}

impl Listener {
    pub fn bind() -> io::Result<Listener> {
        let v4 = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let port = v4.local_addr()?.port();
        let mut sockets = vec![v4];
        // If another program already holds this port on ::1, a browser that
        // tries ::1 first would send it the code. PKCE makes the code useless
        // to it, and the code then never reaches us, so sign-in times out.
        if let Ok(v6) = TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
            sockets.push(v6);
        }
        for s in &sockets {
            s.set_nonblocking(true)?;
        }
        Ok(Listener { sockets, port })
    }

    pub fn addresses(&self) -> String {
        if self.sockets.len() == 2 {
            format!("127.0.0.1 and [::1], port {}", self.port)
        } else {
            format!("127.0.0.1 only (::1 unavailable), port {}", self.port)
        }
    }

    /// Waits for the sign-in page's redirect and returns its code. Any
    /// other request (a browser asking for an icon) gets a 404.
    pub fn wait(&self, state: &str, timeout: Duration) -> Result<Zeroizing<String>, String> {
        let deadline = Instant::now() + timeout;
        loop {
            for socket in &self.sockets {
                match socket.accept() {
                    Ok((stream, _)) => {
                        if let Some(outcome) = answer(stream, state) {
                            return outcome;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("the local listener failed: {e}")),
                }
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "OpenRouter didn't send you back within {} minutes",
                    timeout.as_secs() / 60
                ));
            }
            sleep(Duration::from_millis(100));
        }
    }
}

/// Handles one request; `None` if it wasn't the callback.
fn answer(mut stream: TcpStream, state: &str) -> Option<Result<Zeroizing<String>, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let request = read_head(&mut stream)?;
    let first = request.lines().next().unwrap_or("");
    let outcome = match parse_callback(first) {
        Callback::Other => {
            respond(&mut stream, "404 Not Found", "Not here.");
            return None;
        }
        Callback::Code { code, state: got } if got.as_deref() == Some(state) => Ok(code),
        Callback::Code { .. } => Err("the reply's state doesn't match this sign-in: \
                                      it came from another request, so it was refused"
            .to_owned()),
        Callback::NoCode => {
            Err("OpenRouter sent no code: the sign-in was denied or cancelled".to_owned())
        }
    };
    let page = match &outcome {
        Ok(_) => {
            "OpenRouter sent the code back. You can close this tab: \
                  openrouter_chat finishes signing in and says whether it worked."
        }
        Err(_) => "This sign-in failed. openrouter_chat says why.",
    };
    respond(&mut stream, "200 OK", page);
    Some(outcome)
}

/// Reads up to the blank line ending an HTTP request's head (at most 8 KiB).
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 || head.len() + n > 8192 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(head).ok()
}

fn respond(stream: &mut TcpStream, status: &str, text: &str) {
    let body =
        format!("<!doctype html><meta charset=utf-8><title>openrouter_chat</title><p>{text}</p>");
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

#[derive(Debug, PartialEq)]
enum Callback {
    Code {
        code: Zeroizing<String>,
        state: Option<String>,
    },
    NoCode,
    Other,
}

/// Reads `GET /callback?code=…&state=… HTTP/1.1`.
fn parse_callback(request_line: &str) -> Callback {
    let mut parts = request_line.split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Other;
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != "/callback" {
        return Callback::Other;
    }
    let mut code = None;
    let mut state = None;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        match name {
            "code" => code = decode(value).map(Zeroizing::new),
            "state" => state = decode(value),
            _ => {}
        }
    }
    match code {
        Some(code) if !code.is_empty() => Callback::Code { code, state },
        _ => Callback::NoCode,
    }
}

/// Percent-encodes everything but RFC 3986's unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Undoes percent-encoding (and `+` for a space); `None` if malformed.
fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc_7636() {
        // RFC 7636, Appendix B.
        let p = Pkce::from_verifier(Zeroizing::new(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_owned(),
        ));
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let fresh = Pkce::new().unwrap();
        assert_eq!(fresh.verifier.len(), 43);
        assert_ne!(
            fresh.verifier.as_str(),
            Pkce::new().unwrap().verifier.as_str()
        );
    }

    #[test]
    fn builds_the_sign_in_address() {
        let url = auth_url(&Request {
            port: 51423,
            challenge: "CH",
            state: "ST",
            label: "vaultorno openrouter_chat",
            limit: Some("5"),
            expiration: "30-days",
        });
        assert_eq!(
            url,
            "https://openrouter.ai/auth?callback_url=http%3A%2F%2Flocalhost%3A51423%2Fcallback\
             &code_challenge=CH&code_challenge_method=S256&state=ST\
             &key_label=vaultorno%20openrouter_chat&expiration=30-days&limit=5"
        );
    }

    #[test]
    fn limits_as_the_page_takes_them() {
        for good in ["5", "12.50", "0.5", "999999.99", "25"] {
            assert!(valid_limit(good), "{good}");
        }
        for bad in [
            "", "0", "0.00", "1000000", "1.234", "-5", "5.", ".5", "1e3", "5 ", "five",
        ] {
            assert!(!valid_limit(bad), "{bad}");
        }
    }

    #[test]
    fn reads_the_callback() {
        let code = |c: &str, s: Option<&str>| Callback::Code {
            code: Zeroizing::new(c.to_owned()),
            state: s.map(str::to_owned),
        };
        assert_eq!(
            parse_callback("GET /callback?code=ab%2Fc&state=xy HTTP/1.1"),
            code("ab/c", Some("xy"))
        );
        assert_eq!(
            parse_callback("GET /callback?code=abc HTTP/1.1"),
            code("abc", None)
        );
        assert_eq!(parse_callback("GET /callback HTTP/1.1"), Callback::NoCode);
        assert_eq!(
            parse_callback("GET /callback?code= HTTP/1.1"),
            Callback::NoCode
        );
        assert_eq!(
            parse_callback("GET /callback?code=%zz HTTP/1.1"),
            Callback::NoCode
        );
        assert_eq!(parse_callback("GET /favicon.ico HTTP/1.1"), Callback::Other);
        assert_eq!(
            parse_callback("POST /callback?code=a HTTP/1.1"),
            Callback::Other
        );
        assert_eq!(parse_callback(""), Callback::Other);
    }

    #[test]
    fn serves_one_callback_on_localhost() {
        let listener = Listener::bind().unwrap();
        let port = listener.port;
        let client = std::thread::spawn(move || {
            let get = |path: &str| {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
                let mut reply = String::new();
                s.read_to_string(&mut reply).unwrap();
                reply
            };
            let icon = get("/favicon.ico");
            let callback = get("/callback?code=the_code&state=good");
            (icon, callback)
        });
        let code = listener.wait("good", Duration::from_secs(10)).unwrap();
        assert_eq!(code.as_str(), "the_code");
        let (icon, callback) = client.join().unwrap();
        assert!(icon.starts_with("HTTP/1.1 404"));
        assert!(callback.starts_with("HTTP/1.1 200") && callback.contains("close this tab"));
    }

    #[test]
    fn refuses_another_requests_state() {
        let listener = Listener::bind().unwrap();
        let port = listener.port;
        let client = std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET /callback?code=c&state=forged HTTP/1.1\r\n\r\n").unwrap();
            let mut reply = String::new();
            s.read_to_string(&mut reply).unwrap();
        });
        let err = listener.wait("good", Duration::from_secs(10)).unwrap_err();
        assert!(err.contains("doesn't match"), "{err}");
        client.join().unwrap();
    }
}
