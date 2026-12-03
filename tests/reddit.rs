//! Reddit module integration tests (PLAN.md §10). Arctic Shift and Reddit are replaced by wiremock servers;
//! nothing here talks to the real services.
mod common;
use axum::{body::Body, http::Request};
use common::{rest, rest_as, Api, TOKEN};
use content_agent::testing::{harness, signed_headers, Harness, HarnessOptions};
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;
use wiremock::{
    matchers::{body_string_contains, header, method, path, query_param},
    Mock, MockServer, ResponseTemplate,
};

struct Env {
    api: Api,
    h: Harness,
    arctic: MockServer,
    reddit: MockServer,
}

async fn env() -> Env {
    env_with(|_| {}).await
}

async fn env_with(f: impl FnOnce(&mut HarnessOptions)) -> Env {
    let arctic = MockServer::start().await;
    let reddit = MockServer::start().await;
    let mut o = HarnessOptions { arctic_url: Some(arctic.uri()), reddit_url: Some(reddit.uri()), ..Default::default() };
    f(&mut o);
    let h = harness(o);
    Env { api: Api::new(&h), h, arctic, reddit }
}

fn post(id: &str, score: i64, created: i64) -> Value {
    json!({ "id": id, "title": format!("post {id}"), "author": "someone", "subreddit": "rust", "score": score, "created_utc": created, "num_comments": 0 })
}

fn ok(data: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect()
}

// ------------------------------------------------------------------------------------------------------------
// Reads
// ------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn new_posts_page_exactly_across_same_second_boundaries() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .and(query_param("subreddit", "rust"))
        .and(query_param("sort", "desc"))
        .and(query_param("limit", "3"))
        .respond_with(ok(json!([post("a", 1, 300), post("b", 1, 200), post("c", 1, 200)])))
        .expect(1)
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=r/rust&sort=new&limit=3", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["a", "b", "c"]);
    assert_eq!(r.body["source"], "arctic_shift");
    assert_eq!(r.body["approximate"], false);
    assert_eq!(r.body["data_may_lag"], true);
    assert_eq!(r.body["paging"]["after"], "200~b.c");
    assert_eq!(r.headers["x-request-id"], "req_test_1");
    assert!(r.headers.contains_key("x-trace-id"));

    // Page 2 re-includes second 200 (before is exclusive upstream) and drops b, c.
    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .and(query_param("before", "201"))
        .and(query_param("limit", "5"))
        .respond_with(ok(json!([post("b", 1, 200), post("c", 1, 200), post("d", 1, 200), post("e", 1, 100), post("f", 1, 90)])))
        .expect(1)
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust&limit=3&after=200~b.c", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["d", "e", "f"]);
    assert_eq!(r.body["paging"]["after"], "90~f");

    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust&after=not-a-cursor", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (400, Some("VALIDATION_ERROR")));
}

#[tokio::test]
async fn hot_is_ranked_by_us_and_flagged_approximate() {
    let e = env().await;
    let t = now();
    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .and(query_param("limit", "100"))
        .respond_with(ok(json!([post("fresh", 20, t - 60), post("old_big", 500, t - 40 * 3600), post("mid", 15, t - 3600), post("neg", -3, t - 10)])))
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust&sort=hot&limit=2", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["fresh", "mid"]);
    assert_eq!(r.body["approximate"], true);
    assert_eq!(r.body["sample_size"], 4);
    assert!(r.body["notes"][0].as_str().unwrap().contains("hot is approximated"));
    assert_eq!(r.body["paging"]["after"], "2");
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust&sort=hot&limit=2&after=2", "read", None, None).await;
    assert_eq!(ids(&r.body["data"]), ["neg", "old_big"]);
    assert!(r.body["paging"]["after"].is_null());
}

