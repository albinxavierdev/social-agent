//! Reddit writer using the caller's `token_v2` (PLAN.md §7). One synchronous Reddit call per request, no retries (D4).
//!
//! Reddit reports most write failures as **HTTP 200** with `{"json": {"errors": [[CODE, message, field], ...]}}`,
//! so the body is always checked, not just the status code.

use super::{absolute_permalink, Fullname, RedditToken, RedditWriter, SubmitKind, SubmitPost, ThingKind, WriteResult};
use crate::error::{ApiError, ApiResult, ErrorCode};
use crate::ratelimit::RateLimiter;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const SOURCE: &str = "reddit";

#[derive(Debug, Clone)]
pub struct WriterOptions {
    pub base_url: String,
    pub user_agent: String,
    pub timeout: Duration,
    pub provider_per_min: u32,
}

impl WriterOptions {
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        Self {
            base_url: cfg.reddit_base_url.clone(),
            user_agent: cfg.reddit_user_agent.clone(),
            timeout: Duration::from_secs(30),
            provider_per_min: cfg.rate_provider_per_min,
        }
    }
}

pub struct TokenV2Writer {
    opts: WriterOptions,
    http: reqwest::Client,
    limiter: Arc<RateLimiter>,
}

/// Which call produced a response; changes how a 403 is read.
#[derive(Clone, Copy, PartialEq)]
enum Call {
    Identity,
    Write,
}

impl TokenV2Writer {
    pub fn new(opts: WriterOptions, limiter: Arc<RateLimiter>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(opts.user_agent.clone())
            .timeout(opts.timeout)
            .connect_timeout(Duration::from_secs(10))
            // Never follow redirects with a bearer token attached.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { opts: WriterOptions { base_url: opts.base_url.trim_end_matches('/').to_string(), ..opts }, http, limiter })
    }

    fn upstream_error(code: &str) {
        metrics::counter!("reddit_upstream_errors_total", "source" => SOURCE, "code" => code.to_string()).increment(1);
    }

    async fn send(&self, token: &RedditToken, req: reqwest::RequestBuilder, call: Call) -> ApiResult<Value> {
        self.limiter.check(&format!("provider:{SOURCE}"), self.opts.provider_per_min, &format!("provider:{SOURCE}"))?;
        let resp = req.bearer_auth(token.expose()).send().await.map_err(|e| {
            let code = if e.is_timeout() { "timeout" } else { "network" };
            Self::upstream_error(code);
            // The outcome of a timed-out write is unknown: the caller must check before retrying.
            ApiError::new(ErrorCode::RedditWriteFailed, "could not reach Reddit; the outcome is unknown, check before retrying")
                .with_details(json!({ "source": SOURCE, "reason": format!("{code}: {}", e.without_url()) }))
                .retryable(false)
        })?;
        let status = resp.status().as_u16();
        let reset = resp.headers().get("x-ratelimit-reset").and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<f64>().ok()).map(|f| f.ceil() as u64);
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        classify(status, body, reset, call)
    }

    fn post_form(&self, path: &str, mut form: Vec<(&'static str, String)>) -> reqwest::RequestBuilder {
        form.push(("api_type", "json".into()));
        self.http.post(format!("{}{}", self.opts.base_url, path)).form(&form)
    }
}

/// Turn a Reddit HTTP response into a value or one of the §5 error codes. Pure (unit-tested).
fn classify(status: u16, body: Value, reset_secs: Option<u64>, call: Call) -> ApiResult<Value> {
    match status {
        200..=299 => {
            if let Some(e) = json_errors(&body) {
                return Err(e);
            }
            Ok(body)
        }
        401 => {
            TokenV2Writer::upstream_error("401");
            Err(token_expired_status(401, &body))
        }
        403 if call == Call::Identity => {
            TokenV2Writer::upstream_error("403");
            Err(token_expired_status(403, &body))
        }
        403 => {
            TokenV2Writer::upstream_error("403");
            Err(write_failed("Reddit refused this action (403): the account may be suspended, banned from the subreddit, or not the author", status, vec![]))
        }
        429 => {
            TokenV2Writer::upstream_error("429");
            Err(rate_limited(reset_secs.unwrap_or(60), "Reddit rate limit reached"))
        }
        _ => {
            TokenV2Writer::upstream_error(if status >= 500 { "5xx" } else { "4xx" });
            let errs = json_errors(&body).map(|e| e.details["reddit_errors"].clone()).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            Err(write_failed(&format!("Reddit returned HTTP {status}; the outcome may be unknown, check before retrying"), status, errs))
        }
    }
}

