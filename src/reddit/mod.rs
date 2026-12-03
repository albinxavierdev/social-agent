//! Reddit module (PLAN.md): guide-shaped REST endpoints under `/internal/v1/reddit`.
//!
//! - Reads come from Arctic Shift (public archive, no Reddit login) via [`RedditReader`].
//! - Writes go to Reddit with the user's `token_v2`, sent per request by LetWeMarket, via [`RedditWriter`].
//!   The token is never stored or logged (D3): it lives in a [`RedditToken`] whose `Debug`/`Display` redact it.
//!
//! Both sides are traits so either source can be swapped (e.g. for official OAuth) without touching handlers (D6).

pub mod api;
pub mod arctic;
pub mod ranking;
pub mod writer;

use crate::error::{ApiError, ApiResult};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------------------------------------------
// Token
// ---------------------------------------------------------------------------------------------------------------

/// A Reddit `token_v2`. Deliberately has no `Serialize` and a redacting `Debug`/`Display`, so it cannot end up in
/// logs, error details, audit records or cache keys by accident. Use [`RedditToken::expose`] only to build the
/// `Authorization` header.
#[derive(Clone)]
pub struct RedditToken(String);

impl RedditToken {
    pub const MAX_LEN: usize = 8192;

    pub fn parse(raw: &str) -> ApiResult<Self> {
        let t = raw.trim();
        let t = t.strip_prefix("Bearer ").or_else(|| t.strip_prefix("bearer ")).unwrap_or(t).trim();
        if t.is_empty() {
            return Err(ApiError::validation("x-reddit-token header is required for this endpoint"));
        }
        if t.len() > Self::MAX_LEN || t.chars().any(|c| c.is_control() || c.is_whitespace() || !c.is_ascii()) {
            // Never echo the value back.
            return Err(ApiError::validation("x-reddit-token header is malformed"));
        }
        Ok(Self(t.to_string()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RedditToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RedditToken(<redacted>)")
    }
}

impl std::fmt::Display for RedditToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Identifiers
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThingKind {
    Comment,
    Post,
}

impl ThingKind {
    pub fn prefix(self) -> &'static str {
        match self {
            ThingKind::Comment => "t1_",
            ThingKind::Post => "t3_",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            ThingKind::Comment => "comment",
            ThingKind::Post => "post",
        }
    }
}

/// A validated Reddit fullname (`t1_…` comment or `t3_…` post).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fullname {
    pub kind: ThingKind,
    pub id: String,
}

impl Fullname {
    pub fn parse(s: &str) -> ApiResult<Self> {
        let s = s.trim().to_ascii_lowercase();
        let (kind, id) = if let Some(id) = s.strip_prefix("t1_") {
            (ThingKind::Comment, id)
        } else if let Some(id) = s.strip_prefix("t3_") {
            (ThingKind::Post, id)
        } else {
            return Err(ApiError::validation("fullname must look like t1_<id> (comment) or t3_<id> (post)"));
        };
        if !is_base36_id(id) {
            return Err(ApiError::validation("fullname has an invalid id part"));
        }
        Ok(Self { kind, id: id.to_string() })
    }

    pub fn as_string(&self) -> String {
        format!("{}{}", self.kind.prefix(), self.id)
    }
}

fn is_base36_id(id: &str) -> bool {
    (1..=16).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Accept `t3_abc` or `abc`; return the bare base-36 id.
pub fn post_id(s: &str) -> ApiResult<String> {
    let s = s.trim().to_ascii_lowercase();
    let id = s.strip_prefix("t3_").unwrap_or(&s);
    if !is_base36_id(id) {
        return Err(ApiError::validation("post id must look like t3_<id> or <id> (base-36)"));
    }
    Ok(id.to_string())
}

/// Accept `t1_abc` or `abc`; return the bare base-36 comment id.
pub fn comment_id(s: &str) -> ApiResult<String> {
    let s = s.trim().to_ascii_lowercase();
    let id = s.strip_prefix("t1_").unwrap_or(&s);
    if !is_base36_id(id) {
        return Err(ApiError::validation("comment id must look like t1_<id> or <id> (base-36)"));
    }
    Ok(id.to_string())
}

/// Subreddit name: optional `r/` prefix, 2–21 chars of `[A-Za-z0-9_]`.
pub fn subreddit(s: &str) -> ApiResult<String> {
    let s = s.trim();
    let s = s.strip_prefix("/r/").or_else(|| s.strip_prefix("r/")).unwrap_or(s);
    if !(2..=21).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(ApiError::validation("subreddit must be 2-21 letters, digits or underscores"));
    }
    Ok(s.to_string())
}