#[tokio::test]
async fn top_uses_a_time_window_and_sorts_by_score() {
    let e = env().await;
    let t = now();
    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .respond_with(ok(json!([post("a", 5, t - 10), post("b", 50, t - 20), post("c", 7, t - 30)])))
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust&sort=top&t=week", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["b", "c", "a"]);
    assert_eq!(r.body["approximate"], true);
    let req = &e.arctic.received_requests().await.unwrap()[0];
    let after: i64 = req.url.query_pairs().find(|(k, _)| k == "after").unwrap().1.parse().unwrap();
    assert!((after - (t - 7 * 86_400)).abs() < 5, "week window start");

    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust&sort=top&t=decade", "read", None, None).await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn search_maps_params_and_requires_a_scope() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .and(query_param("query", "async runtime"))
        .and(query_param("subreddit", "rust"))
        .and(query_param("after", "7d"))
        .and(query_param("over_18", "false"))
        .and(query_param("sort", "desc"))
        .respond_with(ok(json!([post("s1", 3, 50)])))
        .expect(1)
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/search?q=async%20runtime&subreddit=rust&since=7d&over_18=false", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["s1"]);
    assert!(r.body["paging"]["after"].is_null());

    let r = rest(&e.api, "GET", "/internal/v1/reddit/search?q=x", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (400, Some("VALIDATION_ERROR")));
    let r = rest(&e.api, "GET", "/internal/v1/reddit/search?subreddit=rust", "read", None, None).await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn post_by_id_and_not_found() {
    let e = env().await;
    Mock::given(method("GET")).and(path("/api/posts/ids")).and(query_param("ids", "abc1")).respond_with(ok(json!([post("abc1", 9, 1)]))).mount(&e.arctic).await;
    Mock::given(method("GET")).and(path("/api/posts/ids")).and(query_param("ids", "zzz")).respond_with(ok(json!([]))).mount(&e.arctic).await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts/t3_abc1", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["data"]["id"], "abc1");
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts/zzz", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (404, Some("NOT_FOUND")));
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts/t1_abc", "read", None, None).await;
    assert_eq!(r.status, 400);
}

fn tree() -> Value {
    json!([
        { "kind": "t1", "data": { "id": "c1", "name": "t1_c1", "body": "first", "score": 2, "created_utc": 100, "parent_id": "t3_p1", "link_id": "t3_p1",
          "permalink": "/r/rust/comments/p1/x/c1/",
          "replies": { "kind": "Listing", "data": { "children": [
            { "kind": "t1", "data": { "id": "c3", "body": "reply old", "score": 1, "created_utc": 110, "parent_id": "t1_c1", "replies": null } },
            { "kind": "t1", "data": { "id": "c4", "body": "reply new", "score": 9, "created_utc": 120, "parent_id": "t1_c1", "replies": "" } },
            { "kind": "more", "data": { "id": "c9", "name": "t1_c9", "parent_id": "t1_c1", "depth": 1, "count": 3, "children": ["c9", "c8", "c7"] } }
          ] } } } },
        { "kind": "t1", "data": { "id": "c2", "body": "second", "score": 40, "created_utc": 90, "parent_id": "t3_p1", "link_id": "t3_p1", "replies": null } }
    ])
}

#[tokio::test]
async fn comment_tree_with_sorts() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/comments/tree"))
        .and(query_param("link_id", "t3_p1"))
        .and(query_param("limit", "500"))
        .respond_with(ok(tree()))
        .expect(1) // three requests below; two are served from the 60 s cache
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/p1", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let d = &r.body["data"];
    assert_eq!(ids(d), ["c1", "c2"], "archive order kept by default");
    assert_eq!(d[0]["kind"], "comment");
    assert_eq!(d[0]["permalink"], "https://www.reddit.com/r/rust/comments/p1/x/c1/");
    assert_eq!(d[0]["replies"][2]["kind"], "more");
    assert_eq!(d[0]["replies"][2]["children"], json!(["c9", "c8", "c7"]));
    assert_eq!(d[0]["replies"][0]["depth"], 1);
    assert_eq!(r.body["sample_size"], 4);
    assert_eq!(r.body["approximate"], false);

    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/t3_p1?sort=top", "read", None, None).await;
    assert_eq!(ids(&r.body["data"]), ["c2", "c1"]);
    assert_eq!(r.body["data"][1]["replies"][0]["id"], "c4");
    assert_eq!(r.body["data"][1]["replies"][2]["kind"], "more", "more stays last");
    assert_eq!(r.body["approximate"], true);

    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/p1?sort=new", "read", None, None).await;
    assert_eq!(ids(&r.body["data"]), ["c1", "c2"]);
    assert_eq!(r.body["data"][0]["replies"][0]["id"], "c4");
    assert_eq!(r.body["approximate"], false);

    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/p1?sort=controversial", "read", None, None).await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn more_comments_by_parent_and_by_children() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/comments/tree"))
        .and(query_param("link_id", "t3_p1"))
        .and(query_param("parent_id", "t1_c1"))
        .respond_with(ok(json!([tree()[0].clone()])))
        .expect(1)
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/p1/more?parent_id=t1_c1", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["c1"]);

    Mock::given(method("GET"))
        .and(path("/api/comments/ids"))
        .and(query_param("ids", "c9,c8"))
        .respond_with(ok(json!([
            { "id": "c9", "body": "x", "score": 1, "created_utc": 5, "link_id": "t3_p1", "parent_id": "t1_c1" },
            { "id": "c8", "body": "other post", "score": 1, "created_utc": 6, "link_id": "t3_other", "parent_id": "t1_zz" }
        ])))
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/p1/more?children=t1_c9,c8", "read", None, None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(ids(&r.body["data"]), ["c9"], "comments from other posts are dropped");
    assert_eq!(r.body["data"][0]["parent_id"], "t1_c1");

    for bad in ["", "?parent_id=t1_a&children=b", "?children=", "?parent_id=t3_x"] {
        let r = rest(&e.api, "GET", &format!("/internal/v1/reddit/comments/p1/more{bad}"), "read", None, None).await;
        assert_eq!(r.status, 400, "{bad}");
    }
}