/// Token rejected at the HTTP level. Keep Reddit's status + short message (never the token) so a block (403 from an
/// IP/client filter) can be told apart from a really expired session.
fn token_expired_status(status: u16, body: &Value) -> ApiError {
    let msg: String = body.get("message").or_else(|| body.get("reason")).and_then(Value::as_str).unwrap_or_default().chars().take(200).collect();
    tracing::warn!(http_status = status, reddit_message = %msg, "reddit rejected token_v2");
    let mut e = token_expired();
    e.details["http_status"] = json!(status);
    e.details["reddit_message"] = json!(msg);
    e
}

fn token_expired() -> ApiError {
    ApiError::new(ErrorCode::RedditTokenExpired, "the Reddit session (token_v2) was rejected or has expired; the user must reconnect")
        .with_details(json!({ "source": SOURCE }))
        .retryable(false)
}

fn rate_limited(secs: u64, msg: &str) -> ApiError {
    ApiError::new(ErrorCode::RedditRateLimited, format!("{msg}; retry after {secs} seconds"))
        .with_details(json!({ "source": SOURCE, "retry_after_seconds": secs }))
        .retryable(true)
}

fn write_failed(msg: &str, status: u16, reddit_errors: Vec<Value>) -> ApiError {
    let first = reddit_errors.first().cloned().unwrap_or(Value::Null);
    ApiError::new(ErrorCode::RedditWriteFailed, msg)
        .with_details(json!({ "source": SOURCE, "http_status": status, "reddit_code": first.get("code"), "reddit_message": first.get("message"), "reddit_errors": reddit_errors }))
        .retryable(false)
}

/// Parse `json.errors` (`[[CODE, message, field], ...]`). `None` when there are none.
fn json_errors(body: &Value) -> Option<ApiError> {
    let errs = body.get("json")?.get("errors")?.as_array()?;
    if errs.is_empty() {
        return None;
    }
    let parsed: Vec<Value> = errs
        .iter()
        .map(|e| {
            let a = e.as_array().cloned().unwrap_or_default();
            let s = |i: usize| a.get(i).and_then(Value::as_str).map(str::to_owned);
            json!({ "code": s(0).unwrap_or_else(|| "UNKNOWN".into()), "message": s(1).unwrap_or_default(), "field": s(2) })
        })
        .collect();
    let has = |c: &str| parsed.iter().find(|e| e["code"] == c);
    if let Some(r) = has("RATELIMIT") {
        TokenV2Writer::upstream_error("RATELIMIT");
        let secs = parse_wait_seconds(r["message"].as_str().unwrap_or_default()).unwrap_or(60);
        return Some(rate_limited(secs, "Reddit says this account is doing that too much"));
    }
    if has("USER_REQUIRED").is_some() {
        TokenV2Writer::upstream_error("USER_REQUIRED");
        return Some(token_expired());
    }
    let code = parsed[0]["code"].as_str().unwrap_or("UNKNOWN").to_string();
    TokenV2Writer::upstream_error(&code);
    let msg = format!("Reddit rejected the request: {code}");
    Some(write_failed(&msg, 200, parsed))
}

