//! Arctic Shift reader (PLAN.md §6): https://arctic-shift.photon-reddit.com — a free, volunteer-run public archive.
//! No API key. Data trails live Reddit and scores are captured near creation, so ranking by score is approximate.
//!
//! Response shapes verified against the live API on 2026-12-02:
//! - search / ids: `{"data": [ {post|comment}, ... ]}`; errors: `{"data": null, "error": "..."}` (HTTP 4xx).
//! - tree: `{"data": [ {"kind":"t1","data":{..., "replies": {"data":{"children":[...]}} | null}}
//!   | {"kind":"more","data":{"id","name","parent_id","depth","count","children":[ids]}} ]}`.
//! - `before` / `after` date filters are exclusive.

use super::ranking::{self, created_of, dedupe_by_id};
use super::{CommentSort, CommentsQuery, MoreTarget, PostSort, PostsQuery, ReadPage, RedditReader, SearchQuery};
use crate::error::{ApiError, ApiResult, ErrorCode};
use crate::ratelimit::RateLimiter;
use async_trait::async_trait;
use rand::Rng;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SOURCE: &str = "arctic_shift";
/// Arctic's hard cap for `limit` on search endpoints.
pub const PAGE_MAX: u32 = 100;
/// Hot is ranked from posts newer than this (or the newest page, for quiet subreddits).
pub const HOT_WINDOW_SECS: i64 = 48 * 3600;
const CACHE_MAX_ENTRIES: usize = 2000;

#[derive(Debug, Clone)]
pub struct ArcticOptions {
    pub base_url: String,
    pub user_agent: String,
    pub timeout: Duration,
    /// Comment trees can be large and slow.
    pub tree_timeout: Duration,
    pub cache_ttl: Duration,
    pub max_pages: u32,
    pub retries: u32,
    pub retry_base: Duration,
    pub provider_per_min: u32,
}

impl ArcticOptions {
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        Self {
            base_url: cfg.arctic_shift_base_url.clone(),
            user_agent: cfg.reddit_user_agent.clone(),
            timeout: cfg.arctic_timeout,
            tree_timeout: cfg.arctic_timeout.max(Duration::from_secs(45)),
            cache_ttl: cfg.arctic_cache_ttl,
            max_pages: cfg.arctic_max_pages,
            retries: 2,
            retry_base: Duration::from_millis(400),
            provider_per_min: cfg.rate_provider_per_min,
        }
    }
}

pub struct ArcticShiftReader {
    opts: ArcticOptions,
    http: reqwest::Client,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
    limiter: Arc<RateLimiter>,
}

impl ArcticShiftReader {
    pub fn new(opts: ArcticOptions, limiter: Arc<RateLimiter>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder().user_agent(opts.user_agent.clone()).connect_timeout(Duration::from_secs(10)).build()?;
        Ok(Self { opts: ArcticOptions { base_url: opts.base_url.trim_end_matches('/').to_string(), ..opts }, http, cache: Mutex::new(HashMap::new()), limiter })
    }

    fn cached(&self, key: &str) -> Option<Value> {
        if self.opts.cache_ttl.is_zero() {
            return None;
        }
        let g = self.cache.lock().unwrap();
        g.get(key).filter(|(at, _)| at.elapsed() < self.opts.cache_ttl).map(|(_, v)| v.clone())
    }

    fn store(&self, key: String, v: &Value) {
        if self.opts.cache_ttl.is_zero() {
            return;
        }
        let mut g = self.cache.lock().unwrap();
        if g.len() >= CACHE_MAX_ENTRIES {
            let ttl = self.opts.cache_ttl;
            g.retain(|_, (at, _)| at.elapsed() < ttl);
            if g.len() >= CACHE_MAX_ENTRIES {
                g.clear();
            }
        }
        g.insert(key, (Instant::now(), v.clone()));
    }

    fn upstream_error(code: &'static str) {
        metrics::counter!("reddit_upstream_errors_total", "source" => SOURCE, "code" => code).increment(1);
    }

