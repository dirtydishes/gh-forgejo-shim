//! T3 Code's issue view, as it reads an issue on a Forgejo host: the detail, older comments, the
//! rest of a long label, assignee or closing pull request list, and a link's title. T3 Code
//! decodes each answer strictly and fails the whole view on any error, so every document must
//! validate and every field it reads must hold Forgejo's value.
use axum::{
    Json, Router, extract::Request, http::StatusCode, response::IntoResponse, routing::get,
};
use fga_core::{forgejo::Forgejo, ids::node_id};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const DOCUMENTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/clients/t3code-0.1.13-documents"
);

fn document(name: &str) -> String {
    std::fs::read_to_string(format!("{DOCUMENTS}/{name}.graphql")).expect(name)
}

fn user(id: i64, login: &str) -> Value {
    json!({"id":id,"login":login,"full_name":"","avatar_url":format!("https://forge.test/avatars/{login}")})
}

const CREATED: &str = "2026-11-01T00:00:00Z";

fn issue(number: i32, title: &str, state: &str, author: &str) -> Value {
    json!({"id":100 + number,"number":number,"title":title,"body":"It crashes on start.","state":state,
        "html_url":format!("https://forge.test/o/r/issues/{number}"),"user":user(1, author),
        "created_at":CREATED,"updated_at":"2026-11-03T00:00:00Z",
        "closed_at":(state == "closed").then_some("2026-11-03T00:00:00Z"),
        "labels":[{"id":3,"name":"bug","color":"d73a4a","description":""}],
        "assignees":[user(2, "helper")],"pin_order":0})
}

fn pull(number: i32) -> Value {
    let repo = json!({"id":1,"name":"r","full_name":"o/r","owner":user(9, "o")});
    json!({"number":number,"title":"fix: start cleanly","body":"closes #7","state":"open","merged":false,
        "draft":true,"html_url":format!("https://forge.test/o/r/pulls/{number}"),
        "created_at":CREATED,"updated_at":CREATED,
        "head":{"label":"fix","ref":"fix","sha":"abc","repo":repo},
        "base":{"label":"main","ref":"main","sha":"def","repo":repo},
        "user":user(2, "helper"),"merged_at":null,"labels":[]})
}

/// One timeline event of `kind` by `helper`, with `extra` fields.
fn event(id: i64, kind: &str, extra: Value) -> Value {
    let mut event = json!({"id":id,"type":kind,"created_at":format!("2026-11-02T00:00:{id:02}Z"),
        "user":user(2, "helper"),"ref_action":"none","body":"","removed_assignee":false});
    event
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    event
}

fn reference(id: i64, kind: &str, action: &str, number: i32, pull: bool) -> Value {
    event(
        id,
        kind,
        json!({"ref_action":action,"ref_issue":{"number":number,"state":"open",
            "pull_request":if pull { json!({"merged":false}) } else { Value::Null },
            "repository":{"name":"r","owner":"o"}}}),
    )
}

/// A fake Forgejo where the viewer wrote issue 7, which `helper` labelled, assigned, renamed,
/// referenced from PR 9 and issue 8, closed and reopened. Requests to routes it lacks are kept in
/// `missed`.
fn forge(missed: Arc<Mutex<Vec<String>>>) -> Router {
    let timeline = json!([
        event(
            1,
            "label",
            json!({"body":"1","label":{"id":3,"name":"bug","color":"d73a4a"}})
        ),
        event(
            2,
            "label",
            json!({"label":{"id":4,"name":"wontfix","color":"ffffff"}})
        ),
        event(3, "assignees", json!({"assignee":user(2, "helper")})),
        event(
            4,
            "assignees",
            json!({"assignee":user(5, "gone"),"removed_assignee":true})
        ),
        event(
            5,
            "change_title",
            json!({"old_title":"Crash","new_title":"Crash on start"})
        ),
        reference(6, "pull_ref", "closes", 9, true),
        reference(7, "issue_ref", "none", 8, false),
        // Kinds T3 Code doesn't ask for.
        event(8, "comment", json!({"body":"Same here"})),
        event(9, "commit_ref", json!({"ref_commit_sha":"abc"})),
        event(10, "close", json!({})),
        event(11, "reopen", json!({})),
        // An event Forgejo failed to convert.
        Value::Null,
    ]);
    Router::new()
        .route("/api/v1/user", get(|| async { Json(user(1, "viewer")) }))
        .route(
            "/api/v1/repos/o/r",
            get(|| async {
                Json(json!({"id":1,"name":"r","full_name":"o/r","owner":user(9, "o"),"private":false,
                    "html_url":"https://forge.test/o/r","default_branch":"main","fork":false,
                    "archived":false,"permissions":{"admin":false,"push":false,"pull":true}}))
            }),
        )
        .route(
            "/api/v1/repos/o/r/issues/7",
            get(|| async { Json(issue(7, "Crash on start", "open", "viewer")) }),
        )
        .route(
            "/api/v1/repos/o/r/issues/8",
            get(|| async { Json(issue(8, "Crash on resume", "open", "helper")) }),
        )
        .route(
            "/api/v1/repos/o/r/issues/7/comments",
            get(|| async {
                Json(json!([
                    {"id":70,"user":user(2, "helper"),"body":"Same here","created_at":"2026-11-02T00:00:08Z",
                        "html_url":"https://forge.test/o/r/issues/7#issuecomment-70"},
                    {"id":71,"user":user(1, "viewer"),"body":"Fixed by #9","created_at":"2026-11-02T00:00:12Z",
                        "html_url":"https://forge.test/o/r/issues/7#issuecomment-71"},
                ]))
            }),
        )
        .route(
            "/api/v1/repos/o/r/issues/7/reactions",
            get(|| async {
                Json(json!([
                    {"user":user(2, "helper"),"content":"+1","created_at":CREATED},
                    {"user":user(1, "viewer"),"content":"+1","created_at":CREATED},
                    {"user":user(2, "helper"),"content":"heart","created_at":CREATED},
                    // A reaction the forge's admin allowed that GitHub has no content for.
                    {"user":user(2, "helper"),"content":"tada","created_at":CREATED},
                ]))
            }),
        )
        .route(
            "/api/v1/repos/o/r/issues/comments/70/reactions",
            get(|| async {
                Json(json!([{"user":user(1, "viewer"),"content":"eyes","created_at":CREATED}]))
            }),
        )
        // Forgejo answers `null` for no reactions.
        .route(
            "/api/v1/repos/o/r/issues/comments/71/reactions",
            get(|| async { Json(Value::Null) }),
        )
        .route(
            "/api/v1/repos/o/r/issues/7/timeline",
            get(move || async move { Json(timeline) }),
        )
        .route("/api/v1/repos/o/r/pulls/9", get(|| async { Json(pull(9)) }))
        .fallback(move |request: Request| {
            let missed = missed.clone();
            async move {
                missed.lock().unwrap().push(request.uri().to_string());
                (StatusCode::NOT_FOUND, Json(json!({"message":"not found"}))).into_response()
            }
        })
}