/// Read "...try again in 7 minutes." / "in 30 seconds" / "in 1 hour" → seconds. Takes the first number+unit pair.
pub fn parse_wait_seconds(msg: &str) -> Option<u64> {
    let lower = msg.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.windows(2).find_map(|w| {
        let n: u64 = w[0].parse().ok()?;
        let mult = if w[1].starts_with("sec") {
            1
        } else if w[1].starts_with("min") {
            60
        } else if w[1].starts_with("hour") {
            3600
        } else {
            return None;
        };
        Some(n.saturating_mul(mult))
    })
}

fn kind_of(name: &str) -> Option<ThingKind> {
    if name.starts_with("t1_") {
        Some(ThingKind::Comment)
    } else if name.starts_with("t3_") {
        Some(ThingKind::Post)
    } else {
        None
    }
}

fn unexpected(what: &str) -> ApiError {
    write_failed(&format!("Reddit returned an unexpected {what} response; check the account before retrying"), 200, vec![])
}

/// `/api/comment` and `/api/editusertext` answer with `json.data.things[0].data`.
fn thing_result(body: &Value, what: &str) -> ApiResult<WriteResult> {
    let d = body.pointer("/json/data/things/0/data").ok_or_else(|| unexpected(what))?;
    let name = d.get("name").and_then(Value::as_str).ok_or_else(|| unexpected(what))?;
    let kind = kind_of(name).ok_or_else(|| unexpected(what))?;
    let permalink = d.get("permalink").and_then(Value::as_str).map(absolute_permalink);
    Ok(WriteResult { id: name.to_string(), kind, permalink })
}

