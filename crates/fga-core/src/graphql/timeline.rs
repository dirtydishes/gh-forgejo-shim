//! `PullRequest.timelineItems`, for the kinds of event the gateway answers in full: a merge
//! queue's, which Forgejo doesn't have, and review dismissals, which Forgejo records on the pull
//! request's timeline. T3 Code asks for a pull request's last removal from a merge queue alongside
//! its detail, and for its review dismissals with its conversation.
use super::*;
use crate::{forgejo, forgejo::Session, ids::node_id};
use async_graphql::{Context, Enum, ID, SimpleObject, Union};
use std::{collections::HashMap, sync::Arc};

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
    /// list no longer has it. Every dismissal of one review shares it.
    pub review: Option<Arc<PullRequestReview>>,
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
    if !kinds.contains(&PullRequestTimelineItemsItemType::ReviewDismissedEvent) {
        let p = page(
            Vec::<PullRequestTimelineItems>::new(),
            window.first,
            window.last,
            window.after,
            window.before,
        )?;
        return Ok(connection(p));
    }
    window.bounded()?;
    if since.is_some() || skip.is_some() {
        return Err("timelineItems takes no `since` or `skip` for review dismissals".into());
    }
    let session = ctx.data_unchecked::<Session>();
    // The page is cut from the bare events, so only its own dismissals read their reviews.
    let Page {
        nodes: events,
        total,
        filtered,
        info,
    } = page(
        review_dismissals(session, pull).await?,
        window.first,
        window.last,
        window.after,
        window.before,
    )?;
    let nodes = if events.is_empty() {
        Vec::new()
    } else {
        let reviews = session
            .reviews(&pull.owner, &pull.repo, pull.source.number)
            .await
            .map_err(error)?;
        dismissal_nodes(pull, &session.viewer.login, events, reviews)
    };
    Ok(connection(Page {
        nodes,
        total,
        filtered,
        info,
    }))
}

/// GitHub's counts: every item of the kinds asked for, those between the cursors, and the page's.
fn connection(p: Page<PullRequestTimelineItems>) -> PullRequestTimelineItemsConnection {
    PullRequestTimelineItemsConnection {
        page_count: i32::try_from(p.nodes.len()).unwrap_or(i32::MAX),
        nodes: Some(p.nodes.into_iter().map(Some).collect()),
        total_count: p.total,
        filtered_count: p.filtered,
        page_info: p.info,
    }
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

/// Every dismissal on the pull request's timeline, oldest first. Forgejo serves the timeline under
/// `read:issue`: without it, the pull request reads as having none, as its conversation `comments`
/// do, and the request logs the missing scope.
async fn review_dismissals(
    session: &Session,
    pull: &PullRequest,
) -> async_graphql::Result<Vec<forgejo::TimelineEvent>> {
    let events = match session
        .timeline(&pull.owner, &pull.repo, pull.source.number)
        .await
    {
        Ok(events) => events,
        Err(forgejo::Error::MissingScope(scope)) => {
            session.hidden(&scope);
            return Ok(Vec::new());
        }
        Err(other) => return Err(error(other)),
    };
    Ok(events
        .into_iter()
        .filter(|event| event.kind == "dismiss_review")
        .collect())
}

/// One page's dismissals, each with its review as `reviews` lists it for `viewer`. Each review a
/// dismissal names is built once and shared by every dismissal of it.
fn dismissal_nodes(
    pull: &PullRequest,
    viewer: &str,
    events: Vec<forgejo::TimelineEvent>,
    reviews: Vec<forgejo::Review>,
) -> Vec<PullRequestTimelineItems> {
    let named: std::collections::HashSet<i64> = events.iter().map(|e| e.review_id).collect();
    let by_id: HashMap<i64, Arc<PullRequestReview>> = reviews
        .into_iter()
        .filter(|review| named.contains(&review.id) && listed(review, viewer))
        .map(|source| {
            let review = PullRequestReview {
                owner: pull.owner.clone(),
                repo: pull.repo.clone(),
                number: pull.source.number,
                head_sha: pull.source.head.sha.clone(),
                source,
            };
            (review.source.id, Arc::new(review))
        })
        .collect();
    let scope = format!("{}/{}", pull.owner, pull.repo);
    events
        .into_iter()
        .map(|event| {
            PullRequestTimelineItems::ReviewDismissedEvent(ReviewDismissedEvent {
                id: ID(node_id("ReviewDismissedEvent", &scope, event.id)),
                review: by_id.get(&event.review_id).cloned(),
                created_at: DateTime(event.created_at),
                actor: Some(User(event.user).into()),
                dismissal_message: Some(event.body).filter(|message| !message.is_empty()),
            })
        })
        .collect()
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

    /// Dismissals of the same review, on one page or several, share that review rather than each
    /// carrying a copy of it.
    #[test]
    fn dismissals_of_one_review_share_it() {
        let user = serde_json::json!({"id":1,"login":"e2e","full_name":"","avatar_url":""});
        let pull: forgejo::PullRequest = serde_json::from_value(serde_json::json!({
            "number":4,"title":"T","body":"","state":"open","merged":false,"draft":false,
            "html_url":"","created_at":"","updated_at":"","user":user,"labels":[],
            "head":{"ref":"feat","label":"feat","sha":"1"},"base":{"ref":"main","label":"main","sha":"2"}
        }))
        .unwrap();
        let pull = PullRequest::new(pull, "e2e", "oracle");
        let review: forgejo::Review = serde_json::from_value(serde_json::json!({
            "id":7,"user":user,"body":"x".repeat(64),"state":"APPROVED","submitted_at":"",
            "commit_id":"1","dismissed":true
        }))
        .unwrap();
        let event = |id: i64, review_id: i64| -> forgejo::TimelineEvent {
            serde_json::from_value(serde_json::json!({
                "id":id,"type":"dismiss_review","created_at":"","user":user,"body":"",
                "review_id":review_id
            }))
            .unwrap()
        };
        let events: Vec<_> = (0..20)
            .map(|id| event(id, if id % 5 == 0 { 77 } else { 7 }))
            .collect();
        let nodes = dismissal_nodes(&pull, "e2e", events, vec![review]);
        let reviews: Vec<Arc<PullRequestReview>> = nodes
            .into_iter()
            .filter_map(|node| match node {
                PullRequestTimelineItems::ReviewDismissedEvent(event) => event.review,
                _ => None,
            })
            .collect();
        assert_eq!(reviews.len(), 16);
        assert!(reviews.iter().all(|r| Arc::ptr_eq(r, &reviews[0])));
        assert_eq!(Arc::strong_count(&reviews[0]), 16);
    }
}
