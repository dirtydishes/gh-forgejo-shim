//! T3 Code's pull request documents, as it sends them for a Forgejo host, answer with Forgejo's
//! values. T3 Code decodes each answer strictly, so a field it reads that comes back null where
//! it expects a value fails the read as surely as an unknown field.
use axum::{
    Json, Router,
    extract::{RawQuery, Request},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use fga_core::forgejo::Forgejo;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const DOCUMENTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/clients/t3code-0.1.13-documents"
);

fn document(name: &str) -> String {
    std::fs::read_to_string(format!("{DOCUMENTS}/{name}.graphql")).expect(name)
}

fn user(login: &str) -> Value {
    json!({"id":1,"login":login,"full_name":"","avatar_url":format!("https://forge.test/avatars/{login}")})
}

const HEAD: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";
const PARENT: &str = "3333333333333333333333333333333333333333";

/// A fake Forgejo with one open PR, `feat` into `main`, whose head runs one Actions job (run 7,
/// `state`) and carries one plain status, and PR 2, whose base branch is gone. Requests to routes
/// it lacks are kept in `missed`, and so is each commit count, as `counted`.
fn forge(state: &'static str, missed: Arc<Mutex<Vec<String>>>) -> Router {
    let counts = missed.clone();
    let repo = || json!({"name":"oracle","full_name":"e2e/oracle","owner":user("e2e"),"id":1});
    Router::new()
        .route("/api/v1/user", get(|| async { Json(user("e2e")) }))
        .route(
            "/api/v1/repos/e2e/oracle",
            get(|| async {
                Json(json!({"id":1,"name":"oracle","full_name":"e2e/oracle","owner":user("e2e"),
                    "private":false,"html_url":"https://forge.test/e2e/oracle","default_branch":"main",
                    "fork":false,"archived":false,"allow_merge_commits":true,"allow_rebase":true,
                    "allow_squash_merge":false,"permissions":{"admin":false,"push":true,"pull":true}}))
            }),
        )
        .route(
            "/api/v1/repos/e2e/oracle/pulls/1",
            get(move || async move {
                Json(json!({"number":1,"title":"T","body":"","state":"open","merged":false,"draft":false,
                    "html_url":"https://forge.test/e2e/oracle/pulls/1","mergeable":true,
                    "created_at":"2026-11-01T00:00:00Z","updated_at":"2026-11-02T00:00:00Z",
                    "head":{"ref":"feat","label":"feat","sha":HEAD,"repo":repo()},
                    "base":{"ref":"main","label":"main","sha":BASE,"repo":repo()},
                    "user":user("e2e"),"merged_at":null,"labels":[],"requested_reviewers":[],
                    "requested_reviewers_teams":[{"id":4,"name":"core","organization":{"id":2,"name":"e2e-org"}}]}))
            }),
        )
        .route(
            // Forgejo sends no base commit once the base branch is deleted.
            "/api/v1/repos/e2e/oracle/pulls/2",
            get(move || async move {
                Json(json!({"number":2,"title":"T","body":"","state":"closed","merged":true,"draft":false,
                    "html_url":"https://forge.test/e2e/oracle/pulls/2","mergeable":false,
                    "created_at":"2026-11-01T00:00:00Z","updated_at":"2026-11-02T00:00:00Z",
                    "head":{"ref":"feat","label":"feat","sha":HEAD,"repo":repo()},
                    "base":{"ref":"gone","label":"gone","sha":"","repo":repo()},
                    "user":user("e2e"),"merged_at":"2026-11-02T00:00:00Z","labels":[],"requested_reviewers":[]}))
            }),
        )
        .route(
            // Reopened after its branch moved on: Forgejo's `head.sha` is the branch's tip, and
            // the pull request's own ref still points at `HEAD`.
            "/api/v1/repos/e2e/oracle/pulls/3",
            get(move || async move {
                Json(json!({"number":3,"title":"T","body":"","state":"open","merged":false,"draft":false,
                    "html_url":"https://forge.test/e2e/oracle/pulls/3","mergeable":true,
                    "created_at":"2026-11-01T00:00:00Z","updated_at":"2026-11-02T00:00:00Z",
                    "head":{"ref":"feat","label":"feat","sha":PARENT,"repo":repo()},
                    "base":{"ref":"main","label":"main","sha":BASE,"repo":repo()},
                    "user":user("e2e"),"merged_at":null,"labels":[],"requested_reviewers":[]}))
            }),
        )
        .route(
            "/api/v1/repos/e2e/oracle/git/refs/pull/3/head",
            get(|| async { Json(json!([{"ref":"refs/pull/3/head","object":{"sha":HEAD}}])) }),
        )
        .route(
            "/api/v1/repos/e2e/oracle/git/refs/pull/1/head",
            get(|| async { Json(json!([{"ref":"refs/pull/1/head","object":{"sha":HEAD}}])) }),
        )
        .route(
            &format!("/api/v1/repos/e2e/oracle/statuses/{HEAD}"),
            get(move || async move {
                Json(json!([
                    {"id":1,"context":"ci / test (pull_request)","status":state,
                     "description": if state == "pending" { "Running" } else { "Successful in 9s" },
                     "target_url":"/e2e/oracle/actions/runs/7/jobs/0",
                     "created_at":"2026-11-02T00:00:00Z","updated_at":"2026-11-02T00:01:00Z"},
                    {"id":2,"context":"deploy","status":"success","description":"ok","target_url":"",
                     "created_at":"2026-11-02T00:00:00Z","updated_at":"2026-11-02T00:00:00Z"}
                ]))
            }),
        )
        .route(
            // Two base commits the head lacks, counted in `X-Total-Count`; a listing of one.
            "/api/v1/repos/e2e/oracle/commits",
            get(move |RawQuery(query): RawQuery| async move {
                let query = query.unwrap_or_default();
                counts.lock().unwrap().push("counted".into());
                let counted = query.contains(&format!("sha={BASE}"))
                    && query.contains(&format!("not={HEAD}"))
                    && query.contains("limit=1")
                    && query.contains("files=false");
                if !counted {
                    return (StatusCode::NOT_FOUND, Json(json!({"message":query}))).into_response();
                }
                ([("x-total-count", "2")], Json(json!([]))).into_response()
            }),
        )
        .route("/api/v1/repos/e2e/oracle/branch_protections", get(|| async { Json(json!([])) }))
        .route(
            "/api/v1/repos/e2e/oracle/branches/main",
            get(|| async {
                Json(json!({"name":"main","protected":false,"required_approvals":0,
                    "enable_status_check":false,"status_check_contexts":[],"user_can_merge":true}))
            }),
        )
        .route(
            "/api/v1/repos/e2e/oracle/pulls/1/commits",
            get(|| async {
                Json(json!([{"sha":HEAD,"html_url":"","author":user("e2e"),"committer":user("e2e"),
                    "parents":[{"sha":PARENT}],
                    "commit":{"message":"Add a test\n\nBody","author":{"name":"E","email":"e@forge.test","date":"2026-11-02T00:00:00Z"},
                        "committer":{"name":"E","email":"e@forge.test","date":"2026-11-02T00:00:00Z"}}}]))
            }),
        )
        .route(
            "/api/v1/repos/e2e/oracle/issues/1/comments",
            get(|| async {
                Json(json!([
                    {"id":10,"user":user("other"),"body":"first","created_at":"2026-11-01T00:00:00Z",
                     "updated_at":"2026-11-03T00:00:00Z","html_url":"https://forge.test/e2e/oracle/pulls/1#issuecomment-10"},
                    {"id":11,"user":user("e2e"),"body":"second","created_at":"2026-11-02T00:00:00Z",
                     // Edited at 23:30 UTC, in a zone two hours ahead: later as text than the
                     // first comment's edit, and earlier in time.
                     "updated_at":"2026-11-03T01:30:00+02:00","html_url":"https://forge.test/e2e/oracle/pulls/1#issuecomment-11"}
                ]))
            }),
        )
        .route(
            "/api/v1/repos/e2e/oracle/pulls/1/reviews",
            get(|| async {
                Json(json!([{"id":7,"user":user("other"),"body":"ok","state":"APPROVED","commit_id":HEAD,
                    "submitted_at":"2026-11-02T00:00:00Z","updated_at":"2026-11-02T00:00:00Z",
                    "html_url":"https://forge.test/e2e/oracle/pulls/1#issuecomment-70","comments_count":0}]))
            }),
        )
        .route("/api/v1/repos/e2e/oracle/issues/1/timeline", get(|| async { Json(json!([])) }))
        .merge(conversations())
        .fallback(move |request: Request| {
            let missed = missed.clone();
            async move {
                missed.lock().unwrap().push(request.uri().to_string());
                (StatusCode::NOT_FOUND, Json(json!({"message":"not found"}))).into_response()
            }
        })
}

