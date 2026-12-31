use async_graphql::Request;
use axum::{Json, Router, extract::Query, response::IntoResponse, routing::get};
use fga_core::{forgejo::Forgejo, graphql};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

fn user() -> Value {
    json!({"id":1,"login":"viewer","full_name":"Viewer","avatar_url":"https://forge.test/avatar"})
}
fn label() -> Value {
    json!({"id":1,"name":"needs work","description":null,"color":"aa0000"})
}
fn issue(number: i32, title: &str) -> Value {
    json!({"id":number,"number":number,"title":title,"body":"needle in body","state":"closed","html_url":"https://forge.test/o/r/issues/2","user":user(),"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","labels":[label()]})
}
fn pull(number: i32, merged: bool) -> Value {
    json!({"number":number,"title":"needle","state":"closed","merged":merged,"draft":false,"html_url":"https://forge.test/o/r/pulls/2","head":{"label":"viewer:topic","ref":"topic","sha":"abc","repo":{"owner":user()}},"base":{"label":"main","ref":"main","sha":"def","repo":{"owner":user()}},"user":user(),"merged_at":null})
}
async fn session(upstream: Router) -> (fga_core::forgejo::Session, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    (
        Forgejo::new(url)
            .unwrap()
            .authenticate("token disposable")
            .await
            .unwrap(),
        task,
    )
}
#[tokio::test]
async fn applies_search_filters_across_upstream_pages_before_github_pagination() {
    let upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route(
            "/api/v1/repos/o/r/issues",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["type"], "pulls");
                assert_eq!(q["state"], "all");
                assert_eq!(q["created_by"], "viewer");
                assert_eq!(q["assigned_by"], "viewer");
                assert_eq!(q["labels"], "needs work");
                assert_eq!(q["q"], "+\"needle\"");
                assert_eq!(q["sort"], "latest");
                match q["page"].as_str() {
                    "1" => (
                        [("link", "<http://untrusted.invalid/steal>; rel=\"next\"")],
                        Json(json!([issue(4, "does not match title")])),
                    )
                        .into_response(),
                    "2" => Json(json!([issue(2, "needle in title")])).into_response(),
                    _ => panic!("unexpected page"),
                }
            }),
        )
        .route(
            "/api/v1/repos/o/r/pulls",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["poster"], "viewer");
                Json(json!([pull(4, false), pull(2, true)]))
            }),
        );
    let (session, task) = session(upstream).await;
    let query = "repo:o/r type:pr author:@me assignee:@me label:\"needs work\" head:topic base:main ( needle in:title ) sort:created-desc";
    let request = format!(
        "{{ search(type:ISSUE_ADVANCED,query:{},first:1) {{ issueCount nodes {{ ... on PullRequest {{ number }} }} pageInfo {{ hasNextPage }} }} }}",
        serde_json::to_string(query).unwrap()
    );
    let response = graphql::schema()
        .execute(Request::new(request).data(session.clone()))
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({"search":{"issueCount":1,"nodes":[{"number":2}],"pageInfo":{"hasNextPage":false}}})
    );
    let response = graphql::schema()
        .execute(
            Request::new(
                "{search(type:ISSUE,query:\"repo:o/r type:pr unsupported:x\"){issueCount}}",
            )
            .data(session),
        )
        .await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(
        response.errors[0].extensions.as_ref().unwrap().get("type"),
        Some(&async_graphql::Value::from("UNPROCESSABLE"))
    );
    task.abort();
}

#[tokio::test]
async fn search_closed_includes_merged_while_repository_closed_excludes_them() {
    let upstream=Router::new().route("/api/v1/user",get(||async {Json(user())}))
        .route("/api/v1/repos/o/r",get(||async {Json(json!({"id":1,"name":"r","full_name":"o/r","owner":{"id":1,"login":"o","avatar_url":"https://forge.test/avatar"},"private":false,"html_url":"https://forge.test/o/r","default_branch":"main","fork":false,"archived":false}))}))
        .route("/api/v1/repos/o/r/issues",get(||async {Json(json!([issue(4,"needle"),issue(2,"needle")]))}))
        .route("/api/v1/repos/o/r/pulls",get(||async {Json(json!([pull(4,false),pull(2,true)]))}));
    let (session, task) = session(upstream).await;
    let response=graphql::schema().execute(Request::new("{search(type:ISSUE,query:\"repo:o/r type:pr state:closed\"){nodes{...on PullRequest{number}}} repository(owner:\"o\",name:\"r\"){pullRequests(states:[CLOSED],first:10){nodes{number}}}}").data(session)).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({"search":{"nodes":[{"number":4},{"number":2}]},"repository":{"pullRequests":{"nodes":[{"number":4}]}}})
    );
    task.abort();
}

