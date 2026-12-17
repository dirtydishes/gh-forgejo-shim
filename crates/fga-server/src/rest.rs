use crate::{AppState, Host, rest_error};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header::LOCATION},
    response::{IntoResponse, Response},
};
use fga_core::{
    forgejo::{CreatePull, Error, PullRequest, Session, WriteError},
    map,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub async fn root(Extension(host): Extension<Arc<Host>>) -> impl IntoResponse {
    let public = host.public_url.as_str().trim_end_matches('/');
    (
        [
            ("x-oauth-scopes", "repo, read:org, workflow"),
            ("x-github-media-type", "github.v3; format=json"),
        ],
        Json(
            json!({"current_user_url": format!("{public}/api/v3/user"), "repository_url": format!("{public}/api/v3/repos/{{owner}}/{{repo}}") }),
        ),
    )
}

pub async fn meta(State(state): State<AppState>) -> impl IntoResponse {
    Json(json!({"installed_version": state.ghes_version}))
}

/// Forgejo has no rate-limit API and the gateway sets no limits of its own, so `rate_limit`
/// answers GitHub's overview with GitHub's per-user ceilings and nothing used: `core` and `graphql`
/// per hour, `search` and `code_search` per minute, each renewing when its window would.
/// A script that paces itself by `remaining` never waits.
pub async fn rate_limit() -> impl IntoResponse {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let budget = |limit: u32, window: u64| json!({"limit": limit, "used": 0, "remaining": limit, "reset": now + window});
    Json(json!({
        "resources": {
            "core": budget(5000, 3600),
            "graphql": budget(5000, 3600),
            "search": budget(30, 60),
            "code_search": budget(10, 60),
        },
        "rate": budget(5000, 3600),
    }))
}

pub async fn user(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
) -> impl IntoResponse {
    Json(map::user(&session.viewer, &host.public_url))
}

/// `gh pr merge --delete-branch` deletes the head branch through Forgejo. gh reads 404 and 422 as
/// "already deleted", so only a branch known to be absent gets GitHub's 422; a refusal (default
/// or protected branch, no write access, a 404 that doesn't name the branch) keeps its own code, a
/// name the gateway won't send is a 400, and anything but Forgejo's 204 is a 502.
pub async fn delete_branch(
    Extension(session): Extension<Session>,
    Path((owner, repo, reference)): Path<(String, String, String)>,
) -> Response {
    // gh escapes `heads/{branch}` as one segment (`safeurl.JoinPath` in `api.BranchDeleteRemote`),
    // so the route takes the whole ref, decoded. Only branches are served.
    let Some(branch) = reference.strip_prefix("heads/") else {
        return rest_error(Error::NotFound);
    };
    match session.delete_branch(&owner, &repo, branch).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(WriteError::Transport(Error::NotFound)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"message": "Reference does not exist",
                "documentation_url": "https://docs.github.com/rest/git/refs#delete-a-reference"})),
        )
            .into_response(),
        Err(WriteError::Transport(error)) => rest_error(error),
        Err(error @ WriteError::UnsendableBranch) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"message": error.to_string()})),
        )
            .into_response(),
        Err(_) => rest_error(Error::Upstream),
    }
}

pub async fn repository(
    Extension(session): Extension<Session>,
    Path((owner, name)): Path<(String, String)>,
) -> Response {
    let result = async {
        let repo = session.repository(&owner, &name).await?;
        let owner_type = session.owner_type(&repo.owner.login).await?;
        Ok(Json(map::repository(&repo, owner_type)).into_response())
    }
    .await;
    result.unwrap_or_else(rest_error)
}

#[derive(Default, Deserialize)]
pub struct PullsQuery {
    head: Option<String>,
    state: Option<String>,
    per_page: Option<usize>,
    page: Option<usize>,
}

pub async fn pulls(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
    Path((owner, name)): Path<(String, String)>,
    query: Result<Query<PullsQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return invalid_query();
    };
    let filter = query.state.as_deref().unwrap_or("open");
    let per_page = query.per_page.unwrap_or(30).clamp(1, 100);
    let page = query.page.unwrap_or(1);
    if !matches!(filter, "open" | "closed" | "all") || page == 0 {
        return invalid_query();
    }
    let pulls = match session
        .pull_requests(&owner, &name, filter, query.head.as_deref(), None)
        .await
    {
        Ok(pulls) => pulls,
        Err(error) => return rest_error(error),
    };
    let items = pulls
        .iter()
        .map(|pr| map::pull_request(pr, &host.wip_prefixes))
        .collect();
    let head: Vec<(&str, &str)> = query.head.iter().map(|h| ("head", h.as_str())).collect();
    paged(
        &host,
        &["repos", &owner, &name, "pulls"],
        &[("state", filter)],
        &head,
        per_page,
        page,
        items,
    )
}

