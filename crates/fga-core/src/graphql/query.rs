use super::*;
use crate::{
    forgejo::{self, Session},
    ids,
};
use async_graphql::{Context, Enum, ID, InputObject, Interface, Object, SimpleObject, Union};

pub struct Query;
#[Object]
impl Query {
    async fn viewer(&self, ctx: &Context<'_>) -> User {
        User(ctx.data_unchecked::<Session>().viewer.clone())
    }
    async fn repository(
        &self,
        ctx: &Context<'_>,
        owner: String,
        name: String,
    ) -> async_graphql::Result<Option<Repository>> {
        let source = ctx
            .data_unchecked::<Session>()
            .repository(&owner, &name)
            .await
            .map_err(error)?;
        Ok(Some(Repository { source }))
    }
    async fn node(&self, ctx: &Context<'_>, id: ID) -> async_graphql::Result<Option<Node>> {
        if let Some((pull, comment)) = ids::decode_thread(&id) {
            return Ok(review_thread(ctx, &pull, comment).await?.map(Node::from));
        }
        let Some(id) = ids::decode(&id) else {
            return Ok(None);
        };
        let session = ctx.data_unchecked::<Session>();
        let result = match id.kind.as_str() {
            "PullRequest" => session
                .pull_request(&id.owner, &id.repository, id.number)
                .await
                .map(|source| PullRequest::new(source, &id.owner, &id.repository).into()),
            "Issue" => session
                .issue(&id.owner, &id.repository, id.number)
                .await
                .map(|source| Issue::new(source, &id.owner, &id.repository).into()),
            _ => return Ok(None),
        };
        match result {
            Ok(node) => Ok(Some(node)),
            Err(forgejo::Error::NotFound) => Ok(None),
            Err(e) => Err(error(e)),
        }
    }
    /// Repo-scoped PR and issue search, including gh status and list filters.
    async fn search(
        &self,
        ctx: &Context<'_>,
        query: String,
        r#type: SearchType,
        first: Option<i32>,
        last: Option<i32>,
        after: Option<String>,
    ) -> async_graphql::Result<SearchResultItemConnection> {
        if !matches!(r#type, SearchType::Issue | SearchType::IssueAdvanced) {
            return Err("only ISSUE searches are supported".into());
        }
        super::search::search(ctx, &query, first, last, after).await
    }
    /// Forgejo has no GraphQL rate limit and the gateway sets none, so this answers like
    /// `GET /api/v3/rate_limit`: GitHub's hourly ceiling with nothing used, renewing in an hour.
    /// T3 Code adds `rateLimit{cost}` to every query it sends. Nullable, as on GitHub.
    async fn rate_limit(
        &self,
        #[graphql(name = "dryRun", default_with = "Some(false)")] _dry_run: Option<bool>,
    ) -> Option<RateLimit> {
        let reset =
            time::OffsetDateTime::now_utc().replace_nanosecond(0).ok()? + time::Duration::HOUR;
        let reset_at = reset
            .format(&time::format_description::well_known::Rfc3339)
            .ok()?;
        Some(RateLimit {
            cost: 1,
            limit: RATE_LIMIT,
            remaining: RATE_LIMIT,
            used: 0,
            reset_at: DateTime(reset_at),
        })
    }
}

/// GitHub's GraphQL points an hour for a user.
const RATE_LIMIT: i32 = 5000;