/// `gh pr list --state merged --search "merged:>=2026-11-01"` (#375): Forgejo's pull list has no
/// merge-time filter, so the gateway lists closed PRs and keeps those merged in the range.
#[tokio::test]
async fn search_filters_merged_prs_by_merge_time() {
    let merged_at = |number: i32, at: Option<&str>| {
        let mut pr = pull(number, at.is_some());
        pr["merged_at"] = json!(at);
        pr
    };
    let upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route(
            "/api/v1/repos/o/r/pulls",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["state"], "all");
                Json(json!([
                    merged_at(6, Some("2026-11-20T08:00:00+01:00")),
                    merged_at(5, Some("2026-11-01T00:30:00+01:00")),
                    merged_at(4, None),
                    merged_at(3, Some("2026-11-01T00:00:00Z")),
                    merged_at(2, Some("2026-10-15T12:00:00Z")),
                ]))
            }),
        );
    let (session, task) = session(upstream).await;
    for (query, expected) in [
        (
            "is:pr repo:o/r is:merged merged:>=2026-11-01 sort:created-desc",
            json!([{"number":6},{"number":3}]),
        ),
        (
            "repo:o/r type:pr merged:<2026-11-01",
            json!([{"number":5},{"number":2}]),
        ),
        (
            "repo:o/r type:pr state:closed merged:2026-11-01..2026-11-19",
            json!([{"number":3}]),
        ),
    ] {
        let request = format!(
            "{{ search(type:ISSUE,query:{},first:10) {{ nodes {{ ... on PullRequest {{ number }} }} }} }}",
            serde_json::to_string(query).unwrap()
        );
        let response = graphql::schema()
            .execute(Request::new(request).data(session.clone()))
            .await;
        assert!(response.errors.is_empty(), "{query}: {:?}", response.errors);
        assert_eq!(
            response.data.into_json().unwrap(),
            json!({"search":{"nodes":expected}}),
            "{query}"
        );
    }
    task.abort();
}

/// PR web URLs, and URLs under a PR, take GitHub's `/pull/{n}` layout; other web URLs keep
/// Forgejo's (MAPPING §8).
#[tokio::test]
async fn pull_request_urls_use_githubs_layout() {
    let upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route("/api/v1/repos/o/r", get(|| async { Json(json!({"id":1,"name":"r","full_name":"o/r","owner":{"id":1,"login":"o","avatar_url":"https://forge.test/avatar"},"private":false,"html_url":"https://forge.test/o/r","default_branch":"main","fork":false,"archived":false})) }))
        .route("/api/v1/repos/o/r/pulls/2", get(|| async { Json(pull(2, false)) }))
        .route(
            "/api/v1/repos/o/r/issues/2/comments",
            get(|| async {
                Json(json!([{"id":7,"user":user(),"body":"hi","created_at":"2026-01-01T00:00:00Z",
                    "html_url":"https://forge.test/o/r/pulls/2#issuecomment-7"}]))
            }),
        )
        // Forgejo's issue routes answer for pull requests too, with the PR's URL.
        .route(
            "/api/v1/repos/o/r/issues/2",
            get(|| async {
                let mut pr = issue(2, "needle");
                pr["html_url"] = json!("https://forge.test/o/r/pulls/2");
                Json(pr)
            }),
        )
        .route("/api/v1/repos/o/r/issues/4", get(|| async { Json(issue(4, "plain")) }));
    let (session, task) = session(upstream).await;
    let response = graphql::schema()
        .execute(
            Request::new(
                r#"{repository(owner:"o",name:"r"){url
                    pullRequest(number:2){url comments(first:1){nodes{url}}}
                    asIssue:issue(number:2){url} issue(number:4){url}}}"#,
            )
            .data(session),
        )
        .await;
    task.abort();
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({"repository":{"url":"https://forge.test/o/r",
            "pullRequest":{"url":"https://forge.test/o/r/pull/2",
                "comments":{"nodes":[{"url":"https://forge.test/o/r/pull/2#issuecomment-7"}]}},
            "asIssue":{"url":"https://forge.test/o/r/pull/2"},
            "issue":{"url":"https://forge.test/o/r/issues/2"}}})
    );
}