const T1: &str = "2026-11-03T00:00:00Z";
const T2: &str = "2026-11-04T00:00:00Z";

/// PRs 4, 5 and 6 hold the same conversation: a dismissed approval with no body (review 7), a
/// change request (8) whose two code comments share a line, the second edited since, and a comment
/// (9) made on an older commit whose code comment Forgejo has touched since. PR 4's timeline
/// dismisses review 7, then, without a message, a review Forgejo no longer lists; PR 5's needs a
/// scope the token lacks, and PR 6's fails. PR 8's change request holds 12 comments on one line.
fn conversations() -> Router {
    let repo = || json!({"name":"oracle","full_name":"e2e/oracle","owner":user("e2e"),"id":1});
    let review = |id: i64, state: &str, body: &str, commit: &str, count: i64, dismissed: bool| {
        json!({"id":id,"user":user("other"),"body":body,"state":state,"commit_id":commit,
            "submitted_at":"2026-11-02T00:00:00Z","updated_at":T2,"dismissed":dismissed,
            "html_url":format!("https://forge.test/e2e/oracle/pulls/4#issuecomment-{id}0"),
            "pull_request_url":"https://forge.test/e2e/oracle/pulls/4","comments_count":count})
    };
    let reviews = json!([
        review(7, "APPROVED", "", HEAD, 0, true),
        review(8, "REQUEST_CHANGES", "Please fix", HEAD, 2, false),
        review(9, "COMMENT", "", PARENT, 1, false),
    ]);
    let code = |id: i64, review: i64, updated: &str| {
        json!({"id":id,"body":format!("c{id}"),"user":user("other"),"resolver":null,
            "pull_request_review_id":review,"created_at":T1,"updated_at":updated,"path":"src/lib.rs",
            "commit_id":HEAD,"original_commit_id":HEAD,"diff_hunk":"@@ -1,1 +1,1 @@\n+x",
            "position":1,"original_position":0,
            "html_url":format!("https://forge.test/e2e/oracle/pulls/4/files#issuecomment-{id}"),
            "pull_request_url":"https://forge.test/e2e/oracle/pulls/4"})
    };
    let edited = json!([code(80, 8, T1), code(81, 8, T2)]);
    let outdated = json!([code(90, 9, T2)]);
    let event = |id: i64, kind: &str, review: i64, body: &str| json!({"id":id,"type":kind,"user":user("e2e"),"created_at":T2,"body":body,"review_id":review});
    let events = json!([
        event(100, "comment", 0, "hello"),
        event(101, "dismiss_review", 7, "Stale approval"),
        event(102, "close", 0, ""),
        event(103, "dismiss_review", 77, ""),
    ]);
    let mut router = Router::new();
    for number in [4, 5, 6, 8] {
        let path = |rest: &str| format!("/api/v1/repos/e2e/oracle/{rest}");
        let (mut reviews, mut edited, outdated, events) = (
            reviews.clone(),
            edited.clone(),
            outdated.clone(),
            events.clone(),
        );
        if number == 8 {
            edited = (80..92).map(|id| code(id, 8, T1)).collect();
            reviews[1]["comments_count"] = json!(12);
        }
        router = router
            .route(
                &path(&format!("pulls/{number}")),
                get(move || async move {
                    Json(json!({"number":number,"title":"T","body":"","state":"open","merged":false,
                        "draft":false,"html_url":format!("https://forge.test/e2e/oracle/pulls/{number}"),
                        "mergeable":true,"created_at":"2026-11-01T00:00:00Z","updated_at":T2,
                        "head":{"ref":"feat","label":"feat","sha":HEAD,"repo":repo()},
                        "base":{"ref":"main","label":"main","sha":BASE,"repo":repo()},
                        "user":user("e2e"),"merged_at":null,"labels":[],"requested_reviewers":[]}))
                }),
            )
            .route(
                &path(&format!("issues/{number}/comments")),
                get(move || async move {
                    Json(json!([{"id":11,"user":user("other"),"body":"first","created_at":T1,
                        "updated_at":T2,"html_url":format!("https://forge.test/e2e/oracle/pulls/{number}#issuecomment-11")}]))
                }),
            )
            .route(
                &path(&format!("pulls/{number}/reviews")),
                get(move || async move { Json(reviews) }),
            )
            .route(
                &path(&format!("pulls/{number}/reviews/8/comments")),
                get(move || async move { Json(edited) }),
            )
            .route(
                &path(&format!("pulls/{number}/reviews/9/comments")),
                get(move || async move { Json(outdated) }),
            )
            .route(
                &path(&format!("issues/{number}/timeline")),
                get(move || async move {
                    match number {
                        4 | 8 => Json(events).into_response(),
                        5 => (
                            StatusCode::FORBIDDEN,
                            Json(json!({"message":"token does not have at least one of required scope(s): [read:issue]"})),
                        )
                            .into_response(),
                        _ => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message":"boom"})))
                            .into_response(),
                    }
                }),
            );
    }
    router
}