#[tokio::test]
async fn best_is_not_supported() {
    let e = env().await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/best", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (501, Some("NOT_SUPPORTED")));
}

#[tokio::test]
async fn arctic_5xx_is_retried_then_reported_unavailable() {
    let e = env().await;
    Mock::given(method("GET")).and(path("/api/posts/search")).respond_with(ResponseTemplate::new(503)).expect(3).mount(&e.arctic).await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (502, Some("REDDIT_READ_UNAVAILABLE")));
    assert_eq!(r.body["error"]["retryable"], true);
}

#[tokio::test]
async fn arctic_timeout_is_reported_unavailable() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/comments/tree"))
        .respond_with(ok(json!([])).set_delay(Duration::from_millis(1500)))
        .expect(3)
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/comments/p1", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (502, Some("REDDIT_READ_UNAVAILABLE")));
    assert!(r.body["error"]["details"]["reason"].as_str().unwrap().starts_with("timeout"));
}

#[tokio::test]
async fn arctic_rejection_and_overload_and_recovery_after_transient_failure() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .and(query_param("subreddit", "busy"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "data": null, "error": "Timeout. Maybe slow down a bit" })))
        .expect(1) // overload: not retried
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/search?q=x&subreddit=busy", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (502, Some("REDDIT_READ_UNAVAILABLE")), "live Arctic sends this on busy subreddits");
    assert_eq!(r.body["error"]["retryable"], true);

    Mock::given(method("GET"))
        .and(path("/api/posts/search"))
        .and(query_param("subreddit", "picky"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "data": null, "error": "'limit' must be between 1 and 100" })))
        .mount(&e.arctic)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/search?q=x&subreddit=picky", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (400, Some("VALIDATION_ERROR")));
    assert_eq!(r.body["error"]["details"]["upstream_message"], "'limit' must be between 1 and 100");

    Mock::given(method("GET")).and(path("/api/posts/ids")).respond_with(ResponseTemplate::new(500)).up_to_n_times(1).mount(&e.arctic).await;
    Mock::given(method("GET")).and(path("/api/posts/ids")).respond_with(ok(json!([post("ok1", 1, 1)]))).mount(&e.arctic).await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts/ok1", "read", None, None).await;
    assert_eq!(r.status, 200, "one 500 then success: {}", r.body);
}