/// gh's `--json projectCards` selection on `pr list` and `issue list`. Forgejo has no classic
/// projects, so both answer an empty connection, as the built-in path's `[]` did.
#[tokio::test]
async fn project_cards_are_an_empty_connection() {
    let upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route(
            "/api/v1/repos/o/r",
            get(|| async {
                Json(json!({"id":1,"name":"r","full_name":"o/r","private":false,
                    "owner":{"id":1,"login":"o","avatar_url":"https://forge.test/avatar"},
                    "html_url":"https://forge.test/o/r","default_branch":"main","fork":false,
                    "archived":false,"permissions":{"admin":false,"push":false,"pull":true}}))
            }),
        )
        .route(
            "/api/v1/repos/o/r/pulls/2",
            get(|| async { Json(pull(2, false)) }),
        )
        .route(
            "/api/v1/repos/o/r/issues/4",
            get(|| async { Json(issue(4, "plain")) }),
        );
    let (session, task) = session(upstream).await;
    let cards = "projectCards(first:100){nodes{project{name}column{name}},totalCount}";
    let response = graphql::schema()
        .execute(
            Request::new(format!(
                r#"{{repository(owner:"o",name:"r"){{
                    pullRequest(number:2){{{cards}}} issue(number:4){{{cards}}}}}}}"#
            ))
            .data(session),
        )
        .await;
    task.abort();
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let empty = json!({"projectCards":{"nodes":[],"totalCount":0}});
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({"repository":{"pullRequest":empty,"issue":empty}})
    );
}