async fn read(name: &str, variables: Value) -> Value {
    let missed = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = forge(missed.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let session = Forgejo::new(base.parse().unwrap())
        .unwrap()
        .authenticate("token disposable")
        .await
        .unwrap();
    let response = fga_core::graphql::schema()
        .execute(
            async_graphql::Request::new(document(name))
                .variables(async_graphql::Variables::from_json(variables))
                .data(session),
        )
        .await;
    server.abort();
    assert!(
        response.errors.is_empty(),
        "{name}: {:?}; missed {:?}",
        response.errors,
        missed.lock().unwrap()
    );
    serde_json::to_value(response.data).unwrap()
}

fn issue_seven(extra: Value) -> Value {
    let mut variables = json!({"owner":"o","name":"r","number":7});
    variables
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    variables
}

/// GitHub's eight groups, in its order, with the logins that reacted.
fn groups(reacted: &[(&str, &[&str])], viewer: &str) -> Value {
    let contents = [
        ("THUMBS_UP", "+1"),
        ("THUMBS_DOWN", "-1"),
        ("LAUGH", "laugh"),
        ("HOORAY", "hooray"),
        ("CONFUSED", "confused"),
        ("HEART", "heart"),
        ("ROCKET", "rocket"),
        ("EYES", "eyes"),
    ];
    Value::Array(
        contents
            .iter()
            .map(|(content, forgejo)| {
                let logins: &[&str] = reacted
                    .iter()
                    .find(|(c, _)| c == forgejo)
                    .map_or(&[], |(_, logins)| logins);
                json!({"content":content,"viewerHasReacted":logins.contains(&viewer),
                    "reactors":{"totalCount":logins.len(),"nodes":logins.iter()
                        .map(|login| json!({"__typename":"User","login":login})).collect::<Vec<_>>()}})
            })
            .collect(),
    )
}

#[tokio::test]
async fn the_issue_view_reads_the_issue_its_comments_and_history() {
    let data = read("query-IssueDetail", issue_seven(json!({}))).await;
    assert_eq!(data["viewer"]["login"], "viewer");
    let repository = &data["repository"];
    assert_eq!(repository["viewerPermission"], "READ");
    let issue = &repository["issue"];
    assert_eq!(issue["title"], "Crash on start");
    assert_eq!(issue["body"], "It crashes on start.");
    assert_eq!(issue["state"], "OPEN");
    assert_eq!(issue["url"], "https://forge.test/o/r/issues/7");
    assert_eq!(issue["author"]["login"], "viewer");
    assert_eq!(
        issue["labels"]["nodes"],
        json!([{"name":"bug","color":"d73a4a"}])
    );
    assert_eq!(issue["assignees"]["nodes"][0]["login"], "helper");
    // The viewer reads the repository but wrote the issue, which Forgejo lets them edit and close.
    assert_eq!(issue["viewerCanUpdate"], true);
    assert_eq!(issue["viewerCanClose"], true);
    assert_eq!(issue["viewerCanReopen"], true);
    assert_eq!(
        issue["reactionGroups"],
        groups(
            &[("+1", &["helper", "viewer"]), ("heart", &["helper"])],
            "viewer"
        )
    );

    let comments = &issue["comments"];
    assert_eq!(comments["totalCount"], 2);
    assert_eq!(comments["pageInfo"]["hasPreviousPage"], false);
    let comment = &comments["nodes"][0];
    assert_eq!(comment["id"], node_id("IssueComment", "", 70));
    assert_eq!(comment["author"]["login"], "helper");
    assert_eq!(comment["body"], "Same here");
    assert_eq!(
        comment["url"],
        "https://forge.test/o/r/issues/7#issuecomment-70"
    );
    assert_eq!(
        comment["reactionGroups"],
        groups(&[("eyes", &["viewer"])], "viewer")
    );
    assert_eq!(
        comments["nodes"][1]["reactionGroups"],
        groups(&[], "viewer")
    );

    let closing = &issue["closedByPullRequestsReferences"];
    assert_eq!(
        closing["nodes"],
        json!([{"number":9,"title":"fix: start cleanly","url":"https://forge.test/o/r/pull/9",
            "state":"OPEN","isDraft":true,"repository":{"nameWithOwner":"o/r"}}])
    );

    let actor = json!({"__typename":"User","login":"helper","avatarUrl":"https://forge.test/avatars/helper"});
    let at = |second: i64| format!("2026-11-02T00:00:{second:02}Z");
    let nodes = issue["timelineItems"]["nodes"].as_array().unwrap();
    let kinds: Vec<&str> = nodes
        .iter()
        .map(|node| node["__typename"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "LabeledEvent",
            "UnlabeledEvent",
            "AssignedEvent",
            "UnassignedEvent",
            "RenamedTitleEvent",
            "CrossReferencedEvent",
            "CrossReferencedEvent",
            "ClosedEvent",
            "ReopenedEvent",
        ]
    );
    assert_eq!(
        nodes[0],
        json!({"__typename":"LabeledEvent","id":node_id("LabeledEvent", "o/r", 1),
            "createdAt":at(1),"actor":actor,"label":{"name":"bug"}})
    );
    assert_eq!(nodes[1]["label"]["name"], "wontfix");
    assert_eq!(
        nodes[2]["assignee"],
        json!({"__typename":"User","login":"helper","name":null})
    );
    assert_eq!(nodes[3]["assignee"]["login"], "gone");
    assert_eq!(nodes[4]["currentTitle"], "Crash on start");
    assert_eq!(
        nodes[5]["source"],
        json!({"__typename":"PullRequest","number":9,"title":"fix: start cleanly",
            "url":"https://forge.test/o/r/pull/9","state":"OPEN","isDraft":true,
            "repository":{"nameWithOwner":"o/r"}})
    );
    assert_eq!(
        nodes[6]["source"],
        json!({"__typename":"Issue","number":8,"url":"https://forge.test/o/r/issues/8",
            "repository":{"nameWithOwner":"o/r"}})
    );
    assert_eq!(nodes[7]["createdAt"], at(10));
    assert_eq!(nodes[8]["actor"], actor);
}

#[tokio::test]
async fn older_comments_read_before_a_cursor() {
    let detail = read("query-IssueDetail", issue_seven(json!({}))).await;
    let second = detail["repository"]["issue"]["comments"]["nodes"][1]["id"].clone();
    assert_eq!(second, node_id("IssueComment", "", 71));
    // T3 Code pages back from the first comment it has; here, from the second.
    let cursor = base64("fga:cursor:1");
    let data = read("query-IssueComments", issue_seven(json!({"cursor":cursor}))).await;
    let comments = &data["repository"]["issue"]["comments"];
    assert_eq!(comments["pageInfo"]["hasPreviousPage"], false);
    let nodes = comments["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["body"], "Same here");
    assert_eq!(
        nodes[0]["reactionGroups"],
        groups(&[("eyes", &["viewer"])], "viewer")
    );
}

#[tokio::test]
async fn the_rest_of_a_list_reads_after_its_cursor() {
    let data = read(
        "query-IssueCollections",
        issue_seven(
            json!({"labelsCursor":null,"assigneesCursor":base64("fga:cursor:0"),
            "closingPullRequestsCursor":null,"withLabels":false,"withAssignees":true,
            "withClosingPullRequests":true}),
        ),
    )
    .await;
    let issue = &data["repository"]["issue"];
    assert!(issue.get("labels").is_none());
    assert_eq!(issue["assignees"]["nodes"], json!([]));
    assert_eq!(
        issue["closedByPullRequestsReferences"]["nodes"][0]["number"],
        9
    );
}

#[tokio::test]
async fn a_link_reads_its_issue_title() {
    let data = read("query-IssueLinkMetadata", issue_seven(json!({}))).await;
    assert_eq!(
        data["repository"]["issue"],
        json!({"number":7,"title":"Crash on start","url":"https://forge.test/o/r/issues/7"})
    );
}

fn base64(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text)
}
