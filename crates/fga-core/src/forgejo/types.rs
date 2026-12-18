use super::glob;
use serde::{Deserialize, Deserializer};

/// Go encodes a nil slice as `null`, which `#[serde(default)]` alone rejects.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Deserialize)]
pub struct User {
    pub id: i64,
    pub login: String,
    pub full_name: Option<String>,
    pub html_url: Option<String>,
    pub avatar_url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Repository {
    pub id: i64,
    pub name: String,
    pub full_name: String,
    pub owner: User,
    pub private: bool,
    pub html_url: String,
    pub default_branch: String,
    pub fork: bool,
    pub archived: bool,
    pub permissions: Option<Permissions>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub ssh_url: String,
    /// Set when the repository's issues live in an external tracker; Forgejo then also reports
    /// `has_issues` (`services/convert/repository.go:60-80`).
    #[serde(default)]
    pub external_tracker: Option<serde_json::Value>,
    #[serde(default)]
    pub has_issues: bool,
    #[serde(default)]
    pub has_wiki: bool,
    pub parent: Option<Box<Repository>>,
    #[serde(default)]
    pub default_merge_style: String,
    #[serde(default)]
    pub allow_merge_commits: bool,
    #[serde(default)]
    pub allow_rebase: bool,
    #[serde(default)]
    pub allow_squash_merge: bool,
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
pub struct Permissions {
    pub admin: bool,
    pub push: bool,
    pub pull: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BranchRepository {
    pub name: Option<String>,
    pub owner: User,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Branch {
    pub label: String,
    #[serde(rename = "ref")]
    pub ref_name: String,
    pub sha: String,
    pub repo: Option<BranchRepository>,
}

impl Branch {
    /// The branch name. Forgejo's `ref` becomes `refs/pull/N/head` once the head branch is
    /// deleted, while `label` keeps the name (`services/convert/pull.go:96-106,210-226`); `label`
    /// is empty for AGit PRs.
    pub fn name(&self) -> &str {
        if self.ref_name.starts_with("refs/pull/") && !self.label.is_empty() {
            &self.label
        } else {
            &self.ref_name
        }
    }

    /// Whether the head is a branch that still exists. Forgejo puts the branch name in `ref` only
    /// then (`label` always holds it); an AGit PR, a deleted branch or a deleted fork has
    /// `refs/pull/N/head` there (`services/convert/pull.go:106-110,165-231`). A name starting with
    /// `refs/` can't be told from that placeholder, and one [`named_like_a_ref`] shows the PR's own
    /// ref ([`PullRequest::head_ref_name`]), which gh can't fetch as a branch, so both count as gone.
    pub fn exists(&self) -> bool {
        !self.label.is_empty() && self.ref_name == self.label && !named_like_a_ref(&self.ref_name)
    }

    /// Whether the branch lives in repository `owner/repo`, so a compare there can name it.
    pub fn lives_in(&self, owner: &str, repo: &str) -> bool {
        self.repo.as_ref().is_some_and(|r| {
            r.owner.login.eq_ignore_ascii_case(owner)
                && r.name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(repo))
        })
    }

    pub fn label(&self) -> String {
        match &self.repo {
            Some(repo) => format!("{}:{}", repo.owner.login, self.name()),
            None => self.name().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct PullRequest {
    pub number: i32,
    pub title: String,
    pub state: String,
    pub merged: bool,
    pub draft: bool,
    pub html_url: String,
    pub head: Branch,
    pub base: Branch,
    pub user: User,
    pub merged_at: Option<String>,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub mergeable: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    pub closed_at: Option<String>,
    #[serde(rename = "merged_by", alias = "merge_user")]
    pub merged_by: Option<User>,
    #[serde(default)]
    pub additions: i32,
    #[serde(default)]
    pub deletions: i32,
    #[serde(default)]
    pub changed_files: i32,
    #[serde(default)]
    pub allow_maintainer_edit: bool,
    #[serde(default)]
    pub labels: Vec<Label>,
    pub milestone: Option<Milestone>,
    #[serde(default)]
    pub assignees: Option<Vec<User>>,
    #[serde(default)]
    pub requested_reviewers: Option<Vec<User>>,
    pub requested_reviewers_teams: Option<Vec<RequestedTeam>>,
    /// The merge commit, once merged (`merge_commit_sha`).
    #[serde(default)]
    pub merge_commit_sha: Option<String>,
    /// The commit the head branched from, which the PR's diff starts at.
    #[serde(default)]
    pub merge_base: Option<String>,
}

/// Whether git reads `name`, as the local end of a fetch, as other than the branch of that name: a
/// full ref name, or one of the prefixes git completes with only `refs/` (`heads/main` writes
/// `refs/heads/main`, `tags/v1` a tag, `remotes/origin/main` a remote-tracking branch).
pub fn named_like_a_ref(name: &str) -> bool {
    ["refs/", "heads/", "tags/", "remotes/"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

impl PullRequest {
    /// The head branch name gh is shown: Forgejo's own, except for a branch [`named_like_a_ref`]
    /// (`refs/heads/main`, `heads/main`). gh fetches a PR with no head repository, which such a
    /// branch always is ([`Branch::exists`]), into a local ref named by this, and git reads it as
    /// another ref, so `refs/heads/main` would replace the user's own `main`. Such a PR shows its
    /// own ref `refs/pull/N/head` instead, which no local branch can be; an AGit PR's name is that
    /// already.
    pub fn head_ref_name(&self) -> std::borrow::Cow<'_, str> {
        let name = self.head.name();
        if named_like_a_ref(name) {
            format!("refs/pull/{}/head", self.number).into()
        } else {
            name.into()
        }
    }

    /// Whether `filter`, a branch or `owner:branch`, names this PR's head, by the name gh is shown
    /// or by Forgejo's own.
    pub(super) fn head_matches(&self, filter: &str) -> bool {
        let shown = self.head_ref_name();
        let named = |branch: &str| shown == branch || self.head.name() == branch;
        match filter.split_once(':') {
            Some((owner, branch)) => {
                self.head
                    .label()
                    .split_once(':')
                    .is_some_and(|(login, _)| login.eq_ignore_ascii_case(owner))
                    && named(branch)
            }
            None => named(filter),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CommitStatus {
    pub id: i64,
    pub context: String,
    #[serde(rename = "status")]
    pub state: CommitStatusState,
    pub target_url: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommitStatusState {
    Pending,
    Success,
    Error,
    Failure,
    Warning,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Protection {
    pub rule_name: String,
    pub enable_status_check: bool,
    #[serde(deserialize_with = "null_as_default")]
    pub status_check_contexts: Vec<String>,
    pub required_approvals: i32,
    pub block_on_rejected_reviews: bool,
    pub ignore_stale_approvals: bool,
    pub block_on_official_review_requests: bool,
    pub block_on_outdated_branch: bool,
    /// `;`-separated globs; only the admin rule carries them, not the branch summary.
    #[serde(default)]
    pub protected_file_patterns: String,
    /// Set when only the branch summary was readable: the review and outdated-branch flags above
    /// are unknown, not off.
    #[serde(skip)]
    pub partial: bool,
}

impl Protection {
    /// Whether a merge changing a matching file is refused (`models/git/protected_branch.go:214-227`
    /// splits on `;` and skips blank entries). The gateway can't tell which files a PR changes
    /// that match, so callers treat such a rule as unknown.
    pub fn protects_files(&self) -> bool {
        self.protected_file_patterns
            .split(';')
            .any(|pattern| !pattern.trim().is_empty())
    }

    fn is_plain_name(&self) -> bool {
        !self.rule_name.contains(glob::SYNTAX)
    }

    /// Forgejo v15 `ProtectedBranch.Match` (`models/git/protected_branch.go:81-107`): a plain name
    /// matches under `strings.EqualFold`, i.e. Unicode simple case folding, which is what the
    /// regex `(?i)` flag implements; a glob uses `/` as separator; an invalid glob matches
    /// literally.
    pub fn matches_branch(&self, branch: &str) -> bool {
        if self.is_plain_name() {
            let name = format!("(?i)\\A{}\\z", regex::escape(&self.rule_name));
            return regex::Regex::new(&name).is_ok_and(|name| name.is_match(branch));
        }
        glob::compile(&self.rule_name, Some('/'))
            .map_or(self.rule_name == branch, |glob| glob.is_match(branch))
    }

    /// The rule Forgejo applies to `branch`: plain names before globs, then creation order, which
    /// is the API's order (`models/git/protected_branch_list.go:18-44`).
    pub fn for_branch(mut rules: Vec<Protection>, branch: &str) -> Option<Protection> {
        rules.sort_by_key(|rule| !rule.is_plain_name());
        rules.into_iter().find(|rule| rule.matches_branch(branch))
    }

    /// Whether Forgejo's merge gate reads reviews under this rule (`models/issues/pull.go:901-952`).
    pub fn gates_reviews(&self) -> bool {
        self.required_approvals > 0
            || self.block_on_rejected_reviews
            || self.block_on_official_review_requests
    }

    /// Required status contexts are separator-free globs; an invalid one never matches
    /// (`services/pull/commit_status.go:28-41`).
    pub fn required_contexts(&self) -> Vec<regex::Regex> {
        if !self.enable_status_check {
            return Vec::new();
        }
        self.status_check_contexts
            .iter()
            .filter_map(|pattern| glob::compile(pattern, None))
            .collect()
    }
}

/// The effective rule as `GET /branches/{name}` summarizes it for anyone who can read code
/// (`services/convert/convert.go:58-112`). It omits the review and outdated-branch flags, and the
/// rule's name unless the caller is a repository admin.
#[derive(Debug, Deserialize)]
pub struct BranchSummary {
    #[serde(default)]
    pub protected: bool,
    #[serde(default)]
    pub required_approvals: i32,
    #[serde(default)]
    pub enable_status_check: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub status_check_contexts: Vec<String>,
    /// Whether the caller may merge into the branch: code write access, or the rule's merge
    /// allowlist when it has one, as Forgejo's own merge and auto-merge checks decide
    /// (`IsUserAllowedToMerge`, Forgejo v15.0.0 `services/pull/merge.go`).
    #[serde(default)]
    pub user_can_merge: bool,
}

impl BranchSummary {
    /// The effective rule as far as the summary shows it, or `None` when the branch is
    /// unprotected. It is `partial`: the flags the summary omits are unknown, not off.
    pub fn protection(self) -> Option<Protection> {
        if !self.protected {
            return None;
        }
        Some(Protection {
            enable_status_check: self.enable_status_check,
            status_check_contexts: self.status_check_contexts,
            required_approvals: self.required_approvals,
            partial: true,
            ..Protection::default()
        })
    }
}

/// A code comment in a review (`modules/structs/pull_review.go` PullReviewComment).
#[derive(Clone, Debug, Deserialize)]
pub struct ReviewComment {
    pub id: i64,
    pub body: String,
    pub user: Option<User>,
    pub resolver: Option<User>,
    pub pull_request_review_id: i64,
    pub created_at: String,
    pub path: String,
    /// The diff around the comment as the reviewer saw it, ending on the commented line.
    pub diff_hunk: String,
    /// The new-side line, or 0 when the comment is on the old side.
    pub position: u64,
    /// The old-side line, or 0 when the comment is on the new side.
    pub original_position: u64,
    pub html_url: String,
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl ReviewComment {
    /// Forgejo's own signed line: negative on the old side (`services/convert/pull_review.go:99-103`).
    pub fn line(&self) -> i64 {
        if self.original_position > 0 {
            -(self.original_position as i64)
        } else {
            self.position as i64
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Review {
    pub id: i64,
    /// Null for a team review request (`models/issues/review.go:175-189`).
    pub user: Option<User>,
    pub body: String,
    pub state: String,
    pub submitted_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub html_url: String,
    /// The PR's own page, under Forgejo's root URL (`HTMLPullURL`).
    #[serde(default)]
    pub pull_request_url: String,
    /// Code comments in the review (`CodeCommentsCount`); absent from older fixtures.
    #[serde(default)]
    pub comments_count: Option<i64>,
    pub commit_id: String,
    #[serde(default)]
    pub dismissed: bool,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub official: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Label {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub color: String,
}
/// The labels a repository offers ([`Session::labels`]).
pub struct Labels {
    pub labels: Vec<Label>,
    /// The token can't read the organization's labels, so some may be missing.
    pub organization_hidden: bool,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Milestone {
    pub id: i64,
    pub title: String,
    pub description: Option<String>,
    pub due_on: Option<String>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Comment {
    pub id: i64,
    pub user: User,
    pub body: String,
    pub created_at: String,
    pub html_url: String,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TimelineEvent {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub created_at: String,
    pub user: User,
    /// For a cross-reference, what resolving it does: `closes`, `reopens`, `neutered` (the keyword
    /// was edited away) or `none` (`modules/references/references.go:54-59`).
    #[serde(default)]
    pub ref_action: String,
    /// For a cross-reference, the issue or PR it was made from.
    #[serde(default)]
    pub ref_issue: Option<RefIssue>,
    /// The event's text. A `label` event's is `1` when the label was added and empty when it was
    /// removed (`models/issues/issue_label.go`, `newIssueLabel` and `deleteIssueLabel`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub body: String,
    /// A `label` event's label.
    #[serde(default)]
    pub label: Option<Label>,
    /// An `assignees` event's user, and whether it took them off the issue.
    #[serde(default)]
    pub assignee: Option<User>,
    #[serde(default)]
    pub removed_assignee: bool,
    /// A `change_title` event's titles.
    #[serde(default, deserialize_with = "null_as_default")]
    pub old_title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub new_title: String,
    /// A `dismiss_review` event's review, whose dismissal message is the event's `body`
    /// (`services/pull/review.go`, `DismissReview`); 0 on other events.
    #[serde(default)]
    pub review_id: i64,
}
/// One person's reaction to an issue or a comment. Forgejo's `content` is the reaction's name, such
/// as `+1` or `heart`, from the forge's `ALLOWED_REACTIONS`.
#[derive(Clone, Debug, Deserialize)]
pub struct Reaction {
    pub user: User,
    pub content: String,
}
#[derive(Clone, Debug, Deserialize)]
pub struct RefIssue {
    pub number: i32,
    pub state: String,
    pub pull_request: Option<serde_json::Value>,
    pub repository: Option<IssueRepository>,
}
/// Forgejo's `RepositoryMeta`: the owner is a login.
#[derive(Clone, Debug, Deserialize)]
pub struct IssueRepository {
    pub name: String,
    pub owner: String,
}
#[derive(Clone, Debug, Deserialize)]
pub struct PullCommit {
    pub sha: String,
    pub commit: CommitMetadata,
    pub author: Option<User>,
    #[serde(default)]
    pub committer: Option<User>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub parents: Vec<CommitParent>,
    #[serde(default)]
    pub html_url: String,
}
#[derive(Clone, Debug, Deserialize)]
pub struct CommitMetadata {
    pub message: String,
    pub author: CommitAuthor,
    pub committer: CommitAuthor,
}
#[derive(Clone, Debug, Deserialize)]
pub struct CommitAuthor {
    pub name: String,
    pub email: String,
    pub date: String,
}

/// A file a pull request or a comparison changes (`modules/structs/pull.go` ChangedFile). A
/// comparison's files carry no line counts.
#[derive(Clone, Debug, Deserialize)]
pub struct ChangedFile {
    pub filename: String,
    #[serde(default)]
    pub previous_filename: Option<String>,
    /// `added`, `deleted` or `removed`, `modified` or `changed`, `renamed`, `copied`.
    pub status: String,
    #[serde(default)]
    pub additions: Option<i64>,
    #[serde(default)]
    pub deletions: Option<i64>,
    /// The file's page and raw bytes at the head, under Forgejo's root URL.
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub raw_url: Option<String>,
}

/// Commits reachable from a head and not from a base, newest first, and the files they change
/// (`modules/structs/repo_compare.go`). It names no merge base.
#[derive(Clone, Debug, Deserialize)]
pub struct Comparison {
    pub total_commits: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub commits: Vec<GitCommit>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub files: Vec<ChangedFile>,
}
/// A commit as `/git/commits/{sha}` and `/compare` give it (`modules/structs/repo_commit.go`).
#[derive(Clone, Debug, Deserialize)]
pub struct GitCommit {
    pub sha: String,
    pub commit: CommitMetadata,
    pub author: Option<User>,
    pub committer: Option<User>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub parents: Vec<CommitParent>,
    #[serde(default)]
    pub html_url: String,
}
impl From<GitCommit> for PullCommit {
    fn from(c: GitCommit) -> Self {
        Self {
            sha: c.sha,
            commit: c.commit,
            author: c.author,
            committer: c.committer,
            parents: c.parents,
            html_url: c.html_url,
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
pub struct CommitParent {
    pub sha: String,
}

/// One entry of `/contents/{path}` (`modules/structs/repo_file.go` ContentsResponse). A file's
/// `content` is base64.
#[derive(Clone, Debug, Deserialize)]
pub struct Contents {
    #[serde(rename = "type")]
    pub kind: String,
    pub size: u64,
    #[serde(default)]
    pub content: Option<String>,
    /// A symlink's target.
    #[serde(default)]
    pub target: Option<String>,
    pub sha: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RequestedTeam {
    pub name: String,
    pub organization: TeamOrganization,
}
#[derive(Clone, Debug, Deserialize)]
pub struct TeamOrganization {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Issue {
    pub id: i64,
    pub number: i32,
    pub title: String,
    pub body: Option<String>,
    pub state: String,
    pub html_url: String,
    pub user: User,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
    #[serde(default)]
    pub labels: Vec<Label>,
    pub assignees: Option<Vec<User>>,
    pub milestone: Option<Milestone>,
    #[serde(default)]
    pub is_locked: bool,
    pub pull_request: Option<serde_json::Value>,
    /// Non-zero while the issue is pinned (`services/convert/issue.go:57`).
    #[serde(default)]
    pub pin_order: i32,
}