/// gh pr checkout fetches `refs/heads/{headRefName}` from the head repository, or the PR's own ref
/// `refs/pull/N/head` from the base when there's none. The gateway reports a head repository only
/// while the head branch exists and its tip is the PR's head, so gh never checks out a branch that
/// isn't there, was recreated, or has moved since (a closed PR; a PR reopened through the API). The
/// owner stays as GitHub reports it; an open PR's `isCrossRepository` is true unless the branch is the
/// PR's head, so `gh pr close -d`/`merge -d` never delete a branch that isn't it. gh deletes no remote
/// branch for a closed or merged PR, so one from the same repository is not cross-repository, as on
/// GitHub, and `gh pr list` shows its branch without an owner. `headRefName` is Forgejo's own name, so
/// no made-up name can equal a real branch's, except that a branch named like a ref shows the PR's
/// own ref `refs/pull/N/head`: gh would fetch into a local ref of that name.
#[tokio::test]
async fn a_head_branch_that_is_gone_has_no_head_repository() {
    let repo = |owner: &str| json!({"name":"r","owner":{"id":1,"login":owner,"avatar_url":""}});
    // (label, ref, head repository owner, head SHA, state, merged, the PR ref's SHA if readable)
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        bool,
        Option<&'static str>,
    );
    let cases: [Case; 18] = [
        ("feature", "feature", "o", "aaa", "open", false, Some("aaa")),
        (
            "feature",
            "refs/pull/2/head",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        (
            "",
            "refs/pull/3/head",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        ("feature", "feature", "f", "aaa", "open", false, Some("aaa")),
        (
            "feature",
            "refs/pull/5/head",
            "f",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        (
            "refs/pull/6/head",
            "refs/pull/6/head",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        // Merged with its branch still at the PR's head: the branch can still move before gh
        // fetches it, and the PR's own ref can't, so only the ref is offered.
        (
            "feature",
            "feature",
            "o",
            "aaa",
            "closed",
            true,
            Some("aaa"),
        ),
        // Closed, then the branch recreated at another commit.
        (
            "feature",
            "feature",
            "o",
            "ccc",
            "closed",
            false,
            Some("aaa"),
        ),
        // Reopened through the API after the branch moved: the PR's ref stayed where it was.
        ("feature", "feature", "o", "ccc", "open", false, Some("aaa")),
        (
            "refs/refs/topic",
            "refs/refs/topic",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        // The PR's ref can't be read: unknown counts as moved.
        ("feature", "feature", "o", "aaa", "open", false, None),
        // A real branch named like a ref shows the PR's own ref, so it can't be taken for `topic`,
        // and counts as gone: gh fetches the PR's own ref.
        (
            "refs/topic",
            "refs/topic",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        ("topic", "topic", "o", "aaa", "open", false, Some("aaa")),
        // r5#3: a real branch named like an AGit PR's ref without `refs/`. No name is made up, so
        // it can't be taken for AGit PR 3.
        (
            "pull/3/head",
            "pull/3/head",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        // r5#2: a closed PR from `refs/topic` gets no head repository, as on GitHub once its fork
        // is deleted, and shows its own ref.
        (
            "refs/topic",
            "refs/topic",
            "o",
            "aaa",
            "closed",
            false,
            Some("aaa"),
        ),
        // git completes `heads/topic` to `refs/heads/topic`, so it's named like a ref too, as are
        // `tags/…` and `remotes/…`.
        (
            "heads/topic",
            "heads/topic",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
        (
            "tags/v1",
            "tags/v1",
            "o",
            "aaa",
            "closed",
            false,
            Some("aaa"),
        ),
        (
            "remotes/o/x",
            "remotes/o/x",
            "o",
            "aaa",
            "open",
            false,
            Some("aaa"),
        ),
    ];
    let pulls: Vec<Value> = cases
        .iter()
        .enumerate()
        .map(|(i, (label, reference, owner, sha, state, merged, _))| {
            let mut source = pull(i as i32 + 1, *merged);
            source["state"] = json!(state);
            source["head"] = json!({"label":label,"ref":reference,"sha":sha,"repo":repo(owner)});
            source
        })
        .collect();
    let repository = |owner: &'static str| {
        get(move || async move {
            Json(
                json!({"id":1,"name":"r","full_name":format!("{owner}/r"),"private":false,
                "owner":{"id":1,"login":owner,"avatar_url":"https://forge.test/avatar"},
                "html_url":format!("https://forge.test/{owner}/r"),"default_branch":"main",
                "fork":owner != "o","archived":false,
                "permissions":{"admin":false,"push":true,"pull":true}}),
            )
        })
    };
    let listed = Value::Array(pulls.clone());
    let mut upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route("/api/v1/repos/o/r", repository("o"))
        .route("/api/v1/repos/f/r", repository("f"))
        .route(
            "/api/v1/repos/o/r/pulls",
            get(move || async move { Json(listed) }),
        );
    for (number, (source, case)) in (1..).zip(pulls.into_iter().zip(cases)) {
        upstream = upstream.route(
            &format!("/api/v1/repos/o/r/pulls/{number}"),
            get(move || async move { Json(source) }),
        );
        if let Some(sha) = case.6 {
            let reference = format!("refs/pull/{number}/head");
            upstream = upstream.route(
                &format!("/api/v1/repos/o/r/git/refs/pull/{number}/head"),
                get(move || async move {
                    Json(json!({"ref":reference,"object":{"type":"commit","sha":sha}}))
                }),
            );
        }
    }
    let (session, task) = session(upstream).await;
    let fields = "headRefName isCrossRepository headRepository{name} headRepositoryOwner{login}";
    let query = (1..=cases.len())
        .map(|n| format!("p{n}:pullRequest(number:{n}){{{fields}}}"))
        .chain([
            "agit:pullRequests(headRefName:\"refs/pull/3/head\",first:5){nodes{number}}".into(),
            "pull3:pullRequests(headRefName:\"pull/3/head\",first:5){nodes{number}}".into(),
            "topic:pullRequests(headRefName:\"topic\",first:5){nodes{number}}".into(),
            // gh pr list --head takes the name gh was shown, or Forgejo's own.
            "shown:pullRequests(headRefName:\"refs/pull/12/head\",first:5){nodes{number}}".into(),
            "forgejo:pullRequests(headRefName:\"refs/refs/topic\",first:5){nodes{number}}".into(),
        ])
        .collect::<Vec<_>>()
        .join(" ");
    let response = graphql::schema()
        .execute(
            Request::new(format!(r#"{{repository(owner:"o",name:"r"){{{query}}}}}"#)).data(session),
        )
        .await;
    task.abort();
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let head = |name: &str, cross: bool, repository: Value, owner: &str| {
        json!({"headRefName":name,"isCrossRepository":cross,"headRepository":repository,
            "headRepositoryOwner":{"login":owner}})
    };
    let r = json!({"name":"r"});
    assert_eq!(
        response.data.into_json().unwrap()["repository"],
        json!({
            "p1":head("feature", false, r.clone(), "o"),
            "p2":head("feature", true, Value::Null, "o"),
            // An AGit PR reports Forgejo's own ref name.
            "p3":head("refs/pull/3/head", true, Value::Null, "o"),
            "p4":head("feature", true, r.clone(), "f"),
            "p5":head("feature", true, Value::Null, "f"),
            // A known limit: a gone branch named `refs/…` keeps its name.
            "p6":head("refs/pull/6/head", true, Value::Null, "o"),
            "p7":head("feature", false, Value::Null, "o"),
            "p8":head("feature", false, Value::Null, "o"),
            "p9":head("feature", true, Value::Null, "o"),
            // A branch named like a ref shows the PR's own ref, which no local branch can be.
            "p10":head("refs/pull/10/head", true, Value::Null, "o"),
            "p11":head("feature", true, Value::Null, "o"),
            "p12":head("refs/pull/12/head", true, Value::Null, "o"),
            "p13":head("topic", false, r.clone(), "o"),
            "p14":head("pull/3/head", false, r, "o"),
            "p15":head("refs/pull/15/head", false, Value::Null, "o"),
            "p16":head("refs/pull/16/head", true, Value::Null, "o"),
            "p17":head("refs/pull/17/head", false, Value::Null, "o"),
            "p18":head("refs/pull/18/head", true, Value::Null, "o"),
            "agit":{"nodes":[{"number":3}]},
            "pull3":{"nodes":[{"number":14}]},
            "topic":{"nodes":[{"number":13}]},
            "shown":{"nodes":[{"number":12}]},
            "forgejo":{"nodes":[{"number":10}]},
        })
    );
}

/// ChatGPT desktop finds a branch's PR with `gh pr list --head <branch> --author @me --state all
/// --json number,url,state,headRefName`, which gh 2.103.3 sends as a search: its query text is the
/// oracle capture's, and the variables have the shape gh sent the gateway (this test's branch and
/// repository). A token without issue scope
/// can't read Forgejo's issue list, which such a PR-only query doesn't need: it is answered from
/// the pull list alone, newest first, as search orders by default.
#[tokio::test]
async fn a_pr_only_search_needs_no_issue_scope() {
    let captured: Value = serde_json::from_str(include_str!(
        "../../../fixtures/oracle/list-me-head.requests.json"
    ))
    .unwrap();
    let query = captured[0]["query"].as_str().unwrap();
    assert!(query.contains("query PullRequestSearch"), "{query}");
    let variables =
        json!({"limit":30,"q":"author:@me head:topic repo:o/r type:pr","type":"ISSUE_ADVANCED"});
    let mine = |number: i32, head: &str, merged: bool| {
        let mut pr = pull(number, merged);
        pr["head"]["ref"] = json!(head);
        pr["head"]["label"] = json!(head);
        pr["html_url"] = json!(format!("https://forge.test/o/r/pulls/{number}"));
        if !merged {
            pr["state"] = json!("open");
        }
        pr
    };
    let upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user()) }))
        .route(
            "/api/v1/repos/o/r/issues",
            get(|| async {
                (
                    axum::http::StatusCode::FORBIDDEN,
                    Json(json!({"message":"token does not have at least one of required scope(s): [read:issue]"})),
                )
            }),
        )
        .route(
            "/api/v1/repos/o/r/pulls",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!((q["state"].as_str(), q["poster"].as_str()), ("all", "viewer"));
                // Someone else's PR from the same branch, as a Forgejo ignoring `poster` would send.
                let mut theirs = mine(10, "topic", false);
                theirs["user"]["login"] = json!("someone");
                let listed = if q.get("page").is_none_or(|p| p == "1") {
                    // Out of order, so the answer shows the gateway sorts newest first.
                    json!([mine(7, "topic", true), theirs, mine(9, "topic", false), mine(8, "other", false)])
                } else {
                    json!([])
                };
                Json(listed)
            }),
        );
    let (session, task) = session(upstream).await;
    let response = graphql::schema()
        .execute(
            Request::new(query)
                .variables(async_graphql::Variables::from_json(variables))
                .data(session),
        )
        .await;
    task.abort();
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap()["search"],
        json!({"issueCount":2,"nodes":[
            {"number":9,"url":"https://forge.test/o/r/pull/9","state":"OPEN","headRefName":"topic"},
            {"number":7,"url":"https://forge.test/o/r/pull/7","state":"MERGED","headRefName":"topic"}],
            "pageInfo":{"hasNextPage":false,"endCursor":"ZmdhOmN1cnNvcjox"}})
    );
}

/// A forge whose pull requests, newest first, can change between two pages' reads.
#[derive(Default)]
struct Moving {
    /// Each pull request's number, and whether it is open.
    pulls: Mutex<Vec<(i32, bool)>>,
    /// The pull requests to open and close, one change for each `after` read; page 2 waits for one
    /// after a later page.
    changes: Mutex<std::collections::VecDeque<Change>>,
    changed: tokio::sync::Notify,
    /// The pull request Forgejo can't load, which it lists as null.
    unloadable: Option<i32>,
    /// Whether a proxy drops Forgejo's `X-Total-Count`.
    unsized_: bool,
    /// Each page's `state` and number, in the order asked for.
    asked: Mutex<Vec<(String, usize)>>,
    reading: AtomicUsize,
    /// The most pages read at once.
    most: AtomicUsize,
}

#[derive(Clone, Copy, Default)]
struct Change {
    after: usize,
    /// It comes between Forgejo's count for page `after` and its read of the rows, which are two
    /// queries, and once the later pages are read.
    between: bool,
    open: Option<i32>,
    close: Option<i32>,
}

impl Moving {
    fn new(pulls: impl Iterator<Item = (i32, bool)>, changes: &[Change]) -> Arc<Self> {
        Arc::new(Self {
            pulls: Mutex::new(pulls.collect()),
            changes: Mutex::new(changes.iter().copied().collect()),
            ..Self::default()
        })
    }

    async fn page(&self, state: &str, page: usize) -> impl IntoResponse + use<> {
        self.asked.lock().unwrap().push((state.to_owned(), page));
        self.most
            .fetch_max(self.reading.fetch_add(1, SeqCst) + 1, SeqCst);
        let pause = std::time::Duration::from_millis(30);
        let change = self.changes.lock().unwrap().front().copied();
        let later = change.is_some_and(|change| change.after > page && page > 1);
        let between = change.is_some_and(|change| change.between && change.after == page);
        if later {
            // Forgejo may answer a later page first. One read at a time never does.
            let _ = tokio::time::timeout(pause * 5, self.changed.notified()).await;
        } else {
            tokio::time::sleep(if between { pause * 3 } else { pause }).await;
        }
        let matches = |open: bool| state == "all" || (state == "open") == open;
        let size = |pulls: &[(i32, bool)]| pulls.iter().filter(|pull| matches(pull.1)).count();
        let counted = size(&self.pulls.lock().unwrap());
        if between {
            self.change(page);
        }
        let listed: Vec<Value> = self
            .pulls
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, open)| matches(*open))
            .map(|(number, open)| {
                let mut pr = pull(*number, false);
                pr["state"] = json!(if *open { "open" } else { "closed" });
                if self.unloadable == Some(*number) {
                    Value::Null
                } else {
                    pr
                }
            })
            .collect();
        if !between {
            self.change(page);
        }
        self.reading.fetch_sub(1, SeqCst);
        let rel = if listed.len() > page * 50 {
            "next"
        } else {
            "first"
        };
        let mut headers = axum::http::HeaderMap::new();
        let link = format!("<http://forge.test>; rel=\"{rel}\"");
        headers.insert("link", link.parse().unwrap());
        if !self.unsized_ {
            headers.insert("x-total-count", counted.into());
        }
        let body: Vec<Value> = listed.into_iter().skip((page - 1) * 50).take(50).collect();
        (headers, Json(json!(body)))
    }

    /// Makes the next change, if it comes after `page`.
    fn change(&self, page: usize) {
        let mut changes = self.changes.lock().unwrap();
        let Some(change) = changes.pop_front_if(|change| change.after == page) else {
            return;
        };
        let mut pulls = self.pulls.lock().unwrap();
        for pull in pulls.iter_mut() {
            pull.1 &= Some(pull.0) != change.close;
        }
        if let Some(number) = change.open {
            pulls.insert(0, (number, true));
        }
        self.changed.notify_waiters();
    }

    async fn session(
        self: &Arc<Self>,
    ) -> (fga_core::forgejo::Session, tokio::task::JoinHandle<()>) {
        let forge = Arc::clone(self);
        session(Router::new()
            .route("/api/v1/user", get(|| async { Json(user()) }))
            .route(
                "/api/v1/repos/viewer/r",
                get(|| async {
                    Json(json!({"id":1,"name":"r","full_name":"viewer/r","owner":user(),"private":false,
                        "html_url":"https://forge.test/viewer/r","default_branch":"main","fork":false,
                        "archived":false,"permissions":{"admin":false,"push":true,"pull":true}}))
                }),
            )
            .route(
                "/api/v1/repos/viewer/r/pulls",
                get(move |Query(q): Query<HashMap<String, String>>| async move {
                    forge.page(&q["state"], q["page"].parse().unwrap()).await
                }),
            )).await
    }

    /// The numbers `pullRequests(arguments)` lists, and its `totalCount`.
    async fn list(self: &Arc<Self>, arguments: &str) -> (Vec<i64>, i64) {
        let (session, task) = self.session().await;
        let query = format!(
            "{{repository(owner:\"viewer\",name:\"r\"){{pullRequests({arguments}){{totalCount nodes{{number}}}}}}}}"
        );
        let response = graphql::schema()
            .execute(Request::new(query).data(session))
            .await;
        task.abort();
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let list = &response.data.into_json().unwrap()["repository"]["pullRequests"];
        let nodes = list["nodes"].as_array().unwrap();
        (
            nodes
                .iter()
                .map(|n| n["number"].as_i64().unwrap())
                .collect(),
            list["totalCount"].as_i64().unwrap(),
        )
    }

    fn asked(&self) -> Vec<(String, usize)> {
        let mut asked = self.asked.lock().unwrap().clone();
        asked.sort();
        asked
    }
}