/// GitHub's `RateLimit`, less `nodeCount`, which the gateway doesn't count.
#[derive(SimpleObject)]
pub struct RateLimit {
    /// GitHub's least cost for a query.
    cost: i32,
    limit: i32,
    remaining: i32,
    used: i32,
    reset_at: DateTime,
}
#[derive(Interface)]
#[graphql(field(name = "id", ty = "ID"))]
pub enum Node {
    PullRequest(PullRequest),
    Issue(Issue),
    PullRequestReviewThread(PullRequestReviewThread),
}
#[derive(Clone, Union)]
pub enum SearchResultItem {
    PullRequest(PullRequest),
    Issue(Issue),
}
#[derive(Clone, Copy, Eq, PartialEq, Enum)]
pub enum SearchType {
    Discussion,
    Issue,
    IssueAdvanced,
    IssueSemantic,
    IssueHybrid,
    Repository,
    User,
}
#[derive(Clone, Copy, Eq, PartialEq, Enum)]
pub enum OrderDirection {
    Asc,
    Desc,
}
#[derive(Clone, Copy, Eq, PartialEq, Enum)]
pub enum IssueOrderField {
    Comments,
    CreatedAt,
    UpdatedAt,
}
#[derive(Clone, Copy, Eq, PartialEq, Enum)]
pub enum LabelOrderField {
    CreatedAt,
    Name,
}
#[derive(Clone, Copy, InputObject)]
pub struct LabelOrder {
    pub field: LabelOrderField,
    pub direction: OrderDirection,
}
#[derive(Clone, Copy, Eq, PartialEq, Enum)]
pub enum IssueCommentOrderField {
    UpdatedAt,
}
#[derive(Clone, Copy, InputObject)]
pub struct IssueCommentOrder {
    pub field: IssueCommentOrderField,
    pub direction: OrderDirection,
}
#[derive(InputObject)]
pub struct IssueOrder {
    pub field: IssueOrderField,
    pub direction: OrderDirection,
}

