//! Shared upstream HTTP helpers for ingest jobs.
//!
//! One client constructor (always with a timeout), one JSON fetcher, one
//! float coercion, and one error redactor so query-string secrets can never
//! reach logs or user-visible skip notes.

use crate::ch::Ch;
use crate::schedule::{JobCtx, JobError};
use serde_json::Value;
use std::time::Duration;

/// Upstream request timeout: a hung upstream must fail the tick, never stall
/// a job loop forever (legacy Python used timeout=20/30 per job).
pub const UPSTREAM_TIMEOUT_SECS: u64 = 30;

/// Build the shared upstream HTTP client. Every job context (serve loop and
/// one-shot paths, including tests) must use this constructor, never a
/// bare `Client::new()` which has no timeout.
pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(UPSTREAM_TIMEOUT_SECS))
        .build()
        .expect("upstream http client builds")
}

/// Map a `reqwest::Error` to [`JobError::Http`] with any embedded URL query
/// string stripped.
///
/// Secrets (`FRED_API_KEY`, `ONE_ML_TOKEN`) travel as query params and the
/// error `Display` includes the request URL on transport/decode failures.
/// The redacted form keeps scheme/host/path for debuggability and drops
/// everything from the first `?` of each embedded URL.
pub(crate) fn http_error(err: reqwest::Error) -> JobError {
    JobError::Http(redact_urls(&err.to_string()))
}

/// Strip `?...` query tails from every `http(s)://` URL embedded in `msg`.
fn redact_urls(msg: &str) -> String {
    let bytes = msg.as_bytes();
    let mut out = String::with_capacity(msg.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = &msg[i..];
        if !(rest.starts_with("https://") || rest.starts_with("http://")) {
            let c = rest.chars().next().expect("non-empty rest");
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let start = i;
        while i < bytes.len()
            && !matches!(
                bytes[i],
                b' ' | b'\t' | b'\n' | b'"' | b'\'' | b')' | b']' | b'>' | b'?'
            )
        {
            i += 1;
        }
        out.push_str(&msg[start..i]);
        if i < bytes.len() && bytes[i] == b'?' {
            i += 1;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b' ' | b'\t' | b'\n' | b'"' | b'\'' | b')' | b']' | b'>'
                )
            {
                i += 1;
            }
        }
    }
    out
}

/// GET `url` + `params` and decode the body as JSON.
///
/// Non-2xx statuses are errors without a body read. Transport/decode
/// failures go through [`http_error`] so secrets never leak.
pub(crate) async fn get_json<C: Ch>(
    ctx: &JobCtx<C>,
    url: String,
    params: &[(&str, &str)],
) -> Result<Value, JobError> {
    let resp = ctx
        .http
        .get(url)
        .query(params)
        .send()
        .await
        .map_err(http_error)?;
    let status = resp.status();
    if !status.is_success() {
        return Err(JobError::Http(format!("upstream status {status}")));
    }
    resp.json::<Value>().await.map_err(http_error)
}

/// A JSON string-or-number coerced to `f64`.
pub(crate) fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_query_stripped_host_and_path_kept() {
        let msg = "error sending request for url \
            (https://api.1ml.com/network/stats?token=SECRET-TOKEN-123): \
            connection closed";
        let redacted = redact_urls(msg);
        assert!(
            !redacted.contains("SECRET-TOKEN-123"),
            "secret must not survive, got: {}",
            redacted
        );
        assert!(
            redacted.contains("https://api.1ml.com/network/stats"),
            "host/path must stay for debuggability, got: {}",
            redacted
        );
    }

    #[test]
    fn fred_style_key_stripped_status_path_untouched() {
        let msg = "upstream https://api.stlouisfed.org/fred/series/observations?series_id=M2SL&api_key=SUPERSECRET&file_type=json failed";
        let redacted = redact_urls(msg);
        assert!(!redacted.contains("SUPERSECRET"), "got: {}", redacted);
        assert!(
            redacted.contains("https://api.stlouisfed.org/fred/series/observations"),
            "got: {}",
            redacted
        );
        assert_eq!(
            redact_urls("upstream status 500"),
            "upstream status 500",
            "messages without URLs pass through verbatim"
        );
    }

    #[test]
    fn shared_client_builds() {
        // Constructor must not panic; timeout presence is covered by the
        // single-construction-site guarantee (no other Client::builder/new
        // call remains in the scheduler crate).
        let _ = http_client();
    }
}