    /// GET an Arctic endpoint and return its `data` field. Cached by full URL; retried on timeout/5xx/429.
    async fn get(&self, path: &str, params: &[(&str, String)], timeout: Duration) -> ApiResult<Value> {
        let mut url = url::Url::parse(&format!("{}{}", self.opts.base_url, path)).map_err(ApiError::internal)?;
        {
            let mut qp = url.query_pairs_mut();
            for (k, v) in params {
                qp.append_pair(k, v);
            }
        }
        let key = url.to_string();
        if let Some(v) = self.cached(&key) {
            metrics::counter!("reddit_cache_hits_total", "source" => SOURCE).increment(1);
            return Ok(v);
        }
        self.limiter.check(&format!("provider:{SOURCE}"), self.opts.provider_per_min, &format!("provider:{SOURCE}"))?;

        let mut last_reason = String::new();
        for attempt in 0..=self.opts.retries {
            if attempt > 0 {
                let base = self.opts.retry_base.as_millis() as u64 * (1 << (attempt - 1));
                let jitter = rand::thread_rng().gen_range(0..=base / 2 + 1);
                tokio::time::sleep(Duration::from_millis(base + jitter)).await;
            }
            let resp = match self.http.get(url.clone()).timeout(timeout).send().await {
                Ok(r) => r,
                Err(e) => {
                    let code = if e.is_timeout() { "timeout" } else { "network" };
                    Self::upstream_error(code);
                    last_reason = format!("{code}: {}", e.without_url());
                    tracing::warn!(path, attempt, reason = %last_reason, "arctic shift request failed");
                    continue;
                }
            };
            let status = resp.status();
            let body: Option<Value> = resp.json().await.ok();
            let upstream_msg = body.as_ref().and_then(|b| b.get("error")).and_then(Value::as_str).map(str::to_owned);
            if status.is_success() {
                match body {
                    Some(b) if upstream_msg.is_none() => {
                        let data = b.get("data").cloned().unwrap_or(Value::Null);
                        self.store(key, &data);
                        return Ok(data);
                    }
                    Some(_) => {
                        // 200 with an error message: Arctic refused the query.
                        Self::upstream_error("rejected");
                        return Err(rejected(upstream_msg.unwrap_or_default()));
                    }
                    None => {
                        Self::upstream_error("bad_json");
                        last_reason = "invalid JSON from Arctic Shift".into();
                        continue;
                    }
                }
            }
            let code = status.as_u16();
            if code == 429 || status.is_server_error() {
                Self::upstream_error(if code == 429 { "429" } else { "5xx" });
                last_reason = format!("HTTP {code}{}", upstream_msg.map(|m| format!(": {m}")).unwrap_or_default());
                tracing::warn!(path, attempt, reason = %last_reason, "arctic shift request failed");
                continue;
            }
            Self::upstream_error("4xx");
            if code == 400 || code == 422 {
                return Err(rejected(upstream_msg.unwrap_or_else(|| format!("HTTP {code}"))));
            }
            return Err(unavailable(format!("HTTP {code}"), false));
        }
        Err(unavailable(last_reason, true))
    }

    /// Newest-first scan of a subreddit: pages of 100, stopping at `max_pages`, when a page is short, or once the
    /// oldest item is older than `stop_before` (unix seconds). Returns (items, reached_end_of_data).
    async fn scan(&self, subreddit: &str, window_start: Option<i64>, stop_before: Option<i64>) -> ApiResult<(Vec<Value>, bool)> {
        let mut out: Vec<Value> = vec![];
        let mut before: Option<i64> = None;
        let mut exhausted = false;
        for _ in 0..self.opts.max_pages {
            let mut p = vec![("subreddit", subreddit.to_string()), ("sort", "desc".into()), ("limit", PAGE_MAX.to_string())];
            if let Some(a) = window_start {
                p.push(("after", a.to_string()));
            }
            if let Some(b) = before {
                // `before` is exclusive; +1 re-includes the boundary second and dedupe drops repeats.
                p.push(("before", (b + 1).to_string()));
            }
            let page = as_array(self.get("/api/posts/search", &p, self.opts.timeout).await?);
            let n = page.len();
            let oldest = page.last().map(|v| created_of(v) as i64);
            out.extend(page);
            if n < PAGE_MAX as usize {
                exhausted = true;
                break;
            }
            match oldest {
                Some(o) if before == Some(o) => {
                    // A full page inside a single second: cannot advance further without skipping.
                    break;
                }
                Some(o) => before = Some(o),
                None => break,
            }
            if stop_before.is_some_and(|s| oldest.unwrap_or(i64::MAX) < s) {
                break;
            }
        }
        Ok((dedupe_by_id(out), exhausted))
    }