#[async_trait]
impl RedditWriter for TokenV2Writer {
    fn source(&self) -> &'static str {
        SOURCE
    }

    async fn submit(&self, token: &RedditToken, p: &SubmitPost) -> ApiResult<WriteResult> {
        let mut form: Vec<(&'static str, String)> = vec![("sr", p.subreddit.clone()), ("title", p.title.clone())];
        match p.kind {
            SubmitKind::SelfPost => {
                form.push(("kind", "self".into()));
                form.push(("text", p.text.clone().unwrap_or_default()));
            }
            SubmitKind::Link => {
                form.push(("kind", "link".into()));
                form.push(("url", p.url.clone().unwrap_or_default()));
            }
        }
        if let Some(f) = &p.flair_id {
            form.push(("flair_id", f.clone()));
        }
        if let Some(f) = &p.flair_text {
            form.push(("flair_text", f.clone()));
        }
        form.push(("resubmit", p.resubmit.to_string()));
        form.push(("nsfw", p.nsfw.to_string()));
        form.push(("spoiler", p.spoiler.to_string()));
        form.push(("sendreplies", "true".into()));
        let body = self.send(token, self.post_form("/api/submit", form), Call::Write).await?;
        let d = body.pointer("/json/data").ok_or_else(|| unexpected("submit"))?;
        let name = d.get("name").and_then(Value::as_str).filter(|n| n.starts_with("t3_")).ok_or_else(|| unexpected("submit"))?;
        Ok(WriteResult { id: name.to_string(), kind: ThingKind::Post, permalink: d.get("url").and_then(Value::as_str).map(absolute_permalink) })
    }

    async fn comment(&self, token: &RedditToken, parent: &Fullname, text: &str) -> ApiResult<WriteResult> {
        let body = self.send(token, self.post_form("/api/comment", vec![("thing_id", parent.as_string()), ("text", text.to_string())]), Call::Write).await?;
        thing_result(&body, "comment")
    }

    async fn edit(&self, token: &RedditToken, thing: &Fullname, text: &str) -> ApiResult<WriteResult> {
        let body =
            self.send(token, self.post_form("/api/editusertext", vec![("thing_id", thing.as_string()), ("text", text.to_string())]), Call::Write).await?;
        thing_result(&body, "edit")
    }

    async fn delete(&self, token: &RedditToken, thing: &Fullname) -> ApiResult<()> {
        self.send(token, self.post_form("/api/del", vec![("id", thing.as_string())]), Call::Write).await.map(|_| ())
    }

    async fn me(&self, token: &RedditToken) -> ApiResult<Value> {
        let req = self.http.get(format!("{}/api/v1/me", self.opts.base_url));
        let body = self.send(token, req, Call::Identity).await?;
        if body.get("name").and_then(Value::as_str).is_none() {
            return Err(token_expired());
        }
        // Return identity fields only; /api/v1/me also carries preferences and feature flags we do not need.
        let mut out = serde_json::Map::new();
        for k in
            ["name", "id", "created_utc", "link_karma", "comment_karma", "total_karma", "is_suspended", "verified", "has_verified_email", "icon_img", "over_18"]
        {
            if let Some(v) = body.get(k) {
                out.insert(k.into(), v.clone());
            }
        }
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_time_parsing() {
        assert_eq!(parse_wait_seconds("you are doing that too much. try again in 7 minutes."), Some(420));
        assert_eq!(parse_wait_seconds("Take a break for 30 seconds before trying again."), Some(30));
        assert_eq!(parse_wait_seconds("try again in 1 hour"), Some(3600));
        assert_eq!(parse_wait_seconds("try again in 1 minute."), Some(60));
        assert_eq!(parse_wait_seconds("try again later"), None);
    }

    fn errs(v: Value) -> Value {
        json!({ "json": { "errors": v } })
    }

    #[test]
    fn http_200_with_errors_is_a_failure() {
        let e = classify(200, errs(json!([["SUBREDDIT_NOTALLOWED", "you aren't allowed to post there.", "sr"]])), None, Call::Write).unwrap_err();
        assert_eq!(e.code, ErrorCode::RedditWriteFailed);
        assert_eq!(e.details["reddit_code"], "SUBREDDIT_NOTALLOWED");
        assert_eq!(e.details["reddit_errors"][0]["field"], "sr");
        assert!(!e.retryable);
    }

    #[test]
    fn ratelimit_and_user_required() {
        let e = classify(
            200,
            errs(json!([["RATELIMIT", "Looks like you've been doing that a lot. Take a break for 5 minutes before trying again.", "ratelimit"]])),
            None,
            Call::Write,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::RedditRateLimited);
        assert_eq!(e.details["retry_after_seconds"], 300);
        let e = classify(200, errs(json!([["USER_REQUIRED", "Please log in to do that.", null]])), None, Call::Write).unwrap_err();
        assert_eq!(e.code, ErrorCode::RedditTokenExpired);
    }

    #[test]
    fn http_statuses() {
        assert_eq!(classify(401, Value::Null, None, Call::Write).unwrap_err().code, ErrorCode::RedditTokenExpired);
        assert_eq!(classify(403, Value::Null, None, Call::Identity).unwrap_err().code, ErrorCode::RedditTokenExpired);
        assert_eq!(classify(403, Value::Null, None, Call::Write).unwrap_err().code, ErrorCode::RedditWriteFailed);
        let e = classify(429, Value::Null, Some(12), Call::Write).unwrap_err();
        assert_eq!((e.code, e.details["retry_after_seconds"].as_u64()), (ErrorCode::RedditRateLimited, Some(12)));
        assert_eq!(classify(503, Value::Null, None, Call::Write).unwrap_err().code, ErrorCode::RedditWriteFailed);
        assert!(classify(200, json!({ "json": { "errors": [] } }), None, Call::Write).is_ok());
    }

    #[test]
    fn thing_results() {
        let b = json!({ "json": { "errors": [], "data": { "things": [ { "kind": "t1", "data": { "name": "t1_abc", "permalink": "/r/test/comments/x/y/abc/" } } ] } } });
        let r = thing_result(&b, "comment").unwrap();
        assert_eq!((r.id.as_str(), r.kind, r.permalink.as_deref()), ("t1_abc", ThingKind::Comment, Some("https://www.reddit.com/r/test/comments/x/y/abc/")));
        assert!(thing_result(&json!({ "json": { "errors": [] } }), "comment").is_err());
    }
}
