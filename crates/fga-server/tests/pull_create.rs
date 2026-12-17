//! `POST /repos/{o}/{r}/pulls`: T3 Code opens pull requests over REST rather than GraphQL. The
//! gateway reads the repository first, applies the same title, body, draft and fork handling as
//! GraphQL's `createPullRequest`, writes to Forgejo at most once, and answers GitHub's 201 with the
//! shape a REST read gives, or GitHub's 404, 403 or 422.
use axum::{
    Json, Router,
    extract::{Path, Query},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, patch},
};
use fga_core::{forgejo::Forgejo, map::WipPrefixes};
use fga_server::{AppState, Host, app, usage};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
/// An ancestor of `main`: a branch here has nothing `main` lacks.
const OLD: &str = "3333333333333333333333333333333333333333";
const OTHER: &str = "4444444444444444444444444444444444444444";

/// Each branch of `o/r` and its commit. `missing` has none.
fn branch_sha(name: &str) -> Option<&'static str> {
    match name {
        "main" | "same" | "tag-first" => Some(BASE),
        "branch-empty" | "base-tag" => Some(HEAD),
        "case" | "disabled" | "feature" | "feature/topic" | "draft-work" | "dup" | "denied"
        | "boom" => Some(HEAD),
        "behind" => Some(OLD),
        "release/next" => Some(OTHER),
        _ => None,
    }
}

fn user(login: &str) -> Value {
    json!({"id":1,"login":login,"full_name":"","avatar_url":""})
}

fn repository(name: &str, archived: bool) -> Value {
    json!({"id":1,"name":name,"full_name":format!("o/{name}"),"private":false,
        "owner":{"id":1,"login":"o","avatar_url":""},"html_url":format!("https://forge.test/o/{name}"),
        "default_branch":"main","fork":false,"archived":archived,
        "permissions":{"admin":false,"push":true,"pull":true}})
}

fn commit(sha: &str) -> Value {
    let who = json!({"name":"e2e","email":"e2e@forge.test","date":"2026-12-01T00:00:00Z"});
    json!({"sha":sha,"commit":{"message":"m","author":who,"committer":who},
        "author":null,"committer":null,"parents":[],"html_url":""})
}

/// The pull request Forgejo 15 answers a create with, numbered by the head it was given. A fork's
/// head names its repository's owner.
fn pull(number: i32, title: &str, head: &str, base: &str) -> Value {
    let (owner, branch) = head.split_once(':').unwrap_or(("o", head));
    let draft = title.starts_with("WIP:");
    json!({"number":number,"title":title,"state":"open","merged":false,"draft":draft,
        "mergeable":false,"html_url":format!("https://forge.test/o/r/pulls/{number}"),
        "head":{"ref":branch,"label":branch,"sha":HEAD,
            "repo":{"name":"r","owner":{"id":2,"login":owner,"avatar_url":""}}},
        "base":{"ref":base,"label":base,"sha":BASE,
            "repo":{"name":"r","owner":{"id":1,"login":"o","avatar_url":""}}},
        "user":user("e2e"),"merged_at":null,"body":"","allow_maintainer_edit":false})
}

fn number_for(head: &str) -> i32 {
    match head {
        "feature" => 7,
        "fork:feature" => 8,
        "fork:refused" => 9,
        "feature/topic" => 10,
        "draft-work" => 11,
        _ => 99,
    }
}

#[derive(Default)]
struct Recorded {
    /// Every body Forgejo's create was sent, in order.
    creates: Vec<Value>,
    /// Every pull request edit: its number and body.
    edits: Vec<(String, Value)>,
}

