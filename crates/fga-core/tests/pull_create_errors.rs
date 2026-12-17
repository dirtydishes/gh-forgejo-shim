//! Forgejo's refusals of a pull request create that GitHub names: an open pull request for the same
//! head and base (Forgejo's 409), a head equal to its base (its 422), and an archived repository
//! (its 423, which would otherwise read as a server fault). GraphQL's `createPullRequest` answers
//! each with GitHub's message, and the gateway's REST create shares the mapping.
use async_graphql::Request;
use axum::{Json, Router, http::StatusCode, routing::get};
use fga_core::{forgejo::Forgejo, graphql, ids::node_id};
use serde_json::{Value, json};

fn user() -> Value {
    json!({"id":1,"login":"dirtydishes","full_name":"dirtydishes","avatar_url":""})
}

fn repo() -> Value {
    json!({"id":1,"name":"r","full_name":"o/r","owner":{"id":1,"login":"o","avatar_url":""},
    "private":false,"html_url":"","default_branch":"main","fork":false,"archived":false})
}

async fn create(status: StatusCode, reply: Value, head: &str) -> async_graphql::Response {
    let app = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route("/api/v1/repos/o/r", get(|| async { Json(repo()) }))
        .route(
            "/api/v1/repos/o/r/pulls",
            axum::routing::post(move || async move { (status, Json(reply)) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let session = Forgejo::new(base)
        .unwrap()
        .authenticate("token disposable")
        .await
        .unwrap();
    let query = format!(
        r#"mutation {{createPullRequest(input:{{repositoryId:"{}", baseRefName:"main", headRefName:"{head}", title:"T"}}){{pullRequest{{number}}}}}}"#,
        node_id("Repository", "o/r", 1)
    );
    let response = graphql::schema()
        .execute(Request::new(query).data(session))
        .await;
    task.abort();
    response
}

fn api_error(message: &str) -> Value {
    json!({"message":message,"url":"https://forge.test/api/swagger"})
}

#[tokio::test]
async fn create_refusals_get_github_s_messages() {
    let cases = [
        (
            StatusCode::CONFLICT,
            api_error(
                "pull request already exists for these targets [id: 3, issue_id: 3, head_repo_id: 1, base_repo_id: 1, head_branch: dup, base_branch: main]",
            ),
            "dup",
            "A pull request already exists for o:dup.",
        ),
        (
            StatusCode::CONFLICT,
            api_error("pull request already exists for these targets"),
            "fork:dup",
            "A pull request already exists for fork:dup.",
        ),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            api_error("Invalid PullRequest: There are no changes between the head and the base"),
            "main",
            "No commits between main and main",
        ),
        (
            StatusCode::LOCKED,
            api_error("repository is archived"),
            "feature",
            "Repository was archived so is read-only.",
        ),
        // Any other refusal of the input keeps the general message.
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            api_error("[Title]: Required"),
            "feature",
            "Validation failed",
        ),
    ];
    let mut failures = Vec::new();
    for (status, reply, head, message) in cases {
        let response = create(status, reply.clone(), head).await;
        let error = response.errors.first();
        let kind = error.and_then(|e| e.extensions.as_ref()?.get("type").cloned());
        if error.map(|e| e.message.as_str()) != Some(message)
            || kind != Some(async_graphql::Value::from("UNPROCESSABLE"))
        {
            failures.push(format!(
                "{status} {reply} for {head}: expected UNPROCESSABLE {message:?}, got {:?}",
                response.errors
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