    /// Keyset page over a time-ordered Arctic search, exact across same-second boundaries (see [`Cursor`]).
    async fn keyset_page(&self, path: &str, mut params: Vec<(&'static str, String)>, desc: bool, limit: u32, after: Option<&str>) -> ApiResult<ReadPage> {
        let cursor = after.filter(|s| !s.is_empty()).map(Cursor::parse).transpose()?;
        let skip = cursor.as_ref().map(|c| c.skip.len()).unwrap_or(0) as u32;
        let fetch = (limit + skip).min(PAGE_MAX);
        if let Some(c) = &cursor {
            // Re-include the boundary second (bounds are exclusive) and drop the ids already returned.
            let (k, v) = if desc { ("before", c.ts + 1) } else { ("after", c.ts - 1) };
            params.retain(|(pk, _)| *pk != k);
            params.push((k, v.to_string()));
        }
        params.push(("sort", if desc { "desc" } else { "asc" }.into()));
        params.push(("limit", fetch.to_string()));
        let raw = as_array(self.get(path, &params, self.opts.timeout).await?);
        let raw_len = raw.len();
        let mut data: Vec<Value> = raw
            .into_iter()
            .filter(|v| match &cursor {
                Some(c) => !(created_of(v) as i64 == c.ts && v.get("id").and_then(Value::as_str).is_some_and(|id| c.skip.iter().any(|s| s == id))),
                None => true,
            })
            .collect();
        data.truncate(limit as usize);
        let more = raw_len as u32 >= fetch && !data.is_empty();
        Ok(ReadPage { after: if more { Some(Cursor::after_page(&data, cursor.as_ref()).encode()) } else { None }, data, ..Default::default() })
    }
}

/// Arctic refused the query. A "Timeout. Maybe slow down a bit" refusal (seen live with HTTP 400 on busy subreddits)
/// is upstream overload, not a caller mistake: report it as unavailable + retryable, and don't hammer it with retries.
fn rejected(msg: String) -> ApiError {
    if msg.to_ascii_lowercase().contains("timeout") || msg.to_ascii_lowercase().contains("slow down") {
        return unavailable(format!("overloaded: {msg}"), true);
    }
    ApiError::validation(format!("Arctic Shift rejected the query: {msg}")).with_details(json!({ "source": SOURCE, "upstream_message": msg }))
}

fn unavailable(reason: String, retryable: bool) -> ApiError {
    ApiError::new(ErrorCode::RedditReadUnavailable, "Arctic Shift is unavailable or timed out; try again later")
        .with_details(json!({ "source": SOURCE, "reason": reason }))
        .retryable(retryable)
}

fn as_array(v: Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => vec![],
    }
}

/// Keyset cursor: `"<created_utc>"` or `"<created_utc>~<id>.<id>"` listing the ids already returned in that second.
#[derive(Debug, Clone, PartialEq)]
pub struct Cursor {
    pub ts: i64,
    pub skip: Vec<String>,
}

impl Cursor {
    pub fn parse(s: &str) -> ApiResult<Self> {
        let bad = || ApiError::validation("after cursor is invalid");
        let (ts, ids) = s.split_once('~').map(|(a, b)| (a, Some(b))).unwrap_or((s, None));
        let ts: i64 = ts.parse().map_err(|_| bad())?;
        let skip: Vec<String> = ids.map(|b| b.split('.').map(str::to_owned).collect()).unwrap_or_default();
        if skip.len() > PAGE_MAX as usize || skip.iter().any(|i| i.is_empty() || i.len() > 16 || !i.bytes().all(|c| c.is_ascii_alphanumeric())) {
            return Err(bad());
        }
        Ok(Self { ts, skip })
    }