async fn start(prefixes: WipPrefixes, media: bool) -> (String, Arc<Mutex<Recorded>>) {
    let recorded = Arc::new(Mutex::new(Recorded::default()));
    let creates = recorded.clone();
    let edits = recorded.clone();
    let archived_creates = recorded.clone();
    let not_found = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"message":"The target couldn't be found.","url":"https://forge.test/api/swagger"})),
        )
            .into_response()
    };
    let upstream = Router::new()
        .route("/api/v1/user", get(|| async { Json(user("e2e")) }))
        .route(
            "/api/v1/repos/o/r",
            get(|| async {
                let mut base = repository("r", false);
                let mut parent = repository("original", false);
                parent["id"] = json!(3);
                parent["owner"] = user("up");
                parent["owner"]["id"] = json!(3);
                parent["full_name"] = json!("up/original");
                base["fork"] = json!(true);
                base["parent"] = parent;
                Json(base)
            }),
        )
        .route(
            "/api/v1/repos/o/archived",
            get(|| async { Json(repository("archived", true)) }),
        )
        .route("/api/v1/repos/fork/r", get(|| async {
            let mut fork = repository("r", false);
            fork["id"] = json!(2);
            fork["fork"] = json!(true);
            fork["owner"] = user("fork");
            fork["full_name"] = json!("fork/r");
            fork["parent"] = repository("r", false);
            Json(fork)
        }))
        .route("/api/v1/repos/fork/r/git/commits/{rev}", get(move |Path(rev): Path<String>| async move {
            match rev.as_str() {
                "gone" => not_found(),
                _ => Json(commit(branch_sha(&rev).unwrap_or(HEAD))).into_response(),
            }
        }))
        .route("/api/v1/repos/o/r/forks", get(|| async {
            Json(json!([{"owner":{"login":"fork"},"name":"r"},
                {"owner":{"login":"renamed"},"name":"new-name"}]))
        }))
        .route("/api/v1/repos/{user}/{repo}/branches/{*branch}", get(move |Path((_, _, branch)): Path<(String,String,String)>| async move {
            let sha = match branch.as_str() {
                "tag-first" | "refused" => Some(HEAD),
                "branch-empty" | "base-tag" => Some(BASE),
                _ => branch_sha(&branch),
            };
            match sha {
                Some(id) => Json(json!({"commit":{"id":id}})).into_response(),
                None => not_found(),
            }
        }))
        // A private repository this token can't see: every read is a bare 404.
        .route("/api/v1/repos/o/hidden", get(move || async move { not_found() }))
        .route(
            "/api/v1/repos/o/archived/pulls",
            axum::routing::post(move |Json(body): Json<Value>| async move {
                archived_creates.lock().unwrap().creates.push(body);
                StatusCode::LOCKED
            }),
        )
        .route(
            "/api/v1/repos/o/r/git/commits/{rev}",
            get(move |Path(rev): Path<String>| async move {
                match branch_sha(&rev) {
                    Some(sha) => Json(commit(sha)).into_response(),
                    None if [BASE, HEAD, OLD, OTHER].contains(&rev.as_str()) => {
                        Json(commit(&rev)).into_response()
                    }
                    None => not_found(),
                }
            }),
        )
        // A name with a slash resolves through the commit list; `not` counts what `sha` has
        // beyond it in `X-Total-Count`.
        .route(
            "/api/v1/repos/o/r/commits",
            get(
                move |Query(query): Query<HashMap<String, String>>| async move {
                    let sha = query.get("sha").cloned().unwrap_or_default();
                    if let Some(not) = query.get("not") {
                        let total = if sha == OLD && not == BASE { 0 } else { 1 };
                        return ([("x-total-count", total.to_string())], Json(json!([])))
                            .into_response();
                    }
                    match branch_sha(&sha) {
                        Some(found) => Json(json!([commit(found)])).into_response(),
                        None => Json(json!([])).into_response(),
                    }
                },
            ),
        )
        .route(
            "/api/v1/repos/o/r/pulls",
            axum::routing::post(move |Json(body): Json<Value>| {
                creates.lock().unwrap().creates.push(body.clone());
                async move {
                    let head = body["head"].as_str().unwrap_or_default().to_owned();
                    let base = body["base"].as_str().unwrap_or_default().to_owned();
                    let title = body["title"].as_str().unwrap_or_default().to_owned();
                    match head.as_str() {
                        "dup" => (
                            StatusCode::CONFLICT,
                            Json(json!({"message":"pull request already exists for these targets [id: 3, issue_id: 3, head_repo_id: 1, base_repo_id: 1, head_branch: dup, base_branch: main]","url":"https://forge.test/api/swagger"})),
                        )
                            .into_response(),
                        "denied" => (
                            StatusCode::FORBIDDEN,
                            Json(json!({"message":"user is blocked by the repository owner"})),
                        )
                            .into_response(),
                        "boom" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                        "fork:gone" | "disabled" => not_found(),
                        "case" => {
                            let mut created = pull(7, &title, &head, &base);
                            created["head"]["repo"]["name"] = json!("R");
                            created["base"]["repo"]["name"] = json!("R");
                            (StatusCode::CREATED, Json(created)).into_response()
                        }
                        _ if head == base => (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({"message":"Invalid PullRequest: There are no changes between the head and the base","url":"https://forge.test/api/swagger"})),
                        )
                            .into_response(),
                        _ => (
                            StatusCode::CREATED,
                            Json(pull(number_for(&head), &title, &head, &base)),
                        )
                            .into_response(),
                    }
                }
            }),
        )
        .route(
            "/api/v1/repos/o/r/pulls/{number}",
            get(|Path(number): Path<i32>| async move {
                let head = match number {
                    7 => "feature",
                    8 => "fork:feature",
                    _ => return StatusCode::NOT_FOUND.into_response(),
                };
                Json(pull(number, "Add the thing", head, "main")).into_response()
            })
            .merge(patch(
                move |Path(number): Path<String>, Json(body): Json<Value>| {
                    edits.lock().unwrap().edits.push((number.clone(), body));
                    async move {
                        match number.as_str() {
                            "8" => {
                                let mut edited =
                                    pull(8, "Add the thing", "fork:feature", "main");
                                edited["allow_maintainer_edit"] = json!(true);
                                Json(edited).into_response()
                            }
                            _ => StatusCode::FORBIDDEN.into_response(),
                        }
                    }
                },
            )),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let mut host = Host::new(
        "https://forge.test".parse().unwrap(),
        Forgejo::new(upstream_url.parse().unwrap()).unwrap(),
        prefixes,
    );
    if media {
        host = host.with_media_proxy();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = format!("http://{}", listener.local_addr().unwrap());
    let state = AppState::new(vec![host], "3.19.0".into()).unwrap();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    (gateway, recorded)
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

/// Send `body` as T3 Code does: `POST` with a JSON body and GitHub's media type.
async fn post(gateway: &str, path: &str, body: impl Into<reqwest::Body>) -> Reply {
    let response = reqwest::Client::new()
        .post(format!("{gateway}{path}"))
        .header("host", "forge.test")
        .header("authorization", "token disposable")
        .header("accept", "application/vnd.github+json")
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let text = response.text().await.unwrap();
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    Reply {
        status,
        headers,
        body,
    }
}

async fn create(gateway: &str, repo: &str, body: Value) -> Reply {
    post(
        gateway,
        &format!("/api/v3/repos/o/{repo}/pulls"),
        body.to_string(),
    )
    .await
}

async fn read(gateway: &str, path: &str) -> Value {
    reqwest::Client::new()
        .get(format!("{gateway}{path}"))
        .header("host", "forge.test")
        .header("authorization", "token disposable")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// T3 Code's request (`GitHubSourceControlProvider.createChangeRequest`).
fn t3_request(head: &str) -> Value {
    json!({"base":"main","head":head,"title":"Add the thing","body":"Why it matters",
        "maintainer_can_modify":true})
}

/// The `message` of each of a 422's `errors`.
fn error_messages(body: &Value) -> Vec<&str> {
    body["errors"]
        .as_array()
        .map(|errors| {
            errors
                .iter()
                .filter_map(|e| e["message"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn t3_code_creates_a_pull_request_and_reads_back_the_rest_shape() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("feature")).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert_eq!(
        reply.body,
        read(&gateway, "/api/v3/repos/o/r/pulls/7").await,
        "a create answers what a REST read of the same pull request gives"
    );
    assert_eq!(reply.body["html_url"], "https://forge.test/o/r/pull/7");
    assert_eq!(
        reply.headers.get("location").unwrap(),
        "https://forge.test/api/v3/repos/o/r/pulls/7"
    );
    let recorded = recorded.lock().unwrap();
    assert_eq!(
        recorded.creates,
        [json!({"base":"main","head":"feature","title":"Add the thing","body":"Why it matters"})]
    );
    assert!(
        recorded.edits.is_empty(),
        "a same-repository head needs no edit"
    );
}

#[tokio::test]
async fn a_head_with_a_slash_and_a_missing_body_are_created() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(
        &gateway,
        "r",
        json!({"base":"main","head":"feature/topic","title":"T"}),
    )
    .await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert_eq!(reply.body["number"], 10);
    assert_eq!(
        recorded.lock().unwrap().creates,
        [json!({"base":"main","head":"feature/topic","title":"T","body":""})]
    );
}

/// Forgejo has no draft flag: a draft is a pull request whose title starts with a WIP prefix, as
/// for GraphQL's `createPullRequest(draft: true)`, and the title reads back without it.
#[tokio::test]
async fn a_draft_gets_the_wip_prefix_and_reads_as_a_draft() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let mut request = t3_request("draft-work");
    request["draft"] = json!(true);
    let reply = create(&gateway, "r", request).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert_eq!(reply.body["draft"], true);
    assert_eq!(reply.body["title"], "Add the thing");
    assert_eq!(
        recorded.lock().unwrap().creates[0]["title"],
        "WIP: Add the thing"
    );

    // With no WIP prefix configured, a draft can't be made, and nothing is written.
    let (gateway, recorded) = start(WipPrefixes::from_csv(""), false).await;
    let mut request = t3_request("draft-work");
    request["draft"] = json!(true);
    let reply = create(&gateway, "r", request).await;
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(
        error_messages(&reply.body),
        ["Drafts require a configured WIP prefix"]
    );
    assert!(recorded.lock().unwrap().creates.is_empty());
}

/// A fork's head is `owner:branch`, sent to Forgejo as it came. Forgejo's create ignores
/// maintainer edits, so they follow in one edit, as for GraphQL.
#[tokio::test]
async fn a_fork_head_passes_through_and_gets_maintainer_edits() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("fork:feature")).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert_eq!(reply.body["number"], 8);
    assert_eq!(reply.body["head"]["label"], "fork:feature");
    {
        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.creates.len(), 1);
        assert_eq!(recorded.creates[0]["head"], "fork:feature");
        assert_eq!(
            recorded.edits,
            [("8".to_string(), json!({"allow_maintainer_edit":true}))]
        );
    }

    // `maintainer_can_modify: false` leaves the fork's branch alone.
    let mut request = t3_request("fork:feature");
    request["maintainer_can_modify"] = json!(false);
    assert_eq!(create(&gateway, "r", request).await.status, 201);
    assert_eq!(recorded.lock().unwrap().edits.len(), 1);
}

/// The pull request exists once Forgejo answers the create, so a refused edit still answers 201:
/// an error would invite the client to create it again.
#[tokio::test]
async fn a_refused_maintainer_edit_still_answers_201_after_one_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("fork:refused")).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert_eq!(reply.body["number"], 9);
    let recorded = recorded.lock().unwrap();
    assert_eq!(recorded.creates.len(), 1);
    assert_eq!(recorded.edits.len(), 1);
}