pub struct Repository {
    pub source: forgejo::Repository,
}
#[Object]
impl Repository {
    async fn id(&self) -> ID {
        ID(ids::node_id(
            "Repository",
            &self.source.full_name,
            self.source.id,
        ))
    }
    async fn name(&self) -> &str {
        &self.source.name
    }
    async fn name_with_owner(&self) -> &str {
        &self.source.full_name
    }
    async fn url(&self) -> Uri {
        Uri(self.source.html_url.clone())
    }
    async fn owner(&self, ctx: &Context<'_>) -> async_graphql::Result<RepositoryOwner> {
        let kind = ctx
            .data_unchecked::<Session>()
            .owner_type(&self.source.owner.login)
            .await
            .map_err(error)?;
        Ok(if kind == "Organization" {
            Organization::from(self.source.owner.clone()).into()
        } else {
            User(self.source.owner.clone()).into()
        })
    }
    async fn description(&self) -> Option<String> {
        Some(self.source.description.clone())
    }
    async fn is_private(&self) -> bool {
        self.source.private
    }
    async fn is_fork(&self) -> bool {
        self.source.fork
    }
    async fn is_archived(&self) -> bool {
        self.source.archived
    }
    async fn merge_commit_allowed(&self) -> bool {
        self.source.allow_merge_commits
    }
    async fn rebase_merge_allowed(&self) -> bool {
        self.source.allow_rebase
    }
    async fn squash_merge_allowed(&self) -> bool {
        self.source.allow_squash_merge
    }
    /// Forgejo has no repository setting for auto-merge: anyone who may merge can schedule one,
    /// which `enablePullRequestAutoMerge` does.
    async fn auto_merge_allowed(&self) -> bool {
        true
    }
    /// Forgejo's own issues: an external tracker also sets `has_issues`, but the gateway can't create
    /// or read its issues, and gh checks this before `issue create`.
    async fn has_issues_enabled(&self) -> bool {
        self.source.has_issues && self.source.external_tracker.is_none()
    }
    async fn has_wiki_enabled(&self) -> bool {
        self.source.has_wiki
    }
    async fn database_id(&self) -> Option<i32> {
        i32::try_from(self.source.id).ok()
    }
    async fn ssh_url(&self) -> GitSshRemote {
        GitSshRemote(self.source.ssh_url.clone())
    }
    async fn viewer_permission(&self) -> Option<RepositoryPermission> {
        self.source.permissions.as_ref().map(|p| {
            if p.admin {
                RepositoryPermission::Admin
            } else if p.push {
                RepositoryPermission::Write
            } else {
                RepositoryPermission::Read
            }
        })
    }
    async fn parent(&self) -> Option<Repository> {
        self.source
            .parent
            .as_ref()
            .map(|r| Repository { source: *r.clone() })
    }
    async fn issue(&self, ctx: &Context<'_>, number: i32) -> async_graphql::Result<Option<Issue>> {
        let source = ctx
            .data_unchecked::<Session>()
            .issue(&self.source.owner.login, &self.source.name, number)
            .await
            .map_err(error)?;
        Ok(Some(Issue::new(
            source,
            &self.source.owner.login,
            &self.source.name,
        )))
    }
    async fn issue_or_pull_request(
        &self,
        ctx: &Context<'_>,
        number: i32,
    ) -> async_graphql::Result<Option<IssueOrPullRequest>> {
        match ctx
            .data_unchecked::<Session>()
            .issue(&self.source.owner.login, &self.source.name, number)
            .await
        {
            Ok(source) => Ok(Some(
                Issue::new(source, &self.source.owner.login, &self.source.name).into(),
            )),
            Err(forgejo::Error::NotFound) => {
                Ok(self.pull_request(ctx, number).await?.map(Into::into))
            }
            Err(e) => Err(error(e)),
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn issues(
        &self,
        ctx: &Context<'_>,
        states: Option<Vec<IssueState>>,
        filter_by: Option<IssueFilters>,
        first: Option<i32>,
        after: Option<String>,
        order_by: Option<IssueOrder>,
    ) -> async_graphql::Result<IssueConnection> {
        super::issues::list(ctx, &self.source, states, filter_by, first, after, order_by).await
    }
    /// The labels its issues and pull requests can carry, the organization's among them. Forgejo
    /// records no creation time, so `CREATED_AT` orders by Forgejo's IDs, which rise with each new
    /// label. `NAME` ignores case. `query` matches a name or description, ignoring case.
    #[allow(clippy::too_many_arguments)]
    async fn labels(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        after: Option<String>,
        before: Option<String>,
        #[graphql(
            default_with = "Some(LabelOrder { field: LabelOrderField::CreatedAt, direction: OrderDirection::Asc })"
        )]
        order_by: Option<LabelOrder>,
        query: Option<String>,
    ) -> async_graphql::Result<Option<LabelConnection>> {
        let owner = &self.source.owner.login;
        let mut labels = ctx
            .data_unchecked::<Session>()
            .labels(owner, &self.source.name)
            .await
            .map_err(error)?
            .labels;
        if let Some(query) = query.map(|q| q.to_lowercase()).filter(|q| !q.is_empty()) {
            labels.retain(|label| {
                label.name.to_lowercase().contains(&query)
                    || label
                        .description
                        .as_ref()
                        .is_some_and(|d| d.to_lowercase().contains(&query))
            });
        }
        let order = order_by.unwrap_or(LabelOrder {
            field: LabelOrderField::CreatedAt,
            direction: OrderDirection::Asc,
        });
        match order.field {
            LabelOrderField::CreatedAt => labels.sort_by_key(|label| label.id),
            LabelOrderField::Name => labels.sort_by_cached_key(|label| label.name.to_lowercase()),
        }
        if order.direction == OrderDirection::Desc {
            labels.reverse();
        }
        Ok(Some(
            page(
                labels
                    .into_iter()
                    .map(|label| Label::new(label, owner, &self.source.name))
                    .collect(),
                first,
                last,
                after,
                before,
            )?
            .into(),
        ))
    }
    /// A blob (`REV:PATH`) or a commit (`REV`); null when there is none. Look-ups by `oid`
    /// aren't served.
    async fn object(
        &self,
        ctx: &Context<'_>,
        expression: Option<String>,
        oid: Option<GitObjectId>,
    ) -> async_graphql::Result<Option<GitObject>> {
        let _ = oid;
        let Some(expression) = expression else {
            return Ok(None);
        };
        super::git::object(
            ctx,
            &self.source.owner.login,
            &self.source.name,
            &self.source.default_branch,
            &expression,
        )
        .await
    }
    async fn default_branch_ref(&self) -> Option<Ref> {
        Some(Ref {
            owner: self.source.owner.login.clone(),
            repo: self.source.name.clone(),
            pull: None,
            name: self.source.default_branch.clone(),
            branch_protection_rule: None,
        })
    }
    async fn pull_request(
        &self,
        ctx: &Context<'_>,
        number: i32,
    ) -> async_graphql::Result<Option<PullRequest>> {
        let source = ctx
            .data_unchecked::<Session>()
            .pull_request(&self.source.owner.login, &self.source.name, number)
            .await
            .map_err(error)?;
        Ok(Some(PullRequest::new(
            source,
            &self.source.owner.login,
            &self.source.name,
        )))
    }
    #[allow(clippy::too_many_arguments)]
    async fn pull_requests(
        &self,
        ctx: &Context<'_>,
        head_ref_name: Option<String>,
        base_ref_name: Option<String>,
        states: Option<Vec<crate::map::PullRequestState>>,
        first: Option<i32>,
        after: Option<String>,
        order_by: Option<IssueOrder>,
    ) -> async_graphql::Result<PullRequestConnection> {
        if order_by.as_ref().is_some_and(|o| {
            o.field != IssueOrderField::CreatedAt || o.direction != OrderDirection::Desc
        }) {
            return Err("only CREATED_AT DESC ordering is supported".into());
        }
        let owner = &self.source.owner.login;
        let session = ctx.data_unchecked::<Session>();
        let head = head_ref_name.as_deref();
        let open = crate::map::PullRequestState::Open;
        let only_open = states
            .as_ref()
            .is_some_and(|states| !states.is_empty() && states.iter().all(|state| *state == open));
        let few = if only_open {
            let read = session.few_open_pull_requests(owner, &self.source.name, head);
            read.await.map_err(error)?
        } else {
            None
        };
        let pulls = match few {
            Some(pulls) => pulls,
            None => session
                .pull_requests(owner, &self.source.name, "all", head, None)
                .await
                .map_err(error)?,
        };
        Ok(page(
            pulls
                .into_iter()
                .filter(|pr| {
                    base_ref_name
                        .as_ref()
                        .is_none_or(|base| pr.base.ref_name == *base)
                        && states
                            .as_ref()
                            .is_none_or(|states| states.contains(&crate::map::state(pr)))
                })
                .map(|source| PullRequest::new(source, owner, &self.source.name))
                .collect(),
            first,
            None,
            after,
            None,
        )?
        .into())
    }
}

#[derive(Clone, Copy, Enum, Eq, PartialEq)]
pub enum RepositoryPermission {
    Admin,
    Maintain,
    Read,
    Triage,
    Write,
}

#[cfg(test)]
mod tests {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    /// GitHub's shape, with the gateway's full budget, for a client that asks for every field.
    #[tokio::test]
    async fn rate_limit_reports_a_full_hourly_budget() {
        let before = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
        let response = super::super::schema()
            .execute("{rateLimit(dryRun:true){cost limit remaining used resetAt}}")
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let data = serde_json::to_value(response.data).unwrap();
        let limit = &data["rateLimit"];
        assert_eq!(
            (
                &limit["cost"],
                &limit["limit"],
                &limit["remaining"],
                &limit["used"]
            ),
            (&1.into(), &5000.into(), &5000.into(), &0.into())
        );
        let reset = OffsetDateTime::parse(limit["resetAt"].as_str().unwrap(), &Rfc3339).unwrap();
        let after = OffsetDateTime::now_utc();
        assert!(reset >= before + time::Duration::HOUR && reset <= after + time::Duration::HOUR);
    }
}
