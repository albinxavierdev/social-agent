//! Contract tests: live responses must validate against the published OpenAPI schemas.
mod common;
use common::*;
use content_agent::{
    openapi,
    testing::{full_ctx, harness, HarnessOptions},
};
use serde_json::{json, Value};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

fn check(tool: &str, instance: &Value) {
    let doc = openapi::spec();
    let schema = json!({ "components": doc["components"], "allOf": [openapi::output_schema(tool)] });
    let v = jsonschema::validator_for(&schema).expect("schema compiles");
    let errs: Vec<String> = v.iter_errors(instance).map(|e| format!("{e} at {}", e.instance_path)).collect();
    assert!(errs.is_empty(), "{tool} response violates its contract: {errs:?}\n{instance}");
}

#[tokio::test]
async fn tool_responses_match_the_openapi_contract() {
    let site = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/blog/why-rust-wins-for-teams"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .mount(&site)
        .await;
    let z = MockServer::start().await;
    let h = harness(HarnessOptions { zernio_url: Some(z.uri()), ..Default::default() });
    let api = Api::new(&h);
    let ctx = full_ctx("t1", "b1");

    let ing = api.ok("ingest_url", &ctx, json!({ "urls": [format!("{}/blog/why-rust-wins-for-teams", site.uri())], "requested_channels": ["linkedin"] })).await;
    check("ingest_url", &ing);
    drain(&h.state).await;
    let ex = api.ok("extract_content", &ctx, json!({ "source_id": ing["sources"][0]["source_id"] })).await;
    check("extract_content", &ex);
    let rep = api.ok("generate_content_report", &ctx, json!({ "source_ids": [ing["sources"][0]["source_id"]] })).await;
    check("generate_content_report", &rep);
    let d = api.ok("generate_social_draft", &ctx, json!({ "report_id": rep["report_id"], "channels": ["linkedin", "x"], "post_type": "text" })).await;
    check("generate_social_draft", &d);
    let id = d["draft_id"].clone();
    check("find_images", &api.ok("find_images", &ctx, json!({ "draft_id": id })).await);
    check("validate_content", &api.ok("validate_content", &ctx, json!({ "draft_id": id })).await);
    check("review_draft", &api.ok("review_draft", &ctx, json!({ "draft_id": id })).await);
    check("submit_review_decision", &api.ok("submit_review_decision", &ctx, json!({ "draft_id": id, "decision": "approved", "reviewer_id": "u" })).await);
    check(
        "prepare_publish_request",
        &api.ok(
            "prepare_publish_request",
            &ctx,
            json!({ "draft_id": id, "zernio_profile_id": "profile_1", "channels": ["linkedin"], "action": "schedule", "scheduled_at": future() }),
        )
        .await,
    );
    let rp = api.ok("repurpose_content", &ctx, json!({ "report_id": rep["report_id"], "targets": [{ "channel": "x", "format": "thread" }] })).await;
    check("repurpose_content", &rp);
}

#[tokio::test]
async fn errors_always_use_the_envelope_and_openapi_is_served() {
    let h = harness(HarnessOptions::default());
    let api = Api::new(&h);
    let ctx = full_ctx("t1", "b1");
    let doc = openapi::spec();
    let env = jsonschema::validator_for(&json!({ "components": doc["components"], "allOf": [{ "$ref": "#/components/schemas/ErrorEnvelope" }] })).unwrap();
    for (tool, input) in [
        ("get_job", json!({ "job_id": "nope" })),
        ("ingest_url", json!({ "urls": [] })),
        ("ingest_url", json!({})),
        ("find_images", json!({ "draft_id": "x", "count": 9 })),
    ] {
        let (s, v) = api.call(tool, &ctx, input).await;
        assert!(s >= 400, "{tool}");
        assert!(env.is_valid(&v), "{tool}: {v}");
    }
    assert!(env.is_valid(&api.call("nope", &ctx, json!({})).await.1));
}

/// The committed docs/openapi.json must equal what the code generates.
#[test]
fn committed_openapi_document_is_current() {
    let committed = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/openapi.json"))
        .expect("docs/openapi.json exists; regenerate with `cargo run --bin content-agent-api -- --print-openapi > docs/openapi.json`");
    let committed: Value = serde_json::from_str(&committed).unwrap();
    assert_eq!(committed, openapi::spec(), "docs/openapi.json is stale; regenerate it");
}

