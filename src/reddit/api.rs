//! axum handlers for `/internal/v1/reddit/*` (PLAN.md §3, §5). Mounted inside the HMAC-authenticated `internal`
//! router. These are plain REST endpoints, so the request context travels in headers:
//!
//! | header | required | notes |
//! |---|---|---|
//! | `x-tenant-id`, `x-brand-id` | yes | same rules as `RequestContext` |
//! | `x-allowed-actions` | yes | comma list of `read`, `publish` (reads need `read`, writes need `publish`) |
//! | `x-actor-id` | no | defaults to `letwemarket` |
//! | `x-request-id` | no | generated when absent; echoed back |
//! | `x-quota-remaining` | no | `<= 0` blocks the call (`QUOTA_EXCEEDED`) |
//! | `x-reddit-token` | writes + `/me` | the user's `token_v2`; never stored or logged |
//!
//! The HMAC signature covers method, path+query and body — **not headers** — so these headers rely on TLS.

use super::{
    comment_id, post_id, subreddit, username, CommentSort, CommentsQuery, Fullname, MoreTarget, PostSort, PostsQuery, ReadPage, RedditToken, SearchQuery,
    SubmitKind, SubmitPost, TopWindow, WriteResult,
};
use crate::app::AppState;
use crate::context::{Action, Permissions, RequestContext};
use crate::error::{ApiError, ApiResult, ErrorCode};
use crate::ids::{new_id, INVOCATION};
use crate::model::ToolInvocation;
use crate::usage::UsageEvent;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::time::Instant;

pub const TOKEN_HEADER: &str = "x-reddit-token";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/posts", get(list_posts).post(create_post))
        .route("/posts/{id}", get(get_post))
        .route("/search", get(search))
        .route("/best", get(best))
        .route("/comments", post(create_comment))
        .route("/comments/{post_id}", get(get_comments))
        .route("/comments/{post_id}/more", get(get_more_comments))
        .route("/content/{fullname}", patch(edit_content).delete(delete_content))
        .route("/me", get(me))
}

// ---------------------------------------------------------------------------------------------------------------
// Context + enforcement
// ---------------------------------------------------------------------------------------------------------------

fn header<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty())
}

/// Build a `RequestContext` from REST headers (see module docs). Validation happens in [`enforce`].
pub fn context_from_headers(h: &HeaderMap) -> ApiResult<RequestContext> {
    let mut actions = vec![];
    for a in header(h, "x-allowed-actions").unwrap_or_default().split(',').map(str::trim).filter(|s| !s.is_empty()) {
        actions.push(match a.to_ascii_lowercase().as_str() {
            "read" => Action::Read,
            "draft" => Action::Draft,
            "publish" => Action::Publish,
            "schedule" => Action::Schedule,
            _ => return Err(ApiError::validation("x-allowed-actions contains an unknown action")),
        });
    }
    let quota_remaining = match header(h, "x-quota-remaining") {
        None => None,
        Some(q) => Some(q.parse::<i64>().map_err(|_| ApiError::validation("x-quota-remaining must be an integer"))?),
    };
    Ok(RequestContext {
        tenant_id: header(h, "x-tenant-id").unwrap_or_default().to_string(),
        brand_id: header(h, "x-brand-id").unwrap_or_default().to_string(),
        actor_id: header(h, "x-actor-id").unwrap_or("letwemarket").to_string(),
        request_id: header(h, "x-request-id").map(str::to_owned).unwrap_or_else(|| format!("req_{}", uuid::Uuid::new_v4().simple())),
        idempotency_key: header(h, "x-idempotency-key").map(str::to_owned),
        source: "letwemarket_rest".into(),
        permissions: Permissions { allowed_tools: vec![], allowed_channels: vec![], allowed_actions: actions },
        zernio: None,
        plan_channels: None,
        quota_remaining,
    })
}

