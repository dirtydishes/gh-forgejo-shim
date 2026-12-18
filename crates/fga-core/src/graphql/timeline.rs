//! `PullRequest.timelineItems`, for the kinds of event the gateway answers in full: a merge
//! queue's, which Forgejo doesn't have, and review dismissals, which Forgejo records on the pull
//! request's timeline. T3 Code asks for a pull request's last removal from a merge queue alongside
//! its detail, and for its review dismissals with its conversation.
use super::*;
use crate::{forgejo, forgejo::Session, ids::node_id};
use async_graphql::{Context, Enum, ID, SimpleObject, Union};

/// GitHub's timeline item kinds, all of them, as clients may name any.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Enum)]
pub enum PullRequestTimelineItemsItemType {
    AddedToMergeQueueEvent,
    AddedToProjectEvent,
    AssignedEvent,
    AutomaticBaseChangeFailedEvent,
    AutomaticBaseChangeSucceededEvent,
    AutoMergeDisabledEvent,
    AutoMergeEnabledEvent,
    AutoRebaseEnabledEvent,
    AutoSquashEnabledEvent,
    BaseRefChangedEvent,
    BaseRefDeletedEvent,
    BaseRefForcePushedEvent,
    ClosedEvent,
    CommentDeletedEvent,
    ConnectedEvent,
    ConvertedNoteToIssueEvent,
    ConvertedToDiscussionEvent,
    ConvertToDraftEvent,
    CrossReferencedEvent,
    DemilestonedEvent,
    DeployedEvent,
    DeploymentEnvironmentChangedEvent,
    DisconnectedEvent,
    HeadRefDeletedEvent,
    HeadRefForcePushedEvent,
    HeadRefRestoredEvent,
    IssueComment,
    LabeledEvent,
    LockedEvent,
    MarkedAsDuplicateEvent,
    MentionedEvent,
    MergedEvent,
    MilestonedEvent,
    MovedColumnsInProjectEvent,
    ParentIssueAddedEvent,
    ParentIssueRemovedEvent,
    PinnedEvent,
    PullRequestCommit,
    PullRequestCommitCommentThread,
    PullRequestReview,
    PullRequestReviewThread,
    PullRequestRevisionMarker,
    ReadyForReviewEvent,
    ReferencedEvent,
    RemovedFromMergeQueueEvent,
    RemovedFromProjectEvent,
    RenamedTitleEvent,
    ReopenedEvent,
    ReviewDismissedEvent,
    ReviewRequestedEvent,
    ReviewRequestRemovedEvent,
    SubscribedEvent,
    SubIssueAddedEvent,
    SubIssueRemovedEvent,
    TransferredEvent,
    UnassignedEvent,
    UnlabeledEvent,
    UnlockedEvent,
    UnmarkedAsDuplicateEvent,
    UnpinnedEvent,
    UnsubscribedEvent,
    UserBlockedEvent,
}

/// A pull request's removal from a merge queue. Forgejo has no merge queue, so none exists.
#[derive(SimpleObject)]
pub struct RemovedFromMergeQueueEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub reason: Option<String>,
}
/// A review's dismissal, from Forgejo's `dismiss_review` event.
#[derive(SimpleObject)]
pub struct ReviewDismissedEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    /// Null when the dismissal gave none: Forgejo's API takes an empty message.
    pub dismissal_message: Option<String>,
    /// The dismissed review as `PullRequest.reviews` lists it, with the same `id`; null when that
    /// list no longer has it.
    pub review: Option<Box<PullRequestReview>>,
}
#[derive(Union)]
pub enum PullRequestTimelineItems {
    RemovedFromMergeQueueEvent(RemovedFromMergeQueueEvent),
    ReviewDismissedEvent(ReviewDismissedEvent),
}
#[derive(SimpleObject)]
pub struct PullRequestTimelineItemsConnection {
    pub nodes: Option<Vec<Option<PullRequestTimelineItems>>>,
    pub total_count: i32,
    pub filtered_count: i32,
    pub page_count: i32,
    pub page_info: PageInfo,
}