/// Runs `name` with T3 Code's variables for a Forgejo host, as it sends them, against a forge
/// whose job is in `state`.
async fn read(name: &str, state: &'static str, variables: Value) -> Value {
    execute(name, &document(name), state, variables).await
}

/// Runs a document of the test's own against the forge.
async fn run(query: &str) -> Value {
    execute("document", query, "pending", json!({})).await
}

async fn execute(name: &str, query: &str, state: &'static str, variables: Value) -> Value {
    let missed = Arc::new(Mutex::new(Vec::new()));
    let response = respond_with(query, state, variables, missed.clone()).await;
    assert!(
        response.errors.is_empty(),
        "{name}: {:?}; missed {:?}",
        response.errors,
        missed.lock().unwrap()
    );
    serde_json::to_value(response.data).unwrap()
}

/// The response to a document of the test's own, errors and all.
async fn respond(query: &str, missed: Arc<Mutex<Vec<String>>>) -> async_graphql::Response {
    respond_with(query, "pending", json!({}), missed).await
}

async fn respond_with(
    query: &str,
    state: &'static str,
    variables: Value,
    missed: Arc<Mutex<Vec<String>>>,
) -> async_graphql::Response {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = forge(state, missed);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let session = Forgejo::new(base.parse().unwrap())
        .unwrap()
        .authenticate("token disposable")
        .await
        .unwrap();
    let request = async_graphql::Request::new(query)
        .variables(async_graphql::Variables::from_json(variables))
        .data(session)
        .data(fga_core::graphql::NullUnserved)
        .data("https://forge.test".parse::<url::Url>().unwrap());
    let response = fga_core::graphql::schema().execute(request).await;
    server.abort();
    response
}

fn pull() -> Value {
    json!({"owner":"e2e","name":"oracle","number":1})
}

fn with(extra: Value) -> Value {
    let mut variables = pull();
    variables
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    variables
}

/// `getPullRequestDetail`, which `pull_request_read` and each poll of a watch read.
fn core_variables() -> Value {
    with(
        json!({"headRef":"refs/pull/1/head","required":false,"requestedReviewers":100,"mergeQueue":false}),
    )
}

#[tokio::test]
async fn the_detail_read_carries_checks_with_their_runs() {
    let data = read("query-PullRequestCore", "pending", core_variables()).await;
    let repository = &data["repository"];
    assert_eq!(repository["autoMergeAllowed"], true);
    let pr = &repository["pullRequest"];
    assert_eq!(pr["viewerDidAuthor"], true);
    assert_eq!(pr["viewerCanUpdateBranch"], false);
    assert!(pr["headRef"]["id"].is_string(), "{}", pr["headRef"]);
    assert_eq!(pr["baseRef"]["compare"]["behindBy"], 2);
    assert_eq!(
        pr["reviewRequests"]["nodes"][0]["requestedReviewer"],
        json!({"__typename":"Team","slug":"core","combinedSlug":"e2e-org/core","teamName":"core","teamAvatarUrl":null})
    );
    let contexts = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let run = &contexts[0];
    assert_eq!(run["__typename"], "CheckRun");
    assert_eq!(run["name"], "test");
    assert_eq!(run["status"], "IN_PROGRESS");
    let workflow_run = &run["checkSuite"]["workflowRun"];
    assert_eq!(workflow_run["event"], "pull_request");
    assert_eq!(workflow_run["runNumber"], 7);
    assert_eq!(workflow_run["workflow"]["name"], "ci");
    assert!(workflow_run["workflow"]["id"].is_string());
    assert_eq!(contexts[1]["__typename"], "StatusContext");
    assert_eq!(contexts[1]["context"], "deploy");
}

