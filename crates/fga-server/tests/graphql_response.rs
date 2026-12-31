//! The GraphQL endpoint writes GitHub's response shape: data as the schema built it, its keys in
//! the document's order, and each error with its `type` at the top and a `path`, without
//! `extensions`. The report's document
//! (an issue body under 1,000 aliases) is refused before anything reaches Forgejo but the viewer.
use axum::{Json, Router, routing::get};
use fga_core::{forgejo::Forgejo, map::WipPrefixes};
use fga_server::{AppState, Host, app};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

async fn gateway() -> SocketAddr {
    let upstream = Router::new()
        .route(
            "/api/v1/user",
            get(|| async {
                Json(json!({"id":1,"login":"e2e","full_name":"","avatar_url":"https://forge.test/a"}))
            }),
        )
        // A repository Forgejo is slow to send: its field finishes after the viewer's, which
        // the session already holds.
        .route(
            "/api/v1/repos/o/r",
            get(|| async {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                let owner = json!({"id":1,"login":"e2e","full_name":"","avatar_url":"https://forge.test/a"});
                Json(json!({"id":1,"name":"r","full_name":"o/r","owner":owner,"private":false,
                    "html_url":"","default_branch":"main","fork":false,"archived":false}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let forgejo = Forgejo::new(upstream_url.parse().unwrap()).unwrap();
    let host = Host::new(
        "https://forge.test".parse().unwrap(),
        forgejo,
        WipPrefixes::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(vec![host], "3.19.0".into()).unwrap();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    addr
}

/// POST `query` to the gateway's GraphQL endpoint, returning the status and the JSON body.
async fn graphql(addr: SocketAddr, query: &str) -> (u16, Value) {
    let (status, body) = graphql_text(addr, query).await;
    (status, serde_json::from_str(&body).unwrap())
}

/// [`graphql`], with the body as the gateway wrote it.
async fn graphql_text(addr: SocketAddr, query: &str) -> (u16, String) {
    graphql_as(addr, "test", query).await
}

/// [`graphql_text`], from the client that names itself `agent`.
async fn graphql_as(addr: SocketAddr, agent: &str, query: &str) -> (u16, String) {
    let body = json!({ "query": query }).to_string();
    let request = format!(
        "POST /api/graphql HTTP/1.1\r\nHost: forge.test\r\nAuthorization: token disposable\r\n\
         User-Agent: {agent}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let response = tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

#[tokio::test]
async fn data_and_errors_keep_githubs_shape() {
    let addr = gateway().await;

    let (status, body) = graphql(addr, "{viewer{login}}").await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"data": {"viewer": {"login": "e2e"}}}));

    let (status, body) = graphql(addr, "{viewer{unsupported}}").await;
    assert_eq!(status, 200);
    let error = &body["errors"][0];
    assert_eq!(error["type"], "GRAPHQL_VALIDATION_FAILED");
    assert_eq!(error["path"], json!([]));
    assert!(error.get("extensions").is_none(), "{error}");
}

/// Every object's keys come in the order the document selects them, as GitHub writes them and
/// the GraphQL specification asks. gh's `--paginate` depends on it: it takes its next cursor from
/// the first `pageInfo` in the body, so a document that selects a connection's `pageInfo` ahead
/// of its `nodes` must get it back ahead of any `pageInfo` inside them.
#[tokio::test]
async fn object_keys_keep_the_document_s_order() {
    let addr = gateway().await;

    let (status, body) = graphql_text(addr, "{viewer{name login id} __typename}").await;

    assert_eq!(status, 200);
    let viewer: Value = serde_json::from_str(&body).unwrap();
    let viewer = &viewer["data"]["viewer"];
    assert_eq!(
        body,
        format!(
            r#"{{"data":{{"viewer":{{"name":{},"login":"e2e","id":{}}},"__typename":"Query"}}}}"#,
            viewer["name"], viewer["id"]
        )
    );
    // An alias is the key, and a field a fragment adds takes its place in the selection.
    let (_, body) = graphql_text(
        addr,
        "{viewer{z:login ...More a:login}} fragment More on User{id login}",
    )
    .await;
    assert_eq!(
        body,
        format!(
            r#"{{"data":{{"viewer":{{"z":"e2e","id":{},"login":"e2e","a":"e2e"}}}}}}"#,
            viewer["id"]
        )
    );
    // async-graphql adds sibling fields as they finish: the slow field, selected first, lands
    // last unless the gateway puts it back (sol-r1#1 on #416).
    let (_, body) = graphql_text(
        addr,
        r#"{slow:repository(owner:"o",name:"r"){name} viewer{login}}"#,
    )
    .await;
    assert_eq!(
        body,
        r#"{"data":{"slow":{"name":"r"},"viewer":{"login":"e2e"}}}"#
    );
}

#[tokio::test]
async fn a_document_past_the_field_limit_is_refused() {
    let addr = gateway().await;
    // The report's document, one body under many aliases, at twice the field limit. Under the
    // limit, the output budget stops it (`fga-core/tests/output_budget.rs`).
    let count = 2 * fga_core::graphql::MAX_COMPLEXITY;
    let fields: Vec<String> = (0..count).map(|i| format!("a{i}:body")).collect();
    let query = format!(
        "{{repository(owner:\"o\",name:\"r\"){{issue(number:1){{{}}}}}}}",
        fields.join(" ")
    );

    let (status, body) = graphql(addr, &query).await;

    assert_eq!(status, 200);
    assert_eq!(body["data"], Value::Null);
    assert_eq!(body["errors"][0]["message"], "Query is too complex.");
    assert_eq!(body["errors"][0]["type"], "GRAPHQL_VALIDATION_FAILED");
}

/// Validation errors arise before any field resolves, so the output budget never sees them. A
/// document that defines many variables of an unknown type, within its cost, raises more than one
/// error for each: the response lists 100 and says how many more there were.
#[tokio::test]
async fn validation_errors_are_capped() {
    let addr = gateway().await;
    let variables: Vec<String> = (0..1_500).map(|i| format!("$a{i}: Nope")).collect();
    let query = format!("query ({}) {{ viewer {{ login }} }}", variables.join(", "));
    assert!(query.len() < 512 * 1024);

    let (status, body) = graphql(addr, &query).await;

    assert_eq!(status, 200);
    let errors = body["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 101);
    assert_eq!(errors[100]["type"], "RESOURCE_LIMITS_EXCEEDED");
    assert!(
        errors[100]["message"]
            .as_str()
            .unwrap()
            .ends_with("more errors left out"),
        "{}",
        errors[100]
    );
    assert!(body.to_string().len() < 64 * 1024);
}

/// A document past 512 KiB is refused before it is parsed.
#[tokio::test]
async fn an_oversized_document_is_refused() {
    let addr = gateway().await;
    let body = json!({ "query": format!("{{ viewer {{ login }} }} #{}", "x".repeat(600 * 1024)) })
        .to_string();
    let head = format!(
        "POST /api/graphql HTTP/1.1\r\nHost: forge.test\r\nAuthorization: token disposable\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let status = tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        // The gateway may answer before it has read the whole body; a failed write is fine.
        let mut writer = stream.try_clone().unwrap();
        let sender = std::thread::spawn(move || {
            let _ = writer.write_all(body.as_bytes());
        });
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        let _ = sender.join();
        String::from_utf8_lossy(&response).into_owned()
    })
    .await
    .unwrap();

    assert!(status.starts_with("HTTP/1.1 413"), "{status:.200}");
}

/// T3 Code reads an unserved field GitHub lets be null as null, with a warning. `gh`, and any
/// client that doesn't say it can, hears that the gateway lacks the field.
#[tokio::test]
async fn only_t3_code_reads_an_unserved_field_as_null() {
    let addr = gateway().await;
    let query = "{viewer{login bio}}";
    for agent in ["t3code", "t3code/0.1.19"] {
        let (_, body) = graphql_as(addr, agent, query).await;
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            body,
            json!({"data":{"viewer":{"login":"e2e","bio":null}},"extensions":{"warnings":[
                {"type":"UNSERVED","message":"Unknown field \"bio\" on type \"User\"; it reads as null."}]}}),
            "{agent}"
        );
    }
    for agent in ["GitHub CLI 2.106.1", "t3codex", "curl/8.14.1", ""] {
        let (_, body) = graphql_as(addr, agent, query).await;
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["data"], Value::Null, "{agent}");
        assert_eq!(
            body["errors"][0]["message"], "Unknown field \"bio\" on type \"User\".",
            "{agent}"
        );
    }
}
