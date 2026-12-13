use super::*;
use crate::{forgejo, forgejo::Session, ids::node_id, map};
use async_graphql::{
    Context, Enum, ID, Interface, Object, Scalar, ScalarType, SimpleObject, Union, Value,
};

macro_rules! string_scalar {
    ($rust:ident, $name:literal) => {
        #[derive(Clone)]
        pub struct $rust(pub String);
        #[Scalar(name = $name)]
        impl ScalarType for $rust {
            fn parse(value: Value) -> async_graphql::InputValueResult<Self> {
                match value {
                    Value::String(s) => Ok(Self(s)),
                    other => Err(async_graphql::InputValueError::expected_type(other)),
                }
            }
            fn to_value(&self) -> Value {
                Value::String(self.0.clone())
            }
        }
    };
}
string_scalar!(Uri, "URI");
string_scalar!(GitSshRemote, "GitSSHRemote");
string_scalar!(DateTime, "DateTime");
string_scalar!(GitObjectId, "GitObjectID");
string_scalar!(BigInt, "BigInt");
string_scalar!(Html, "HTML");

#[derive(Clone, Interface)]
#[graphql(
    field(name = "login", ty = "String"),
    field(
        name = "avatar_url",
        ty = "Uri",
        arg(name = "size", ty = "Option<i32>")
    )
)]
pub enum Actor {
    User(User),
    Bot(Bot),
}
#[derive(Clone, Interface)]
#[graphql(field(name = "id", ty = "ID"), field(name = "login", ty = "String"))]
pub enum RepositoryOwner {
    User(User),
    Organization(Organization),
}
#[derive(Clone)]
pub struct User(pub forgejo::User);
#[Object]
impl User {
    async fn login(&self) -> String {
        self.0.login.clone()
    }
    async fn id(&self) -> ID {
        ID(node_id("User", "", self.0.id))
    }
    async fn name(&self) -> Option<String> {
        self.0.full_name.clone().filter(|s| !s.is_empty())
    }
    async fn database_id(&self) -> Option<i32> {
        i32::try_from(self.0.id).ok()
    }
    /// Forgejo's avatar at its own size; clients render whatever URL they get.
    async fn avatar_url(&self, _size: Option<i32>) -> Uri {
        Uri(self.0.avatar_url.clone())
    }
}
#[derive(Clone)]
pub struct Bot(pub forgejo::User);
#[Object]
impl Bot {
    async fn login(&self) -> String {
        self.0.login.clone()
    }
    async fn avatar_url(&self, _size: Option<i32>) -> Uri {
        Uri(self.0.avatar_url.clone())
    }
}

/// Whether a review belongs in GitHub's lists: review requests are reviews in Forgejo, and Forgejo
/// shows site admins other users' pending reviews, which GitHub shows no one
/// (`services/convert/pull_review.go:74-77`).
pub(super) fn listed(review: &forgejo::Review, viewer: &str) -> bool {
    crate::map::listed(review, viewer)
}