#[tokio::test]
async fn a_duplicate_is_github_s_422() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("dup")).await;
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(reply.body["message"], "Validation Failed");
    assert_eq!(
        reply.body["errors"],
        json!([{"resource":"PullRequest","code":"custom",
            "message":"A pull request already exists for o:dup."}])
    );
    assert_eq!(
        reply.body["documentation_url"],
        "https://docs.github.com/rest/pulls/pulls#create-a-pull-request"
    );
    assert_eq!(recorded.lock().unwrap().creates.len(), 1);
}

/// Forgejo creates a pull request whose head adds nothing to its base; GitHub refuses one. A head
/// on the same commit as the base, behind it, or the base itself is refused before any write.
#[tokio::test]
async fn an_empty_pull_request_is_github_s_422_before_any_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    for head in ["same", "behind", "main", "fork:same", "fork:behind"] {
        let reply = create(&gateway, "r", t3_request(head)).await;
        assert_eq!(reply.status, 422, "{head}: {}", reply.body);
        assert_eq!(reply.body["message"], "Validation Failed");
        assert_eq!(
            reply.body["errors"],
            json!([{"resource":"PullRequest","code":"custom",
                "message":format!("No commits between main and {head}")}]),
            "{head}"
        );
    }
    assert!(recorded.lock().unwrap().creates.is_empty());
    // A head that does exist ahead of a base with a slash is fine.
    let mut request = t3_request("feature");
    request["base"] = json!("release/next");
    assert_eq!(create(&gateway, "r", request).await.status, 201);
}

