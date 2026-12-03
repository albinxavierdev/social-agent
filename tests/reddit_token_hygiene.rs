//! Token hygiene (PLAN.md §8): the token_v2 must never appear in logs, error bodies or audit records.
//! Its own test binary: tracing's callsite cache is process-wide, so log capture needs no parallel tests.
mod common;
use common::{rest, Api, TOKEN};
use content_agent::testing::{harness, HarnessOptions};
use serde_json::json;
use std::sync::{Arc, Mutex};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

fn things(name: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(
        json!({ "json": { "errors": [], "data": { "things": [ { "kind": "t1", "data": { "name": name, "permalink": "/r/t/comments/p/x/ok/" } } ] } } }),
    )
}

/// Collects everything written by the tracing subscriber.
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn token_never_appears_in_logs_errors_or_audit() {
    let sink = Sink::default();
    let w = sink.clone();
    let sub = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_writer(move || w.clone()).with_ansi(false).finish();
    let _guard = tracing::subscriber::set_default(sub);

    let arctic = MockServer::start().await;
    let reddit = MockServer::start().await;
    let h = harness(HarnessOptions { arctic_url: Some(arctic.uri()), reddit_url: Some(reddit.uri()), ..Default::default() });
    let api = Api::new(&h);
    Mock::given(method("POST")).and(path("/api/comment")).respond_with(things("t1_ok")).up_to_n_times(1).mount(&reddit).await;
    Mock::given(method("POST"))
        .and(path("/api/comment"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "json": { "errors": [["THREAD_LOCKED", "that thread is locked", "parent"]] } })))
        .mount(&reddit)
        .await;
    Mock::given(method("GET")).and(path("/api/v1/me")).respond_with(ResponseTemplate::new(401)).mount(&reddit).await;
    Mock::given(method("POST")).and(path("/api/del")).respond_with(ResponseTemplate::new(500)).mount(&reddit).await;

    let mut bodies = vec![];
    bodies.push(rest(&api, "POST", "/internal/v1/reddit/comments", "publish", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "hi" }))).await.body);
    bodies.push(rest(&api, "POST", "/internal/v1/reddit/comments", "publish", Some(TOKEN), Some(json!({ "thing_id": "t3_p1", "text": "hi" }))).await.body);
    bodies.push(rest(&api, "GET", "/internal/v1/reddit/me", "read", Some(TOKEN), None).await.body);
    bodies.push(rest(&api, "DELETE", "/internal/v1/reddit/content/t3_p1", "publish", Some(TOKEN), None).await.body);
    bodies.push(
        rest(
            &api,
            "POST",
            "/internal/v1/reddit/comments",
            "publish",
            Some("bad token with spaces TOPSECRET"),
            Some(json!({ "thing_id": "t3_p1", "text": "x" })),
        )
        .await
        .body,
    );
    assert_eq!(bodies[0]["id"], "t1_ok");
    assert_eq!(bodies[1]["error"]["code"], "REDDIT_WRITE_FAILED");
    assert_eq!(bodies[2]["error"]["code"], "REDDIT_TOKEN_EXPIRED");
    assert_eq!(bodies[3]["error"]["code"], "REDDIT_WRITE_FAILED");
    assert_eq!(bodies[4]["error"]["code"], "VALIDATION_ERROR");

    let logs = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("reddit write"), "audit events were captured");
    for haystack in [logs, format!("{bodies:?}"), format!("{:?}", h.store.invocations())] {
        assert!(!haystack.contains("TOPSECRET"), "token leaked: {haystack}");
    }
}
