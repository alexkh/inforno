//! The three OpenRouter calls this example makes, all over HTTPS to one
//! host, with the key only in an `Authorization` header.

use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use zeroize::Zeroizing;

/// The only host the key is ever sent to. It is also stored with the key,
/// and every call checks the two agree (vaultorno §13): no flag, variable or
/// configuration file can send the key elsewhere.
pub const HOST: &str = "openrouter.ai";

/// What can go wrong talking to OpenRouter.
#[derive(Debug)]
pub enum ApiError {
    /// No answer: DNS, connection, TLS or a timeout.
    Network(String),
    /// OpenRouter answered with an error status, and its message.
    Status(u16, String),
    /// An answer this example doesn't understand.
    Unexpected(String),
    /// Asked to send the key to another host than [`HOST`].
    WrongHost(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Network(e) => write!(f, "couldn't reach {HOST}: {e}"),
            ApiError::Status(code, message) => write!(f, "OpenRouter answered {code}: {message}"),
            ApiError::Unexpected(e) => write!(f, "unexpected answer from OpenRouter: {e}"),
            ApiError::WrongHost(h) => write!(f, "refused to send the key to {h}: only {HOST}"),
        }
    }
}

/// An HTTP client that can't be steered elsewhere.
fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        // No proxy, whatever the environment says: a proxy would see the key.
        // (startup() removes the proxy variables too.)
        .proxy(None)
        // OpenRouter's API doesn't redirect, and a redirect could lead away.
        .max_redirects(0)
        // Read error bodies, for OpenRouter's message.
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn url(host: &str, path: &str) -> Result<String, ApiError> {
    if host != HOST {
        return Err(ApiError::WrongHost(host.to_owned()));
    }
    Ok(format!("https://{HOST}/api/v1{path}"))
}

fn bearer(key: &str) -> Zeroizing<String> {
    Zeroizing::new(format!("Bearer {key}"))
}

/// Reads a JSON answer, or OpenRouter's error message.
fn answer<T: DeserializeOwned>(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, ApiError> {
    let mut response = response.map_err(|e| ApiError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(4 << 20)
        .read_to_string()
        .map_err(|e| ApiError::Network(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(ApiError::Status(status, error_message(&body)));
    }
    serde_json::from_str(&body).map_err(|e| ApiError::Unexpected(e.to_string()))
}

/// OpenRouter's errors look like `{"error": {"code": 401, "message": "…"}}`.
fn error_message(body: &str) -> String {
    #[derive(Deserialize)]
    struct Wrapper {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        message: String,
    }
    match serde_json::from_str::<Wrapper>(body) {
        Ok(w) => w.error.message,
        Err(_) => body.chars().take(200).collect(),
    }
}

/// Trades the code from the sign-in page for a key (PKCE: only this run,
/// which holds `verifier`, can).
pub fn exchange_code(code: &str, verifier: &str) -> Result<Zeroizing<String>, ApiError> {
    #[derive(Deserialize)]
    struct Exchanged {
        key: Zeroizing<String>,
    }
    let response = agent(Duration::from_secs(30))
        .post(url(HOST, "/auth/keys")?)
        .send_json(json!({
            "code": code,
            "code_verifier": verifier,
            "code_challenge_method": "S256",
        }));
    let exchanged: Exchanged = answer(response)?;
    if exchanged.key.is_empty() {
        return Err(ApiError::Unexpected("an empty key".into()));
    }
    Ok(exchanged.key)
}

/// What OpenRouter says about a key (`GET /key`). Costs no credit.
#[derive(Debug, Deserialize)]
pub struct KeyInfo {
    /// A label, or a shortened form of the key: not the key.
    #[serde(default)]
    pub label: String,
    /// The credit limit in US dollars, if any.
    pub limit: Option<f64>,
    pub limit_remaining: Option<f64>,
    /// Credit used so far, in US dollars.
    #[serde(default)]
    pub usage: f64,
    /// When the key stops working, if it does.
    #[serde(default)]
    pub expires_at: Option<String>,
}

pub fn key_info(host: &str, key: &str) -> Result<KeyInfo, ApiError> {
    #[derive(Deserialize)]
    struct Wrapper {
        data: KeyInfo,
    }
    let response = agent(Duration::from_secs(30))
        .get(url(host, "/key")?)
        .header("Authorization", bearer(key).as_str())
        .call();
    answer::<Wrapper>(response).map(|w| w.data)
}

/// A model's answer to one question.
pub struct Reply {
    pub model: String,
    pub text: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// Asks `model` one question (`POST /chat/completions`). Costs credit.
pub fn ask(host: &str, key: &str, model: &str, question: &str) -> Result<Reply, ApiError> {
    #[derive(Deserialize)]
    struct Completion {
        #[serde(default)]
        model: String,
        choices: Vec<Choice>,
        usage: Option<Usage>,
    }
    #[derive(Deserialize)]
    struct Choice {
        message: Message,
    }
    #[derive(Deserialize)]
    struct Message {
        content: Option<String>,
    }
    #[derive(Deserialize)]
    struct Usage {
        #[serde(default)]
        prompt_tokens: u64,
        #[serde(default)]
        completion_tokens: u64,
    }
    let response = agent(Duration::from_secs(300))
        .post(url(host, "/chat/completions")?)
        .header("Authorization", bearer(key).as_str())
        .send_json(json!({
            "model": model,
            "messages": [{ "role": "user", "content": question }],
        }));
    let completion: Completion = answer(response)?;
    let text = completion
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .ok_or_else(|| ApiError::Unexpected("no answer in the reply".into()))?;
    let usage = completion.usage.unwrap_or(Usage {
        prompt_tokens: 0,
        completion_tokens: 0,
    });
    Ok(Reply {
        model: completion.model,
        text,
        tokens_in: usage.prompt_tokens,
        tokens_out: usage.completion_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_goes_to_one_host_only() {
        assert_eq!(
            url(HOST, "/key").unwrap(),
            "https://openrouter.ai/api/v1/key"
        );
        for other in [
            "openrouter.ai.evil.example",
            "evil.example",
            "",
            "OPENROUTER.AI",
        ] {
            assert!(
                matches!(url(other, "/key"), Err(ApiError::WrongHost(_))),
                "{other}"
            );
        }
    }

    #[test]
    fn reads_openrouters_error_message() {
        let body = r#"{"error":{"code":401,"message":"User not found."}}"#;
        assert_eq!(error_message(body), "User not found.");
        assert_eq!(error_message("Bad gateway"), "Bad gateway");
    }

    #[test]
    fn reads_key_info() {
        // From OpenRouter's documented example, trimmed.
        let body = r#"{"data":{"label":"sk-or-v1-au7...890","limit":100,"limit_remaining":74.5,
            "usage":25.5,"expires_at":"2027-12-31T23:59:59Z","is_free_tier":false}}"#;
        #[derive(Deserialize)]
        struct Wrapper {
            data: KeyInfo,
        }
        let info = serde_json::from_str::<Wrapper>(body).unwrap().data;
        assert_eq!(info.limit, Some(100.0));
        assert_eq!(info.expires_at.as_deref(), Some("2027-12-31T23:59:59Z"));
        let unlimited = r#"{"data":{"label":"x","limit":null,"limit_remaining":null,"usage":0}}"#;
        let info = serde_json::from_str::<Wrapper>(unlimited).unwrap().data;
        assert_eq!((info.limit, info.expires_at), (None, None));
    }
}