/// Whether the viewer may write to the repository, which is what lets them edit or close others'
/// pull requests and comments. Forgejo checks write access to its pull request or issue unit, but
/// its API reports only code access, which stands in for both (MAPPING §7).
pub(super) async fn viewer_can_write(
    ctx: &Context<'_>,
    owner: &str,
    repo: &str,
) -> async_graphql::Result<bool> {
    let repository = ctx
        .data_unchecked::<Session>()
        .repository(owner, repo)
        .await
        .map_err(error)?;
    Ok(repository.permissions.is_some_and(|p| p.admin || p.push))
}
/// Whether the viewer may change something in the repository: its author, or a writer, and no one
/// in an archived repository, where GitHub reports every write flag false and Forgejo's web UI
/// refuses these writes. Forgejo v15's API guards only comment create and edit there.
pub(super) async fn viewer_may_change(
    ctx: &Context<'_>,
    owner: &str,
    repo: &str,
    author: bool,
) -> async_graphql::Result<bool> {
    let repository = ctx
        .data_unchecked::<Session>()
        .repository(owner, repo)
        .await
        .map_err(error)?;
    Ok(!repository.archived
        && (author || repository.permissions.is_some_and(|p| p.admin || p.push)))
}
#[derive(Clone)]
pub struct Organization {
    pub id: i64,
    pub login: String,
}
impl From<forgejo::User> for Organization {
    fn from(user: forgejo::User) -> Self {
        Self {
            id: user.id,
            login: user.login,
        }
    }
}
#[Object]
impl Organization {
    async fn id(&self) -> ID {
        ID(node_id("Organization", "", self.id))
    }
    async fn login(&self) -> String {
        self.login.clone()
    }
}
#[derive(Clone, SimpleObject)]
#[graphql(complex)]
pub struct Team {
    pub name: String,
    pub slug: String,
    pub organization: Organization,
}
#[async_graphql::ComplexObject]
impl Team {
    async fn combined_slug(&self) -> String {
        format!("{}/{}", self.organization.login, self.slug)
    }
    /// Forgejo teams have no avatar.
    async fn avatar_url(
        &self,
        #[graphql(default_with = "Some(400)")] size: Option<i32>,
    ) -> Option<Uri> {
        let _ = size;
        None
    }
}
#[derive(Clone, Union)]
pub enum RequestedReviewer {
    User(User),
    Bot(Bot),
    Team(Team),
}
#[derive(Clone, SimpleObject)]
pub struct ReviewRequest {
    pub requested_reviewer: Option<RequestedReviewer>,
}