fn enforce(state: &AppState, op: &Op, ctx: &RequestContext) -> ApiResult<()> {
    ctx.validate()?;
    let d = &state.cfg.disabled_tools;
    if d.contains("reddit") || d.contains(&format!("reddit.{}", op.route)) {
        return Err(ApiError::forbidden(format!("reddit endpoint '{}' is currently disabled", op.route)));
    }
    ctx.require_action(op.action)?;
    ctx.require_quota()?;
    let (t, b) = (&ctx.tenant_id, &ctx.brand_id);
    state.limiter.check(&format!("tenant:{t}"), state.cfg.rate_tenant_per_min, "tenant")?;
    state.limiter.check(&format!("brand:{t}:{b}"), state.cfg.rate_brand_per_min, "brand")?;
    state.limiter.check(&format!("tool:{t}:reddit.{}", op.route), state.cfg.rate_tool_per_min, "tool")?;
    Ok(())
}

struct Op {
    route: &'static str,
    action: Action,
    write: bool,
    source: &'static str,
    status: StatusCode,
    /// Audit fields (no token, no full text — hashes and lengths only).
    audit: Value,
}

impl Op {
    fn read(state: &AppState, route: &'static str) -> Self {
        Self { route, action: Action::Read, write: false, source: state.reddit_reader.source(), status: StatusCode::OK, audit: json!({}) }
    }
    fn write(state: &AppState, route: &'static str, audit: Value) -> Self {
        Self { route, action: Action::Publish, write: true, source: state.reddit_writer.source(), status: StatusCode::OK, audit }
    }
    fn created(mut self) -> Self {
        self.status = StatusCode::CREATED;
        self
    }
}

pub fn text_fingerprint(text: Option<&str>) -> Value {
    match text {
        Some(t) => json!({ "text_sha256": hex::encode(Sha256::digest(t.as_bytes())), "text_len": t.chars().count() }),
        None => json!({}),
    }
}

/// Shared pipeline for every Reddit endpoint: context → permission → quota → rate limits → timeout → handler →
/// metrics + audit + usage. `f` receives the validated context.
async fn run<F, Fut>(state: &AppState, headers: &HeaderMap, op: Op, f: F) -> Response
where
    F: FnOnce(RequestContext) -> Fut,
    Fut: Future<Output = ApiResult<Value>>,
{
    let trace_id = AppState::new_trace_id();
    let started = Instant::now();
    let ctx = context_from_headers(headers);
    let request_id = ctx.as_ref().map(|c| c.request_id.clone()).unwrap_or_else(|_| header(headers, "x-request-id").unwrap_or_default().to_string());

    let result: ApiResult<Value> = async {
        let ctx = ctx.clone()?;
        enforce(state, &op, &ctx)?;
        match tokio::time::timeout(state.cfg.tool_timeout, f(ctx)).await {
            Ok(r) => r,
            Err(_) if op.write => {
                Err(ApiError::new(ErrorCode::RedditWriteFailed, "Reddit call timed out; the outcome is unknown, check before retrying").retryable(false))
            }
            Err(_) => Err(ApiError::new(ErrorCode::RedditReadUnavailable, "read timed out; try again later").retryable(true)),
        }
    }
    .await;

    let latency_ms = started.elapsed().as_millis() as u64;
    let outcome = match &result {
        Ok(_) => "success",
        Err(e) if e.code.status().is_client_error() => "client_error",
        Err(_) => "upstream_error",
    };
    metrics::counter!("reddit_requests_total", "route" => op.route, "source" => op.source, "outcome" => outcome).increment(1);
    metrics::histogram!("reddit_request_seconds", "route" => op.route, "source" => op.source).record(latency_ms as f64 / 1000.0);

    // Audit + usage only for well-formed contexts (same rule as tools::invoke). Never include the token.
    if let Ok(ctx) = ctx.as_ref().map_err(|_| ()).and_then(|c| c.validate().map(|_| c).map_err(|_| ())) {
        let status = if result.is_ok() { "success" } else { "error" };
        let tool = format!("reddit.{}", op.route);
        let rec = ToolInvocation {
            id: new_id(INVOCATION),
            tenant_id: ctx.tenant_id.clone(),
            brand_id: ctx.brand_id.clone(),
            actor_id: ctx.actor_id.clone(),
            tool_name: tool.clone(),
            input_hash: hex::encode(Sha256::digest(op.audit.to_string().as_bytes())),
            status: status.into(),
            latency_ms,
            token_usage: None,
            cost: None,
            error: result.as_ref().err().map(|e| json!({ "code": e.code.as_str(), "message": e.message })),
            trace_id: trace_id.clone(),
            request_id: ctx.request_id.clone(),
            created_at: chrono::Utc::now(),
        };
        if let Err(e) = state.store.record_tool_invocation(rec).await {
            tracing::error!(error = %e.message, "failed to persist reddit invocation");
        }
        state
            .usage
            .record(UsageEvent {
                tenant_id: ctx.tenant_id.clone(),
                brand_id: ctx.brand_id.clone(),
                actor_id: ctx.actor_id.clone(),
                tool: tool.clone(),
                request_id: ctx.request_id.clone(),
                trace_id: trace_id.clone(),
                status: status.into(),
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: 0.0,
                latency_ms,
            })
            .await;
        if op.write {
            let result_id = result.as_ref().ok().and_then(|v| v.get("id")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            tracing::info!(target: "audit", tenant_id = %ctx.tenant_id, brand_id = %ctx.brand_id, actor_id = %ctx.actor_id, request_id = %ctx.request_id,
                trace_id = %trace_id, route = op.route, details = %op.audit, outcome,
                error_code = result.as_ref().err().map(|e| e.code.as_str()).unwrap_or(""),
                result_id = %result_id,
                "reddit write");
        }
    }
    tracing::info!(route = op.route, request_id = %request_id, trace_id = %trace_id, outcome, latency_ms, "reddit request");

    let mut resp = match result {
        Ok(v) => (op.status, Json(v)).into_response(),
        Err(e) => e.into_response(),
    };
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&trace_id) {
        h.insert("x-trace-id", v);
    }
    if let Ok(v) = HeaderValue::from_str(&request_id) {
        h.insert("x-request-id", v);
    }
    resp
}