/// GitHub's paging parameters: `per_page` items (30 unless asked, at most 100) from `page`,
/// counted from 1.
#[derive(Default, Deserialize)]
pub struct Paging {
    per_page: Option<usize>,
    page: Option<usize>,
}
impl Paging {
    /// `(per_page, page)`, or `None` for page 0.
    pub fn resolve(&self) -> Option<(usize, usize)> {
        let page = self.page.unwrap_or(1);
        (page > 0).then(|| (self.per_page.unwrap_or(30).clamp(1, 100), page))
    }
}

/// One page of `items` under `/api/v3/{segments}`, with GitHub's `Link` header when there is more
/// than one page. Each link keeps the `before` and `after` query parameters around `per_page` and
/// `page`.
pub(crate) fn paged(
    host: &Host,
    segments: &[&str],
    before: &[(&str, &str)],
    after: &[(&str, &str)],
    per_page: usize,
    page: usize,
    items: Vec<serde_json::Value>,
) -> Response {
    let last = items.len().div_ceil(per_page).max(1);
    let start = (page - 1).saturating_mul(per_page);
    let body: Vec<_> = items.into_iter().skip(start).take(per_page).collect();
    let mut headers = HeaderMap::new();
    if last > 1 {
        let mut url = host.public_url.clone();
        url.path_segments_mut()
            .expect("validated base URL")
            .pop_if_empty()
            .extend(["api", "v3"])
            .extend(segments);
        let mut links = Vec::new();
        for (rel, number) in [
            ("next", page.checked_add(1).filter(|_| page < last)),
            ("prev", page.checked_sub(1).filter(|n| *n > 0)),
            ("last", Some(last)),
            ("first", Some(1)),
        ] {
            if let Some(number) = number {
                url.set_query(None);
                let mut pairs = url.query_pairs_mut();
                pairs.extend_pairs(before);
                pairs
                    .append_pair("per_page", &per_page.to_string())
                    .append_pair("page", &number.to_string());
                pairs.extend_pairs(after);
                drop(pairs);
                links.push(format!("<{url}>; rel=\"{rel}\""));
            }
        }
        headers.insert(
            "link",
            links.join(", ").parse().expect("URL is a valid header"),
        );
    }
    (headers, Json(body)).into_response()
}

pub(crate) fn invalid_query() -> Response {
    (
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"message": "Validation Failed"})),
    )
        .into_response()
}

// gh pr status reads this REST resource for its mergeability detail; gh pr diff asks for it as a
// diff, and `--patch` as a patch.
pub async fn pull(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
    Path((owner, repo, number)): Path<(String, String, i32)>,
    headers: HeaderMap,
) -> Response {
    let accepts = |media: &[&str]| {
        headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|v| media.iter().any(|m| v.trim().starts_with(m)))
            })
    };
    let raw = if accepts(&[
        "application/vnd.github.v3.diff",
        "application/vnd.github.diff",
    ]) {
        Some("diff")
    } else if accepts(&[
        "application/vnd.github.v3.patch",
        "application/vnd.github.patch",
    ]) {
        Some("patch")
    } else {
        None
    };
    if let Some(kind) = raw {
        return match session
            .text(
                &["repos", &owner, &repo, "pulls", &format!("{number}.{kind}")],
                &[],
            )
            .await
        {
            Ok(text) => ([("content-type", "text/plain; charset=utf-8")], text).into_response(),
            Err(e) => rest_error(e),
        };
    }
    match session.pull_request(&owner, &repo, number).await {
        Ok(pr) => Json(rest_pull(&host, &pr)).into_response(),
        Err(e) => rest_error(e),
    }
}

/// A pull request as `GET /repos/{o}/{r}/pulls/{n}` gives it.
fn rest_pull(host: &Host, pr: &PullRequest) -> Value {
    let mut value = map::pull_request(pr, &host.wip_prefixes);
    // MAPPING §2: Forgejo's false never proves a conflict, so REST reports null, not false.
    let mergeable = map::mergeable(pr) == map::MergeableState::Mergeable;
    value["mergeable"] = json!(mergeable.then_some(true));
    value
}