fn pages(state: &str, pages: std::ops::RangeInclusive<usize>) -> Vec<(String, usize)> {
    pages.map(|page| (state.to_owned(), page)).collect()
}

/// `gh pr list` asks for open pull requests, which Forgejo can list alone.
#[tokio::test]
async fn a_list_of_open_pull_requests_reads_only_those() {
    let forge = Moving::new((1..=230).rev().map(|n| (n, n == 230)), &[]);
    assert_eq!(forge.list("first:30 states:[OPEN]").await, (vec![230], 1));
    assert_eq!(forge.asked(), pages("open", 1..=1));

    let forge = Moving::new((1..=60).rev().map(|n| (n, n == 60)), &[]);
    assert_eq!(forge.list("first:1 states:[OPEN,CLOSED]").await.1, 60);
    assert_eq!(forge.asked(), pages("all", 1..=2));
}

/// Forgejo can take over a second for a page of 50, so a list of every pull request, which
/// `gh pr view` needs to find a branch's, reads a few pages at once, and none past the last.
#[tokio::test]
async fn a_long_list_reads_a_few_pages_at_once() {
    let forge = Moving::new((1..=430).rev().map(|n| (n, true)), &[]);
    let (numbers, total) = forge.list("first:100").await;
    assert_eq!(numbers, (331..=430).rev().collect::<Vec<i64>>());
    assert_eq!(total, 430);
    assert_eq!(forge.asked(), pages("all", 1..=9));
    assert_eq!(forge.most.load(SeqCst), 4);
}