fn token(headers: &HeaderMap) -> ApiResult<RedditToken> {
    RedditToken::parse(headers.get(TOKEN_HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default())
}

fn read_envelope(state: &AppState, page: ReadPage) -> Value {
    let mut v = json!({
        "data": page.data,
        "paging": { "after": page.after },
        "source": state.reddit_reader.source(),
        "approximate": page.approximate,
        "data_may_lag": state.reddit_reader.may_lag(),
        "notes": page.notes,
    });
    if let Some(n) = page.sample_size {
        v["sample_size"] = json!(n);
    }
    v
}

fn write_envelope(r: WriteResult, notes: &[&str]) -> Value {
    json!({ "id": r.id, "kind": r.kind, "permalink": r.permalink, "notes": notes })
}

const SPAM_NOTE: &str = "Reddit can silently remove or spam-filter content (especially from new or low-karma accounts) even when this call succeeds; check visibility before relying on it.";

// ---------------------------------------------------------------------------------------------------------------
// Query parsing helpers
// ---------------------------------------------------------------------------------------------------------------

type Params = Query<HashMap<String, String>>;

fn opt<'a>(q: &'a HashMap<String, String>, k: &str) -> Option<&'a str> {
    q.get(k).map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn limit(q: &HashMap<String, String>, default: u32, max: u32) -> ApiResult<u32> {
    match opt(q, "limit") {
        None => Ok(default),
        Some(s) => match s.parse::<u32>() {
            Ok(n) if (1..=max).contains(&n) => Ok(n),
            _ => Err(ApiError::validation(format!("limit must be between 1 and {max}"))),
        },
    }
}

fn enum_param<T: for<'de> Deserialize<'de>>(q: &HashMap<String, String>, k: &str, allowed: &str) -> ApiResult<Option<T>> {
    opt(q, k)
        .map(|s| serde_json::from_value::<T>(json!(s.to_ascii_lowercase())).map_err(|_| ApiError::validation(format!("{k} must be one of {allowed}"))))
        .transpose()
}

