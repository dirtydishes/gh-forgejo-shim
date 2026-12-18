//! `Issue.timelineItems`, from Forgejo's issue timeline: closes and reopens, labels, assignees,
//! title changes and references from other issues and pull requests. T3 Code's issue view reads
//! these alongside the issue.
use super::*;
use crate::{forgejo, ids::node_id};
use async_graphql::{Context, Enum, ID, SimpleObject, Union};

/// GitHub's issue timeline item kinds, as clients may name any.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Enum)]
pub enum IssueTimelineItemsItemType {
    AddedToProjectEvent,
    AssignedEvent,
    ClosedEvent,
    CommentDeletedEvent,
    ConnectedEvent,
    ConvertedNoteToIssueEvent,
    ConvertedToDiscussionEvent,
    CrossReferencedEvent,
    DemilestonedEvent,
    DisconnectedEvent,
    IssueComment,
    LabeledEvent,
    LockedEvent,
    MarkedAsDuplicateEvent,
    MentionedEvent,
    MilestonedEvent,
    MovedColumnsInProjectEvent,
    ParentIssueAddedEvent,
    ParentIssueRemovedEvent,
    PinnedEvent,
    ReferencedEvent,
    RemovedFromProjectEvent,
    RenamedTitleEvent,
    ReopenedEvent,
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

/// A page's bounds, as a connection field takes them.
pub(super) struct Window {
    pub first: Option<i32>,
    pub last: Option<i32>,
    pub after: Option<String>,
    pub before: Option<String>,
}
impl Window {
    /// GitHub's rule for every connection it pages: name a page size, of at most 100.
    pub(super) fn bounded(&self) -> async_graphql::Result<()> {
        if self.first.or(self.last).is_none() {
            return Err(
                "You must provide a `first` or `last` value to properly paginate the \
                 `timelineItems` connection."
                    .into(),
            );
        }
        if let Some(over) = [self.first, self.last]
            .into_iter()
            .flatten()
            .find(|n| *n > 100)
        {
            return Err(format!(
                "Requesting {over} records on the `timelineItems` connection exceeds the limit \
                 of 100 records."
            )
            .into());
        }
        Ok(())
    }
}

#[derive(SimpleObject)]
pub struct ClosedEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
}
#[derive(SimpleObject)]
pub struct ReopenedEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
}
#[derive(SimpleObject)]
pub struct LabeledEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    pub label: Label,
}
#[derive(SimpleObject)]
pub struct UnlabeledEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    pub label: Label,
}
/// Who an issue was assigned to. Forgejo assigns users only.
#[derive(Union)]
pub enum Assignee {
    User(User),
    Bot(Bot),
    Mannequin(Mannequin),
    Organization(Organization),
}
#[derive(SimpleObject)]
pub struct AssignedEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    /// Null when Forgejo no longer has the user.
    pub assignee: Option<Assignee>,
}
#[derive(SimpleObject)]
pub struct UnassignedEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    pub assignee: Option<Assignee>,
}
#[derive(SimpleObject)]
pub struct RenamedTitleEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    pub current_title: String,
    pub previous_title: String,
}
/// The issue or pull request a reference was made from.
#[derive(Union)]
pub enum ReferencedSubject {
    Issue(Issue),
    PullRequest(PullRequest),
}
#[derive(SimpleObject)]
pub struct CrossReferencedEvent {
    pub id: ID,
    pub created_at: DateTime,
    pub actor: Option<Actor>,
    pub source: ReferencedSubject,
    /// Whether merging the source closes this issue: a closing keyword Forgejo still holds.
    pub will_close_target: bool,
    pub is_cross_repository: bool,
}
/// GraphQL names each variant after its type, which GitHub names after the event.
#[allow(clippy::enum_variant_names)]
#[derive(Union)]
pub enum IssueTimelineItems {
    ClosedEvent(ClosedEvent),
    ReopenedEvent(ReopenedEvent),
    LabeledEvent(LabeledEvent),
    UnlabeledEvent(UnlabeledEvent),
    AssignedEvent(AssignedEvent),
    UnassignedEvent(UnassignedEvent),
    RenamedTitleEvent(RenamedTitleEvent),
    CrossReferencedEvent(CrossReferencedEvent),
}
#[derive(SimpleObject)]
pub struct IssueTimelineItemsConnection {
    pub nodes: Option<Vec<Option<IssueTimelineItems>>>,
    pub total_count: i32,
    pub filtered_count: i32,
    pub page_count: i32,
    pub page_info: PageInfo,
}