/// A pull request opened or closed between two pages' reads moves the others, so one that was open
/// all along could be on neither page. Then the list is read again.
#[tokio::test]
async fn a_list_that_changes_while_it_is_read_misses_none() {
    let change = |after, open, close| Change {
        after,
        open,
        close,
        between: false,
    };
    // Page 3 is read, #151 opens, and page 2 is read.
    let opened = change(3, Some(151), None);
    // Page 1 is read, and #140 closes: every later one moves up a place.
    let closed = change(1, None, Some(140));
    // One opens and one closes, so Forgejo's count stays the same.
    let both = change(3, Some(151), Some(80));
    let again = change(1, Some(152), None);
    let open = "states:[OPEN]";
    for (states, changes, without, newest, read) in [
        ("", vec![opened], 0, 151, "all"),
        (open, vec![opened], 0, 151, "open"),
        (open, vec![closed], 140, 150, "open"),
        (open, vec![both], 80, 151, "open"),
        // It changes on the second try too, and is read in order.
        (open, vec![closed, again], 140, 152, "all"),
    ] {
        let forge = Moving::new((1..=150).rev().map(|n| (n, true)), &changes);
        let (numbers, total) = forge.list(&format!("first:100 {states}")).await;
        let mut expected: Vec<i64> = (1..=newest)
            .rev()
            .filter(|n| *n != without && *n != 151)
            .collect();
        if newest == 151 {
            expected.insert(0, 151);
        }
        assert_eq!(numbers, expected[..100], "{states} {without} {newest}");
        assert_eq!(total, expected.len() as i64);
        assert_eq!(forge.asked.lock().unwrap().last().unwrap().0, read);
    }
}