/// T3 Code 0.1.16 asks for the entry even when it skips the queue timeline on Forgejo.
#[tokio::test]
async fn the_detail_read_returns_checks_without_a_merge_queue() {
    let query = include_str!(
        "../../../fixtures/clients/t3code-0.1.16-documents/query-PullRequestCore.graphql"
    );
    let data = execute("PullRequestCore", query, "success", core_variables()).await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["isInMergeQueue"], false);
    assert_eq!(pr.get("mergeQueueEntry"), Some(&Value::Null));
    let run = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0];
    assert_eq!(run["name"], "test");
    assert_eq!(run["conclusion"], "SUCCESS");
}

/// T3 Code 0.1.17 reads a Forgejo pull request with `PullRequestCoreEnterprise`, and adds
/// `rateLimit{cost}` to it as it does to every query. It counts the cost only when it is a
/// whole number of at least 0.
#[tokio::test]
async fn the_detail_read_answers_t3_codes_rate_limit_cost() {
    let query = include_str!(
        "../../../fixtures/clients/t3code-0.1.17-documents/query-PullRequestCoreEnterprise.graphql"
    );
    let data = execute(
        "PullRequestCoreEnterprise",
        query,
        "success",
        core_variables(),
    )
    .await;
    let cost = &data["rateLimit"]["cost"];
    assert!(cost.as_u64().is_some(), "{cost}");
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["number"], 1);
    assert_eq!(pr["baseRef"]["compare"]["behindBy"], 2);
    let run = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0];
    assert_eq!(run["name"], "test");
    assert_eq!(run["conclusion"], "SUCCESS");
}