/// The kinds the gateway serves, by the Forgejo event each comes from.
fn kind(event: &forgejo::TimelineEvent) -> Option<IssueTimelineItemsItemType> {
    use IssueTimelineItemsItemType as Kind;
    Some(match event.kind.as_str() {
        "close" => Kind::ClosedEvent,
        "reopen" => Kind::ReopenedEvent,
        // A label Forgejo has since deleted comes without one; GitHub's event always names one.
        "label" if event.label.is_some() => {
            if event.body == "1" {
                Kind::LabeledEvent
            } else {
                Kind::UnlabeledEvent
            }
        }
        "assignees" if event.removed_assignee => Kind::UnassignedEvent,
        "assignees" => Kind::AssignedEvent,
        "change_title" => Kind::RenamedTitleEvent,
        // A reference from another issue or pull request, from its text or from a comment on it.
        "issue_ref" | "pull_ref" | "comment_ref" if event.ref_issue.is_some() => {
            Kind::CrossReferencedEvent
        }
        _ => return None,
    })
}

/// The issue's events of the kinds `item_types` names, oldest first. Kinds the gateway doesn't
/// serve, or none named (GitHub reads that as every kind), are an error rather than a timeline
/// that leaves out what Forgejo recorded. A reference whose source the token can't read, or that
/// comes past the request's item reads ([`forgejo::Session::item_read`]), is a null node.
pub(super) async fn issue_timeline_items(
    ctx: &Context<'_>,
    issue: &Issue,
    item_types: Option<Vec<IssueTimelineItemsItemType>>,
    window: Window,
) -> async_graphql::Result<IssueTimelineItemsConnection> {
    use IssueTimelineItemsItemType as Kind;
    const SERVED: [Kind; 8] = [
        Kind::ClosedEvent,
        Kind::ReopenedEvent,
        Kind::LabeledEvent,
        Kind::UnlabeledEvent,
        Kind::AssignedEvent,
        Kind::UnassignedEvent,
        Kind::RenamedTitleEvent,
        Kind::CrossReferencedEvent,
    ];
    let kinds = item_types.unwrap_or_default();
    if kinds.is_empty() || kinds.iter().any(|kind| !SERVED.contains(kind)) {
        return Err(
            "Issue.timelineItems serves only closed, reopened, labeled, unlabeled, \
                    assigned, unassigned, renamed title and cross-referenced events"
                .into(),
        );
    }
    // Each reference on the page reads its source.
    window.bounded()?;
    let session = ctx.data_unchecked::<forgejo::Session>();
    let events: Vec<(Kind, forgejo::TimelineEvent)> = session
        .timeline(&issue.owner, &issue.repo, issue.source.number)
        .await
        .map_err(error)?
        .into_iter()
        .filter_map(|event| kind(&event).map(|kind| (kind, event)))
        .filter(|(kind, _)| kinds.contains(kind))
        .collect();
    let p = page(
        events,
        window.first,
        window.last,
        window.after,
        window.before,
    )?;
    let page_count = i32::try_from(p.nodes.len()).unwrap_or(i32::MAX);
    // Together: the references' source reads share the request's item read slots.
    let nodes = futures_util::future::try_join_all(
        p.nodes
            .into_iter()
            .map(|(kind, event)| item(session, issue, kind, event)),
    )
    .await?;
    Ok(IssueTimelineItemsConnection {
        nodes: Some(nodes),
        total_count: p.total,
        filtered_count: p.filtered,
        page_count,
        page_info: p.info,
    })
}