#[tokio::test]
async fn an_unreadable_repository_is_404_before_any_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "hidden", t3_request("feature")).await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    assert_eq!(reply.body["message"], "Not Found");
    assert!(recorded.lock().unwrap().creates.is_empty());
}

/// Forgejo answers an archived repository's create with 423, which would read as a server fault.
#[tokio::test]
async fn an_archived_repository_is_github_s_403_before_any_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "archived", t3_request("feature")).await;
    assert_eq!(reply.status, 403, "{}", reply.body);
    assert_eq!(
        reply.body["message"],
        "Repository was archived so is read-only."
    );
    assert!(recorded.lock().unwrap().creates.is_empty());
}

#[tokio::test]
async fn forgejo_s_refusal_keeps_its_403() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("denied")).await;
    assert_eq!(reply.status, 403, "{}", reply.body);
    assert_eq!(recorded.lock().unwrap().creates.len(), 1);
}

/// A base or head that names nothing is GitHub's `invalid` field. A missing base or same-repository
/// head is found before the write; a fork's only by Forgejo's 404, once the base is known to exist.
#[tokio::test]
async fn a_missing_branch_is_github_s_invalid_field() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    for (request, field) in [
        (json!({"base":"main","head":"missing","title":"T"}), "head"),
        (
            json!({"base":"missing","head":"feature","title":"T"}),
            "base",
        ),
        (json!({"base":"main","head":"a:b:c","title":"T"}), "head"),
    ] {
        let reply = create(&gateway, "r", request.clone()).await;
        assert_eq!(reply.status, 422, "{request}: {}", reply.body);
        assert_eq!(
            reply.body["errors"],
            json!([{"resource":"PullRequest","code":"invalid","field":field}]),
            "{request}"
        );
    }
    assert!(recorded.lock().unwrap().creates.is_empty());
    let reply = create(&gateway, "r", t3_request("fork:gone")).await;
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert_eq!(
        reply.body["errors"],
        json!([{"resource":"PullRequest","code":"invalid","field":"head"}])
    );
}