    pub fn encode(&self) -> String {
        if self.skip.is_empty() {
            self.ts.to_string()
        } else {
            format!("{}~{}", self.ts, self.skip.join("."))
        }
    }

    /// Cursor after `page`: the last timestamp plus every id returned at that timestamp (including ids carried over
    /// from the previous cursor when the whole page sits in the same second).
    pub fn after_page(page: &[Value], prev: Option<&Cursor>) -> Self {
        let ts = page.last().map(|v| created_of(v) as i64).unwrap_or(0);
        let mut skip: Vec<String> =
            page.iter().filter(|v| created_of(v) as i64 == ts).filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
        if let Some(p) = prev.filter(|p| p.ts == ts) {
            for id in &p.skip {
                if !skip.contains(id) {
                    skip.push(id.clone());
                }
            }
        }
        Self { ts, skip }
    }
}

/// Convert Arctic's Reddit-style tree into our flat-field nodes:
/// comment → the comment's own fields + `kind: "comment"`, `depth`, `replies: [...]`, absolute `permalink`;
/// collapsed → `{ kind: "more", id, name, parent_id, depth, count, children: [ids] }`.
pub fn normalize_tree(nodes: &[Value], depth: u32) -> Vec<Value> {
    nodes
        .iter()
        .filter_map(|n| {
            let d = n.get("data")?;
            match n.get("kind").and_then(Value::as_str)? {
                "t1" => {
                    let mut m: Map<String, Value> = d.as_object()?.clone();
                    let kids = m.remove("replies").and_then(|r| r.get("data")?.get("children")?.as_array().cloned()).unwrap_or_default();
                    if let Some(p) = m.get("permalink").and_then(Value::as_str) {
                        let abs = super::absolute_permalink(p);
                        m.insert("permalink".into(), json!(abs));
                    }
                    m.insert("kind".into(), json!("comment"));
                    m.insert("depth".into(), json!(depth));
                    m.insert("replies".into(), Value::Array(normalize_tree(&kids, depth + 1)));
                    Some(Value::Object(m))
                }
                "more" => {
                    let children = d.get("children").cloned().unwrap_or(json!([]));
                    let count = d.get("count").cloned().unwrap_or_else(|| json!(children.as_array().map(Vec::len).unwrap_or(0)));
                    Some(json!({ "kind": "more", "id": d.get("id"), "name": d.get("name"), "parent_id": d.get("parent_id"),
                        "depth": depth, "count": count, "children": children }))
                }
                _ => None,
            }
        })
        .collect()
}

fn count_comments(nodes: &[Value]) -> usize {
    nodes.iter().filter(|n| !ranking::is_more(n)).map(|n| 1 + n.get("replies").and_then(Value::as_array).map(|r| count_comments(r)).unwrap_or(0)).sum()
}

const LAG_NOTE: &str = "Arctic Shift is an archive: new items can be missing for minutes to hours, and scores/comment counts are captured near creation, so they are usually far below live Reddit values.";