// ------------------------------------------------------------------------------------------------------------
// Writes
// ------------------------------------------------------------------------------------------------------------

fn things(kind: &str, name: &str, permalink: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(
        json!({ "json": { "errors": [], "data": { "things": [ { "kind": kind, "data": { "name": name, "id": &name[3..], "permalink": permalink } } ] } } }),
    )
}

#[tokio::test]
async fn submit_text_and_link_posts() {
    let e = env().await;
    Mock::given(method("POST"))
        .and(path("/api/submit"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .and(header("user-agent", "letwemarket-social-agent/test"))
        .and(body_string_contains("api_type=json"))
        .and(body_string_contains("sr=test"))
        .and(body_string_contains("kind=self"))
        .and(body_string_contains("title=Hello+world"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "json": { "errors": [], "data": {
            "url": "https://www.reddit.com/r/test/comments/1abc/hello_world/", "id": "1abc", "name": "t3_1abc", "drafts_count": 0 } } })))
        .expect(1)
        .mount(&e.reddit)
        .await;
    let r = rest(
        &e.api,
        "POST",
        "/internal/v1/reddit/posts",
        "publish",
        Some(TOKEN),
        Some(json!({ "subreddit": "r/test", "title": "Hello world", "kind": "self", "text": "body" })),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["id"], "t3_1abc");
    assert_eq!(r.body["kind"], "post");
    assert_eq!(r.body["permalink"], "https://www.reddit.com/r/test/comments/1abc/hello_world/");
    assert!(r.body["notes"][0].as_str().unwrap().contains("spam-filter"));

    Mock::given(method("POST"))
        .and(path("/api/submit"))
        .and(body_string_contains("kind=link"))
        .and(body_string_contains("url=https%3A%2F%2Fexample.com%2Fa"))
        .and(body_string_contains("flair_id=abc-123"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "json": { "errors": [], "data": { "url": "https://www.reddit.com/r/test/comments/2l/x/", "name": "t3_2l" } } })),
        )
        .expect(1)
        .mount(&e.reddit)
        .await;
    let r = rest(
        &e.api,
        "POST",
        "/internal/v1/reddit/posts",
        "publish",
        Some(TOKEN),
        Some(json!({ "subreddit": "test", "title": "Link", "kind": "link", "url": "https://example.com/a", "flair_id": "abc-123" })),
    )
    .await;
    assert_eq!((r.status, r.body["id"].as_str()), (201, Some("t3_2l")));
}

#[tokio::test]
async fn comment_reply_edit_delete_and_me() {
    let e = env().await;
    Mock::given(method("POST"))
        .and(path("/api/comment"))
        .and(body_string_contains("thing_id=t3_p1"))
        .and(body_string_contains("text=Nice+post"))
        .respond_with(things("t1", "t1_new1", "/r/test/comments/p1/x/new1/"))
        .expect(1)
        .mount(&e.reddit)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/comment"))
        .and(body_string_contains("thing_id=t1_c1"))
        .respond_with(things("t1", "t1_new2", "/r/test/comments/p1/x/new2/"))
        .expect(1)
        .mount(&e.reddit)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/editusertext"))
        .and(body_string_contains("thing_id=t1_new1"))
        .and(body_string_contains("text=edited"))
        .respond_with(things("t1", "t1_new1", "/r/test/comments/p1/x/new1/"))
        .expect(1)
        .mount(&e.reddit)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/del"))
        .and(body_string_contains("id=t1_new1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&e.reddit)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "name": "throwaway_1", "id": "abc", "total_karma": 1, "pref_secret_setting": true, "features": {} })),
        )
        .expect(1)
        .mount(&e.reddit)
        .await;

    let r = rest(&e.api, "POST", "/internal/v1/reddit/comments", "publish", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "Nice post" }))).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!((r.body["id"].as_str(), r.body["kind"].as_str()), (Some("t1_new1"), Some("comment")));
    assert_eq!(r.body["permalink"], "https://www.reddit.com/r/test/comments/p1/x/new1/");

    let r = rest(&e.api, "POST", "/internal/v1/reddit/comments", "publish", Some(TOKEN), Some(json!({ "parent_id": "t1_c1", "text": "a reply" }))).await;
    assert_eq!((r.status, r.body["id"].as_str()), (201, Some("t1_new2")));

    let r = rest(&e.api, "PATCH", "/internal/v1/reddit/content/t1_new1", "publish", Some(TOKEN), Some(json!({ "text": "edited" }))).await;
    assert_eq!((r.status, r.body["id"].as_str()), (200, Some("t1_new1")), "{}", r.body);

    let r = rest(&e.api, "DELETE", "/internal/v1/reddit/content/t1_new1", "publish", Some(TOKEN), None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!((r.body["deleted"].as_bool(), r.body["kind"].as_str()), (Some(true), Some("comment")));

    let r = rest(&e.api, "GET", "/internal/v1/reddit/me", "read", Some(TOKEN), None).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["data"]["name"], "throwaway_1");
    assert!(r.body["data"].get("pref_secret_setting").is_none(), "only identity fields are returned");
}