#[tokio::test]
async fn a_malformed_request_is_refused_before_any_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = post(&gateway, "/api/v3/repos/o/r/pulls", "{not json").await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert_eq!(reply.body["message"], "Problems parsing JSON");

    for (request, missing) in [
        (json!({"base":"main","head":"feature"}), vec!["title"]),
        (json!({"title":"T","base":"main","head":""}), vec!["head"]),
        (json!({"title":"T"}), vec!["head", "base"]),
    ] {
        let reply = create(&gateway, "r", request.clone()).await;
        assert_eq!(reply.status, 422, "{request}: {}", reply.body);
        let fields: Vec<_> = reply.body["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                assert_eq!(e["code"], "missing_field");
                e["field"].as_str().unwrap()
            })
            .collect();
        assert_eq!(fields, missing, "{request}");
    }

    // The wrong type, an issue to convert (which Forgejo can't), and a same-owner repository
    // Forgejo can't take a head from.
    for request in [
        json!({"title":"T","base":"main","head":"feature","draft":"yes"}),
        json!({"issue":5,"base":"main","head":"feature"}),
        json!({"title":"T","base":"main","head":"feature","head_repo":"elsewhere"}),
    ] {
        let reply = create(&gateway, "r", request.clone()).await;
        assert_eq!(reply.status, 422, "{request}: {}", reply.body);
    }
    assert!(recorded.lock().unwrap().creates.is_empty());
}

