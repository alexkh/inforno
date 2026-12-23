use flate2::read::GzDecoder;
use http_body_util::Full;
use hyper::{Method, Request, Response, StatusCode, body::Bytes, header::*};
use std::{io::Read, sync::OnceLock};

struct Asset {
    path: &'static str,
    mime: &'static str,
    size: usize,
    gzip: &'static [u8],
    plain: OnceLock<Vec<u8>>,
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

fn gzip_allowed(headers: &HeaderMap) -> bool {
    headers
        .get_all(ACCEPT_ENCODING)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(','))
        .any(|item| {
            let mut parts = item.split(';');
            parts.next().unwrap().trim().eq_ignore_ascii_case("gzip")
                && parts.all(|param| {
                    param.trim().split_once('=').is_some_and(|(k, v)| {
                        k.eq_ignore_ascii_case("q")
                            && v.parse::<f32>().is_ok_and(|q| q > 0.0 && q <= 1.0)
                    })
                })
        })
}

/// Whether the request's Host header is `name`, with or without a port or
/// a final dot. Requests without a Host header never match.
pub fn host_is<B>(req: &Request<B>, name: &str) -> bool {
    let Some(host) = req.headers().get(HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let host = match host.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    host.strip_suffix('.')
        .unwrap_or(host)
        .eq_ignore_ascii_case(name)
}

/// A permanent redirect to the same path and query on `to`. Browsers keep
/// it for a day, so a mistaken setup does not stick for good.
pub fn redirect<B>(to: &str, req: &Request<B>) -> hyper::http::Result<Response<Full<Bytes>>> {
    let target = req.uri().path_and_query().map_or("/", |p| p.as_str());
    let target = if target.starts_with('/') { target } else { "/" };
    Response::builder()
        .status(StatusCode::PERMANENT_REDIRECT)
        .header(LOCATION, format!("https://{to}{target}"))
        .header(CACHE_CONTROL, "max-age=86400")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .body(Full::default())
}

pub fn serve<B>(req: Request<B>) -> hyper::http::Result<Response<Full<Bytes>>> {
    let mut reply = Response::builder()
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "frame-ancestors 'none'")
        .header("Referrer-Policy", "no-referrer");
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return reply
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(ALLOW, "GET, HEAD")
            .body(Full::default());
    }
    let path = match req.uri().path() {
        "/" => "/index.html",
        other => other,
    };
    let Some(file) = ASSETS.iter().find(|a| a.path == path) else {
        return reply
            .status(StatusCode::NOT_FOUND)
            .header(CACHE_CONTROL, "no-store")
            .body(Full::default());
    };
    let gzip = gzip_allowed(req.headers());
    if gzip {
        reply = reply.header(CONTENT_ENCODING, "gzip");
    }
    let body = if req.method() == Method::HEAD {
        Bytes::new()
    } else if gzip {
        Bytes::from_static(file.gzip)
    } else {
        Bytes::from_static(file.plain.get_or_init(|| {
            let mut data = Vec::with_capacity(file.size);
            GzDecoder::new(file.gzip)
                .read_to_end(&mut data)
                .expect("built-in gzip stream");
            data
        }))
    };
    reply
        .header(CONTENT_TYPE, file.mime)
        .header(
            CONTENT_LENGTH,
            if gzip { file.gzip.len() } else { file.size },
        )
        .header(VARY, "Accept-Encoding")
        .header(
            CACHE_CONTROL,
            if path == "/index.html" {
                "no-cache"
            } else {
                "public, max-age=31536000, immutable"
            },
        )
        .body(Full::new(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routes_and_encodings() {
        for file in &ASSETS {
            for (encoding, gzip) in [
                ("gzip", true),
                ("br, Gzip;q=0.5", true),
                ("gzip;q=0", false),
                ("identity", false),
            ] {
                let result = serve(
                    Request::get(file.path)
                        .header(ACCEPT_ENCODING, encoding)
                        .body(())
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(result.status(), 200);
                assert_eq!(result.headers().contains_key(CONTENT_ENCODING), gzip);
                assert_eq!(
                    result.headers()[CONTENT_LENGTH],
                    (if gzip { file.gzip.len() } else { file.size }).to_string()
                );
            }
            assert_eq!(file.plain.get().unwrap().len(), file.size);
        }
    }

    #[test]
    fn redirect_keeps_path_and_query() {
        let host = |value: &str| Request::get("/").header(HOST, value).body(()).unwrap();
        for value in ["www.example.org", "WWW.Example.org:443", "www.example.org."] {
            assert!(host_is(&host(value), "www.example.org"), "{value}");
        }
        for value in [
            "example.org",
            "www.example.org.evil",
            "www.example.org:",
            "evil.www.example.org",
        ] {
            assert!(!host_is(&host(value), "www.example.org"), "{value}");
        }
        assert!(!host_is(
            &Request::get("/").body(()).unwrap(),
            "www.example.org"
        ));

        for (method, uri, location) in [
            (
                Method::GET,
                "/assets/x/app.js?v=1",
                "https://example.org/assets/x/app.js?v=1",
            ),
            (Method::POST, "/", "https://example.org/"),
            (Method::OPTIONS, "*", "https://example.org/"),
        ] {
            let req = Request::builder().method(method).uri(uri).body(()).unwrap();
            let result = redirect("example.org", &req).unwrap();
            assert_eq!(result.status(), 308);
            assert_eq!(result.headers()[LOCATION], location);
        }
    }

    #[test]
    fn only_embedded_files() {
        for path in [
            "/private.key",
            "/../Cargo.toml",
            "/%2e%2e/index.html",
            "/missing.wasm",
        ] {
            assert_eq!(
                serve(Request::get(path).body(()).unwrap())
                    .unwrap()
                    .status(),
                404
            );
        }
        assert_eq!(
            serve(Request::post("/").body(()).unwrap())
                .unwrap()
                .status(),
            405
        );
        assert_eq!(
            serve(Request::head("/?reload").body(()).unwrap())
                .unwrap()
                .status(),
            200
        );
    }
}