#[tokio::test]
async fn reddit_ratelimit_error_maps_to_429_with_retry_after() {
    let e = env().await;
    Mock::given(method("POST"))
        .and(path("/api/comment"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "json": { "errors": [
            ["RATELIMIT", "Looks like you've been doing that a lot. Take a break for 5 minutes before trying again.", "ratelimit"] ] } })))
        .expect(1) // no automatic retry (D4)
        .mount(&e.reddit)
        .await;
    let r = rest(&e.api, "POST", "/internal/v1/reddit/comments", "publish", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "hi" }))).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (429, Some("REDDIT_RATE_LIMITED")));
    assert_eq!(r.body["error"]["details"]["retry_after_seconds"], 300);
    assert_eq!(r.headers["retry-after"], "300");
}

#[tokio::test]
async fn expired_token_maps_to_reddit_token_expired() {
    let e = env().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({ "message": "Unauthorized", "error": 401 })))
        .mount(&e.reddit)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/submit"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "json": { "errors": [["USER_REQUIRED", "Please log in to do that.", null]] } })))
        .mount(&e.reddit)
        .await;
    let r = rest(&e.api, "GET", "/internal/v1/reddit/me", "read", Some(TOKEN), None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (401, Some("REDDIT_TOKEN_EXPIRED")));
    let r = rest(&e.api, "POST", "/internal/v1/reddit/posts", "publish", Some(TOKEN), Some(json!({ "subreddit": "test", "title": "t", "kind": "self" }))).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (401, Some("REDDIT_TOKEN_EXPIRED")));
}

#[tokio::test]
async fn http_200_with_errors_is_reported_as_write_failed() {
    let e = env().await;
    Mock::given(method("POST"))
        .and(path("/api/submit"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "json": { "errors": [["SUBREDDIT_NOTALLOWED", "you aren't allowed to post there.", "sr"]] } })),
        )
        .mount(&e.reddit)
        .await;
    let r =
        rest(&e.api, "POST", "/internal/v1/reddit/posts", "publish", Some(TOKEN), Some(json!({ "subreddit": "private_sub", "title": "t", "kind": "self" })))
            .await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (502, Some("REDDIT_WRITE_FAILED")));
    assert_eq!(r.body["error"]["details"]["reddit_code"], "SUBREDDIT_NOTALLOWED");
    assert_eq!(r.body["error"]["details"]["reddit_message"], "you aren't allowed to post there.");
    assert_eq!(r.body["error"]["retryable"], false);
}

