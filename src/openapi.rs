//! OpenAPI 3.1 document, generated from the tool registry so docs cannot drift from the code.

use crate::tools::{ToolSpec, TOOLS};
use serde_json::{json, Value};

fn s() -> Value {
    json!({ "type": "string" })
}
fn ns() -> Value {
    json!({ "type": ["string", "null"] })
}
fn nts() -> Value {
    json!({ "type": ["string", "null"], "format": "date-time" })
}
fn arr(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}
fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

fn brand_context() -> Value {
    json!({ "$ref": "#/components/schemas/BrandContext" })
}

/// Request `input` schema per tool.
pub fn input_schema(tool: &str) -> Value {
    match tool {
        "ingest_url" => obj(
            json!({
            "urls": { "type": "array", "items": s(), "minItems": 1, "maxItems": 20 }, "content_type": s(), "requested_channels": arr(s()),
            "brand_context": brand_context(), "want_screenshot": { "type": "boolean" }, "allow_duplicates": { "type": "boolean" } }),
            &["urls"],
        ),
        "extract_content" => obj(json!({ "source_id": s(), "force": { "type": "boolean" }, "want_screenshot": { "type": "boolean" } }), &["source_id"]),
        "generate_content_report" => {
            obj(json!({ "source_ids": arr(s()), "brand_context": brand_context(), "campaign_goal": s(), "requested_channels": arr(s()) }), &["source_ids"])
        }
        "generate_social_draft" => obj(
            json!({ "report_id": s(), "channels": arr(s()), "post_type": s(), "brand_context": brand_context(),
            "include_hashtags": { "type": "boolean" }, "include_cta": { "type": "boolean" } }),
            &["report_id", "channels"],
        ),
        "repurpose_content" => obj(
            json!({ "source_id": s(), "report_id": s(), "draft_id": s(),
            "targets": arr(obj(json!({ "channel": s(), "format": s() }), &["channel", "format"])), "brand_context": brand_context() }),
            &["targets"],
        ),
        "find_images" => obj(
            json!({ "draft_id": s(), "count": { "type": "integer", "minimum": 1, "maximum": 4 }, "allow_source_images": { "type": "boolean" } }),
            &["draft_id"],
        ),
        "validate_content" => obj(json!({ "draft_id": s(), "check_brand_rules": { "type": "boolean" } }), &["draft_id"]),
        "review_draft" => obj(json!({ "draft_id": s(), "action": { "enum": ["submit", "status"] } }), &["draft_id"]),
        "submit_review_decision" => obj(
            json!({ "draft_id": s(), "decision": { "enum": ["approved", "rejected", "revision_requested", "cancelled"] },
            "edited_content": { "type": "object" }, "reviewer_id": s(), "notes": s() }),
            &["draft_id", "decision", "reviewer_id"],
        ),
        "prepare_publish_request" => obj(
            json!({ "draft_id": s(), "zernio_profile_id": s(), "channels": arr(s()), "action": { "enum": ["publish", "schedule"] },
            "scheduled_at": { "type": "string", "format": "date-time" } }),
            &["draft_id", "zernio_profile_id", "channels", "action"],
        ),
        "publish_draft" | "schedule_draft" => obj(json!({ "publish_request_id": s(), "async": { "type": "boolean" } }), &["publish_request_id"]),
        "read_x_post" | "read_youtube_video" => obj(json!({ "url": s() }), &["url"]),
        "read_comments" | "read_inbox" | "read_performance" => {
            obj(json!({ "zernio_profile_id": s(), "platform": s(), "limit": { "type": "integer" }, "cursor": s() }), &["zernio_profile_id"])
        }
        "get_job" => obj(json!({ "job_id": s() }), &["job_id"]),
        "cancel_job" => obj(json!({ "job_id": s(), "reason": s() }), &["job_id"]),
        "get_draft" => obj(json!({ "draft_id": s() }), &["draft_id"]),
        _ => json!({ "type": "object" }),
    }
}