/// Every Reddit route's success and error bodies validate against the published OpenAPI response schemas.
#[tokio::test]
async fn reddit_responses_match_the_openapi_contract() {
    let arctic = MockServer::start().await;
    let reddit = MockServer::start().await;
    let ok = |d: Value| ResponseTemplate::new(200).set_body_json(json!({ "data": d }));
    let post = json!({ "id": "p1", "title": "t", "author": "a", "subreddit": "rust", "score": 3, "created_utc": 100, "num_comments": 1 });
    Mock::given(method("GET")).and(path("/api/posts/search")).respond_with(ok(json!([post.clone()]))).mount(&arctic).await;
    Mock::given(method("GET")).and(path("/api/posts/ids")).respond_with(ok(json!([post]))).mount(&arctic).await;
    Mock::given(method("GET"))
        .and(path("/api/comments/ids"))
        .respond_with(ok(json!([{ "id": "c2", "body": "x", "score": 1, "created_utc": 1, "link_id": "t3_p1" }])))
        .mount(&arctic)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/comments/tree"))
        .respond_with(ok(json!([
            { "kind": "t1", "data": { "id": "c1", "body": "b", "author": "a", "score": 1, "created_utc": 2, "parent_id": "t3_p1", "permalink": "/r/rust/comments/p1/x/c1/", "replies": null } },
            { "kind": "more", "data": { "id": "c9", "parent_id": "t3_p1", "count": 1, "children": ["c9"] } }
        ])))
        .mount(&arctic)
        .await;
    let thing = ResponseTemplate::new(200).set_body_json(
        json!({ "json": { "errors": [], "data": { "things": [ { "kind": "t1", "data": { "name": "t1_n1", "permalink": "/r/t/comments/p1/x/n1/" } } ] } } }),
    );
    Mock::given(method("POST")).and(path("/api/comment")).respond_with(thing.clone()).mount(&reddit).await;
    Mock::given(method("POST")).and(path("/api/editusertext")).respond_with(thing).mount(&reddit).await;
    Mock::given(method("POST"))
        .and(path("/api/submit"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "json": { "errors": [], "data": { "name": "t3_n2", "url": "https://www.reddit.com/r/t/comments/n2/x/" } } })),
        )
        .mount(&reddit)
        .await;
    Mock::given(method("POST")).and(path("/api/del")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&reddit).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "name": "u1", "id": "x" })))
        .mount(&reddit)
        .await;

    let h = harness(HarnessOptions { arctic_url: Some(arctic.uri()), reddit_url: Some(reddit.uri()), ..Default::default() });
    let api = Api::new(&h);
    let doc = openapi::spec();
    let tok = Some(TOKEN);
    // (method, documented path, uri, x-allowed-actions, token, body)
    type Call<'a> = (&'a str, &'a str, &'a str, &'a str, Option<&'a str>, Option<Value>);
    let calls: Vec<Call> = vec![
        ("get", "/internal/v1/reddit/posts", "/internal/v1/reddit/posts?subreddit=rust", "read", None, None),
        ("get", "/internal/v1/reddit/posts", "/internal/v1/reddit/posts?subreddit=rust&sort=hot", "read", None, None),
        ("get", "/internal/v1/reddit/posts", "/internal/v1/reddit/posts?subreddit=rust&sort=top&t=all", "read", None, None),
        ("get", "/internal/v1/reddit/search", "/internal/v1/reddit/search?q=x&subreddit=rust", "read", None, None),
        ("get", "/internal/v1/reddit/posts/{id}", "/internal/v1/reddit/posts/p1", "read", None, None),
        ("get", "/internal/v1/reddit/comments/{post_id}", "/internal/v1/reddit/comments/p1?sort=top", "read", None, None),
        ("get", "/internal/v1/reddit/comments/{post_id}/more", "/internal/v1/reddit/comments/p1/more?parent_id=t1_c1", "read", None, None),
        ("get", "/internal/v1/reddit/comments/{post_id}/more", "/internal/v1/reddit/comments/p1/more?children=c2", "read", None, None),
        ("get", "/internal/v1/reddit/best", "/internal/v1/reddit/best", "read", None, None),
        (
            "post",
            "/internal/v1/reddit/posts",
            "/internal/v1/reddit/posts",
            "publish",
            tok,
            Some(json!({ "subreddit": "test", "title": "x", "kind": "self", "text": "y" })),
        ),
        ("post", "/internal/v1/reddit/comments", "/internal/v1/reddit/comments", "publish", tok, Some(json!({ "thing_id": "t3_p1", "text": "y" }))),
        ("patch", "/internal/v1/reddit/content/{fullname}", "/internal/v1/reddit/content/t1_n1", "publish", tok, Some(json!({ "text": "z" }))),
        ("delete", "/internal/v1/reddit/content/{fullname}", "/internal/v1/reddit/content/t1_n1", "publish", tok, None),
        ("get", "/internal/v1/reddit/me", "/internal/v1/reddit/me", "read", tok, None),
    ];
    let env = jsonschema::validator_for(&json!({ "components": doc["components"], "allOf": [{ "$ref": "#/components/schemas/ErrorEnvelope" }] })).unwrap();
    for (m, tpl, uri, actions, token, body) in calls {
        let r = rest(&api, &m.to_ascii_uppercase(), uri, actions, token, body).await;
        let op = &doc["paths"][tpl][m];
        assert!(op.is_object(), "{m} {tpl} is not documented");
        let resp = if op["responses"][r.status.to_string()].is_object() { &op["responses"][r.status.to_string()] } else { &op["responses"]["default"] };
        assert!(r.status < 400 || r.status == 501, "{m} {uri} unexpectedly failed: {}", r.body);
        let declared = resp["content"]["application/json"]["schema"].clone();
        assert!(declared.is_object(), "{m} {uri}: status {} not declared: {}", r.status, r.body);
        let v = jsonschema::validator_for(&json!({ "components": doc["components"], "allOf": [declared] })).expect("schema compiles");
        let errs: Vec<String> = v.iter_errors(&r.body).map(|e| format!("{e} at {}", e.instance_path)).collect();
        assert!(errs.is_empty(), "{m} {uri} violates its contract: {errs:?}\n{}", r.body);
        // Error bodies (and the documented 501) always use the shared envelope.
        if r.status >= 400 {
            assert!(env.is_valid(&r.body), "{uri}: {}", r.body);
        }
    }
    // A validation failure on a Reddit route also uses the envelope.
    let r = rest(&api, "GET", "/internal/v1/reddit/posts", "read", None, None).await;
    assert_eq!(r.status, 400);
    assert!(env.is_valid(&r.body));
}
