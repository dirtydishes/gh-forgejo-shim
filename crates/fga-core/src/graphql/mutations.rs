use super::*;
use crate::{
    forgejo::{self, Session},
    ids, map,
};
use async_graphql::{Context, ErrorExtensions, ID, Object, SimpleObject};

pub struct Mutation;

fn write_error(error: forgejo::WriteError) -> async_graphql::Error {
    match error {
        forgejo::WriteError::Transport(e) => super::error(e),
        forgejo::WriteError::MergeDenied => async_graphql::Error::new(error.to_string())
            .extend_with(|_, extensions| extensions.set("type", "FORBIDDEN")),
        other => async_graphql::Error::new(other.to_string())
            .extend_with(|_, extensions| extensions.set("type", "UNPROCESSABLE")),
    }
}
fn id(value: &ID, kind: &str) -> async_graphql::Result<ids::NodeId> {
    ids::decode(value)
        .filter(|id| id.kind == kind)
        .ok_or_else(|| super::error(forgejo::Error::NotFound))
}
/// The repository a `Repository` ID names. The ID carries the repository's Forgejo ID, so one
/// deleted and recreated under the same name is another repository and answers `Not Found`.
async fn named_repository(
    ctx: &Context<'_>,
    value: &ID,
) -> async_graphql::Result<(ids::NodeId, forgejo::Repository)> {
    let id = id(value, "Repository")?;
    let repository = ctx
        .data_unchecked::<Session>()
        .repository(&id.owner, &id.repository)
        .await
        .map_err(error)?;
    if repository.id != i64::from(id.number) {
        return Err(error(forgejo::Error::NotFound));
    }
    Ok((id, repository))
}
fn draft_title(ctx: &Context<'_>, title: &str) -> async_graphql::Result<String> {
    ctx.data_unchecked::<map::WipPrefixes>()
        .draft_title(title)
        .ok_or_else(|| {
            async_graphql::Error::new("Drafts require a configured WIP prefix")
                .extend_with(|_, e| e.set("type", "UNPROCESSABLE"))
        })
}
async fn edit(
    ctx: &Context<'_>,
    value: &ID,
    input: forgejo::EditPull,
) -> async_graphql::Result<PullRequest> {
    let id = id(value, "PullRequest")?;
    let source = ctx
        .data_unchecked::<Session>()
        .edit_pull(&id.owner, &id.repository, id.number, input)
        .await
        .map_err(write_error)?;
    Ok(PullRequest::new(source, &id.owner, &id.repository))
}

/// The issue or pull request an ID names. Forgejo's issue endpoints take issues and PRs alike, so
/// confirm the typed ID names what it says (`issue` refuses a PR's number).
async fn subject(ctx: &Context<'_>, value: &ID) -> async_graphql::Result<ids::NodeId> {
    let id = id(value, "PullRequest").or_else(|_| id(value, "Issue"))?;
    let session = ctx.data_unchecked::<Session>();
    if id.kind == "PullRequest" {
        session
            .pull_request(&id.owner, &id.repository, id.number)
            .await
            .map_err(error)?;
    } else {
        session
            .issue(&id.owner, &id.repository, id.number)
            .await
            .map_err(error)?;
    }
    Ok(id)
}
/// GitHub's refusal of a write to an archived repository. Forgejo answers some such writes with 423,
/// which reads as a server fault, and takes others, label writes among them.
fn archived() -> async_graphql::Error {
    async_graphql::Error::new("Repository was archived so is read-only.")
        .extend_with(|_, e| e.set("type", "UNPROCESSABLE"))
}
/// The issue or pull request `labelable` names, the labels its repository offers, and the IDs among
/// them that `labels` names, each once. A label ID must have been read through the same repository
/// and still be one of its labels or its organization's; Forgejo would otherwise take any label on
/// the instance by ID. Anything else answers GitHub's "Not Found" before a write, and an archived
/// repository GitHub's refusal.
async fn labeling(
    ctx: &Context<'_>,
    labelable: &ID,
    labels: &[ID],
) -> async_graphql::Result<(ids::NodeId, forgejo::Labels, Vec<i64>)> {
    let target = subject(ctx, labelable).await?;
    let session = ctx.data_unchecked::<Session>();
    if session
        .repository(&target.owner, &target.repository)
        .await
        .map_err(error)?
        .archived
    {
        return Err(archived());
    }
    let offered = session
        .labels(&target.owner, &target.repository)
        .await
        .map_err(error)?;
    let mut chosen = Vec::new();
    for value in labels {
        let label = id(value, "Label")?;
        let offered = (label.owner.eq_ignore_ascii_case(&target.owner)
            && label.repository.eq_ignore_ascii_case(&target.repository))
        .then(|| {
            offered
                .labels
                .iter()
                .find(|l| l.id == i64::from(label.number))
        })
        .flatten()
        .ok_or_else(|| error(forgejo::Error::NotFound))?;
        if !chosen.contains(&offered.id) {
            chosen.push(offered.id);
        }
    }
    Ok((target, offered, chosen))
}