/// Response schema per tool (the contracts in the requirements document).
pub fn output_schema(tool: &str) -> Value {
    match tool {
        "ingest_url" => obj(
            json!({ "job_id": s(), "status": s(), "sources": arr(obj(json!({ "source_id": s(), "url": s(), "source_type": s(), "extraction_strategy": s() }), &["source_id"])) }),
            &["job_id", "status", "sources"],
        ),
        "extract_content" => obj(
            json!({ "source_id": s(), "url": s(), "title": ns(), "author": ns(), "published_at": nts(), "content_type": ns(),
            "language": ns(), "text": ns(), "summary": ns(), "metadata": { "type": "object" }, "screenshot_url": ns(), "extraction_method": ns(), "extraction_status": s() }),
            &["source_id", "extraction_status"],
        ),
        "generate_content_report" => obj(
            json!({ "report_id": s(), "source_ids": arr(s()), "key_points": arr(s()), "audience_takeaways": arr(s()), "recommended_angle": s(),
            "content_pillars": arr(s()), "recommended_channels": arr(s()), "risks": arr(s()), "source_links": arr(s()), "confidence": { "type": "number" } }),
            &["report_id"],
        ),
        "generate_social_draft" => obj(
            json!({ "draft_id": s(), "report_id": s(), "status": s(), "variants": arr(json!({ "$ref": "#/components/schemas/Variant" })),
            "source_links": arr(s()), "compliance": obj(json!({ "status": s(), "warnings": arr(s()) }), &["status"]) }),
            &["draft_id", "status", "variants"],
        ),
        "repurpose_content" => obj(
            json!({ "campaign_id": s(), "variants": arr(obj(json!({ "channel": s(), "format": s(), "draft_id": s() }), &["draft_id"])) }),
            &["campaign_id", "variants"],
        ),
        "find_images" => obj(
            json!({ "draft_id": s(), "images": arr(obj(json!({ "image_id": s(), "url": s(), "width": { "type": "integer" }, "height": { "type": "integer" },
            "aspect_ratio": s(), "alt_text": s(), "source": s(), "validation_status": s() }), &["image_id", "url"])) }),
            &["draft_id", "images"],
        ),
        "validate_content" => obj(
            json!({ "draft_id": s(), "status": { "enum": ["passed", "failed"] }, "issues": arr(json!({ "$ref": "#/components/schemas/Issue" })), "warnings": arr(s()) }),
            &["draft_id", "status"],
        ),
        "review_draft" => obj(json!({ "job_id": s(), "draft_id": s(), "status": s(), "review_url": s(), "next_action": s() }), &["draft_id", "status"]),
        "submit_review_decision" => obj(json!({ "draft_id": s(), "status": s(), "review_event_id": s(), "next_action": s() }), &["draft_id", "status"]),
        "prepare_publish_request" => obj(
            json!({ "publish_request_id": s(), "zernio_profile_id": s(), "action": s(), "scheduled_at": nts(),
            "payload": obj(json!({ "channels": arr(s()), "content": { "type": "object" }, "media": { "type": "array" }, "zernio_request": { "type": "object" } }), &[]), "status": s() }),
            &["publish_request_id", "status"],
        ),
        _ => json!({ "type": "object" }),
    }
}

