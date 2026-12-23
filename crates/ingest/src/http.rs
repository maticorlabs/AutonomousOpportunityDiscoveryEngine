use anyhow::{bail, Context, Result};
use reqwest::{RequestBuilder, StatusCode};
use std::time::Duration;

/// Thin reqwest wrapper with retry/backoff on 429 and 5xx.
#[derive(Clone)]
pub struct Http {
    pub client: reqwest::Client,
}

impl Http {
    pub fn new(user_agent: &str) -> Result<Http> {
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .timeout(Duration::from_secs(45))
            .gzip(true)
            .build()?;
        Ok(Http { client })
    }

    /// Send a request (built fresh on each attempt) and parse JSON.
    pub async fn json<F>(&self, what: &str, build: F) -> Result<serde_json::Value>
    where
        F: Fn(&reqwest::Client) -> RequestBuilder,
    {
        let mut delay = Duration::from_secs(2);
        for attempt in 1..=4 {
            let resp = build(&self.client).send().await;
            match resp {
                Ok(r) if r.status().is_success() => {
                    return r.json().await.with_context(|| format!("{what}: decoding JSON"));
                }
                Ok(r) if r.status() == StatusCode::TOO_MANY_REQUESTS || r.status().is_server_error() => {
                    let wait = r
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(Duration::from_secs)
                        .unwrap_or(delay)
                        .min(Duration::from_secs(60));
                    tracing::warn!("{what}: HTTP {} (attempt {attempt}), retrying in {wait:?}", r.status());
                    tokio::time::sleep(wait).await;
                    delay *= 2;
                }
                Ok(r) => {
                    let status = r.status();
                    let body = r.text().await.unwrap_or_default();
                    let body = if body.trim_start().starts_with('<') {
                        "(HTML page – likely blocked or requires authentication)".to_string()
                    } else {
                        body.chars().take(300).collect::<String>()
                    };
                    bail!("{what}: HTTP {status}: {body}");
                }
                Err(e) if attempt < 4 => {
                    tracing::warn!("{what}: {e} (attempt {attempt}), retrying in {delay:?}");
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
                Err(e) => return Err(e).with_context(|| what.to_string()),
            }
        }
        bail!("{what}: gave up after retries")
    }
}