const CREATE_PULL_DOCS: &str = "https://docs.github.com/rest/pulls/pulls#create-a-pull-request";

/// GitHub's body for `POST /repos/{o}/{r}/pulls`. T3 Code sends `base`, `head`, `title`, `body`,
/// `maintainer_can_modify` and, for a draft, `draft`.
#[derive(Deserialize)]
pub struct NewPull {
    title: Option<String>,
    body: Option<String>,
    head: Option<String>,
    base: Option<String>,
    head_repo: Option<String>,
    draft: Option<bool>,
    maintainer_can_modify: Option<bool>,
    issue: Option<Value>,
}

/// GitHub's 422 for a create it refuses, with `errors` saying why.
fn refused(errors: Value) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"message": "Validation Failed", "errors": errors,
            "documentation_url": CREATE_PULL_DOCS})),
    )
        .into_response()
}

fn refused_because(message: impl std::fmt::Display) -> Response {
    refused(json!([{"resource": "PullRequest", "code": "custom", "message": message.to_string()}]))
}

fn invalid(field: &str) -> Response {
    refused(json!([{"resource": "PullRequest", "code": "invalid", "field": field}]))
}

fn archived() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"message": WriteError::Archived.to_string(),
            "documentation_url": CREATE_PULL_DOCS})),
    )
        .into_response()
}

// Generic revision lookup can prefer a tag to a branch of the same name.
// Forgejo creates pull requests from branches, so compare their tips directly.
async fn branch_tip(
    session: &Session,
    owner: &str,
    repo: &str,
    branch: &str,
) -> Result<String, Error> {
    if !fga_core::forgejo::is_ref_name(branch) {
        return Err(Error::NotFound);
    }
    #[derive(Deserialize)]
    struct Tip {
        id: String,
    }
    #[derive(Deserialize)]
    struct Branch {
        commit: Tip,
    }
    let mut path = vec!["repos", owner, repo, "branches"];
    path.extend(branch.split('/'));
    let branch: Branch = session.get(&path, &[]).await?;
    Ok(branch.commit.id)
}