/// Text holding a gateway image link that wasn't issued to this caller is refused before the
/// write, as for GraphQL: saving it would store a link that expires or that anyone could load.
#[tokio::test]
async fn an_unrestorable_media_link_is_refused_before_any_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), true).await;
    let mut request = t3_request("feature");
    request["body"] = json!(format!(
        "![shot](https://forge.test/api/v3/_fga/media/{})",
        "A".repeat(43)
    ));
    let reply = create(&gateway, "r", request).await;
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert!(
        error_messages(&reply.body)
            .iter()
            .any(|m| m.contains("Read the pull request again")),
        "{}",
        reply.body
    );
    assert!(recorded.lock().unwrap().creates.is_empty());
}

/// The create keeps the `rest:repos.pulls` name in usage reports: counted as a failure when
/// Forgejo fails it, and no longer as unsupported. This is the only test here that may produce a
/// 5xx or a 405, since the counts are shared by the process.
#[tokio::test]
async fn usage_reports_keep_the_rest_repos_pulls_name() {
    let (gateway, _) = start(WipPrefixes::default(), false).await;
    usage::start_counting();
    assert_eq!(
        create(&gateway, "r", t3_request("feature")).await.status,
        201
    );
    assert_eq!(create(&gateway, "r", t3_request("boom")).await.status, 502);
    let counts = usage::take_counts();
    assert_eq!(
        counts.failed.get("rest:repos.pulls"),
        Some(&1),
        "{counts:?}"
    );
    assert!(
        !counts.unsupported.contains_key("rest:repos.pulls"),
        "{counts:?}"
    );
}

#[tokio::test]
async fn renamed_fork_is_resolved_by_forgejo() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("renamed:feature")).await;
    assert_eq!(reply.status, 201);
    assert_eq!(recorded.lock().unwrap().creates.len(), 1);
}

#[tokio::test]
async fn repository_case_does_not_trigger_a_fork_edit() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("case")).await;
    assert_eq!(reply.status, 201);
    assert!(recorded.lock().unwrap().edits.is_empty());
}

#[tokio::test]
async fn ambiguous_create_failure_does_not_blame_a_valid_head() {
    let (gateway, _) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("disabled")).await;
    assert_eq!(reply.status, 422);
    assert_ne!(reply.body["errors"][0]["field"], "head");
}

#[tokio::test]
async fn renamed_fork_with_no_commits_makes_no_write() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("renamed:main")).await;
    assert_eq!(reply.status, 422);
    assert!(recorded.lock().unwrap().creates.is_empty());
}

#[tokio::test]
async fn branch_tips_win_over_same_named_tags() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    for (base, head, expected) in [
        ("main", "branch-empty", 422),
        ("main", "tag-first", 201),
        ("base-tag", "feature", 201),
    ] {
        let mut request = t3_request(head);
        request["base"] = json!(base);
        assert_eq!(
            create(&gateway, "r", request).await.status,
            expected,
            "{base} {head}"
        );
    }
    assert_eq!(recorded.lock().unwrap().creates.len(), 2);
}

#[tokio::test]
async fn a_fork_accepts_its_parent_as_head_only_for_the_right_repository() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let mut request = t3_request("up:feature");
    request["head_repo"] = json!("unrelated");
    assert_eq!(create(&gateway, "r", request.clone()).await.status, 422);
    assert_eq!(
        create(&gateway, "r", t3_request("up:main")).await.status,
        422
    );
    assert!(recorded.lock().unwrap().creates.is_empty());
    request["head_repo"] = json!("original");
    assert_eq!(create(&gateway, "r", request).await.status, 201);
    let writes = recorded.lock().unwrap();
    assert_eq!(writes.creates.len(), 1);
    assert_eq!(writes.creates[0]["head"], "up:feature");
    assert!(writes.edits.is_empty());
}

#[tokio::test]
async fn t3_can_open_a_pull_from_upstream_without_a_repository_hint() {
    let (gateway, recorded) = start(WipPrefixes::default(), false).await;
    let reply = create(&gateway, "r", t3_request("up:feature")).await;
    assert_eq!(reply.status, 201);
    assert_eq!(recorded.lock().unwrap().creates.len(), 1);
    assert!(recorded.lock().unwrap().edits.is_empty());
}