#[tokio::test]
async fn writes_validate_before_calling_reddit() {
    let e = env().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&e.reddit).await;
    let cases = [
        ("POST", "/internal/v1/reddit/comments", None, Some(json!({ "thing_id": "t3_p1", "text": "hi" })), "missing token"),
        ("POST", "/internal/v1/reddit/comments", Some(TOKEN), Some(json!({ "thing_id": "t5_x", "text": "hi" })), "bad fullname"),
        ("POST", "/internal/v1/reddit/comments", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "   " })), "empty text"),
        ("POST", "/internal/v1/reddit/comments", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "x".repeat(10_001) })), "too long"),
        ("POST", "/internal/v1/reddit/posts", Some(TOKEN), Some(json!({ "subreddit": "test", "title": "t", "kind": "link", "url": "ftp://x" })), "bad url"),
        ("POST", "/internal/v1/reddit/posts", Some(TOKEN), Some(json!({ "subreddit": "test", "title": "t", "kind": "image" })), "media posts are out of scope"),
        ("PATCH", "/internal/v1/reddit/content/t2_abc", Some(TOKEN), Some(json!({ "text": "x" })), "bad edit target"),
        ("DELETE", "/internal/v1/reddit/content/abc", Some(TOKEN), None, "bad delete target"),
    ];
    for (m, p, tok, body, why) in cases {
        let r = rest(&e.api, m, p, "publish", tok, body).await;
        assert_eq!((r.status, r.body["error"]["code"].as_str()), (400, Some("VALIDATION_ERROR")), "{why}: {}", r.body);
    }
}

// ------------------------------------------------------------------------------------------------------------
// Permissions, audit, token hygiene
// ------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn permissions_quota_and_kill_switch() {
    let e = env_with(|o| {
        o.cfg.disabled_tools.insert("reddit.delete_content".into());
    })
    .await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&e.reddit).await;
    Mock::given(method("GET")).respond_with(ok(json!([]))).mount(&e.arctic).await;

    let r = rest(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust", "publish", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (403, Some("FORBIDDEN")), "reads need `read`");
    let r = rest(&e.api, "POST", "/internal/v1/reddit/comments", "read", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "hi" }))).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (403, Some("FORBIDDEN")), "writes need `publish`");
    let r = rest(&e.api, "DELETE", "/internal/v1/reddit/content/t1_abc", "publish", Some(TOKEN), None).await;
    assert_eq!(r.status, 403, "DISABLED_TOOLS kill switch");
    let r = rest_as(&e.api, "GET", "/internal/v1/reddit/posts?subreddit=rust", "", "read", None, None).await;
    assert_eq!((r.status, r.body["error"]["code"].as_str()), (404, Some("TENANT_NOT_FOUND")));

    let uri = "/internal/v1/reddit/posts?subreddit=rust";
    let mut req = Request::builder().method("GET").uri(uri);
    for (k, v) in signed_headers("GET", uri, b"") {
        req = req.header(k, v);
    }
    let req = req.header("x-tenant-id", "t1").header("x-brand-id", "b1").header("x-allowed-actions", "read").header("x-quota-remaining", "0");
    let resp = e.api.router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), 402);

    let r = rest(&e.api, "GET", uri, "read", None, None).await;
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn writes_are_audited_without_token_or_text() {
    let e = env().await;
    Mock::given(method("POST")).and(path("/api/comment")).respond_with(things("t1", "t1_aud", "/r/t/comments/p/x/aud/")).mount(&e.reddit).await;
    let secret_text = "a private reply that must not be stored";
    let r = rest(&e.api, "POST", "/internal/v1/reddit/comments", "publish", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": secret_text }))).await;
    assert_eq!(r.status, 201);
    let inv = e.h.store.invocations();
    let rec = inv.iter().find(|i| i.tool_name == "reddit.create_comment").expect("audit record");
    assert_eq!((rec.tenant_id.as_str(), rec.brand_id.as_str(), rec.status.as_str()), ("t1", "b1", "success"));
    assert_eq!(rec.request_id, "req_test_1");
    let dump = format!("{inv:?}");
    assert!(!dump.contains(TOKEN) && !dump.contains("TOPSECRET") && !dump.contains("private reply"));
}

#[tokio::test]
async fn reddit_routes_require_hmac() {
    let e = env().await;
    let resp = e
        .api
        .router
        .clone()
        .oneshot(Request::get("/internal/v1/reddit/posts?subreddit=rust").header("x-tenant-id", "t1").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
}