fn cursor(q: &HashMap<String, String>) -> ApiResult<Option<String>> {
    match opt(q, "after") {
        Some(c) if c.len() > 2048 || !c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'~' || b == b'.' || b == b'_') => {
            Err(ApiError::validation("after cursor is invalid"))
        }
        c => Ok(c.map(str::to_owned)),
    }
}

/// Arctic date filter: epoch seconds/ms, ISO-8601 (partial), or an offset like `7d`.
fn date_param(q: &HashMap<String, String>, k: &str) -> ApiResult<Option<String>> {
    match opt(q, k) {
        Some(d) if d.len() > 40 || !d.bytes().all(|b| b.is_ascii_alphanumeric() || b":-.+ ".contains(&b)) => {
            Err(ApiError::validation(format!("{k} must be a date (epoch seconds, ISO-8601) or an offset like 7d")))
        }
        d => Ok(d.map(str::to_owned)),
    }
}

fn bool_param(q: &HashMap<String, String>, k: &str) -> ApiResult<Option<bool>> {
    opt(q, k)
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" => Ok(false),
            _ => Err(ApiError::validation(format!("{k} must be true or false"))),
        })
        .transpose()
}

fn comment_sort(q: &HashMap<String, String>) -> ApiResult<Option<CommentSort>> {
    enum_param(q, "sort", "new, old, top")
}

// ---------------------------------------------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------------------------------------------

async fn list_posts(State(s): State<AppState>, headers: HeaderMap, Query(q): Params) -> Response {
    let op = Op::read(&s, "list_posts");
    run(&s, &headers, op, |_| async {
        let sub = subreddit(opt(&q, "subreddit").ok_or_else(|| ApiError::validation("subreddit is required"))?)?;
        let sort = enum_param::<PostSort>(&q, "sort", "new, hot, top")?.unwrap_or(PostSort::New);
        let t = enum_param::<TopWindow>(&q, "t", "hour, day, week, month, year, all")?.unwrap_or(TopWindow::Day);
        let pq = PostsQuery { subreddit: sub, sort, t, limit: limit(&q, 25, 100)?, after: cursor(&q)? };
        Ok(read_envelope(&s, s.reddit_reader.posts(&pq).await?))
    })
    .await
}

async fn search(State(s): State<AppState>, headers: HeaderMap, Query(q): Params) -> Response {
    let op = Op::read(&s, "search");
    run(&s, &headers, op, |_| async {
        let text = opt(&q, "q").ok_or_else(|| ApiError::validation("q is required"))?;
        if text.chars().count() > 512 {
            return Err(ApiError::validation("q must be at most 512 characters"));
        }
        let sq = SearchQuery {
            q: text.to_string(),
            subreddit: opt(&q, "subreddit").map(subreddit).transpose()?,
            author: opt(&q, "author").map(username).transpose()?,
            since: date_param(&q, "since")?,
            until: date_param(&q, "until")?,
            over_18: bool_param(&q, "over_18")?,
            oldest_first: match opt(&q, "sort") {
                None | Some("new") => false,
                Some("old") => true,
                Some(_) => return Err(ApiError::validation("sort must be one of new, old")),
            },
            limit: limit(&q, 25, 100)?,
            after: cursor(&q)?,
        };
        if sq.subreddit.is_none() && sq.author.is_none() {
            return Err(ApiError::validation("search needs subreddit or author (Arctic Shift keyword search does not support site-wide queries)"));
        }
        Ok(read_envelope(&s, s.reddit_reader.search(&sq).await?))
    })
    .await
}

async fn get_post(State(s): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let op = Op::read(&s, "get_post");
    run(&s, &headers, op, |_| async {
        let id = post_id(&id)?;
        let post = s.reddit_reader.post(&id).await?.ok_or_else(|| ApiError::not_found("post", &format!("t3_{id}")))?;
        let mut v = read_envelope(&s, ReadPage::default());
        v["data"] = post;
        Ok(v)
    })
    .await
}