/// `POST /repos/{o}/{r}/pulls`, the create T3 Code sends. It maps the request as GraphQL's
/// `createPullRequest` does: the title and body get back the Forgejo links of any gateway image
/// links, a draft's title gets the WIP prefix, `head` may be `owner:branch` for a fork, and a fork
/// gets maintainer edits unless `maintainer_can_modify` is false. A repository the token can't read
/// is GitHub's 404 and an archived one its 403, before anything else. Missing or unknown branches,
/// a head with no commits beyond its base, and a duplicate are GitHub's 422.
/// The create goes to Forgejo at most once, and once Forgejo has created the pull request the
/// answer is 201 with the pull request as a REST read gives it.
pub async fn create_pull(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
    Path((owner, name)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Response {
    // GitHub reads the body as JSON whatever its `Content-Type`.
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({"message": "Problems parsing JSON", "documentation_url": CREATE_PULL_DOCS}),
            ),
        )
            .into_response();
    };
    let repository = match session.repository(&owner, &name).await {
        Ok(repository) => repository,
        Err(error) => return rest_error(error),
    };
    if repository.archived {
        return archived();
    }
    let Ok(new) = serde_json::from_value::<NewPull>(request) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"message": "Invalid request.", "documentation_url": CREATE_PULL_DOCS})),
        )
            .into_response();
    };
    // GitHub can turn an issue into a pull request; Forgejo can't.
    if new.issue.is_some() {
        return invalid("issue");
    }
    let given = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
    let (title, head, base) = (given(new.title), given(new.head), given(new.base));
    let missing: Vec<Value> = [("title", &title), ("head", &head), ("base", &base)]
        .into_iter()
        .filter(|(_, value)| value.is_none())
        .map(|(field, _)| json!({"resource": "PullRequest", "code": "missing_field", "field": field}))
        .collect();
    let (Some(title), Some(head), Some(base)) = (title, head, base) else {
        return refused(Value::Array(missing));
    };
    // `branch` or `owner:branch`, as Forgejo reads it (`parseCompareInfo`).
    let (head_owner, head_branch) = match head.split_once(':') {
        Some((owner, branch)) => (Some(owner), branch),
        None => (None, head.as_str()),
    };
    if head_branch.is_empty() || head_branch.contains(':') || head_owner == Some("") {
        return invalid("head");
    }
    let same_repository = head_owner.is_none_or(|head| head.eq_ignore_ascii_case(&owner));
    // `head_repo` names another repository of the same owner, which Forgejo can't take a head
    // from: an owner can't fork its own repository.
    if same_repository
        && new
            .head_repo
            .as_deref()
            .is_some_and(|head_repo| !head_repo.eq_ignore_ascii_case(&repository.name))
    {
        return invalid("head_repo");
    }
    let restore = |text: &str| match &host.media {
        Some(media) => media.restore_markdown(text, &session, &host.public_url),
        None => Ok(text.to_owned()),
    };
    let title = match restore(&title) {
        Ok(title) => title,
        Err(error) => return refused_because(error),
    };
    let title = if new.draft == Some(true) {
        match host.wip_prefixes.draft_title(&title) {
            Some(title) => title,
            None => return refused_because("Drafts require a configured WIP prefix"),
        }
    } else {
        title
    };
    let body = match restore(new.body.as_deref().unwrap_or("")) {
        Ok(body) => body,
        Err(error) => return refused_because(error),
    };
    // Forgejo can create an empty pull request. Check for commits beyond the base first.
    let base_commit = match branch_tip(&session, &owner, &name, &base).await {
        Ok(commit) => commit,
        Err(Error::NotFound) => return invalid("base"),
        Err(error) => return rest_error(error),
    };
    // Forgejo selects a fork by owner, not by the base repository's name.
    // Read the base's forks rather than following a redirect from a guessed name.
    let source_name;
    let (user, repo) = if let Some(user) = head_owner.filter(|_| !same_repository) {
        #[derive(Deserialize)]
        struct ForkOwner {
            login: String,
        }
        #[derive(Deserialize)]
        struct Fork {
            owner: ForkOwner,
            name: String,
        }
        let forks: Vec<Fork> = match session.pages(&["repos", &owner, &name, "forks"], &[]).await {
            Ok(forks) => forks,
            Err(error) => return rest_error(error),
        };
        // Forgejo also accepts a pull from the upstream repository into its fork.
        let Some(found) = forks
            .into_iter()
            .find(|f| f.owner.login.eq_ignore_ascii_case(user))
            .map(|f| f.name)
            .or_else(|| {
                repository
                    .parent
                    .as_ref()
                    .filter(|p| p.owner.login.eq_ignore_ascii_case(user))
                    .map(|p| p.name.clone())
            })
        else {
            return invalid("head");
        };
        source_name = found;
        if new
            .head_repo
            .as_deref()
            .is_some_and(|r| !r.eq_ignore_ascii_case(&source_name))
        {
            return invalid("head_repo");
        }
        (user, source_name.as_str())
    } else {
        (owner.as_str(), name.as_str())
    };
    {
        let head_commit = match branch_tip(&session, user, repo, head_branch).await {
            Ok(commit) => commit,
            Err(Error::NotFound) => return invalid("head"),
            Err(error) => return rest_error(error),
        };
        let ahead = if head_commit == base_commit {
            Some(0)
        } else {
            match session
                .commits_missing_from(&owner, &name, &head_commit, &base_commit)
                .await
            {
                Ok(ahead) => ahead,
                // Unknown: let Forgejo decide.
                Err(Error::NotFound) => None,
                Err(error) => return rest_error(error),
            }
        };
        if ahead == Some(0) {
            return refused_because(format!("No commits between {base} and {head}"));
        }
    }
    let opened = session
        .open_pull(
            &owner,
            &name,
            &repository,
            CreatePull {
                base: &base,
                head: &head,
                title: &title,
                body: &body,
            },
            new.maintainer_can_modify.unwrap_or(true),
        )
        .await;
    match opened {
        Ok(opened) => {
            let location = map::api_url(
                &host.public_url,
                &owner,
                &name,
                &["pulls", &opened.pull.number.to_string()],
            );
            (
                StatusCode::CREATED,
                [(LOCATION, location.to_string())],
                Json(rest_pull(&host, &opened.pull)),
            )
                .into_response()
        }
        Err(WriteError::Archived) => archived(),
        // A resolved commit need not be a branch. Forgejo also returns 404 when
        // pull requests are disabled, so the response cannot identify a bad field.
        Err(WriteError::Transport(Error::NotFound)) => refused(json!([])),
        Err(WriteError::Transport(error)) => rest_error(error),
        Err(error @ (WriteError::PullExists(_) | WriteError::NoCommits { .. })) => {
            refused_because(error)
        }
        // Any other refusal of the input, such as a head repository the user can't read.
        Err(_) => refused(json!([])),
    }
}

