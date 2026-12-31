use base64::{Engine, engine::general_purpose::STANDARD};

/// Opaque, stable IDs; no local database or GitHub numeric IDs are involved.
pub fn node_id(kind: &str, repository: &str, id: impl std::fmt::Display) -> String {
    STANDARD.encode(format!("fga:{kind}:{repository}:{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_includes_kind_repository_and_number() {
        assert_eq!(
            STANDARD
                .decode(node_id("PullRequest", "e2e/oracle", 1))
                .unwrap(),
            b"fga:PullRequest:e2e/oracle:1"
        );
        assert_ne!(
            node_id("PullRequest", "a/r", 1),
            node_id("PullRequest", "b/r", 1)
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct NodeId {
    pub kind: String,
    pub owner: String,
    pub repository: String,
    pub number: i32,
}

/// A review thread's ID holds its pull request's number and its first comment's ID, as Forgejo
/// finds a code comment only through its pull request.
pub fn thread_id(repository: &str, number: i32, comment: i64) -> String {
    node_id(THREAD, repository, format!("{number}/{comment}"))
}

const THREAD: &str = "PullRequestReviewThread";

/// The thread's pull request, and its first comment's ID.
pub fn decode_thread(value: &str) -> Option<(NodeId, i64)> {
    let (kind, owner, repository, id) = parts(value)?;
    let (number, comment) = id.split_once('/')?;
    let number = number.parse().ok().filter(|n: &i32| *n > 0)?;
    let comment = comment.parse().ok()?;
    (kind == THREAD).then_some((
        NodeId {
            kind,
            owner,
            repository,
            number,
        },
        comment,
    ))
}

pub fn decode(value: &str) -> Option<NodeId> {
    let (kind, owner, repository, id) = parts(value)?;
    let number = id.parse().ok().filter(|n: &i32| *n > 0)?;
    Some(NodeId {
        kind,
        owner,
        repository,
        number,
    })
}

/// An ID's kind, owner, repository and last part.
fn parts(value: &str) -> Option<(String, String, String, String)> {
    let bytes = STANDARD.decode(value).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut parts = text.split(':');
    if parts.next()? != "fga" {
        return None;
    }
    let kind = parts.next()?.to_owned();
    let (owner, repository) = parts.next()?.split_once('/')?;
    if owner.is_empty() || repository.is_empty() || repository.contains('/') {
        return None;
    }
    let id = parts.next()?.to_owned();
    if parts.next().is_some() {
        return None;
    }
    Some((kind, owner.into(), repository.into(), id))
}

#[cfg(test)]
mod decode_tests {
    use super::*;
    #[test]
    fn round_trip_and_malformed_ids() {
        assert_eq!(
            decode(&node_id("PullRequest", "o/r", 42)),
            Some(NodeId {
                kind: "PullRequest".into(),
                owner: "o".into(),
                repository: "r".into(),
                number: 42
            })
        );
        for value in [
            "garbage".into(),
            STANDARD.encode("other:PullRequest:o/r:1"),
            node_id("PullRequest", "o/r", -1),
            node_id("PullRequest", "o/r/x", 1),
            STANDARD.encode("fga:PullRequest:o/r:1:extra"),
        ] {
            assert_eq!(decode(&value), None);
        }
    }

    #[test]
    fn a_thread_id_holds_its_pull_request() {
        let id = thread_id("o/r", 42, 7_000_000_000);
        let (pull, comment) = decode_thread(&id).expect("a thread");
        assert_eq!(
            (pull.owner.as_str(), pull.repository.as_str(), pull.number),
            ("o", "r", 42)
        );
        assert_eq!(comment, 7_000_000_000);
        assert_eq!(decode(&id), None, "never read as another kind's number");
        for value in [
            node_id("PullRequest", "o/r", "1/2"),
            // The gateway's IDs before 0.7.7, which name no pull request.
            node_id("PullRequestReviewThread", "o/r", 80),
            node_id("PullRequestReviewThread", "o/r", "0/80"),
            node_id("PullRequestReviewThread", "o/r", "1/80/2"),
        ] {
            assert_eq!(decode_thread(&value), None);
        }
    }
}