#[async_trait]
impl RedditReader for ArcticShiftReader {
    fn source(&self) -> &'static str {
        SOURCE
    }
    fn may_lag(&self) -> bool {
        true
    }

    async fn posts(&self, q: &PostsQuery) -> ApiResult<ReadPage> {
        let now = chrono::Utc::now().timestamp();
        match q.sort {
            PostSort::New => {
                self.keyset_page("/api/posts/search", vec![("subreddit", q.subreddit.clone())], true, q.limit.min(PAGE_MAX), q.after.as_deref()).await
            }
            PostSort::Hot => {
                let (sample, _) = self.scan(&q.subreddit, None, Some(now - HOT_WINDOW_SECS)).await?;
                let n = sample.len();
                let ranked = ranking::rank_hot(sample);
                let (data, after) = ranking::page_by_offset(ranked, q.after.as_deref(), q.limit as usize).map_err(ApiError::validation)?;
                Ok(ReadPage {
                    data,
                    after,
                    approximate: true,
                    sample_size: Some(n),
                    notes: vec![
                        format!("hot is approximated: Reddit's classic hot formula applied to {n} recent posts (up to the last 48 h); Reddit's live ranking also uses vote velocity we cannot see."),
                        LAG_NOTE.into(),
                    ],
                })
            }
            PostSort::Top => {
                let window_start = q.t.seconds().map(|s| now - s);
                let (sample, exhausted) = self.scan(&q.subreddit, window_start, None).await?;
                let n = sample.len();
                let ranked = ranking::rank_top(sample);
                let (data, after) = ranking::page_by_offset(ranked, q.after.as_deref(), q.limit as usize).map_err(ApiError::validation)?;
                let mut notes = vec![format!("top is approximated: {n} posts from the window sorted by archived score.")];
                if !exhausted {
                    notes.push(format!(
                        "the sample stopped at {} pages ({} posts); older posts in this window are not considered.",
                        self.opts.max_pages,
                        self.opts.max_pages * PAGE_MAX
                    ));
                }
                notes.push(LAG_NOTE.into());
                Ok(ReadPage { data, after, approximate: true, sample_size: Some(n), notes })
            }
        }
    }

    async fn search(&self, q: &SearchQuery) -> ApiResult<ReadPage> {
        let mut p: Vec<(&'static str, String)> = vec![("query", q.q.clone())];
        if let Some(s) = &q.subreddit {
            p.push(("subreddit", s.clone()));
        }
        if let Some(a) = &q.author {
            p.push(("author", a.clone()));
        }
        if let Some(s) = &q.since {
            p.push(("after", s.clone()));
        }
        if let Some(u) = &q.until {
            p.push(("before", u.clone()));
        }
        if let Some(o) = q.over_18 {
            p.push(("over_18", o.to_string()));
        }
        let mut page = self.keyset_page("/api/posts/search", p, !q.oldest_first, q.limit.min(PAGE_MAX), q.after.as_deref()).await?;
        page.notes.push("keyword match on title and body (Arctic Shift), not Reddit's relevance ranking; results are ordered by time.".into());
        Ok(page)
    }

    async fn post(&self, id: &str) -> ApiResult<Option<Value>> {
        let data = as_array(self.get("/api/posts/ids", &[("ids", id.to_string())], self.opts.timeout).await?);
        Ok(data.into_iter().find(|v| v.get("id").and_then(Value::as_str) == Some(id)))
    }

    async fn comments(&self, post_id: &str, q: &CommentsQuery) -> ApiResult<ReadPage> {
        let raw =
            as_array(self.get("/api/comments/tree", &[("link_id", format!("t3_{post_id}")), ("limit", q.limit.to_string())], self.opts.tree_timeout).await?);
        let mut tree = normalize_tree(&raw, 0);
        let mut page = ReadPage { sample_size: Some(count_comments(&tree)), ..Default::default() };
        if let Some(s) = q.sort {
            ranking::sort_comment_tree(&mut tree, s);
        }
        if q.sort == Some(CommentSort::Top) {
            page.approximate = true;
            page.notes.push("top is approximated: siblings sorted by archived score, which is usually far below the live score.".into());
        }
        page.notes.push("collapsed replies appear as kind=more nodes; expand them with GET /reddit/comments/{post_id}/more.".into());
        page.data = tree;
        Ok(page)
    }

    async fn more(&self, post_id: &str, target: &MoreTarget, q: &CommentsQuery) -> ApiResult<ReadPage> {
        let link = format!("t3_{post_id}");
        let mut page = ReadPage::default();
        match target {
            MoreTarget::Parent(cid) => {
                let raw = as_array(
                    self.get(
                        "/api/comments/tree",
                        &[("link_id", link), ("parent_id", format!("t1_{cid}")), ("limit", q.limit.to_string())],
                        self.opts.tree_timeout,
                    )
                    .await?,
                );
                let mut tree = normalize_tree(&raw, 0);
                if let Some(s) = q.sort {
                    ranking::sort_comment_tree(&mut tree, s);
                }
                page.notes.push("depth is relative to the requested parent comment.".into());
                page.data = tree;
            }
            MoreTarget::Children(ids) => {
                let raw = as_array(self.get("/api/comments/ids", &[("ids", ids.join(","))], self.opts.timeout).await?);
                // Only comments that belong to this post (ids are caller supplied).
                let mut flat: Vec<Value> = raw
                    .into_iter()
                    .filter(|c| c.get("link_id").and_then(Value::as_str) == Some(link.as_str()))
                    .map(|c| normalize_tree(&[json!({ "kind": "t1", "data": c })], 0).pop().unwrap_or(Value::Null))
                    .filter(|v| !v.is_null())
                    .collect();
                if let Some(s) = q.sort {
                    ranking::sort_comment_tree(&mut flat, s);
                }
                page.notes.push("children are returned as a flat list; place each under its parent_id. Ids not in the archive are omitted.".into());
                page.data = flat;
            }
        }
        if q.sort == Some(CommentSort::Top) {
            page.approximate = true;
        }
        page.sample_size = Some(count_comments(&page.data));
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_roundtrip_and_validation() {
        let c = Cursor { ts: 100, skip: vec!["a1".into(), "b2".into()] };
        assert_eq!(c.encode(), "100~a1.b2");
        assert_eq!(Cursor::parse("100~a1.b2").unwrap(), c);
        assert_eq!(Cursor::parse("100").unwrap(), Cursor { ts: 100, skip: vec![] });
        for bad in ["", "abc", "10~", "10~a..b", "10~a/b", "10~a&x=1"] {
            assert!(Cursor::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn cursor_after_page_collects_boundary_ids() {
        let page = vec![json!({"id":"a","created_utc":30}), json!({"id":"b","created_utc":20}), json!({"id":"c","created_utc":20})];
        assert_eq!(Cursor::after_page(&page, None), Cursor { ts: 20, skip: vec!["b".into(), "c".into()] });
        let same = vec![json!({"id":"d","created_utc":20})];
        let prev = Cursor { ts: 20, skip: vec!["b".into(), "c".into()] };
        assert_eq!(Cursor::after_page(&same, Some(&prev)).skip, vec!["d", "b", "c"]);
    }

    #[test]
    fn normalizes_arctic_tree() {
        let raw = json!([
            { "kind": "t1", "data": { "id": "c1", "name": "t1_c1", "body": "hi", "score": 3, "created_utc": 10, "permalink": "/r/x/comments/p/t/c1/",
              "replies": { "kind": "Listing", "data": { "children": [
                { "kind": "t1", "data": { "id": "c2", "body": "yo", "score": 1, "created_utc": 11, "replies": "" } },
                { "kind": "more", "data": { "id": "c9", "name": "t1_c9", "parent_id": "t1_c1", "count": 2, "children": ["c9", "c8"] } }
              ] } } } },
            { "kind": "more", "data": { "id": "m", "children": ["x"] } },
            { "kind": "weird", "data": {} }
        ]);
        let t = normalize_tree(raw.as_array().unwrap(), 0);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0]["kind"], "comment");
        assert_eq!(t[0]["permalink"], "https://www.reddit.com/r/x/comments/p/t/c1/");
        assert_eq!(t[0]["replies"][0]["depth"], 1);
        assert_eq!(t[0]["replies"][0]["replies"], json!([]));
        assert_eq!(
            t[0]["replies"][1],
            json!({ "kind": "more", "id": "c9", "name": "t1_c9", "parent_id": "t1_c1", "depth": 1, "count": 2, "children": ["c9", "c8"] })
        );
        assert_eq!(t[1]["count"], 1);
        assert_eq!(count_comments(&t), 2);
    }
}