async fn best(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let op = Op::read(&s, "best");
    run(&s, &headers, op, |_| async {
        Err(ApiError::new(ErrorCode::NotSupported, "the personalised /best feed needs the user's own Reddit session feed, which the archive cannot provide")
            .with_details(json!({ "alternatives": ["GET /internal/v1/reddit/posts?subreddit=<name>&sort=hot"] })))
    })
    .await
}

async fn get_comments(State(s): State<AppState>, headers: HeaderMap, Path(pid): Path<String>, Query(q): Params) -> Response {
    let op = Op::read(&s, "get_comments");
    run(&s, &headers, op, |_| async {
        let pid = post_id(&pid)?;
        let cq = CommentsQuery { sort: comment_sort(&q)?, limit: limit(&q, 500, 25_000)? };
        Ok(read_envelope(&s, s.reddit_reader.comments(&pid, &cq).await?))
    })
    .await
}

async fn get_more_comments(State(s): State<AppState>, headers: HeaderMap, Path(pid): Path<String>, Query(q): Params) -> Response {
    let op = Op::read(&s, "get_more_comments");
    run(&s, &headers, op, |_| async {
        let pid = post_id(&pid)?;
        let target = match (opt(&q, "parent_id"), opt(&q, "children")) {
            (Some(p), None) => MoreTarget::Parent(comment_id(p)?),
            (None, Some(c)) => {
                let ids = c.split(',').map(str::trim).filter(|s| !s.is_empty()).map(comment_id).collect::<ApiResult<Vec<_>>>()?;
                if ids.is_empty() || ids.len() > 100 {
                    return Err(ApiError::validation("children must list 1-100 comment ids"));
                }
                MoreTarget::Children(ids)
            }
            _ => return Err(ApiError::validation("pass exactly one of parent_id or children")),
        };
        let cq = CommentsQuery { sort: comment_sort(&q)?, limit: limit(&q, 500, 25_000)? };
        Ok(read_envelope(&s, s.reddit_reader.more(&pid, &target, &cq).await?))
    })
    .await
}

// ---------------------------------------------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------------------------------------------

const TITLE_MAX: usize = 300;
const SELF_TEXT_MAX: usize = 40_000;
const COMMENT_MAX: usize = 10_000;

fn parse_body<T: for<'de> Deserialize<'de>>(body: &Bytes) -> ApiResult<T> {
    serde_json::from_slice(body).map_err(|e| ApiError::validation(format!("invalid JSON body: {e}")))
}