#[Object]
impl Mutation {
    async fn add_labels_to_labelable(
        &self,
        ctx: &Context<'_>,
        input: AddLabelsToLabelableInput,
    ) -> async_graphql::Result<Option<AddLabelsToLabelablePayload>> {
        let (target, _, chosen) = labeling(ctx, &input.labelable_id, &input.label_ids).await?;
        ctx.data_unchecked::<Session>()
            .add_labels(&target.owner, &target.repository, target.number, &chosen)
            .await
            .map_err(write_error)?;
        Ok(Some(AddLabelsToLabelablePayload {
            client_mutation_id: input.client_mutation_id,
        }))
    }
    async fn remove_labels_from_labelable(
        &self,
        ctx: &Context<'_>,
        input: RemoveLabelsFromLabelableInput,
    ) -> async_graphql::Result<Option<RemoveLabelsFromLabelablePayload>> {
        let (target, offered, chosen) =
            labeling(ctx, &input.labelable_id, &input.label_ids).await?;
        // Forgejo reads the ID it is sent as a label name first, the organization's labels among
        // them, so a label named like another's ID would be removed in its place. Refuse before
        // removing any, and when the token can't see the organization's labels to check.
        for id in &chosen {
            if offered.organization_hidden {
                return Err(async_graphql::Error::new(format!(
                    "Forgejo may read label {id} as the name of an organization label this token can't read; give the token read:organization"
                ))
                .extend_with(|_, e| e.set("type", "UNPROCESSABLE")));
            }
            let name = id.to_string();
            if offered.labels.iter().any(|l| l.name == name && l.id != *id) {
                return Err(async_graphql::Error::new(format!(
                    "Forgejo would read label {id} as the label named \"{id}\"; remove it on the forge"
                ))
                .extend_with(|_, e| e.set("type", "UNPROCESSABLE")));
            }
        }
        let session = ctx.data_unchecked::<Session>();
        for id in chosen {
            session
                .remove_label(&target.owner, &target.repository, target.number, id)
                .await
                .map_err(write_error)?;
        }
        Ok(Some(RemoveLabelsFromLabelablePayload {
            client_mutation_id: input.client_mutation_id,
        }))
    }
    async fn create_issue(
        &self,
        ctx: &Context<'_>,
        input: CreateIssueInput,
    ) -> async_graphql::Result<Option<CreateIssuePayload>> {
        let (id, repository) = named_repository(ctx, &input.repository_id).await?;
        // Forgejo answers an archived repository's create with 423, which reads as a server fault;
        // gh doesn't check first, so say what GitHub says.
        if repository.archived {
            return Err(archived());
        }
        let session = ctx.data_unchecked::<Session>();
        let title = restore_media(ctx, session, &input.title)?;
        let body = restore_media(ctx, session, input.body.as_deref().unwrap_or(""))?;
        let source = session
            .create_issue(
                &id.owner,
                &id.repository,
                forgejo::CreateIssue {
                    title: &title,
                    body: &body,
                },
            )
            .await
            .map_err(write_error)?;
        Ok(Some(CreateIssuePayload {
            client_mutation_id: input.client_mutation_id,
            issue: Some(Issue::new(source, &id.owner, &id.repository)),
        }))
    }
    async fn create_pull_request(
        &self,
        ctx: &Context<'_>,
        input: CreatePullRequestInput,
    ) -> async_graphql::Result<Option<CreatePullRequestPayload>> {
        let (id, _) = named_repository(ctx, &input.repository_id).await?;
        let session = ctx.data_unchecked::<Session>();
        let title = restore_media(ctx, session, &input.title)?;
        let title = if input.draft.unwrap_or(false) {
            draft_title(ctx, &title)?
        } else {
            title
        };
        let body = restore_media(ctx, session, input.body.as_deref().unwrap_or(""))?;
        let mut source = session
            .create_pull(
                &id.owner,
                &id.repository,
                forgejo::CreatePull {
                    base: &input.base_ref_name,
                    head: &input.head_ref_name,
                    title: &title,
                    body: &body,
                },
            )
            .await
            .map_err(write_error)?;
        // Forgejo's create ignores maintainer edits (`modules/structs/pull.go:80-91`), which only
        // matter for a fork. The PR exists now, so a refused edit returns it alongside an error
        // that names it, rather than failing in a way that invites creating it again.
        let fork = source.head.repo.as_ref().is_some_and(|head| {
            !head.owner.login.eq_ignore_ascii_case(&id.owner)
                || head
                    .name
                    .as_ref()
                    .is_some_and(|name| name != &id.repository)
        });
        if fork && input.maintainer_can_modify.unwrap_or(true) {
            let edit = forgejo::EditPull {
                allow_maintainer_edit: Some(true),
                ..Default::default()
            };
            match session
                .edit_pull(&id.owner, &id.repository, source.number, edit)
                .await
            {
                Ok(edited) => source = edited,
                Err(_) => ctx.add_error(
                    async_graphql::Error::new(format!(
                        "Created {}, but Forgejo refused to let maintainers edit its branch",
                        map::pull_web_url(&source.html_url)
                    ))
                    .extend_with(|_, e| e.set("type", "UNPROCESSABLE"))
                    .into_server_error(ctx.item.pos),
                ),
            }
        }
        Ok(Some(CreatePullRequestPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(PullRequest::new(source, &id.owner, &id.repository)),
        }))
    }
    async fn add_comment(
        &self,
        ctx: &Context<'_>,
        input: AddCommentInput,
    ) -> async_graphql::Result<Option<AddCommentPayload>> {
        let id = subject(ctx, &input.subject_id).await?;
        let session = ctx.data_unchecked::<Session>();
        let body = restore_media(ctx, session, &input.body)?;
        let source = session
            .add_comment(&id.owner, &id.repository, id.number, &body)
            .await
            .map_err(write_error)?;
        Ok(Some(AddCommentPayload {
            client_mutation_id: input.client_mutation_id,
            comment_edge: Some(IssueCommentEdge {
                node: Some(IssueComment {
                    source,
                    owner: id.owner,
                    repo: id.repository,
                    viewer: session.viewer.login.clone(),
                }),
            }),
        }))
    }
    async fn update_pull_request(
        &self,
        ctx: &Context<'_>,
        input: UpdatePullRequestInput,
    ) -> async_graphql::Result<Option<UpdatePullRequestPayload>> {
        let id = id(&input.pull_request_id, "PullRequest")?;
        let session = ctx.data_unchecked::<Session>();
        let source = session
            .pull_request(&id.owner, &id.repository, id.number)
            .await
            .map_err(error)?;
        // Forgejo applies title, body and state before it checks that a new base exists, and skips
        // the check for merged PRs (`routers/api/v1/repo/pull.go:649-759`), so check first. The
        // route's `*` takes the branch's slashes literally.
        if let Some(base) = input
            .base_ref_name
            .as_deref()
            .filter(|base| !source.merged && *base != source.base.ref_name)
        {
            let mut segments = vec!["repos", &id.owner, &id.repository, "branches"];
            segments.extend(base.split('/'));
            // URL building drops `.` and `..` segments, so only a branch that names itself as
            // `base` proves it exists.
            let branch = session
                .get::<serde_json::Value>(&segments, &[])
                .await
                .map_err(error)?;
            if branch["name"] != base {
                return Err(error(forgejo::Error::NotFound));
            }
        }
        let title = input
            .title
            .map(|title| {
                let title = restore_media(ctx, session, &title)?;
                if source.draft {
                    draft_title(ctx, &title)
                } else {
                    Ok(title)
                }
            })
            .transpose()?;
        let body = input
            .body
            .map(|body| restore_media(ctx, session, &body))
            .transpose()?;
        let pull = edit(
            ctx,
            &input.pull_request_id,
            forgejo::EditPull {
                title,
                body,
                base: input.base_ref_name,
                state: input.state.map(|s| match s {
                    PullRequestUpdateState::Open => "open",
                    PullRequestUpdateState::Closed => "closed",
                }),
                allow_maintainer_edit: input.maintainer_can_modify,
            },
        )
        .await?;
        Ok(Some(UpdatePullRequestPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn close_pull_request(
        &self,
        ctx: &Context<'_>,
        input: ClosePullRequestInput,
    ) -> async_graphql::Result<Option<ClosePullRequestPayload>> {
        let pull = edit(
            ctx,
            &input.pull_request_id,
            forgejo::EditPull {
                state: Some("closed"),
                ..Default::default()
            },
        )
        .await?;
        Ok(Some(ClosePullRequestPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn reopen_pull_request(
        &self,
        ctx: &Context<'_>,
        input: ReopenPullRequestInput,
    ) -> async_graphql::Result<Option<ReopenPullRequestPayload>> {
        let pull = edit(
            ctx,
            &input.pull_request_id,
            forgejo::EditPull {
                state: Some("open"),
                ..Default::default()
            },
        )
        .await?;
        Ok(Some(ReopenPullRequestPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn convert_pull_request_to_draft(
        &self,
        ctx: &Context<'_>,
        input: ConvertPullRequestToDraftInput,
    ) -> async_graphql::Result<Option<ConvertPullRequestToDraftPayload>> {
        let pull = set_draft(ctx, &input.pull_request_id, true).await?;
        Ok(Some(ConvertPullRequestToDraftPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn mark_pull_request_ready_for_review(
        &self,
        ctx: &Context<'_>,
        input: MarkPullRequestReadyForReviewInput,
    ) -> async_graphql::Result<Option<MarkPullRequestReadyForReviewPayload>> {
        let pull = set_draft(ctx, &input.pull_request_id, false).await?;
        Ok(Some(MarkPullRequestReadyForReviewPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn merge_pull_request(
        &self,
        ctx: &Context<'_>,
        input: MergePullRequestInput,
    ) -> async_graphql::Result<Option<MergePullRequestPayload>> {
        let pull = merge(
            ctx,
            &input.pull_request_id,
            input.merge_method,
            input.expected_head_oid,
            input.commit_headline,
            input.commit_body,
            false,
        )
        .await?;
        Ok(Some(MergePullRequestPayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn enable_pull_request_auto_merge(
        &self,
        ctx: &Context<'_>,
        input: EnablePullRequestAutoMergeInput,
    ) -> async_graphql::Result<Option<EnablePullRequestAutoMergePayload>> {
        let pull = merge(
            ctx,
            &input.pull_request_id,
            input.merge_method,
            input.expected_head_oid,
            input.commit_headline,
            input.commit_body,
            true,
        )
        .await?;
        Ok(Some(EnablePullRequestAutoMergePayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(pull),
        }))
    }
    async fn disable_pull_request_auto_merge(
        &self,
        ctx: &Context<'_>,
        input: DisablePullRequestAutoMergeInput,
    ) -> async_graphql::Result<Option<DisablePullRequestAutoMergePayload>> {
        let id = id(&input.pull_request_id, "PullRequest")?;
        let source = ctx
            .data_unchecked::<Session>()
            .cancel_auto_merge(&id.owner, &id.repository, id.number)
            .await
            .map_err(write_error)?;
        Ok(Some(DisablePullRequestAutoMergePayload {
            client_mutation_id: input.client_mutation_id,
            pull_request: Some(PullRequest::new(source, &id.owner, &id.repository)),
        }))
    }
}

async fn set_draft(
    ctx: &Context<'_>,
    value: &ID,
    draft: bool,
) -> async_graphql::Result<PullRequest> {
    let id = id(value, "PullRequest")?;
    let source = ctx
        .data_unchecked::<Session>()
        .pull_request(&id.owner, &id.repository, id.number)
        .await
        .map_err(error)?;
    if source.draft == draft {
        return Ok(PullRequest::new(source, &id.owner, &id.repository));
    }
    let title = if draft {
        draft_title(ctx, &source.title)?
    } else {
        // Remove only the draft marker. A title that still starts with a WIP prefix would stay a
        // draft in Forgejo (`models/issues/pull.go:799`), and the rest is the user's text.
        let prefixes = ctx.data_unchecked::<map::WipPrefixes>();
        let title = prefixes.strip(&source.title);
        if prefixes.strip(title) != title {
            return Err(async_graphql::Error::new(
                "The title still starts with a WIP prefix, so Forgejo would keep this a draft",
            )
            .extend_with(|_, e| e.set("type", "UNPROCESSABLE")));
        }
        title.to_owned()
    };
    // Forgejo decides draft by its own configured prefixes, which no API exposes
    // (`models/issues/pull.go:798`). A title the gateway's prefixes leave alone can't change it,
    // and a changed draft state is checked.
    let unchanged = |outcome: &str| {
        async_graphql::Error::new(format!(
            "Forgejo didn't change the draft state: the forge's WIP title prefixes differ from the gateway's{outcome}"
        ))
        .extend_with(|_, e| e.set("type", "UNPROCESSABLE"))
    };
    if title == source.title {
        return Err(unchanged(""));
    }
    let edited = ctx
        .data_unchecked::<Session>()
        .edit_pull(
            &id.owner,
            &id.repository,
            id.number,
            forgejo::EditPull {
                title: Some(title),
                ..Default::default()
            },
        )
        .await
        .map_err(write_error)?;
    if edited.draft != draft {
        // Forgejo's edit has no conditional write, so putting the title back could overwrite
        // someone else's edit made meanwhile. Say what the title is now instead.
        return Err(unchanged(&format!("; the title is now {:?}", edited.title)));
    }
    Ok(PullRequest::new(edited, &id.owner, &id.repository))
}

async fn merge(
    ctx: &Context<'_>,
    value: &ID,
    method: Option<PullRequestMergeMethod>,
    expected: Option<GitObjectId>,
    headline: Option<String>,
    body: Option<String>,
    auto: bool,
) -> async_graphql::Result<PullRequest> {
    let id = id(value, "PullRequest")?;
    let session = ctx.data_unchecked::<Session>();
    let headline = headline
        .map(|headline| restore_media(ctx, session, &headline))
        .transpose()?;
    let body = body
        .map(|body| restore_media(ctx, session, &body))
        .transpose()?;
    let method = method.unwrap_or(PullRequestMergeMethod::Merge);
    let (method, style) = match method {
        PullRequestMergeMethod::Merge => ("merge", "Merge commits"),
        PullRequestMergeMethod::Squash => ("squash", "Squash merges"),
        PullRequestMergeMethod::Rebase => ("rebase", "Rebase merges"),
    };
    if auto {
        // A schedule stores no expected head and later merges whatever head the PR has
        // (`routers/api/v1/repo/pull.go:993-1009`), so it can't honor one.
        if expected.is_some() {
            return Err(async_graphql::Error::new(
                "Forgejo can't tie an auto-merge to a head commit; merge without auto-merge to check the head",
            )
            .extend_with(|_, e| e.set("type", "UNPROCESSABLE")));
        }
        // Nor does it check the style; its worker drops a disallowed one silently
        // (`services/automerge/automerge.go:227`). A direct merge checks it itself.
        let repository = session
            .repository(&id.owner, &id.repository)
            .await
            .map_err(error)?;
        let allowed = match method {
            "merge" => repository.allow_merge_commits,
            "squash" => repository.allow_squash_merge,
            _ => repository.allow_rebase,
        };
        if !allowed {
            return Err(write_error(forgejo::WriteError::DisallowedMergeStyle(
                style,
            )));
        }
    }
    let input = |merge_when_checks_succeed| forgejo::MergePull {
        method,
        headline: headline.clone(),
        body: body.clone(),
        head_commit_id: expected.as_ref().map(|e| e.0.clone()),
        merge_when_checks_succeed,
        delete_branch_after_merge: false,
    };
    if auto {
        // Forgejo always schedules, and only a later status, review or push wakes its worker
        // (`services/automerge/automerge.go:56-67`, `services/shared/automerge/automerge.go:26`),
        // so a PR that is ready now would wait. Merge it now if Forgejo allows; schedule only
        // after a refusal that such an event can lift. A push that lost a race to the base changed
        // nothing (`services/pull/merge.go:393-404`), so it gets one more try.
        let mut retries = 1;
        loop {
            match session
                .merge_pull(&id.owner, &id.repository, id.number, input(false))
                .await
            {
                Ok(source) => return Ok(PullRequest::new(source, &id.owner, &id.repository)),
                Err(forgejo::WriteError::BaseMismatch) if retries > 0 => retries -= 1,
                Err(forgejo::WriteError::ProtectedBranch | forgejo::WriteError::MergeConflicts) => {
                    break;
                }
                Err(e) => return Err(write_error(e)),
            }
        }
    }
    let source = session
        .merge_pull(&id.owner, &id.repository, id.number, input(auto))
        .await
        .map_err(write_error)?;
    Ok(PullRequest::new(source, &id.owner, &id.repository))
}

macro_rules! pull_payload {
    ($name:ident) => {
        #[derive(SimpleObject)]
        pub struct $name {
            pub client_mutation_id: Option<String>,
            pub pull_request: Option<PullRequest>,
        }
    };
}
#[derive(SimpleObject)]
pub struct CreateIssuePayload {
    pub client_mutation_id: Option<String>,
    pub issue: Option<Issue>,
}
pull_payload!(CreatePullRequestPayload);
pull_payload!(UpdatePullRequestPayload);
pull_payload!(ClosePullRequestPayload);
pull_payload!(ReopenPullRequestPayload);
pull_payload!(ConvertPullRequestToDraftPayload);
pull_payload!(MarkPullRequestReadyForReviewPayload);
pull_payload!(MergePullRequestPayload);
pull_payload!(EnablePullRequestAutoMergePayload);
pull_payload!(DisablePullRequestAutoMergePayload);
#[derive(SimpleObject)]
pub struct AddLabelsToLabelablePayload {
    pub client_mutation_id: Option<String>,
}
#[derive(SimpleObject)]
pub struct RemoveLabelsFromLabelablePayload {
    pub client_mutation_id: Option<String>,
}
#[derive(SimpleObject)]
pub struct AddCommentPayload {
    pub client_mutation_id: Option<String>,
    pub comment_edge: Option<IssueCommentEdge>,
}
#[derive(SimpleObject)]
pub struct IssueCommentEdge {
    pub node: Option<IssueComment>,
}

/// Puts back the Forgejo URL of each gateway media link this caller was given, so text read
/// through the gateway and written back (a description, a comment, a commit message) never stores
/// a link that expires. Text holding a gateway image link it can't put back is refused before any
/// write, since saving it would store a link that lets anyone load the image while it lasts.
fn restore_media(
    ctx: &Context<'_>,
    session: &Session,
    body: &str,
) -> async_graphql::Result<String> {
    match (
        ctx.data_opt::<crate::media::MediaStore>(),
        ctx.data_opt::<url::Url>(),
    ) {
        (Some(media), Some(public)) => media.restore_markdown(body, session, public).map_err(|_| {
            async_graphql::Error::new(
                "The text holds an image link from this gateway that has expired or wasn't issued to this login. Read the pull request again and redo the change.",
            )
            .extend_with(|_, e| e.set("type", "UNPROCESSABLE"))
        }),
        _ => Ok(body.to_owned()),
    }
}