fn operation(t: &ToolSpec) -> Value {
    json!({
        "operationId": t.name,
        "summary": t.description,
        "tags": ["tools"],
        "x-zernio-connection": t.zernio_connection,
        "x-zernio-access": t.zernio_access,
        "x-required-action": t.required_action,
        "security": [{ "hmacSignature": [] }],
        "requestBody": { "required": true, "content": { "application/json": { "schema": {
            "type": "object", "required": ["context", "input"],
            "properties": { "context": { "$ref": "#/components/schemas/RequestContext" }, "input": input_schema(t.name) } } } } },
        "responses": {
            "200": { "description": "Tool result", "content": { "application/json": { "schema": output_schema(t.name) } } },
            "default": { "description": "Error", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ErrorEnvelope" } } } }
        }
    })
}

pub fn spec() -> Value {
    let mut paths = serde_json::Map::new();
    for t in TOOLS {
        paths.insert(format!("/internal/v1/tools/{}", t.name), json!({ "post": operation(t) }));
    }
    paths.insert("/internal/v1/tools".into(), json!({ "get": { "operationId": "list_tools", "summary": "List the tool registry", "security": [{ "hmacSignature": [] }], "responses": { "200": { "description": "Registry" } } } }));
    paths.insert("/healthz".into(), json!({ "get": { "operationId": "healthz", "summary": "Liveness", "responses": { "200": { "description": "ok" } } } }));
    paths.insert("/readyz".into(), json!({ "get": { "operationId": "readyz", "summary": "Readiness (database + queue)", "responses": { "200": { "description": "ready" }, "503": { "description": "unavailable" } } } }));
    paths.insert(
        "/metrics".into(),
        json!({ "get": { "operationId": "metrics", "summary": "Prometheus metrics", "responses": { "200": { "description": "text exposition" } } } }),
    );

    for (path, item) in reddit_paths() {
        paths.insert(path, item);
    }

    let codes = [
        "VALIDATION_ERROR",
        "UNAUTHORIZED",
        "FORBIDDEN",
        "TENANT_NOT_FOUND",
        "BRAND_NOT_FOUND",
        "RATE_LIMIT_EXCEEDED",
        "QUOTA_EXCEEDED",
        "URL_NOT_ALLOWED",
        "EXTRACTION_FAILED",
        "LLM_PROVIDER_ERROR",
        "CONTENT_POLICY_VIOLATION",
        "DUPLICATE_SOURCE",
        "ZERNIO_CONNECTION_MISSING",
        "ZERNIO_PERMISSION_DENIED",
        "ZERNIO_PUBLISH_FAILED",
        "ZERNIO_RATE_LIMITED",
        "INTERNAL_ERROR",
        "NOT_FOUND",
        "INVALID_STATE",
        "REDDIT_TOKEN_EXPIRED",
        "REDDIT_RATE_LIMITED",
        "REDDIT_WRITE_FAILED",
        "REDDIT_READ_UNAVAILABLE",
        "NOT_SUPPORTED",
    ];
    json!({
        "openapi": "3.1.0",
        "info": { "title": "LetWeMarket Content Agent Tool API", "version": "1.0.0",
            "description": "Internal, tool-based content-intelligence API. Authenticated with HMAC-SHA256 request signing (x-lwm-timestamp, x-lwm-signature): signature = hex(HMAC(secret, \"{timestamp}\\n{METHOD}\\n{path_and_query}\\n{sha256_hex(body)}\"))." },
        "servers": [{ "url": "https://content-agent.internal.letwemarket.com" }],
        "paths": paths,
        "components": {
            "securitySchemes": { "hmacSignature": { "type": "apiKey", "in": "header", "name": "x-lwm-signature", "description": "Also requires x-lwm-timestamp (unix seconds, ±5 min)." } },
            "schemas": {
                "BrandContext": obj(json!({ "business_description": s(), "tone_of_voice": s(), "target_audience": s(), "content_rules": arr(s()) }), &[]),
                "Issue": obj(json!({ "code": s(), "channel": s(), "message": s() }), &["code", "message"]),
                "Variant": obj(json!({ "channel": s(), "format": s(), "caption": s(), "hashtags": arr(s()), "cta": ns(), "parts": arr(s()),
                    "media": arr(obj(json!({ "type": s(), "url": s(), "alt_text": s() }), &["type", "url"])) }), &["channel", "caption"]),
                "RequestContext": obj(json!({
                    "tenant_id": s(), "brand_id": s(), "actor_id": s(), "request_id": s(), "idempotency_key": s(), "source": s(),
                    "permissions": obj(json!({ "allowed_tools": arr(s()), "allowed_channels": arr(s()), "allowed_actions": arr(json!({ "enum": ["read", "draft", "publish", "schedule"] })) }), &[]),
                    "zernio": obj(json!({ "zernio_profile_id": s(), "connected_accounts": arr(obj(json!({ "platform": s(), "account_id": s(), "access": { "enum": ["read", "write"] }, "tenant_id": s(), "brand_id": s() }), &["platform", "account_id", "access"])) }), &["zernio_profile_id"]),
                    "plan_channels": arr(s()), "quota_remaining": { "type": "integer" } }), &["tenant_id", "brand_id", "actor_id", "request_id", "permissions"]),
                "RedditReadPage": obj(json!({ "data": { "type": "array", "items": { "type": "object" } }, "paging": obj(json!({ "after": ns() }), &["after"]),
                    "source": s(), "approximate": { "type": "boolean" }, "data_may_lag": { "type": "boolean" }, "notes": arr(s()), "sample_size": { "type": "integer" } }),
                    &["data", "paging", "source", "approximate", "data_may_lag", "notes"]),
                "RedditPost": obj(json!({ "id": s(), "subreddit": s(), "title": s(), "author": s(), "score": { "type": "integer" }, "created_utc": { "type": "number" },
                    "num_comments": { "type": "integer" } }), &["id"]),
                "RedditCommentNode": { "oneOf": [
                    obj(json!({ "kind": { "const": "comment" }, "id": s(), "body": s(), "author": s(), "score": { "type": "integer" }, "depth": { "type": "integer" },
                        "parent_id": s(), "permalink": s(), "replies": arr(json!({ "$ref": "#/components/schemas/RedditCommentNode" })) }), &["kind", "id", "depth", "replies"]),
                    obj(json!({ "kind": { "const": "more" }, "id": ns(), "parent_id": ns(), "depth": { "type": "integer" }, "count": { "type": "integer" }, "children": arr(s()) }),
                        &["kind", "depth", "children"]) ] },
                "RedditWriteResult": obj(json!({ "id": { "type": "string", "pattern": "^t[13]_[a-z0-9]+$" }, "kind": { "enum": ["post", "comment"] }, "permalink": ns(),
                    "deleted": { "type": "boolean" }, "notes": arr(s()) }), &["id", "kind", "permalink", "notes"]),
                "ErrorEnvelope": obj(json!({ "error": obj(json!({ "code": { "enum": codes }, "message": s(), "details": { "type": "object" }, "retryable": { "type": "boolean" }, "documentation_url": s() }), &["code", "message", "retryable"]) }), &["error"]),
            }
        }
    })
}

fn header_param(name: &str, required: bool, description: &str) -> Value {
    json!({ "name": name, "in": "header", "required": required, "schema": s(), "description": description })
}
fn query_param(name: &str, required: bool, schema: Value, description: &str) -> Value {
    json!({ "name": name, "in": "query", "required": required, "schema": schema, "description": description })
}
fn path_param(name: &str, description: &str) -> Value {
    json!({ "name": name, "in": "path", "required": true, "schema": s(), "description": description })
}

fn reddit_context_params(token: bool) -> Vec<Value> {
    let mut v = vec![
        header_param("x-tenant-id", true, "Tenant id"),
        header_param("x-brand-id", true, "Brand id"),
        header_param("x-allowed-actions", true, "Comma list of granted actions (read, publish). Reads and /me need read; writes need publish."),
        header_param("x-actor-id", false, "Acting user (default: letwemarket)"),
        header_param("x-request-id", false, "Correlation id (generated when absent; echoed back)"),
        header_param("x-quota-remaining", false, "Remaining quota as computed by LetWeMarket; <= 0 blocks the call"),
    ];
    if token {
        v.push(header_param(
            "x-reddit-token",
            true,
            "The user's Reddit token_v2. Used for this call only; never stored or logged. Not covered by the HMAC: TLS only.",
        ));
    }
    v
}

fn reddit_op(id: &str, summary: &str, mut params: Vec<Value>, token: bool, body: Option<Value>, ok_status: &str, ok_schema: Value) -> Value {
    let mut all = reddit_context_params(token);
    all.append(&mut params);
    let mut op = json!({
        "operationId": id, "summary": summary, "tags": ["reddit"], "security": [{ "hmacSignature": [] }], "parameters": all,
        "responses": {
            ok_status: { "description": "OK", "content": { "application/json": { "schema": ok_schema } } },
            "default": { "description": "Error", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ErrorEnvelope" } } } }
        }
    });
    if let Some(b) = body {
        op["requestBody"] = json!({ "required": true, "content": { "application/json": { "schema": b } } });
    }
    op
}

fn reddit_page(items: Value) -> Value {
    json!({ "allOf": [{ "$ref": "#/components/schemas/RedditReadPage" }, { "type": "object", "properties": { "data": arr(items) } }] })
}

/// Reddit REST endpoints (PLAN.md §3). Kept here so docs/openapi.json covers them.
pub fn reddit_paths() -> Vec<(String, Value)> {
    let post_ref = json!({ "$ref": "#/components/schemas/RedditPost" });
    let node_ref = json!({ "$ref": "#/components/schemas/RedditCommentNode" });
    let write_ref = json!({ "$ref": "#/components/schemas/RedditWriteResult" });
    let int = |min: u32, max: u32| json!({ "type": "integer", "minimum": min, "maximum": max });
    let limit = |d: u32, max: u32| query_param("limit", false, int(1, max), &format!("Page size (default {d})"));
    let after = || query_param("after", false, s(), "Opaque cursor from paging.after");
    let comment_sort =
        || query_param("sort", false, json!({ "enum": ["new", "old", "top"] }), "Sort each sibling group (top is approximate). Default: archive order");
    let p = |x: &str| format!("/internal/v1/reddit{x}");
    vec![
        (
            p("/posts"),
            json!({
                "get": reddit_op("reddit_list_posts", "Subreddit listing (guide /r/{sub}/new|hot|top). hot and top are approximations.", vec![
                    query_param("subreddit", true, s(), "Subreddit name (r/ prefix optional)"),
                    query_param("sort", false, json!({ "enum": ["new", "hot", "top"] }), "Default new"),
                    query_param("t", false, json!({ "enum": ["hour", "day", "week", "month", "year", "all"] }), "Window for sort=top (default day)"),
                    limit(25, 100), after()], false, None, "200", reddit_page(post_ref.clone())),
                "post": reddit_op("reddit_create_post", "Submit a text or link post (guide /api/submit)", vec![], true, Some(obj(json!({
                    "subreddit": s(), "title": { "type": "string", "minLength": 1, "maxLength": 300 }, "kind": { "enum": ["self", "link"] },
                    "text": s(), "url": s(), "flair_id": s(), "flair_text": s(), "resubmit": { "type": "boolean" }, "nsfw": { "type": "boolean" }, "spoiler": { "type": "boolean" } }),
                    &["subreddit", "title", "kind"])), "201", write_ref.clone()),
            }),
        ),
        (
            p("/posts/{id}"),
            json!({ "get": reddit_op("reddit_get_post", "One post by id (guide /api/info)", vec![path_param("id", "t3_<id> or <id>")], false, None, "200",
            obj(json!({ "data": post_ref, "paging": obj(json!({ "after": ns() }), &["after"]), "source": s(), "approximate": { "type": "boolean" },
                "data_may_lag": { "type": "boolean" }, "notes": arr(s()) }), &["data", "source", "approximate", "data_may_lag", "notes"])) }),
        ),
        (
            p("/search"),
            json!({ "get": reddit_op("reddit_search", "Keyword search of posts in a subreddit or by an author (guide /search)", vec![
            query_param("q", true, s(), "Keywords (title + body)"),
            query_param("subreddit", false, s(), "Subreddit (subreddit or author is required)"),
            query_param("author", false, s(), "Author username"),
            query_param("since", false, s(), "Only posts after this date (epoch, ISO-8601 or offset like 7d)"),
            query_param("until", false, s(), "Only posts before this date"),
            query_param("over_18", false, json!({ "type": "boolean" }), "Filter NSFW"),
            query_param("sort", false, json!({ "enum": ["new", "old"] }), "Default new"),
            limit(25, 100), after()], false, None, "200", reddit_page(json!({ "$ref": "#/components/schemas/RedditPost" }))) }),
        ),
        (
            p("/best"),
            json!({ "get": reddit_op("reddit_best", "Personalised home feed (guide /best). Always 501 NOT_SUPPORTED.", vec![], false, None, "501",
            json!({ "$ref": "#/components/schemas/ErrorEnvelope" })) }),
        ),
        (
            p("/comments"),
            json!({ "post": reddit_op("reddit_create_comment", "Comment on a post (t3_) or reply to a comment (t1_) (guide /api/comment)", vec![], true,
            Some(obj(json!({ "thing_id": { "type": "string", "pattern": "^t[13]_[a-z0-9]+$" }, "text": { "type": "string", "minLength": 1, "maxLength": 10000 } }), &["thing_id", "text"])),
            "201", write_ref.clone()) }),
        ),
        (
            p("/comments/{post_id}"),
            json!({ "get": reddit_op("reddit_get_comments", "Comment tree of a post (guide /comments/{id})",
            vec![path_param("post_id", "t3_<id> or <id>"), comment_sort(), limit(500, 25_000)], false, None, "200", reddit_page(node_ref.clone())) }),
        ),
        (
            p("/comments/{post_id}/more"),
            json!({ "get": reddit_op("reddit_more_comments", "Expand collapsed comments (guide /api/morechildren)", vec![
            path_param("post_id", "t3_<id> or <id>"),
            query_param("parent_id", false, s(), "Return the subtree under this comment (t1_<id>)"),
            query_param("children", false, s(), "Comma list of up to 100 comment ids from a kind=more node (flat list)"),
            comment_sort(), limit(500, 25_000)], false, None, "200", reddit_page(node_ref)) }),
        ),
        (
            p("/content/{fullname}"),
            json!({
                "patch": reddit_op("reddit_edit_content", "Edit own comment or text post (guide /api/editusertext)", vec![path_param("fullname", "t1_<id> or t3_<id>")], true,
                    Some(obj(json!({ "text": { "type": "string", "minLength": 1 } }), &["text"])), "200", write_ref.clone()),
                "delete": reddit_op("reddit_delete_content", "Delete own post or comment (guide /api/del)", vec![path_param("fullname", "t1_<id> or t3_<id>")], true, None, "200", write_ref),
            }),
        ),
        (
            p("/me"),
            json!({ "get": reddit_op("reddit_me", "Identity behind the supplied token_v2 (validates the token)", vec![], true, None, "200",
            obj(json!({ "data": obj(json!({ "name": s(), "id": s() }), &["name"]), "source": s() }), &["data", "source"])) }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registered_tool_is_documented() {
        let doc = spec();
        for t in TOOLS {
            assert!(doc["paths"][format!("/internal/v1/tools/{}", t.name)]["post"]["operationId"] == t.name, "{} missing", t.name);
        }
        assert_eq!(doc["openapi"], "3.1.0");
    }

    #[test]
    fn all_error_codes_are_documented() {
        let doc = spec();
        let listed: Vec<&str> = doc["components"]["schemas"]["ErrorEnvelope"]["properties"]["error"]["properties"]["code"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        use crate::error::ErrorCode::*;
        for c in [
            ValidationError,
            Unauthorized,
            Forbidden,
            TenantNotFound,
            BrandNotFound,
            RateLimitExceeded,
            QuotaExceeded,
            UrlNotAllowed,
            ExtractionFailed,
            LlmProviderError,
            ContentPolicyViolation,
            DuplicateSource,
            ZernioConnectionMissing,
            ZernioPermissionDenied,
            ZernioPublishFailed,
            ZernioRateLimited,
            InternalError,
            NotFound,
            InvalidState,
            RedditTokenExpired,
            RedditRateLimited,
            RedditWriteFailed,
            RedditReadUnavailable,
            NotSupported,
        ] {
            assert!(listed.contains(&c.as_str()), "{} undocumented", c.as_str());
        }
    }
}