/// A pull request that closes joins the closed ones among older ones, and Forgejo may have counted
/// the page before. A list of every state doesn't move.
#[tokio::test]
async fn closing_a_pull_request_hides_no_closed_one() {
    let change = Change {
        after: 2,
        close: Some(80),
        between: true,
        open: None,
    };
    let forge = Moving::new((1..=170).rev().map(|n| (n, n == 80)), &[change]);
    let (session, task) = forge.session().await;
    let pulls = session
        .pull_requests("viewer", "r", "closed", None, None)
        .await;
    task.abort();
    let numbers: Vec<i32> = pulls.unwrap().iter().map(|pull| pull.number).collect();
    assert_eq!(numbers, (1..=170).rev().collect::<Vec<i32>>());
}

/// A document can list several repositories, or one several ways. Together they read few pages at once.
#[tokio::test]
async fn lists_in_one_request_share_a_limit() {
    let forge = Moving::new((1..=430).rev().map(|n| (n, true)), &[]);
    let (session, task) = forge.session().await;
    let list = |poster| session.pull_requests("viewer", "r", "all", None, poster);
    let (a, b, c, d) = tokio::join!(
        list(None),
        list(Some("a")),
        list(Some("b")),
        list(Some("c"))
    );
    task.abort();
    for pulls in [a, b, c, d] {
        assert_eq!(pulls.unwrap().len(), 430);
    }
    assert_eq!(forge.most.load(SeqCst), 8);
}

