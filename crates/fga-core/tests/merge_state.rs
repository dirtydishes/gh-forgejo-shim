//! The gateway's `mergeStateStatus` reads only what it can tie to the PR's own commits, and reads
//! UNKNOWN, never CLEAN, when the forge can't show it the base branch or whether the head holds
//! the base.
use axum::{
    Json, Router,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use fga_core::forgejo::Forgejo;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const HEAD: &str = "abc123abc123abc123abc123abc123abc123abc1";
const BASE: &str = "def456def456def456def456def456def456def4";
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

/// The one read that decides the behind check, by the PR's recorded base and head SHAs.
fn lacks_read(base: &str) -> String {
    format!(
        "/api/v1/repos/e2e/oracle/commits?sha={base}&not={HEAD}&limit=1&stat=false\
         &verification=false&files=false"
    )
}

/// One open, mergeable PR #1 from `feature` into the base branch, both in `e2e/oracle`.
#[derive(Clone)]
struct Forge {
    admin: bool,
    /// The owner of the head's repository: `e2e` unless the PR comes from a fork.
    head_owner: &'static str,
    /// The head's `ref`: `feature`, or the PR's own ref once the head branch is deleted.
    head_ref: &'static str,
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
    /// What a compare of the branches by name, `compare/{base}...feature`, would list. The
    /// gateway never reads it: the branches may have moved since the PR was read.
    branch_compare: Value,
    /// `commits?sha={base_sha}&not={HEAD}`: the base's commits the head lacks; `None` answers
    /// 404. Any other pair of commits answers that the head lacks one.
    lacks: Option<Value>,
}

impl Default for Forge {
    /// An admin reading a rule that requires `ci` and blocks outdated branches, on a PR whose head
    /// holds the base and passes `ci`: CLEAN.
    fn default() -> Self {
        Self {
            admin: true,
            head_owner: "e2e",
            head_ref: "feature",
            base_ref: "main",
            base_sha: BASE,
            statuses: status("success"),
            shadow_statuses: status("success"),
            rules: json!([{"rule_name":"main","enable_status_check":true,
                "status_check_contexts":["ci"],"block_on_outdated_branch":true}]),
            summary: Some(json!({"name":"main","protected":false,"status_check_contexts":[]})),
            branch_compare: compare(&[(HEAD, &[BASE])]),
            lacks: Some(json!([])),
        }
    }
}

impl Forge {
    fn answer(&self, path: &str, query: &HashMap<String, String>) -> Response {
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
                "head":{"label":"feature","ref":self.head_ref,"sha":HEAD,"repo":head_repo},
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
            "/commits"
                if query.get("sha").map(String::as_str) == Some(self.base_sha)
                    && query.get("not").map(String::as_str) == Some(HEAD) =>
            {
                found(&self.lacks)
            }
            "/commits" => Json(json!([{"sha": LATER}])).into_response(),
            _ if rest == format!("/branches/{}", self.base_ref) => found(&self.summary),
            _ if rest == format!("/compare/{}...feature", self.base_ref) => {
                Json(self.branch_compare.clone()).into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

/// The PR's `mergeStateStatus` and every request the gateway sent, as path and query.
async fn merge_state(forge: Forge) -> (String, Vec<String>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let upstream = Router::new().fallback(move |uri: Uri| {
        record.lock().unwrap().push(
            uri.path_and_query()
                .map_or_else(|| uri.path().to_string(), ToString::to_string),
        );
        let query = url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
        let reply = forge.answer(uri.path(), &query);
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
                r#"{repository(owner:"e2e",name:"oracle"){pullRequest(number:1){
                    mergeStateStatus}}}"#,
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
/// so the UNKNOWN cases below come from what each changes. The admin's outdated-branch rule is
/// settled by one read of the PR's own SHAs, never by a compare of branch names.
#[tokio::test]
async fn a_pr_whose_head_holds_the_base_and_passes_reads_clean() {
    let (state, seen) = merge_state(Forge::default()).await;
    assert_eq!(state, "CLEAN");
    assert!(seen.contains(&lacks_read(BASE)), "{seen:?}");
    assert!(
        !seen.iter().any(|path| path.contains("/compare/")),
        "{seen:?}"
    );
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

/// A base commit the head lacks makes the PR BEHIND under a rule that blocks outdated branches.
#[tokio::test]
async fn a_head_that_lacks_the_base_reads_behind() {
    let (state, seen) = merge_state(Forge {
        lacks: Some(json!([{"sha": BASE}])),
        ..Forge::default()
    })
    .await;
    assert_eq!(state, "BEHIND");
    assert!(seen.contains(&lacks_read(BASE)), "{seen:?}");
}

/// The PR was read with base B. The base branch then moved on to C, built on B, so a compare of
/// the branches lists only the head H, built on C. H holds B, so the PR isn't behind.
#[tokio::test]
async fn a_base_that_moved_on_never_makes_a_head_that_holds_it_read_behind() {
    let moved = Forge {
        branch_compare: compare(&[(HEAD, &[LATER])]),
        ..Forge::default()
    };
    assert_eq!(merge_state(moved).await.0, "CLEAN");
}

/// Forgejo answers 404 when it can't find a commit the read names.
#[tokio::test]
async fn a_head_or_base_the_forge_cant_find_reads_unknown() {
    let missing = Forge {
        lacks: None,
        ..Forge::default()
    };
    assert_eq!(merge_state(missing).await.0, "UNKNOWN");
}

/// A head from another repository reads UNKNOWN under an outdated-branch rule, as it did when this
/// check compared branch names.
#[tokio::test]
async fn a_head_from_a_fork_reads_unknown_under_an_outdated_branch_rule() {
    let (state, seen) = merge_state(Forge {
        head_owner: "fork",
        ..Forge::default()
    })
    .await;
    assert_eq!(state, "UNKNOWN");
    assert!(
        !seen.iter().any(|path| path.contains("/commits?")),
        "{seen:?}"
    );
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

/// A name that could climb out of the API path is never sent. A reader can't read the branch's
/// rule without it, so the state is unknown. An admin matches the rule list by name and settles
/// the rest by SHA, so the name goes in no path.
#[tokio::test]
async fn a_base_branch_name_that_cant_go_in_a_path_is_never_sent() {
    for (admin, expected) in [(false, "UNKNOWN"), (true, "CLEAN")] {
        let (state, seen) = merge_state(Forge {
            admin,
            base_ref: "a%2Fb",
            rules: json!([{"rule_name":"*","block_on_outdated_branch":true}]),
            ..Forge::default()
        })
        .await;
        assert_eq!(state, expected, "admin: {admin}");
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
        lacks: None,
        ..Forge::default()
    };
    assert_eq!(merge_state(deleted).await.0, "UNKNOWN");
}

/// Forgejo still lists a PR whose head branch was deleted, with the saved commit as its head and
/// the PR's own ref in place of the branch, but refuses to merge it. That holds with or without a
/// rule, so the state is UNKNOWN before any check is read.
#[tokio::test]
async fn a_deleted_head_branch_reads_unknown_before_any_check() {
    let (state, seen) = merge_state(Forge {
        admin: false,
        head_ref: "refs/pull/1/head",
        ..Forge::default()
    })
    .await;
    assert_eq!(state, "UNKNOWN");
    assert!(
        !seen.iter().any(|path| path.contains("statuses")),
        "{seen:?}"
    );
}

/// Under a rule that blocks outdated branches too, a deleted head reads UNKNOWN and nothing asks
/// whether it holds the base.
#[tokio::test]
async fn a_deleted_head_branch_reads_unknown_under_an_outdated_branch_rule() {
    let (state, seen) = merge_state(Forge {
        head_ref: "refs/pull/1/head",
        ..Forge::default()
    })
    .await;
    assert_eq!(state, "UNKNOWN");
    assert!(
        !seen.iter().any(|path| path.contains("/commits")),
        "{seen:?}"
    );
}

/// A base branch named like a ref (`heads/main`) names no commit in the behind check, which reads
/// the PR's SHAs, so it reads BEHIND or CLEAN as the commits say.
#[tokio::test]
async fn a_base_branch_named_like_a_ref_is_settled_by_sha() {
    for (lacks, expected) in [(json!([{"sha": BASE}]), "BEHIND"), (json!([]), "CLEAN")] {
        let (state, seen) = merge_state(Forge {
            base_ref: "heads/main",
            rules: json!([{"rule_name":"heads/main","block_on_outdated_branch":true}]),
            lacks: Some(lacks),
            ..Forge::default()
        })
        .await;
        assert_eq!(state, expected);
        assert!(seen.contains(&lacks_read(BASE)), "{seen:?}");
        assert!(
            !seen.iter().any(|path| path.contains("/compare/")),
            "{seen:?}"
        );
    }
}