async fn item(
    session: &forgejo::Session,
    issue: &Issue,
    kind: IssueTimelineItemsItemType,
    event: forgejo::TimelineEvent,
) -> async_graphql::Result<Option<IssueTimelineItems>> {
    use IssueTimelineItemsItemType as Kind;
    let scope = format!("{}/{}", issue.owner, issue.repo);
    let id = |name: &str| ID(node_id(name, &scope, event.id));
    let created_at = DateTime(event.created_at.clone());
    let actor = Some(Actor::from(User(event.user.clone())));
    let label = || {
        event
            .label
            .clone()
            .map(|label| Label::new(label, &issue.owner, &issue.repo))
    };
    let assignee = || {
        event
            .assignee
            .clone()
            .map(|user| Assignee::User(User(user)))
    };
    Ok(Some(match kind {
        Kind::ClosedEvent => IssueTimelineItems::ClosedEvent(ClosedEvent {
            id: id("ClosedEvent"),
            created_at,
            actor,
        }),
        Kind::ReopenedEvent => IssueTimelineItems::ReopenedEvent(ReopenedEvent {
            id: id("ReopenedEvent"),
            created_at,
            actor,
        }),
        Kind::LabeledEvent => {
            let Some(label) = label() else {
                return Ok(None);
            };
            IssueTimelineItems::LabeledEvent(LabeledEvent {
                id: id("LabeledEvent"),
                created_at,
                actor,
                label,
            })
        }
        Kind::UnlabeledEvent => {
            let Some(label) = label() else {
                return Ok(None);
            };
            IssueTimelineItems::UnlabeledEvent(UnlabeledEvent {
                id: id("UnlabeledEvent"),
                created_at,
                actor,
                label,
            })
        }
        Kind::AssignedEvent => IssueTimelineItems::AssignedEvent(AssignedEvent {
            id: id("AssignedEvent"),
            created_at,
            actor,
            assignee: assignee(),
        }),
        Kind::UnassignedEvent => IssueTimelineItems::UnassignedEvent(UnassignedEvent {
            id: id("UnassignedEvent"),
            created_at,
            actor,
            assignee: assignee(),
        }),
        Kind::RenamedTitleEvent => IssueTimelineItems::RenamedTitleEvent(RenamedTitleEvent {
            id: id("RenamedTitleEvent"),
            created_at,
            actor,
            current_title: event.new_title.clone(),
            previous_title: event.old_title.clone(),
        }),
        Kind::CrossReferencedEvent => {
            let Some(source) = event.ref_issue.as_ref() else {
                return Ok(None);
            };
            let (owner, repo) = match &source.repository {
                Some(repository) => (repository.owner.clone(), repository.name.clone()),
                None => (issue.owner.clone(), issue.repo.clone()),
            };
            // Past the request's item reads, a reference reads as unknown, like an unreadable one.
            let Some(_slot) = session.item_read().await else {
                return Ok(None);
            };
            let read = if source.pull_request.is_some() {
                session
                    .pull_request(&owner, &repo, source.number)
                    .await
                    .map(|pull| {
                        ReferencedSubject::PullRequest(PullRequest::new(pull, &owner, &repo))
                    })
            } else {
                session
                    .issue(&owner, &repo, source.number)
                    .await
                    .map(|found| ReferencedSubject::Issue(Issue::new(found, &owner, &repo)))
            };
            let source = match read {
                Ok(source) => source,
                Err(forgejo::Error::NotFound | forgejo::Error::Forbidden) => return Ok(None),
                Err(forgejo::Error::MissingScope(scope)) => {
                    session.hidden(&scope);
                    return Ok(None);
                }
                Err(e) => return Err(error(e)),
            };
            IssueTimelineItems::CrossReferencedEvent(CrossReferencedEvent {
                id: id("CrossReferencedEvent"),
                created_at,
                actor,
                source,
                will_close_target: event.ref_action == "closes",
                is_cross_repository: !owner.eq_ignore_ascii_case(&issue.owner)
                    || !repo.eq_ignore_ascii_case(&issue.repo),
            })
        }
        // `kind` gives only the kinds above.
        _ => return Ok(None),
    }))
}