/// A pull request with more checks than the detail read holds pages them with this document.
#[tokio::test]
async fn the_check_pages_answer_t3_codes_rate_limit_cost() {
    let query = include_str!(
        "../../../fixtures/clients/t3code-0.1.17-documents/query-PullRequestCheckContexts.graphql"
    );
    let variables = with(json!({"required":false,"after":null}));
    let data = execute("PullRequestCheckContexts", query, "pending", variables).await;
    assert!(data["rateLimit"]["cost"].as_u64().is_some(), "{data}");
    let contexts = &data["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
        ["contexts"];
    assert_eq!(contexts["nodes"][0]["name"], "test");
}

/// A watch wakes when a check finishes: the detail read shows the job completed.
#[tokio::test]
async fn a_finished_job_reads_as_completed() {
    let data = read("query-PullRequestCore", "success", core_variables()).await;
    let run = &data["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
        ["contexts"]["nodes"][0];
    assert_eq!(run["status"], "COMPLETED");
    assert_eq!(run["conclusion"], "SUCCESS");
}

#[tokio::test]
async fn the_check_pages_read_the_same_runs() {
    let data = read(
        "query-PullRequestCheckContexts",
        "pending",
        with(json!({"required":false,"after":null})),
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["headRefOid"], HEAD);
    let contexts = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    assert_eq!(
        contexts["nodes"][0]["checkSuite"]["workflowRun"]["runNumber"],
        7
    );
    assert_eq!(contexts["pageInfo"]["hasNextPage"], false);
}

#[tokio::test]
async fn the_watch_fingerprint_counts_checks_and_edits() {
    let data = read(
        "query-PullRequestWatchFingerprint",
        "pending",
        with(json!({"mergeQueue":false})),
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["headRefOid"], HEAD);
    // Newest edit first, by time rather than text.
    assert_eq!(
        pr["comments"],
        json!({"totalCount":2,"nodes":[{"lastEditedAt":"2026-11-03T00:00:00Z"},{"lastEditedAt":"2026-11-03T01:30:00+02:00"}]})
    );
    assert_eq!(
        pr["reviews"],
        json!({"totalCount":1,"nodes":[{"lastEditedAt":null}]})
    );
    assert_eq!(counted(&data, "IN_PROGRESS"), 1);
    assert_eq!(counted(&data, "SUCCESS"), 0);
    let statuses = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["statusContextCountsByState"];
    assert!(
        statuses
            .as_array()
            .unwrap()
            .contains(&json!({"state":"SUCCESS","count":1}))
    );
}

/// The fingerprint's count of check runs in `state`.
fn counted(data: &Value, state: &str) -> i64 {
    data["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
        ["contexts"]["checkRunCountsByState"]
        .as_array()
        .unwrap()
        .iter()
        .find(|count| count["state"] == state)
        .map_or(0, |count| count["count"].as_i64().unwrap())
}

/// The fingerprint changes when the job finishes, which sends the watch to read the detail.
#[tokio::test]
async fn the_fingerprint_changes_when_a_job_finishes() {
    let variables = || with(json!({"mergeQueue":false}));
    let running = read("query-PullRequestWatchFingerprint", "pending", variables()).await;
    let finished = read("query-PullRequestWatchFingerprint", "success", variables()).await;
    assert_ne!(running, finished);
    assert_eq!(counted(&finished, "IN_PROGRESS"), 0);
    assert_eq!(counted(&finished, "SUCCESS"), 1);
}

#[tokio::test]
async fn a_watch_on_github_reads_no_merge_queue_events() {
    let data = read(
        "query-PullRequestWatchFingerprint",
        "pending",
        with(json!({"mergeQueue":true})),
    )
    .await;
    assert_eq!(
        data["repository"]["pullRequest"]["mergeQueueRemovals"],
        json!({"filteredCount":0})
    );
}

#[tokio::test]
async fn the_activity_read_lists_commits_comments_and_reviews() {
    let data = read(
        "query-PullRequestActivity",
        "pending",
        with(json!({"head":true,"withComments":true,"commentsAfter":null,"withReviews":true,"reviewsAfter":null})),
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    let commit = &pr["commits"]["nodes"][0]["commit"];
    assert!(commit["id"].is_string());
    assert_eq!(commit["oid"], HEAD);
    assert_eq!(commit["parents"]["totalCount"], 1);
    assert_eq!(commit["messageHeadline"], "Add a test");
    assert_eq!(
        pr["comments"]["nodes"][0]["lastEditedAt"],
        "2026-11-03T00:00:00Z"
    );
    assert_eq!(
        pr["comments"]["nodes"][1]["lastEditedAt"],
        "2026-11-03T01:30:00+02:00"
    );
    assert_eq!(pr["reviews"]["nodes"][0]["state"], "APPROVED");
}

#[tokio::test]
async fn the_summary_reads_with_stacks_off() {
    let data = read(
        "query-PullRequestSummary",
        "pending",
        with(json!({"stacks":false})),
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["headRefName"], "feat");
    assert_eq!(
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"],
        "PENDING"
    );
}

/// Forgejo has no stacked pull requests or merge queue: asked anyway, both read as none.
#[tokio::test]
async fn stacks_read_as_none() {
    let data = read("query-PullRequestStackMembership", "pending", pull()).await;
    assert_eq!(
        data["repository"]["pullRequest"],
        json!({"stack":null,"stackEntry":null})
    );
}

#[tokio::test]
async fn the_branch_compare_reads_behind_by() {
    let data = read(
        "query-PullRequestActionState",
        "pending",
        with(json!({"headRef":"refs/pull/1/head"})),
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["isMergeQueueEnabled"], false);
    assert_eq!(pr["baseRef"]["compare"]["behindBy"], 2);
}

/// Only a pull request's own ref compares against its base: a ref the client chooses would let
/// one document make Forgejo walk any history, once per alias. The fake forge answers no other
/// count, so a request for one would fail the read.
#[tokio::test]
async fn only_the_pull_requests_own_ref_compares() {
    let document = |head: &str| {
        format!(
            "{{repository(owner:\"e2e\",name:\"oracle\"){{pullRequest(number:1){{baseRef{{compare(headRef:\"{head}\"){{behindBy}}}}}}}}}}"
        )
    };
    for (head, expected) in [
        ("refs/pull/1/head", json!({"behindBy":2})),
        ("refs/pull/2/head", Value::Null),
        ("refs/heads/feat", Value::Null),
        (HEAD, Value::Null),
    ] {
        let data = run(&document(head)).await;
        assert_eq!(
            data["repository"]["pullRequest"]["baseRef"]["compare"], expected,
            "{head}"
        );
    }
}

/// A parent's own parents aren't read: nested `parents` would cost a request per commit of
/// history. The fake forge serves no single commit, so a read would show in `missed`.
#[tokio::test]
async fn a_parents_parents_are_not_read() {
    let query = "{repository(owner:\"e2e\",name:\"oracle\"){pullRequest(number:1){commits(last:1){nodes{commit{parents(first:1){totalCount nodes{oid parents{totalCount}}}}}}}}}";
    let missed = Arc::new(Mutex::new(Vec::new()));
    let response = respond(query, missed.clone()).await;
    let commit = &response.data.clone().into_json().unwrap()["repository"]["pullRequest"]["commits"]
        ["nodes"][0]["commit"];
    assert_eq!(commit["parents"]["totalCount"], 1);
    assert_eq!(commit["parents"]["nodes"][0]["parents"], Value::Null);
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    assert!(
        missed.lock().unwrap().is_empty(),
        "{:?}",
        missed.lock().unwrap()
    );
}

/// Aliases asking the same count share one request.
#[tokio::test]
async fn one_count_serves_every_alias() {
    let compares: Vec<String> = (0..3)
        .map(|i| format!("c{i}:compare(headRef:\"refs/pull/1/head\"){{behindBy}}"))
        .collect();
    let query = format!(
        "{{repository(owner:\"e2e\",name:\"oracle\"){{pullRequest(number:1){{baseRef{{{}}}}}}}}}",
        compares.join(" ")
    );
    let missed = Arc::new(Mutex::new(Vec::new()));
    let response = respond(&query, missed.clone()).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let base = &response.data.clone().into_json().unwrap()["repository"]["pullRequest"]["baseRef"];
    assert_eq!(base["c2"]["behindBy"], 2);
    assert_eq!(*missed.lock().unwrap(), ["counted"]);
}

/// With its base branch gone, a pull request has no base commit to count from: Forgejo would
/// count from the default branch instead, so the comparison is null and nothing is counted.
#[tokio::test]
async fn a_deleted_base_compares_as_null() {
    let query = "{repository(owner:\"e2e\",name:\"oracle\"){pullRequest(number:2){baseRef{compare(headRef:\"refs/pull/2/head\"){behindBy}}}}}";
    let missed = Arc::new(Mutex::new(Vec::new()));
    let response = respond(query, missed.clone()).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.clone().into_json().unwrap()["repository"]["pullRequest"]["baseRef"]["compare"],
        Value::Null
    );
    let asked = missed.lock().unwrap();
    assert!(!asked.iter().any(|path| path == "counted"), "{asked:?}");
}

/// The count reads the pull request's own ref, not its branch, which can move apart from it.
#[tokio::test]
async fn the_count_reads_the_pull_requests_own_ref() {
    let data = run("{repository(owner:\"e2e\",name:\"oracle\"){pullRequest(number:3){baseRef{compare(headRef:\"refs/pull/3/head\"){behindBy}}}}}").await;
    assert_eq!(
        data["repository"]["pullRequest"]["baseRef"]["compare"],
        json!({"behindBy":2})
    );
}

/// Each count makes Forgejo walk history for one number, so a request counts only a few distinct
/// pairs; a repeated pair is free.
#[tokio::test]
async fn a_request_counts_only_a_few_distinct_pairs() {
    let hits = Arc::new(Mutex::new(0));
    let seen = hits.clone();
    let app = Router::new()
        .route("/api/v1/user", get(|| async { Json(user("e2e")) }))
        .route(
            "/api/v1/repos/e2e/oracle/commits",
            get(move || {
                *seen.lock().unwrap() += 1;
                async { ([("x-total-count", "2")], Json(json!([]))).into_response() }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let session = Forgejo::new(base.parse().unwrap())
        .unwrap()
        .authenticate("token disposable")
        .await
        .unwrap();
    let mut counted = Vec::new();
    for head in ["a1", "a2", "a3", "a4", "a5", "a6", "a1"] {
        counted.push(
            session
                .commits_missing_from("e2e", "oracle", BASE, head)
                .await
                .unwrap(),
        );
    }
    server.abort();
    let limit = fga_core::forgejo::MAX_REQUEST_COMMIT_COUNTS;
    assert_eq!(counted.iter().filter(|c| c.is_some()).count(), limit + 1);
    assert_eq!(counted[limit], None);
    assert_eq!(counted[6], Some(2), "a repeated pair reads the memo");
    assert_eq!(*hits.lock().unwrap(), limit);
}

/// A parent serves no statuses: one selection would read them once per distinct parent.
#[tokio::test]
async fn a_parents_statuses_are_not_read() {
    let query = "{repository(owner:\"e2e\",name:\"oracle\"){pullRequest(number:1){commits(last:1){nodes{commit{parents(first:5){nodes{oid statusCheckRollup{state}}}}}}}}}";
    let missed = Arc::new(Mutex::new(Vec::new()));
    let response = respond(query, missed.clone()).await;
    let parent = &response.data.clone().into_json().unwrap()["repository"]["pullRequest"]["commits"]
        ["nodes"][0]["commit"]["parents"]["nodes"][0];
    assert_eq!(parent["oid"], PARENT);
    assert_eq!(parent["statusCheckRollup"], Value::Null);
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    assert!(
        missed.lock().unwrap().is_empty(),
        "{:?}",
        missed.lock().unwrap()
    );
}

const T3_0_1_17: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/clients/t3code-0.1.17-documents"
);

fn t3_0_1_17(name: &str) -> String {
    std::fs::read_to_string(format!("{T3_0_1_17}/{name}.graphql")).expect(name)
}

/// The first page of every section, as `pull_request_read` asks for it before anything else.
fn conversation_variables(number: i32) -> Value {
    json!({"owner":"e2e","name":"oracle","number":number,
        "withComments":true,"commentsAfter":null,"withReviews":true,"reviewsAfter":null,
        "withThreads":true,"threadsAfter":null,"withDismissals":true,"dismissalsAfter":null})
}

/// T3 Code 0.1.17's `pull_request_read` reads the conversation first, and fails the whole read
/// when the document doesn't validate.
#[tokio::test]
async fn the_conversation_read_answers_every_section() {
    let query = t3_0_1_17("query-PullRequestConversation");
    let data = execute(
        "PullRequestConversation",
        &query,
        "success",
        conversation_variables(4),
    )
    .await;
    assert!(data["rateLimit"]["cost"].as_u64().is_some(), "{data}");
    let pr = &data["repository"]["pullRequest"];
    let comment = &pr["comments"]["nodes"][0];
    assert_eq!(comment["lastEditedAt"], T2);
    assert_eq!(comment["isMinimized"], false);

    let reviews = pr["reviews"]["nodes"].as_array().unwrap();
    let dismissed = &reviews[0];
    assert_eq!(dismissed["state"], "DISMISSED");
    assert_eq!(dismissed["body"], "");
    // T3 Code shows a review only with a submission time.
    assert_eq!(dismissed["submittedAt"], "2026-11-02T00:00:00Z");

    // The dismissal names the review by the ID `reviews` gives it, which T3 Code matches to show
    // the dismissal message in place of the empty body.
    let dismissals = &pr["reviewDismissals"];
    assert_eq!(dismissals["pageInfo"]["hasNextPage"], false);
    assert_eq!(
        dismissals["nodes"],
        json!([
            {"__typename":"ReviewDismissedEvent","dismissalMessage":"Stale approval","review":{"id":dismissed["id"]}},
            {"__typename":"ReviewDismissedEvent","dismissalMessage":null,"review":null},
        ])
    );

    let threads = pr["reviewThreads"]["nodes"].as_array().unwrap();
    assert_eq!(threads.len(), 2, "{threads:?}");
    let current = &threads[0]["comments"];
    assert_eq!(current["totalCount"], 2);
    let edits: Vec<&Value> = current["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["lastEditedAt"])
        .collect();
    // Forgejo moves a code comment's time when a push marks its line changed, and its API can't
    // tell that from an edit, even with the head back on the review's commit: never an edit time.
    assert_eq!(edits, [&Value::Null, &Value::Null]);
    assert_eq!(current["nodes"][1]["isMinimized"], false);
    assert_eq!(threads[1]["isOutdated"], true);
    assert_eq!(
        threads[1]["comments"]["nodes"][0]["lastEditedAt"],
        Value::Null
    );
}

/// T3 Code reads the rest of a thread past its first 10 comments by the thread's ID. Its pull
/// request watch drops every remark, a separate comment too, when that page fails or the comments
/// don't add up to the thread's count.
#[tokio::test]
async fn a_long_review_thread_is_read_to_its_end() {
    let document = |name: &str| {
        let dir = "/../../fixtures/clients/t3code-0.1.19-documents/query-";
        let path = format!("{}{dir}{name}.graphql", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).expect("fixture")
    };
    let conversation = document("PullRequestConversation");
    let data = execute("first", &conversation, "success", conversation_variables(8)).await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["comments"]["nodes"][0]["body"], "first");
    let thread = &pr["reviewThreads"]["nodes"][0];
    let bodies = |comments: &Value| -> Vec<String> {
        let nodes = comments["nodes"].as_array().unwrap();
        let body = |c: &Value| c["body"].as_str().unwrap().to_owned();
        nodes.iter().map(body).collect()
    };
    let mut read = bodies(&thread["comments"]);
    assert_eq!(read.len(), 10);
    assert_eq!(thread["comments"]["totalCount"], 12);
    assert_eq!(thread["comments"]["pageInfo"]["hasNextPage"], true);

    let rest = document("ConversationThreadComments");
    let variables = |number: i32, thread: &Value, after: &Value| json!({"owner":"e2e","name":"oracle","number":number,"threadId":thread,"after":after});
    let after = &thread["comments"]["pageInfo"]["endCursor"];
    let data = execute("rest", &rest, "success", variables(8, &thread["id"], after)).await;
    let node = &data["node"];
    assert_eq!(node["__typename"], "PullRequestReviewThread");
    // T3 Code refuses a thread whose pull request isn't the one it asked about.
    assert!(node["pullRequest"]["id"].is_string());
    assert_eq!(
        node["pullRequest"]["id"],
        data["repository"]["pullRequest"]["id"]
    );
    assert_eq!(node["comments"]["pageInfo"]["hasNextPage"], false);
    read.extend(bodies(&node["comments"]));
    let every: Vec<String> = (80..92).map(|id| format!("c{id}")).collect();
    assert_eq!(read, every);

    // A thread the pull request doesn't have, or no longer has, reads as null.
    for id in ["8/81", "4/90000", "404/80"] {
        let id = json!(fga_core::ids::node_id(
            "PullRequestReviewThread",
            "e2e/oracle",
            id
        ));
        let data = execute("none", &rest, "success", variables(8, &id, &Value::Null)).await;
        assert_eq!(data["node"], Value::Null);
    }
}

/// Without `withDismissals`, the conversation reads no timeline.
#[tokio::test]
async fn the_conversation_read_skips_dismissals_when_asked() {
    let query = t3_0_1_17("query-PullRequestConversation");
    let mut variables = conversation_variables(6);
    variables["withDismissals"] = json!(false);
    let data = execute("PullRequestConversation", &query, "success", variables).await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr.get("reviewDismissals"), None);
    assert_eq!(pr["reviews"]["nodes"][0]["state"], "DISMISSED");
}

/// T3 Code pages dismissals by `endCursor`; the standalone read is its older activity view's.
#[tokio::test]
async fn dismissals_page_by_cursor() {
    let page = |after: Value| async move {
        let query = "query($after:String){repository(owner:\"e2e\",name:\"oracle\"){pullRequest(number:4){timelineItems(itemTypes:[REVIEW_DISMISSED_EVENT],first:1,after:$after){totalCount filteredCount pageCount pageInfo{hasNextPage endCursor}nodes{...on ReviewDismissedEvent{id createdAt actor{login}dismissalMessage}}}}}}";
        execute("page", query, "success", json!({"after":after})).await["repository"]["pullRequest"]
            ["timelineItems"]
            .clone()
    };
    let first = page(Value::Null).await;
    assert_eq!(first["totalCount"], 2);
    assert_eq!(first["pageInfo"]["hasNextPage"], true);
    assert_eq!(first["nodes"][0]["dismissalMessage"], "Stale approval");
    assert_eq!(first["nodes"][0]["actor"]["login"], "e2e");
    assert_eq!(first["nodes"][0]["createdAt"], T2);
    assert_eq!(first["filteredCount"], 2);
    assert_eq!(first["pageCount"], 1);
    let second = page(first["pageInfo"]["endCursor"].clone()).await;
    assert_eq!(second["pageInfo"]["hasNextPage"], false);
    // GitHub counts what lies past the cursor, before `first` slices it.
    assert_eq!(second["totalCount"], 2);
    assert_eq!(second["filteredCount"], 1);
    assert_eq!(second["pageCount"], 1);
    assert_eq!(second["nodes"][0]["dismissalMessage"], Value::Null);
    assert_ne!(second["nodes"][0]["id"], first["nodes"][0]["id"]);

    let data = execute(
        "ReviewDismissals",
        &t3_0_1_17("query-ReviewDismissals"),
        "success",
        json!({"owner":"e2e","name":"oracle","number":4,"after":null}),
    )
    .await;
    let nodes = &data["repository"]["pullRequest"]["timelineItems"]["nodes"];
    assert_eq!(nodes.as_array().unwrap().len(), 2);
}

/// Forgejo serves the timeline under `read:issue`. Without it the pull request still reads, with
/// no dismissals, as its conversation comments read as none.
#[tokio::test]
async fn dismissals_read_as_none_without_the_issue_scope() {
    let query = t3_0_1_17("query-PullRequestConversation");
    let data = execute(
        "PullRequestConversation",
        &query,
        "success",
        conversation_variables(5),
    )
    .await;
    let dismissals = &data["repository"]["pullRequest"]["reviewDismissals"];
    assert_eq!(dismissals["nodes"], json!([]));
    assert_eq!(dismissals["pageInfo"]["hasNextPage"], false);
}

/// A timeline Forgejo fails to send is an error, never an empty list of dismissals.
#[tokio::test]
async fn a_failed_timeline_read_fails_the_dismissals() {
    let missed = Arc::new(Mutex::new(Vec::new()));
    let response = respond_with(
        &t3_0_1_17("query-PullRequestConversation"),
        "success",
        conversation_variables(6),
        missed,
    )
    .await;
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let path = serde_json::to_value(&response.errors[0].path).unwrap();
    assert_eq!(
        path.as_array().unwrap().last(),
        Some(&json!("reviewDismissals"))
    );
}

/// Dismissals follow GitHub's page size rule, and refuse what they can't apply.
#[tokio::test]
async fn dismissals_refuse_a_page_they_cant_serve() {
    for (arguments, message) in [
        ("", "You must provide a `first` or `last` value"),
        ("first:101", "exceeds the limit of 100 records"),
        ("first:1,skip:1", "no `since` or `skip`"),
        (
            "first:1,since:\"2026-11-01T00:00:00Z\"",
            "no `since` or `skip`",
        ),
    ] {
        let query = format!(
            "{{repository(owner:\"e2e\",name:\"oracle\"){{pullRequest(number:4){{timelineItems(itemTypes:[REVIEW_DISMISSED_EVENT]{}{arguments}){{totalCount}}}}}}}}",
            if arguments.is_empty() { "" } else { "," }
        );
        let response = respond(&query, Arc::new(Mutex::new(Vec::new()))).await;
        assert_eq!(
            response.errors.len(),
            1,
            "{arguments}: {:?}",
            response.errors
        );
        assert!(
            response.errors[0].message.contains(message),
            "{arguments}: {}",
            response.errors[0].message
        );
    }
}

fn t3_0_1_19(name: &str) -> String {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/clients/t3code-0.1.19-documents"
    );
    std::fs::read_to_string(format!("{dir}/{name}.graphql")).expect(name)
}

/// T3 Code 0.1.19's detail read asks each check for a deployment review, which the gateway
/// doesn't serve. GitHub lets it be null, so the rest of the pull request still comes back.
#[tokio::test]
async fn the_detail_read_answers_an_unserved_field_with_null() {
    let mut variables = core_variables();
    variables["detailedChecks"] = json!(true);
    variables["required"] = json!(true);
    let response = respond_with(
        &t3_0_1_19("query-PullRequestCoreEnterprise"),
        "pending",
        variables.clone(),
        Default::default(),
    )
    .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let body = serde_json::to_value(&response).unwrap();
    let pr = &body["data"]["repository"]["pullRequest"];
    assert_eq!(pr["title"], "T");
    let contexts = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let check = contexts
        .as_array()
        .unwrap()
        .iter()
        .find(|context| context["__typename"] == "CheckRun")
        .unwrap();
    assert_eq!(check["pendingDeploymentRequest"], Value::Null);
    assert!(
        check
            .as_object()
            .unwrap()
            .contains_key("pendingDeploymentRequest")
    );
    assert_eq!(check["isRequired"], false);
    assert!(!body.to_string().contains("__unserved_"), "{body}");
    assert_eq!(
        body["extensions"]["warnings"][0],
        json!({"type":"UNSERVED","message":
            "Unknown field \"pendingDeploymentRequest\" on type \"CheckRun\"; it reads as null."})
    );

    // Left out by the client's own `@include`, it stays out.
    variables["required"] = json!(false);
    let data = execute(
        "detail",
        &t3_0_1_19("query-PullRequestCoreEnterprise"),
        "pending",
        variables,
    )
    .await;
    assert!(
        !data.to_string().contains("pendingDeploymentRequest"),
        "{data}"
    );
}

/// The rewrite reaches aliases, fragments and lists, takes out the variables and fragments that
/// only an unserved field used, and never hides a served answer.
#[tokio::test]
async fn unserved_fields_read_as_null_wherever_they_are() {
    let query = r#"query($n:Int! $gone:Int! $yes:Boolean!){
        repository(owner:"e2e" name:"oracle"){
            a:newer(first:$gone){...Gone}
            pullRequest(number:$n){
                number
                ...Row
                ...on NewerType{title}
                newer@include(if:$yes)
                headRepository{b:newer}
                empty:commits(last:1){...on NewerType{x}}
                author{...on User{same:login}...on Bot{same:newer}}
                commits(last:1){nodes{newer{x} commit{oid newer}}}
            }
        }
    }
    fragment Row on PullRequest{title newer@include(if:$yes)}
    fragment Gone on Newer{x(first:$gone)}"#;
    let variables = json!({"n":1,"gone":3,"yes":true});
    let response = respond_with(query, "pending", variables, Default::default()).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let body = serde_json::to_value(&response).unwrap();
    assert_eq!(
        body["data"],
        json!({"repository":{"a":null,"pullRequest":{
            "number":1,"title":"T","newer":null,"headRepository":{"b":null},"empty":{},
            "author":{"same":"e2e"},
            "commits":{"nodes":[{"newer":null,"commit":{"oid":HEAD,"newer":null}}]}}}})
    );
    let warnings = body["extensions"]["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 6, "{warnings:?}");
}

/// T3 Code 0.1.19 marks a row "changes requested" from the opinionated reviews: a reviewer's
/// later comment doesn't take back the change request.
#[tokio::test]
async fn the_list_reads_opinionated_reviews() {
    let data = run(
        r#"{repository(owner:"e2e",name:"oracle"){pullRequest(number:4){
            latestReviews(first:20){nodes{state}}
            latestOpinionatedReviews(first:20){nodes{state isMinimized}}}}}"#,
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["latestReviews"]["nodes"], json!([{"state":"COMMENTED"}]));
    assert_eq!(
        pr["latestOpinionatedReviews"]["nodes"],
        json!([{"state":"CHANGES_REQUESTED","isMinimized":false}])
    );
}

/// The activity read asks for each commit author's avatar, matched to an account or not.
#[tokio::test]
async fn the_activity_read_has_commit_avatars() {
    let data = execute(
        "activity",
        &t3_0_1_19("query-PullRequestActivity"),
        "pending",
        with(json!({"head":true,"withComments":true,"commentsAfter":null,"withReviews":true,"reviewsAfter":null})),
    )
    .await;
    let commit = &data["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"];
    assert_eq!(
        commit["authors"]["nodes"][0]["avatarUrl"],
        "https://forge.test/avatars/e2e"
    );
}

/// `PullRequest.statusCheckRollup` is the head commit's, as `commits(last: 1)` reads it.
#[tokio::test]
async fn the_pull_request_s_rollup_is_its_head_commit_s() {
    let data = run(
        r#"{repository(owner:"e2e",name:"oracle"){pullRequest(number:1){
            statusCheckRollup{id state}
            commits(last:1){nodes{commit{statusCheckRollup{id state}}}}}}}"#,
    )
    .await;
    let pr = &data["repository"]["pullRequest"];
    assert_eq!(pr["statusCheckRollup"]["state"], "PENDING");
    assert_eq!(
        pr["statusCheckRollup"],
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
    );
}