#[derive(SimpleObject)]
pub struct Label {
    pub id: ID,
    pub name: String,
    pub description: Option<String>,
    pub color: String,
}
impl Label {
    /// A label as read through `owner/repo`, which its ID names, so a mutation can check that it
    /// belongs there. An organization's label read through two repositories has two IDs.
    pub fn new(l: forgejo::Label, owner: &str, repo: &str) -> Self {
        Self {
            id: ID(node_id("Label", &format!("{owner}/{repo}"), l.id)),
            name: l.name,
            description: l.description,
            color: l.color,
        }
    }
}
#[derive(SimpleObject)]
pub struct Milestone {
    pub number: i32,
    pub title: String,
    pub description: Option<String>,
    pub due_on: Option<DateTime>,
}
impl From<forgejo::Milestone> for Milestone {
    fn from(m: forgejo::Milestone) -> Self {
        Self {
            number: m.id as i32,
            title: m.title,
            description: m.description,
            due_on: m.due_on.map(DateTime),
        }
    }
}
#[derive(Clone, Copy, Enum, Eq, PartialEq)]
pub enum CommentAuthorAssociation {
    Collaborator,
    Contributor,
    FirstTimer,
    FirstTimeContributor,
    Mannequin,
    Member,
    None,
    Owner,
}
#[derive(Clone, Copy, Enum, Eq, PartialEq)]
pub enum ReactionContent {
    ThumbsUp,
    ThumbsDown,
    Laugh,
    Hooray,
    Confused,
    Heart,
    Rocket,
    Eyes,
}
/// The emoji reactions to one issue, pull request or comment, by content.
pub struct ReactionGroup {
    pub content: ReactionContent,
    /// Who reacted with it, oldest first.
    pub reactors: Vec<forgejo::User>,
    /// The viewer's login, for `viewerHasReacted`.
    pub viewer: String,
}
#[Object]
impl ReactionGroup {
    async fn content(&self) -> ReactionContent {
        self.content
    }
    async fn users(&self) -> ReactingUserConnection {
        ReactingUserConnection {
            total_count: i32::try_from(self.reactors.len()).unwrap_or(i32::MAX),
        }
    }
    async fn viewer_has_reacted(&self) -> bool {
        self.reactors
            .iter()
            .any(|user| user.login.eq_ignore_ascii_case(&self.viewer))
    }
    async fn reactors(
        &self,
        first: Option<i32>,
        last: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<ReactorConnection> {
        let reactors = self
            .reactors
            .iter()
            .cloned()
            .map(|user| Reactor::User(User(user)))
            .collect();
        Ok(page(reactors, first, last, after, before)?.into())
    }
}
#[derive(SimpleObject)]
pub struct ReactingUserConnection {
    pub total_count: i32,
}
/// Who can react. Forgejo's reactors are all users.
#[derive(Clone, Union)]
pub enum Reactor {
    User(User),
    Bot(Bot),
    Organization(Organization),
    Mannequin(Mannequin),
}
/// GitHub's placeholder for an imported account. Forgejo has none, so the gateway never sends one;
/// the type exists for the fragments clients spread on it.
#[derive(Clone, SimpleObject)]
pub struct Mannequin {
    pub login: String,
}
#[derive(SimpleObject)]
pub struct ReactorConnection {
    pub nodes: Option<Vec<Option<Reactor>>>,
    pub total_count: i32,
    pub page_info: PageInfo,
}
impl From<Page<Reactor>> for ReactorConnection {
    fn from(p: Page<Reactor>) -> Self {
        Self {
            nodes: Some(p.nodes.into_iter().map(Some).collect()),
            total_count: p.total,
            page_info: p.info,
        }
    }
}
/// What clients spread GitHub's reaction fragments on.
#[derive(Interface)]
#[graphql(field(name = "reaction_groups", ty = "Option<Vec<ReactionGroup>>"))]
pub enum Reactable {
    Issue(Issue),
    IssueComment(IssueComment),
    PullRequest(PullRequest),
    PullRequestReview(PullRequestReview),
}

/// GitHub's eight reaction groups, in its order, each with the Forgejo reactions of its content.
/// GitHub sends every group, reacted to or not. Forgejo's other reactions, which a forge's admin
/// may allow, have no GitHub content and are left out.
pub fn reaction_groups(reactions: Vec<forgejo::Reaction>, viewer: &str) -> Vec<ReactionGroup> {
    let mut groups: Vec<ReactionGroup> = [
        ReactionContent::ThumbsUp,
        ReactionContent::ThumbsDown,
        ReactionContent::Laugh,
        ReactionContent::Hooray,
        ReactionContent::Confused,
        ReactionContent::Heart,
        ReactionContent::Rocket,
        ReactionContent::Eyes,
    ]
    .into_iter()
    .map(|content| ReactionGroup {
        content,
        reactors: Vec::new(),
        viewer: viewer.to_owned(),
    })
    .collect();
    for reaction in reactions {
        let content = match reaction.content.as_str() {
            "+1" => ReactionContent::ThumbsUp,
            "-1" => ReactionContent::ThumbsDown,
            "laugh" => ReactionContent::Laugh,
            "hooray" => ReactionContent::Hooray,
            "confused" => ReactionContent::Confused,
            "heart" => ReactionContent::Heart,
            "rocket" => ReactionContent::Rocket,
            "eyes" => ReactionContent::Eyes,
            _ => continue,
        };
        if let Some(group) = groups.iter_mut().find(|group| group.content == content) {
            group.reactors.push(reaction.user);
        }
    }
    groups
}

/// Every reaction group, empty: for what the gateway doesn't read reactions on yet.
pub fn no_reactions() -> Option<Vec<ReactionGroup>> {
    Some(reaction_groups(Vec::new(), ""))
}

#[derive(Clone)]
pub struct PullRequestReview {
    pub source: forgejo::Review,
    pub owner: String,
    pub repo: String,
    pub number: i32,
    /// The pull request's head commit: a code comment's line is current only on it.
    pub head_sha: String,
}
#[Object]
impl PullRequestReview {
    async fn id(&self) -> ID {
        ID(node_id(
            "PullRequestReview",
            &format!("{}/{}", self.owner, self.repo),
            self.source.id,
        ))
    }
    async fn author(&self) -> Option<Actor> {
        self.source.user.clone().map(|user| User(user).into())
    }
    async fn author_association(&self) -> CommentAuthorAssociation {
        if self
            .source
            .user
            .as_ref()
            .is_some_and(|user| user.login.eq_ignore_ascii_case(&self.owner))
        {
            CommentAuthorAssociation::Owner
        } else {
            CommentAuthorAssociation::None
        }
    }
    /// Forgejo sends every review's creation time as `submitted_at`, pending ones included; GitHub
    /// gives a pending review none.
    async fn submitted_at(&self) -> Option<DateTime> {
        (self.source.state != "PENDING")
            .then(|| self.source.submitted_at.clone().map(DateTime))
            .flatten()
    }
    /// Forgejo reports no time a review's body was edited: its `updated_at` also moves when the
    /// review is dismissed or its code comments change.
    async fn last_edited_at(&self) -> Option<DateTime> {
        None
    }
    /// Forgejo's `submitted_at` is the review's creation time (`services/convert/pull_review.go:35`).
    async fn created_at(&self) -> DateTime {
        DateTime(
            self.source
                .submitted_at
                .clone()
                .or_else(|| self.source.updated_at.clone())
                .unwrap_or_default(),
        )
    }
    /// A pending review has no comment yet, so Forgejo sends an empty URL (Forgejo v15.0.0
    /// `models/issues/review.go:1009-1021`); it falls back to the PR's page as Forgejo gives it, so
    /// every review URL shares Forgejo's root.
    async fn url(&self) -> Uri {
        let url = if self.source.html_url.is_empty() {
            &self.source.pull_request_url
        } else {
            &self.source.html_url
        };
        Uri(crate::map::pull_web_url(url))
    }
    async fn is_minimized(&self) -> bool {
        false
    }
    /// The body is a comment the poster or a repository writer may edit (`issue_comment.go:611`).
    async fn viewer_can_update(&self, ctx: &Context<'_>) -> async_graphql::Result<bool> {
        let viewer = &ctx.data_unchecked::<Session>().viewer.login;
        let author = self
            .source
            .user
            .as_ref()
            .is_some_and(|user| user.login.eq_ignore_ascii_case(viewer));
        viewer_may_change(ctx, &self.owner, &self.repo, author).await
    }
    async fn body(&self) -> &str {
        &self.source.body
    }
    async fn state(&self) -> map::PullRequestReviewState {
        map::review_state(&self.source)
    }
    async fn commit(&self) -> Option<Commit> {
        Some(Commit::head(
            &self.owner,
            &self.repo,
            crate::map::review_commit(&self.source.commit_id, &self.head_sha),
        ))
    }
    async fn comments(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<PullRequestReviewCommentConnection> {
        let nodes = review_comments(ctx, self).await?;
        Ok(page(nodes, first, last, after, before)?.into())
    }
    pub(super) async fn reaction_groups(&self) -> Option<Vec<ReactionGroup>> {
        no_reactions()
    }
}

pub struct IssueComment {
    pub source: forgejo::Comment,
    pub owner: String,
    pub repo: String,
    pub viewer: String,
}
impl IssueComment {
    /// Forgejo lets the poster or a repository writer edit and delete a comment.
    async fn viewer_can_change(&self, ctx: &Context<'_>) -> async_graphql::Result<bool> {
        let author = self.source.user.login.eq_ignore_ascii_case(&self.viewer);
        viewer_may_change(ctx, &self.owner, &self.repo, author).await
    }
}
#[Object]
impl IssueComment {
    async fn id(&self) -> ID {
        ID(node_id("IssueComment", "", self.source.id))
    }
    async fn author(&self) -> Option<Actor> {
        Some(User(self.source.user.clone()).into())
    }
    async fn author_association(&self) -> CommentAuthorAssociation {
        if self.source.user.login.eq_ignore_ascii_case(&self.owner) {
            CommentAuthorAssociation::Owner
        } else {
            CommentAuthorAssociation::None
        }
    }
    async fn body(&self) -> &str {
        &self.source.body
    }
    #[graphql(name = "bodyHTML")]
    async fn body_html(&self, ctx: &Context<'_>) -> Html {
        Html(
            ctx.data_unchecked::<Session>()
                .body_html(&self.source.body, ctx.data_opt::<url::Url>()),
        )
    }
    async fn created_at(&self) -> DateTime {
        DateTime(self.source.created_at.clone())
    }
    async fn includes_created_edit(&self) -> bool {
        false
    }
    /// Forgejo moves a comment's `updated_at` only when its body changes.
    async fn last_edited_at(&self) -> Option<DateTime> {
        self.source
            .updated_at
            .clone()
            .filter(|updated| *updated != self.source.created_at)
            .map(DateTime)
    }
    async fn is_minimized(&self) -> bool {
        false
    }
    async fn minimized_reason(&self) -> Option<String> {
        None
    }
    /// Read for each comment, within the request's item reads: Forgejo's comment lists carry no
    /// reactions.
    pub(super) async fn reaction_groups(
        &self,
        ctx: &Context<'_>,
    ) -> async_graphql::Result<Option<Vec<ReactionGroup>>> {
        let reactions = ctx
            .data_unchecked::<Session>()
            .comment_reactions(&self.owner, &self.repo, self.source.id)
            .await
            .map_err(error)?;
        // Null once the request has spent its item reads: unknown, not none.
        Ok(reactions.map(|reactions| reaction_groups(reactions, &self.viewer)))
    }
    /// A comment on a pull request links under its GitHub-style URL.
    async fn url(&self) -> Uri {
        Uri(crate::map::pull_web_url(&self.source.html_url))
    }
    async fn viewer_did_author(&self) -> bool {
        self.source.user.login.eq_ignore_ascii_case(&self.viewer)
    }
    async fn viewer_can_update(&self, ctx: &Context<'_>) -> async_graphql::Result<bool> {
        self.viewer_can_change(ctx).await
    }
    async fn viewer_can_delete(&self, ctx: &Context<'_>) -> async_graphql::Result<bool> {
        self.viewer_can_change(ctx).await
    }
}
#[derive(SimpleObject)]
pub struct AutoMergeRequest {
    pub author_email: Option<String>,
    pub commit_body: Option<String>,
    pub commit_headline: Option<String>,
    pub merge_method: PullRequestMergeMethod,
    pub enabled_at: Option<DateTime>,
    pub enabled_by: Option<Actor>,
}
#[derive(Clone, Copy, Enum, Eq, PartialEq)]
pub enum PullRequestMergeMethod {
    Merge,
    Rebase,
    Squash,
}
#[derive(Clone, SimpleObject)]
#[graphql(complex)]
pub struct Ref {
    #[graphql(skip)]
    pub owner: String,
    #[graphql(skip)]
    pub repo: String,
    /// The pull request whose base this is, which `compare` reads against.
    #[graphql(skip)]
    pub pull: Option<PullRefs>,
    pub name: String,
    pub branch_protection_rule: Option<BranchProtectionRule>,
}
#[derive(Clone, SimpleObject)]
pub struct BranchProtectionRule {
    pub requires_strict_status_checks: bool,
    pub required_approving_review_count: Option<i32>,
}
#[async_graphql::ComplexObject]
impl Ref {
    async fn id(&self) -> ID {
        ID(node_id(
            "Ref",
            &format!("{}/{}", self.owner, self.repo),
            &self.name,
        ))
    }
    /// A pull request's base against that pull request's own ref, `refs/pull/N/head`, which is
    /// what T3 Code compares. Forgejo counts the base's commits the head lacks without listing
    /// them. Any other ref, or another pull request's, reads as null: a comparison the client
    /// chooses would let one document make Forgejo walk any history, once per alias.
    async fn compare(
        &self,
        ctx: &Context<'_>,
        head_ref: String,
    ) -> async_graphql::Result<Option<Comparison>> {
        let Some(pull) = &self.pull else {
            return Ok(None);
        };
        // Forgejo sends no base commit once the base branch is deleted, and counts from the
        // default branch for an empty `sha`.
        if head_ref != format!("refs/pull/{}/head", pull.number) || pull.base_sha.is_empty() {
            return Ok(None);
        }
        // The pull request's own ref, which T3 Code names: Forgejo's `head.sha` follows the head
        // branch when it exists, and the two part once a reopened pull request's branch moved.
        let session = ctx.data_unchecked::<Session>();
        let head = match session
            .pull_head(&self.owner, &self.repo, pull.number)
            .await
        {
            Ok(sha) if !sha.is_empty() => sha,
            Ok(_) | Err(forgejo::Error::NotFound) => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        match session
            .commits_missing_from(&self.owner, &self.repo, &pull.base_sha, &head)
            .await
        {
            // Null too once the request has counted as often as it may.
            Ok(behind) => Ok(behind.map(|behind| Comparison {
                behind_by: i32::try_from(behind).unwrap_or(i32::MAX),
            })),
            Err(forgejo::Error::NotFound) => Ok(None),
            Err(e) => Err(error(e)),
        }
    }
}
/// A pull request's number and the commit its base branch points at.
#[derive(Clone)]
pub struct PullRefs {
    pub number: i32,
    pub base_sha: String,
}
#[derive(SimpleObject)]
pub struct Comparison {
    /// The base's commits that the head lacks.
    pub behind_by: i32,
}
/// T3 Code selects these fields even on hosts without a merge queue. Forgejo has no entries.
#[derive(SimpleObject)]
pub struct MergeQueueEntry {
    pub id: ID,
    pub state: MergeQueueEntryState,
    pub position: i32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Enum)]
pub enum MergeQueueEntryState {
    AwaitingChecks,
    Locked,
    Mergeable,
    Queued,
    Unmergeable,
}
/// Forgejo has no stacked pull requests, so `PullRequest.stack` and `stackEntry` are always null.
#[derive(SimpleObject)]
pub struct PullRequestStack {
    pub id: ID,
    pub number: i32,
    pub size: i32,
    pub base_ref_name: String,
}
#[derive(SimpleObject)]
pub struct PullRequestStackEntry {
    pub id: ID,
    pub position: i32,
}
#[derive(SimpleObject)]
#[graphql(complex)]
pub struct ProjectV2Item {
    pub id: ID,
    pub project: ProjectV2,
}
#[async_graphql::ComplexObject]
impl ProjectV2Item {
    async fn field_value_by_name(&self, name: String) -> Option<ProjectV2ItemFieldValue> {
        let _ = name;
        None
    }
}
/// A classic project card. Forgejo has no classic projects and GitHub has retired them, so
/// `projectCards` is always empty; these types exist for the shape gh selects.
#[derive(SimpleObject)]
pub struct ProjectCard {
    pub project: Project,
    pub column: Option<ProjectColumn>,
}
#[derive(SimpleObject)]
pub struct Project {
    pub name: String,
}
#[derive(SimpleObject)]
pub struct ProjectColumn {
    pub name: String,
}
#[derive(SimpleObject)]
pub struct ProjectV2 {
    pub id: ID,
    pub title: String,
}
#[derive(Union)]
pub enum ProjectV2ItemFieldValue {
    ProjectV2ItemFieldSingleSelectValue(ProjectV2ItemFieldSingleSelectValue),
}
#[derive(SimpleObject)]
pub struct ProjectV2ItemFieldSingleSelectValue {
    pub option_id: Option<String>,
    pub name: Option<String>,
}