/// The kinds `item_types` names, which must be among the kinds the gateway serves: merge queue
/// events, always none, and review dismissals, oldest first. Any other kind, or none named (no
/// list, or an empty one, which GitHub reads as every kind), is an error rather than a timeline
/// that leaves out what Forgejo recorded. A read of dismissals follows GitHub's page size rule and
/// refuses `since` and `skip`, which it doesn't apply.
pub(super) async fn timeline_items(
    ctx: &Context<'_>,
    pull: &PullRequest,
    item_types: Option<Vec<PullRequestTimelineItemsItemType>>,
    window: Window,
    since: Option<DateTime>,
    skip: Option<i32>,
) -> async_graphql::Result<PullRequestTimelineItemsConnection> {
    let kinds = served(item_types)?;
    let events = if kinds.contains(&PullRequestTimelineItemsItemType::ReviewDismissedEvent) {
        window.bounded()?;
        if since.is_some() || skip.is_some() {
            return Err("timelineItems takes no `since` or `skip` for review dismissals".into());
        }
        review_dismissals(ctx, pull).await?
    } else {
        Vec::new()
    };
    let p = page(
        events,
        window.first,
        window.last,
        window.after,
        window.before,
    )?;
    Ok(PullRequestTimelineItemsConnection {
        page_count: i32::try_from(p.nodes.len()).unwrap_or(i32::MAX),
        nodes: Some(p.nodes.into_iter().map(Some).collect()),
        total_count: p.total,
        filtered_count: p.filtered,
        page_info: p.info,
    })
}

/// The kinds asked for, when the gateway serves every one of them.
fn served(
    item_types: Option<Vec<PullRequestTimelineItemsItemType>>,
) -> async_graphql::Result<Vec<PullRequestTimelineItemsItemType>> {
    use PullRequestTimelineItemsItemType as Kind;
    let kinds = item_types.unwrap_or_default();
    let all_served = kinds.iter().all(|kind| {
        matches!(
            kind,
            Kind::AddedToMergeQueueEvent
                | Kind::RemovedFromMergeQueueEvent
                | Kind::ReviewDismissedEvent
        )
    });
    if kinds.is_empty() || !all_served {
        return Err(
            "PullRequest.timelineItems serves only merge queue events, which Forgejo \
             doesn't have, and review dismissals"
                .into(),
        );
    }
    Ok(kinds)
}

/// Every dismissal on the pull request's timeline, oldest first, each with its review. Forgejo
/// serves the timeline under `read:issue`: without it, the pull request reads as having none, as
/// its conversation `comments` do, and the request logs the missing scope.
async fn review_dismissals(
    ctx: &Context<'_>,
    pull: &PullRequest,
) -> async_graphql::Result<Vec<PullRequestTimelineItems>> {
    let session = ctx.data_unchecked::<Session>();
    let (owner, repo, number) = (&pull.owner, &pull.repo, pull.source.number);
    let events: Vec<forgejo::TimelineEvent> = match session.timeline(owner, repo, number).await {
        Ok(events) => events,
        Err(forgejo::Error::MissingScope(scope)) => {
            session.hidden(&scope);
            return Ok(Vec::new());
        }
        Err(other) => return Err(error(other)),
    }
    .into_iter()
    .filter(|event| event.kind == "dismiss_review")
    .collect();
    if events.is_empty() {
        return Ok(Vec::new());
    }
    let reviews = session.reviews(owner, repo, number).await.map_err(error)?;
    let scope = format!("{owner}/{repo}");
    Ok(events
        .into_iter()
        .map(|event| {
            let review = reviews
                .iter()
                .find(|review| {
                    review.id == event.review_id && listed(review, &session.viewer.login)
                })
                .map(|source| {
                    Box::new(PullRequestReview {
                        source: source.clone(),
                        owner: owner.clone(),
                        repo: repo.clone(),
                        number,
                        head_sha: pull.source.head.sha.clone(),
                    })
                });
            PullRequestTimelineItems::ReviewDismissedEvent(ReviewDismissedEvent {
                id: ID(node_id("ReviewDismissedEvent", &scope, event.id)),
                created_at: DateTime(event.created_at),
                actor: Some(User(event.user).into()),
                dismissal_message: Some(event.body).filter(|message| !message.is_empty()),
                review,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use PullRequestTimelineItemsItemType as Kind;

    fn kinds(item_types: Option<Vec<Kind>>) -> Result<Vec<Kind>, String> {
        served(item_types).map_err(|e| e.message)
    }

    #[test]
    fn only_queue_events_and_dismissals_are_served() {
        for asked in [
            vec![Kind::RemovedFromMergeQueueEvent],
            vec![
                Kind::AddedToMergeQueueEvent,
                Kind::RemovedFromMergeQueueEvent,
            ],
            vec![Kind::ReviewDismissedEvent],
            vec![Kind::RemovedFromMergeQueueEvent, Kind::ReviewDismissedEvent],
        ] {
            assert_eq!(kinds(Some(asked.clone())), Ok(asked));
        }
        // Forgejo has these; an empty answer would say the pull request has none.
        assert!(kinds(Some(vec![Kind::IssueComment])).is_err());
        assert!(
            kinds(Some(vec![
                Kind::ReviewDismissedEvent,
                Kind::PullRequestReview
            ]))
            .is_err()
        );
        assert!(kinds(None).is_err());
        // GitHub reads an empty list as every kind.
        assert!(kinds(Some(Vec::new())).is_err());
    }
}