/// Two nulls may be one pull request read twice, so a list with one can't be told whole by its size.
/// It is read in order from the page already read, as is a list that comes without a size.
#[tokio::test]
async fn a_list_that_cannot_be_checked_is_read_in_order() {
    let opened = Change {
        after: 2,
        open: Some(151),
        close: None,
        between: true,
    };
    let forge = |unloadable, unsized_, changes: &[Change]| {
        let forge = Moving::new((1..=150).rev().map(|n| (n, true)), changes);
        let forge = Arc::into_inner(forge).unwrap();
        Arc::new(Moving {
            unloadable,
            unsized_,
            ..forge
        })
    };
    let numbers =
        |without: i32| -> Vec<i32> { (1..=150).rev().filter(|n| *n != without).collect() };
    for (forge, expected) in [
        // Page 1 ends with the null. Page 3 is read and page 2 counted, #151 opens, and page 2
        // starts with the null again.
        (forge(Some(101), false, &[opened]), numbers(101)),
        (forge(None, true, &[]), numbers(0)),
    ] {
        let (session, task) = forge.session().await;
        let pulls = session
            .pull_requests("viewer", "r", "all", None, None)
            .await;
        task.abort();
        let pulls: Vec<i32> = pulls.unwrap().iter().map(|pull| pull.number).collect();
        assert_eq!(pulls, expected);
        let asked = forge.asked();
        assert_eq!(asked.iter().filter(|(_, page)| *page == 1).count(), 1);
    }
}