fn check_text(field: &str, t: &str, min: usize, max: usize) -> ApiResult<()> {
    let n = t.chars().count();
    if t.trim().chars().count() < min {
        return Err(ApiError::validation(format!("{field} must not be empty")));
    }
    if n > max {
        return Err(ApiError::validation(format!("{field} must be at most {max} characters")));
    }
    if t.contains('\0') {
        return Err(ApiError::validation(format!("{field} contains invalid characters")));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreatePostBody {
    subreddit: String,
    title: String,
    kind: SubmitKind,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    flair_id: Option<String>,
    #[serde(default)]
    flair_text: Option<String>,
    #[serde(default)]
    resubmit: Option<bool>,
    #[serde(default)]
    nsfw: Option<bool>,
    #[serde(default)]
    spoiler: Option<bool>,
}

fn validate_post(b: CreatePostBody) -> ApiResult<SubmitPost> {
    let sr = subreddit(&b.subreddit)?;
    check_text("title", &b.title, 1, TITLE_MAX)?;
    match b.kind {
        SubmitKind::SelfPost => {
            if b.url.is_some() {
                return Err(ApiError::validation("url is only allowed when kind = link"));
            }
            if let Some(t) = &b.text {
                check_text("text", t, 0, SELF_TEXT_MAX)?;
            }
        }
        SubmitKind::Link => {
            if b.text.is_some() {
                return Err(ApiError::validation("text is only allowed when kind = self"));
            }
            let raw = b.url.as_deref().ok_or_else(|| ApiError::validation("url is required when kind = link"))?;
            let u = url::Url::parse(raw.trim()).map_err(|_| ApiError::validation("url must be an absolute http(s) URL"))?;
            if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() || raw.len() > 2000 {
                return Err(ApiError::validation("url must be an absolute http(s) URL"));
            }
        }
    }
    if let Some(f) = &b.flair_id {
        if f.is_empty() || f.len() > 64 || !f.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err(ApiError::validation("flair_id is malformed"));
        }
    }
    if let Some(f) = &b.flair_text {
        check_text("flair_text", f, 1, 64)?;
    }
    Ok(SubmitPost {
        subreddit: sr,
        title: b.title.trim().to_string(),
        kind: b.kind,
        text: b.text,
        url: b.url.map(|u| u.trim().to_string()),
        flair_id: b.flair_id,
        flair_text: b.flair_text,
        resubmit: b.resubmit.unwrap_or(true),
        nsfw: b.nsfw.unwrap_or(false),
        spoiler: b.spoiler.unwrap_or(false),
    })
}

/// Best-effort audit fields from the raw body (before validation, so failed attempts are audited too).
fn raw_audit(body: &Bytes, fields: &[&str], text_field: &str) -> Value {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let mut out = text_fingerprint(v.get(text_field).and_then(Value::as_str));
    for f in fields {
        if let Some(x) = v.get(*f).and_then(Value::as_str) {
            out[*f] = json!(x.chars().take(64).collect::<String>());
        }
    }
    out
}

async fn create_post(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let mut audit = raw_audit(&body, &["subreddit", "kind"], "text");
    if let Some(t) = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("title").and_then(Value::as_str).map(str::to_owned)) {
        audit["title"] = text_fingerprint(Some(&t));
    }
    let op = Op::write(&s, "create_post", audit).created();
    run(&s, &headers, op, |_| async {
        let tok = token(&headers)?;
        let post = validate_post(parse_body(&body)?)?;
        let r = s.reddit_writer.submit(&tok, &post).await?;
        Ok(write_envelope(r, &[SPAM_NOTE]))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateCommentBody {
    /// `t3_…` to comment on a post, `t1_…` to reply to a comment.
    #[serde(alias = "parent_id")]
    thing_id: String,
    text: String,
}

async fn create_comment(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let mut audit = raw_audit(&body, &["thing_id"], "text");
    if audit.get("thing_id").is_none() {
        audit = raw_audit(&body, &["parent_id"], "text");
    }
    let op = Op::write(&s, "create_comment", audit).created();
    run(&s, &headers, op, |_| async {
        let tok = token(&headers)?;
        let b: CreateCommentBody = parse_body(&body)?;
        let parent = Fullname::parse(&b.thing_id)?;
        check_text("text", &b.text, 1, COMMENT_MAX)?;
        let r = s.reddit_writer.comment(&tok, &parent, &b.text).await?;
        Ok(write_envelope(r, &[SPAM_NOTE]))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditBody {
    text: String,
}

async fn edit_content(State(s): State<AppState>, headers: HeaderMap, Path(fullname): Path<String>, body: Bytes) -> Response {
    let mut audit = raw_audit(&body, &[], "text");
    audit["target"] = json!(fullname.chars().take(32).collect::<String>());
    let op = Op::write(&s, "edit_content", audit);
    run(&s, &headers, op, |_| async {
        let tok = token(&headers)?;
        let thing = Fullname::parse(&fullname)?;
        let b: EditBody = parse_body(&body)?;
        let max = if thing.kind == super::ThingKind::Post { SELF_TEXT_MAX } else { COMMENT_MAX };
        check_text("text", &b.text, 1, max)?;
        let r = s.reddit_writer.edit(&tok, &thing, &b.text).await?;
        Ok(write_envelope(r, &["only text posts and comments written by this account can be edited."]))
    })
    .await
}

async fn delete_content(State(s): State<AppState>, headers: HeaderMap, Path(fullname): Path<String>) -> Response {
    let audit = json!({ "target": fullname.chars().take(32).collect::<String>() });
    let op = Op::write(&s, "delete_content", audit);
    run(&s, &headers, op, |_| async {
        let tok = token(&headers)?;
        let thing = Fullname::parse(&fullname)?;
        s.reddit_writer.delete(&tok, &thing).await?;
        Ok(json!({ "id": thing.as_string(), "kind": thing.kind, "permalink": null, "deleted": true,
            "notes": ["Reddit reports success even when the item does not exist or belongs to another account; verify if it matters."] }))
    })
    .await
}

async fn me(State(s): State<AppState>, headers: HeaderMap) -> Response {
    // Identity check: uses the user's token (audited like a write) but changes nothing, so `read` is enough.
    let op = Op { action: Action::Read, ..Op::write(&s, "me", json!({})) };
    run(&s, &headers, op, |_| async {
        let tok = token(&headers)?;
        let data = s.reddit_writer.me(&tok).await?;
        Ok(json!({ "data": data, "source": s.reddit_writer.source() }))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn context_from_headers_parses_and_defaults() {
        let c = context_from_headers(&h(&[("x-tenant-id", "t1"), ("x-brand-id", "b1"), ("x-allowed-actions", "read, Publish")])).unwrap();
        assert_eq!((c.tenant_id.as_str(), c.brand_id.as_str(), c.actor_id.as_str()), ("t1", "b1", "letwemarket"));
        assert_eq!(c.permissions.allowed_actions, vec![Action::Read, Action::Publish]);
        assert!(c.request_id.starts_with("req_"));
        assert!(c.validate().is_ok());
        assert!(context_from_headers(&h(&[("x-allowed-actions", "read,root")])).is_err());
        assert!(context_from_headers(&h(&[("x-quota-remaining", "lots")])).is_err());
        let c = context_from_headers(&h(&[])).unwrap();
        assert_eq!(c.validate().unwrap_err().code, ErrorCode::TenantNotFound);
    }

    fn body(v: Value) -> CreatePostBody {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn post_validation() {
        assert!(validate_post(body(json!({ "subreddit": "r/test", "title": "Hi", "kind": "self", "text": "body" }))).is_ok());
        assert!(validate_post(body(json!({ "subreddit": "test", "title": "Hi", "kind": "link", "url": "https://example.com/a" }))).is_ok());
        for bad in [
            json!({ "subreddit": "test", "title": " ", "kind": "self" }),
            json!({ "subreddit": "test", "title": "x".repeat(301), "kind": "self" }),
            json!({ "subreddit": "test", "title": "Hi", "kind": "link" }),
            json!({ "subreddit": "test", "title": "Hi", "kind": "link", "url": "javascript:alert(1)" }),
            json!({ "subreddit": "test", "title": "Hi", "kind": "link", "url": "/relative" }),
            json!({ "subreddit": "test", "title": "Hi", "kind": "self", "url": "https://x.com" }),
            json!({ "subreddit": "bad name", "title": "Hi", "kind": "self" }),
            json!({ "subreddit": "test", "title": "Hi", "kind": "self", "flair_id": "x y" }),
        ] {
            assert!(validate_post(body(bad.clone())).is_err(), "{bad}");
        }
        assert!(serde_json::from_value::<CreatePostBody>(json!({ "subreddit": "t", "title": "x", "kind": "image" })).is_err());
        assert!(serde_json::from_value::<CreatePostBody>(json!({ "subreddit": "t", "title": "x", "kind": "self", "token": "x" })).is_err());
    }

    #[test]
    fn audit_fingerprint_hides_text() {
        let a = raw_audit(&Bytes::from(r#"{"thing_id":"t3_abc","text":"my secret reply"}"#), &["thing_id"], "text");
        assert_eq!(a["thing_id"], "t3_abc");
        assert_eq!(a["text_len"], 15);
        assert!(!a.to_string().contains("secret"));
    }
}
