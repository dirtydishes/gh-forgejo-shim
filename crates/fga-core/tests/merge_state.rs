//! The gateway's `mergeStateStatus` reads only what it can tie to the PR's own commits, and reads
//! UNKNOWN, never CLEAN, when the forge can't show it the base branch or the comparison.
use axum::{
    Json, Router,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use fga_core::forgejo::Forgejo;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const HEAD: &str = "abc123abc123abc123abc123abc123abc123abc1";
const BASE: &str = "def456def456def456def456def456def456def4";
const OLDER: &str = "0123456789abcdef0123456789abcdef01234567";
const LATER: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn user() -> Value {
    json!({"id":1,"login":"e2e","full_name":"Test User","avatar_url":"https://forge.test/avatar/1"})
}

fn status(state: &str) -> Value {
    json!([{"id":1,"context":"ci","status":state,"target_url":"","description":"",
        "created_at":"2026-12-01T00:00:00Z","updated_at":"2026-12-01T00:00:01Z"}])
}

/// A compare listing `commits` as `(sha, parents)`, newest first.
fn compare(commits: &[(&str, &[&str])]) -> Value {
    let commits: Vec<_> = commits
        .iter()
        .map(|(sha, parents)| {
            let parents: Vec<_> = parents.iter().map(|p| json!({"sha": p})).collect();
            json!({"sha": sha, "parents": parents})
        })
        .collect();
    json!({"total_commits": commits.len(), "commits": commits})
}

/// One open, mergeable PR #1 from `feature` into the base branch, both in `e2e/oracle`.
#[derive(Clone)]
struct Forge {
    admin: bool,
    /// The owner of the head's repository: `e2e` unless the PR comes from a fork.
    head_owner: &'static str,
    base_ref: &'static str,
    base_sha: &'static str,
    /// The head's own statuses, read by SHA.
    statuses: Value,
    /// What `commits/{HEAD}/statuses` answers once a branch named like the head SHA exists.
    shadow_statuses: Value,
    /// The admin's rule list.
    rules: Value,
    /// `branches/{base}`; `None` answers 404.
    summary: Option<Value>,
    /// `compare/{base}...feature`; `None` answers 404.
    branch_compare: Option<Value>,
    /// `compare/{HEAD}...{BASE}` once branches are named like both SHAs; `None` answers 404.
    shadow_compare: Option<Value>,
}

impl Default for Forge {
    /// An admin reading a rule that requires `ci` and blocks outdated branches, on a PR whose head
    /// holds the base and passes `ci`: CLEAN.
    fn default() -> Self {
        Self {
            admin: true,
            head_owner: "e2e",
            base_ref: "main",
            base_sha: BASE,
            statuses: status("success"),
            shadow_statuses: status("success"),
            rules: json!([{"rule_name":"main","enable_status_check":true,
                "status_check_contexts":["ci"],"block_on_outdated_branch":true}]),
            summary: Some(json!({"name":"main","protected":false,"status_check_contexts":[]})),
            branch_compare: Some(compare(&[(HEAD, &[BASE])])),
            shadow_compare: Some(json!({"total_commits":0,"commits":[]})),
        }
    }
}

impl Forge {
    fn answer(&self, path: &str) -> Response {
        let repo = json!({"name":"oracle","owner":user()});
        let mut head_owner = user();
        head_owner["login"] = json!(self.head_owner);
        let head_repo = json!({"name":"oracle","owner":head_owner});
        let found = |value: &Option<Value>| match value {
            Some(value) => Json(value.clone()).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
        let Some(rest) = path.strip_prefix("/api/v1/repos/e2e/oracle") else {
            return match path {
                "/api/v1/user" => Json(user()).into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            };
        };
        match rest {
            "" => Json(
                json!({"id":1,"name":"oracle","full_name":"e2e/oracle","owner":user(),
                "private":false,"html_url":"https://forge.test/e2e/oracle","default_branch":"main",
                "fork":false,"archived":false,
                "permissions":{"admin":self.admin,"push":true,"pull":true}}),
            )
            .into_response(),
            "/pulls/1" => Json(json!({"number":1,"title":"t","state":"open","merged":false,
                "draft":false,"mergeable":true,"html_url":"https://forge.test/e2e/oracle/pulls/1",
                "head":{"label":"feature","ref":"feature","sha":HEAD,"repo":head_repo},
                "base":{"label":self.base_ref,"ref":self.base_ref,"sha":self.base_sha,"repo":repo},
                "user":user(),"merged_at":null}))
            .into_response(),
            "/pulls/1/reviews" => Json(json!([])).into_response(),
            "/branch_protections" if self.admin => Json(self.rules.clone()).into_response(),
            "/branch_protections" => StatusCode::FORBIDDEN.into_response(),
            _ if rest == format!("/statuses/{HEAD}") => Json(self.statuses.clone()).into_response(),
            _ if rest == format!("/commits/{HEAD}/statuses") => {
                Json(self.shadow_statuses.clone()).into_response()
            }
            _ if rest == format!("/branches/{}", self.base_ref) => found(&self.summary),
            _ if rest == format!("/compare/{}...feature", self.base_ref) => {
                found(&self.branch_compare)
            }
            _ if rest == format!("/compare/{HEAD}...{}", self.base_sha) => {
                found(&self.shadow_compare)
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

/// The PR's `mergeStateStatus` and the path of every request the gateway sent.
async fn merge_state(forge: Forge) -> (String, Vec<String>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let upstream = Router::new().fallback(move |uri: Uri| {
        record.lock().unwrap().push(uri.path().to_string());
        let reply = forge.answer(uri.path());
        async move { reply }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let session = Forgejo::new(url)
        .unwrap()
        .authenticate("token t")
        .await
        .unwrap();
    let response = fga_core::graphql::schema()
        .execute(
            async_graphql::Request::new(
                r#"{repository(owner:"e2e",name:"oracle"){pullRequest(number:1){mergeStateStatus}}}"#,
            )
            .data(session)
            .data("https://forge.test".parse::<url::Url>().unwrap()),
        )
        .await;
    server.abort();
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    let state = data["repository"]["pullRequest"]["mergeStateStatus"]
        .as_str()
        .unwrap()
        .to_string();
    let seen = seen.lock().unwrap().clone();
    (state, seen)
}

/// The fixture reads CLEAN as it stands, for an admin and for a reader of an unprotected branch,
/// so the UNKNOWN cases below come from what each changes.
#[tokio::test]
async fn a_pr_whose_head_holds_the_base_and_passes_reads_clean() {
    assert_eq!(merge_state(Forge::default()).await.0, "CLEAN");
    let reader = Forge {
        admin: false,
        ..Forge::default()
    };
    assert_eq!(merge_state(reader).await.0, "CLEAN");
}

/// Forgejo's `commits/{ref}/statuses` looks for a branch or tag named like the SHA first, so one
/// pushed under the head's SHA could make a failing PR read CLEAN.
#[tokio::test]
async fn a_branch_named_like_the_head_sha_never_stands_in_its_statuses() {
    let (state, seen) = merge_state(Forge {
        statuses: status("failure"),
        ..Forge::default()
    })
    .await;
    assert_eq!(state, "BLOCKED");
    assert!(
        !seen.iter().any(|path| path.contains("/commits/")),
        "{seen:?}"
    );
}

/// A compare of the PR's SHAs would compare branches named like them instead.
#[tokio::test]
async fn a_branch_named_like_a_sha_never_hides_an_outdated_head() {
    let (state, seen) = merge_state(Forge {
        branch_compare: Some(compare(&[(HEAD, &[OLDER])])),
        ..Forge::default()
    })
    .await;
    assert_eq!(state, "BEHIND");
    assert!(
        seen.contains(&"/api/v1/repos/e2e/oracle/compare/main...feature".to_string()),
        "{seen:?}"
    );
}

/// The compare names branches, which may have moved since the PR was read; a list whose tip isn't
/// the head whose checks were read says nothing about that head.
#[tokio::test]
async fn a_compare_about_another_head_reads_unknown() {
    let moved = Forge {
        branch_compare: Some(compare(&[(LATER, &[HEAD]), (HEAD, &[BASE])])),
        ..Forge::default()
    };
    assert_eq!(merge_state(moved).await.0, "UNKNOWN");
}

#[tokio::test]
async fn a_compare_the_forge_cant_make_reads_unknown() {
    let refused = Forge {
        branch_compare: None,
        shadow_compare: None,
        ..Forge::default()
    };
    assert_eq!(merge_state(refused).await.0, "UNKNOWN");
}

/// A list cut short could drop the commit built on the base.
#[tokio::test]
async fn a_compare_listing_fewer_commits_than_it_counts_reads_unknown() {
    let mut cut = compare(&[(HEAD, &[OLDER])]);
    cut["total_commits"] = json!(2);
    let cut = Forge {
        branch_compare: Some(cut),
        ..Forge::default()
    };
    assert_eq!(merge_state(cut).await.0, "UNKNOWN");
}

/// A fork's head branch isn't in the base repository, so the compare can't name it.
#[tokio::test]
async fn a_head_from_a_fork_reads_unknown_under_an_outdated_branch_rule() {
    let fork = Forge {
        head_owner: "fork",
        ..Forge::default()
    };
    assert_eq!(merge_state(fork).await.0, "UNKNOWN");
}

/// A reader learns the rule from the base branch's summary; with no branch there is no rule to
/// read, so whether one applies is unknown.
#[tokio::test]
async fn a_base_branch_the_forge_cant_find_reads_unknown() {
    let missing = Forge {
        admin: false,
        summary: None,
        ..Forge::default()
    };
    assert_eq!(merge_state(missing).await.0, "UNKNOWN");
}

/// A name that could climb out of the API path is never sent, so its branch can't be read.
#[tokio::test]
async fn a_base_branch_name_that_cant_go_in_a_path_reads_unknown() {
    for admin in [false, true] {
        let (state, seen) = merge_state(Forge {
            admin,
            base_ref: "a%2Fb",
            rules: json!([{"rule_name":"*","block_on_outdated_branch":true}]),
            ..Forge::default()
        })
        .await;
        assert_eq!(state, "UNKNOWN", "admin: {admin}");
        assert!(
            !seen.iter().any(|path| path.contains("a%2")),
            "admin {admin}: {seen:?}"
        );
    }
}

/// Forgejo reports a deleted base branch with an empty SHA until it closes the PR; an admin's
/// rule list still matches the name.
#[tokio::test]
async fn a_deleted_base_branch_reads_unknown_for_an_admin() {
    let deleted = Forge {
        base_sha: "",
        summary: None,
        branch_compare: None,
        shadow_compare: None,
        ..Forge::default()
    };
    assert_eq!(merge_state(deleted).await.0, "UNKNOWN");
}