/// GitHub's combined status for a commit, from Forgejo's statuses through the same mapping as
/// GraphQL's `statusCheckRollup`. Pagination parameters are accepted; every status is returned.
pub async fn commit_status(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
    Path((owner, repo, sha)): Path<(String, String, String)>,
) -> Response {
    let result = async {
        let statuses = session.statuses(&owner, &repo, &sha).await?;
        let checks = map::checks(&statuses, &owner, &repo, &host.public_url);
        Ok(Json(map::combined_status(&checks, &sha)).into_response())
    }
    .await;
    result.unwrap_or_else(rest_error)
}

/// GitHub's check runs for a commit: Forgejo Actions jobs, from the same mapping.
pub async fn check_runs(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
    Path((owner, repo, sha)): Path<(String, String, String)>,
) -> Response {
    let result = async {
        let statuses = session.statuses(&owner, &repo, &sha).await?;
        let checks = map::checks(&statuses, &owner, &repo, &host.public_url);
        Ok(Json(map::check_runs(&checks, &sha)).into_response())
    }
    .await;
    result.unwrap_or_else(rest_error)
}

pub async fn commit_pulls(
    Extension(host): Extension<Arc<Host>>,
    Extension(session): Extension<Session>,
    Path((owner, repo, sha)): Path<(String, String, String)>,
) -> Response {
    let result = async {
        let mut pulls = session
            .pull_requests(&owner, &repo, "all", None, None)
            .await?;
        pulls.retain(|p| p.head.sha == sha);
        // Forgejo's singular route also knows merged commits. Preserve additional
        // open PRs sharing the head, which that route alone cannot represent.
        match session
            .get::<serde_json::Value>(&["repos", &owner, &repo, "commits", &sha, "pull"], &[])
            .await
        {
            Ok(value) => {
                let pr: fga_core::forgejo::PullRequest = serde_json::from_value(value)
                    .map_err(|_| fga_core::forgejo::Error::Upstream)?;
                if !pulls.iter().any(|p| p.number == pr.number) {
                    pulls.push(pr);
                }
            }
            Err(fga_core::forgejo::Error::NotFound) if pulls.is_empty() => {
                session
                    .get::<serde_json::Value>(
                        &["repos", &owner, &repo, "git", "commits", &sha],
                        &[],
                    )
                    .await?;
            }
            Err(fga_core::forgejo::Error::NotFound) => {}
            Err(e) => return Err(e),
        }
        pulls.sort_by_key(|p| p.number);
        Ok(Json(
            pulls
                .iter()
                .map(|p| map::pull_request(p, &host.wip_prefixes))
                .collect::<Vec<_>>(),
        )
        .into_response())
    }
    .await;
    result.unwrap_or_else(rest_error)
}

pub async fn readme(
    Extension(session): Extension<Session>,
    Path((owner, repo)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let entries = session
            .get::<serde_json::Value>(&["repos", &owner, &repo, "contents"], &[])
            .await?;
        let entries = entries
            .as_array()
            .ok_or(fga_core::forgejo::Error::Upstream)?;
        let entry = entries
            .iter()
            .find(|e| {
                e["type"] == "file"
                    && e["name"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case("README.md"))
            })
            .or_else(|| {
                entries.iter().find(|e| {
                    e["type"] == "file"
                        && e["name"]
                            .as_str()
                            .is_some_and(|name| name.eq_ignore_ascii_case("README"))
                })
            })
            .ok_or(fga_core::forgejo::Error::NotFound)?;
        let path = entry["path"]
            .as_str()
            .ok_or(fga_core::forgejo::Error::Upstream)?;
        let value = session
            .get::<serde_json::Value>(&["repos", &owner, &repo, "contents", path], &[])
            .await?;
        if headers
            .get("accept")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| h.contains("raw"))
        {
            Ok((
                [("content-type", "text/plain; charset=utf-8")],
                session.file_text(&owner, &repo, path).await?,
            )
                .into_response())
        } else {
            Ok(Json(value).into_response())
        }
    }
    .await;
    result.unwrap_or_else(rest_error)
}