/// Username: optional `u/` prefix, 3–20 chars of `[A-Za-z0-9_-]`.
pub fn username(s: &str) -> ApiResult<String> {
    let s = s.trim();
    let s = s.strip_prefix("/u/").or_else(|| s.strip_prefix("u/")).unwrap_or(s);
    if !(3..=20).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(ApiError::validation("author must be a valid Reddit username"));
    }
    Ok(s.to_string())
}

pub fn absolute_permalink(p: &str) -> String {
    if p.starts_with("http://") || p.starts_with("https://") {
        p.to_string()
    } else {
        format!("https://www.reddit.com{}", if p.starts_with('/') { p.to_string() } else { format!("/{p}") })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Read side
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PostSort {
    New,
    Hot,
    Top,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TopWindow {
    Hour,
    Day,
    Week,
    Month,
    Year,
    All,
}

impl TopWindow {
    /// Window length in seconds (`None` = all time).
    pub fn seconds(self) -> Option<i64> {
        match self {
            TopWindow::Hour => Some(3600),
            TopWindow::Day => Some(86_400),
            TopWindow::Week => Some(7 * 86_400),
            TopWindow::Month => Some(30 * 86_400),
            TopWindow::Year => Some(365 * 86_400),
            TopWindow::All => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommentSort {
    New,
    Old,
    Top,
}

#[derive(Debug, Clone)]
pub struct PostsQuery {
    pub subreddit: String,
    pub sort: PostSort,
    pub t: TopWindow,
    pub limit: u32,
    pub after: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub q: String,
    pub subreddit: Option<String>,
    pub author: Option<String>,
    /// Arctic Shift date filters (epoch seconds, ISO date, or offsets like `7d`).
    pub since: Option<String>,
    pub until: Option<String>,
    pub over_18: Option<bool>,
    /// `true` = oldest first.
    pub oldest_first: bool,
    pub limit: u32,
    pub after: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CommentsQuery {
    pub sort: Option<CommentSort>,
    pub limit: u32,
}

/// What a "load more" request expands: a subtree under one comment, or explicit collapsed ids.
#[derive(Debug, Clone)]
pub enum MoreTarget {
    Parent(String),
    Children(Vec<String>),
}

/// One page of read results plus honesty flags (PLAN §5).
#[derive(Debug, Clone, Default)]
pub struct ReadPage {
    pub data: Vec<Value>,
    pub after: Option<String>,
    pub approximate: bool,
    pub notes: Vec<String>,
    pub sample_size: Option<usize>,
}

#[async_trait]
pub trait RedditReader: Send + Sync {
    /// Short source label reported in responses and metrics (e.g. `arctic_shift`).
    fn source(&self) -> &'static str;
    /// Whether data from this source may trail live Reddit.
    fn may_lag(&self) -> bool;
    async fn posts(&self, q: &PostsQuery) -> ApiResult<ReadPage>;
    async fn search(&self, q: &SearchQuery) -> ApiResult<ReadPage>;
    async fn post(&self, id: &str) -> ApiResult<Option<Value>>;
    async fn comments(&self, post_id: &str, q: &CommentsQuery) -> ApiResult<ReadPage>;
    async fn more(&self, post_id: &str, target: &MoreTarget, q: &CommentsQuery) -> ApiResult<ReadPage>;
}

// ---------------------------------------------------------------------------------------------------------------
// Write side
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SubmitKind {
    #[serde(rename = "self", alias = "text")]
    SelfPost,
    Link,
}

#[derive(Debug, Clone)]
pub struct SubmitPost {
    pub subreddit: String,
    pub title: String,
    pub kind: SubmitKind,
    pub text: Option<String>,
    pub url: Option<String>,
    pub flair_id: Option<String>,
    pub flair_text: Option<String>,
    pub resubmit: bool,
    pub nsfw: bool,
    pub spoiler: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WriteResult {
    pub id: String,
    pub kind: ThingKind,
    pub permalink: Option<String>,
}

#[async_trait]
pub trait RedditWriter: Send + Sync {
    fn source(&self) -> &'static str;
    async fn submit(&self, token: &RedditToken, post: &SubmitPost) -> ApiResult<WriteResult>;
    async fn comment(&self, token: &RedditToken, parent: &Fullname, text: &str) -> ApiResult<WriteResult>;
    async fn edit(&self, token: &RedditToken, thing: &Fullname, text: &str) -> ApiResult<WriteResult>;
    async fn delete(&self, token: &RedditToken, thing: &Fullname) -> ApiResult<()>;
    async fn me(&self, token: &RedditToken) -> ApiResult<Value>;
}

/// Placeholder used when nothing is configured (and in tests that do not touch Reddit). Every call fails clearly.
pub struct Unconfigured;

fn unconfigured() -> ApiError {
    ApiError::new(crate::error::ErrorCode::NotSupported, "reddit source is not configured")
}

#[async_trait]
impl RedditReader for Unconfigured {
    fn source(&self) -> &'static str {
        "unconfigured"
    }
    fn may_lag(&self) -> bool {
        false
    }
    async fn posts(&self, _: &PostsQuery) -> ApiResult<ReadPage> {
        Err(unconfigured())
    }
    async fn search(&self, _: &SearchQuery) -> ApiResult<ReadPage> {
        Err(unconfigured())
    }
    async fn post(&self, _: &str) -> ApiResult<Option<Value>> {
        Err(unconfigured())
    }
    async fn comments(&self, _: &str, _: &CommentsQuery) -> ApiResult<ReadPage> {
        Err(unconfigured())
    }
    async fn more(&self, _: &str, _: &MoreTarget, _: &CommentsQuery) -> ApiResult<ReadPage> {
        Err(unconfigured())
    }
}

#[async_trait]
impl RedditWriter for Unconfigured {
    fn source(&self) -> &'static str {
        "unconfigured"
    }
    async fn submit(&self, _: &RedditToken, _: &SubmitPost) -> ApiResult<WriteResult> {
        Err(unconfigured())
    }
    async fn comment(&self, _: &RedditToken, _: &Fullname, _: &str) -> ApiResult<WriteResult> {
        Err(unconfigured())
    }
    async fn edit(&self, _: &RedditToken, _: &Fullname, _: &str) -> ApiResult<WriteResult> {
        Err(unconfigured())
    }
    async fn delete(&self, _: &RedditToken, _: &Fullname) -> ApiResult<()> {
        Err(unconfigured())
    }
    async fn me(&self, _: &RedditToken) -> ApiResult<Value> {
        Err(unconfigured())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_redacted_everywhere() {
        let t = RedditToken::parse("Bearer eyJhbGciOi.secret-part.sig").unwrap();
        assert_eq!(t.expose(), "eyJhbGciOi.secret-part.sig");
        assert!(!format!("{t:?}").contains("secret"));
        assert!(!format!("{t}").contains("secret"));
        assert!(!format!("{:?}", Some(&t)).contains("secret"));
    }

    #[test]
    fn token_rejects_empty_and_garbage_without_echoing() {
        assert!(RedditToken::parse("  ").is_err());
        let e = RedditToken::parse("abc def-secret").unwrap_err();
        assert!(!e.message.contains("secret") && !e.details.to_string().contains("secret"));
        assert!(RedditToken::parse(&"a".repeat(RedditToken::MAX_LEN + 1)).is_err());
    }

    #[test]
    fn fullnames() {
        assert_eq!(Fullname::parse("t1_abc123").unwrap(), Fullname { kind: ThingKind::Comment, id: "abc123".into() });
        assert_eq!(Fullname::parse("T3_XyZ").unwrap().as_string(), "t3_xyz");
        for bad in ["abc", "t2_abc", "t1_", "t1_ab-c", "t3_abc/../x", "t1_aaaaaaaaaaaaaaaaaaaa"] {
            assert!(Fullname::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_and_names() {
        assert_eq!(post_id("t3_1abc").unwrap(), "1abc");
        assert_eq!(post_id("1abc").unwrap(), "1abc");
        assert!(post_id("t1_1abc").is_err());
        assert_eq!(comment_id("t1_zz").unwrap(), "zz");
        assert_eq!(subreddit("r/rust").unwrap(), "rust");
        assert_eq!(subreddit("/r/Ask_Reddit").unwrap(), "Ask_Reddit");
        assert!(subreddit("a").is_err());
        assert!(subreddit("bad name").is_err());
        assert!(subreddit("../etc").is_err());
        assert_eq!(username("u/spez").unwrap(), "spez");
        assert!(username("x").is_err());
    }

    #[test]
    fn permalinks() {
        assert_eq!(absolute_permalink("/r/test/comments/x/"), "https://www.reddit.com/r/test/comments/x/");
        assert_eq!(absolute_permalink("https://www.reddit.com/r/a"), "https://www.reddit.com/r/a");
    }
}
