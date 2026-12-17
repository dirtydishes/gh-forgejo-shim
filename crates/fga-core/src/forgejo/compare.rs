//! What a compare of a PR's branches proves about the commits whose checks were read. The wrapper
//! and the gateway both decide `mergeStateStatus`'s behind check from these.

use serde_json::Value;
use std::collections::HashSet;
use std::fmt;

/// A commit in a compare's list, with the commits it was built on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparedCommit {
    pub sha: String,
    pub parents: Vec<String>,
}

/// Why a compare's reply can't show which commits the head adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareError {
    /// The reply has no list of commits, or a commit without a SHA.
    NoCommitList,
    /// The list holds fewer commits than the reply counts.
    ShortList,
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoCommitList => "compare has no commit list",
            Self::ShortList => "compare lists fewer commits than it counts",
        })
    }
}

/// The commits a Forgejo compare lists, each with its parents. A list cut short could drop the
/// oldest commit, the one built on the base, so a list shorter than its count is refused.
pub fn compared_commits(compare: &Value) -> Result<Vec<ComparedCommit>, CompareError> {
    let commits = compare["commits"]
        .as_array()
        .ok_or(CompareError::NoCommitList)?;
    if compare["total_commits"].as_u64() != Some(commits.len() as u64) {
        return Err(CompareError::ShortList);
    }
    commits
        .iter()
        .map(|commit| {
            let sha = commit["sha"]
                .as_str()
                .ok_or(CompareError::NoCommitList)?
                .to_string();
            let parents = match &commit["parents"] {
                Value::Null => Vec::new(),
                Value::Array(parents) => parents
                    .iter()
                    .map(|p| {
                        p["sha"]
                            .as_str()
                            .map(str::to_string)
                            .ok_or(CompareError::NoCommitList)
                    })
                    .collect::<Result<_, _>>()?,
                _ => return Err(CompareError::NoCommitList),
            };
            Ok(ComparedCommit { sha, parents })
        })
        .collect()
}

/// Whether the head commit `head` holds the base commit `base`, from the compare's list of the
/// head branch's own commits; `None` when the list isn't wholly about `head`. Forgejo builds the
/// list in steps, so a branch that moves meanwhile can leave in it commits from another head or a
/// later base. So `head` must be the list's tip, with no listed commit built on it, and every
/// listed commit must be in its history, reached through listed parents; otherwise the answer
/// would mix other commits with the ones whose checks were read. `head` then holds `base` when
/// `base` is a listed commit's parent.
pub fn head_holds_base(commits: &[ComparedCommit], head: &str, base: &str) -> Option<bool> {
    let listed = |sha: &str| commits.iter().find(|c| c.sha == sha);
    if listed(head).is_none() || commits.iter().any(|c| c.parents.iter().any(|p| p == head)) {
        return None;
    }
    let mut reached = HashSet::new();
    let mut next = vec![head];
    while let Some(sha) = next.pop() {
        if let Some(commit) = listed(sha).filter(|_| reached.insert(sha)) {
            next.extend(commit.parents.iter().map(String::as_str));
        }
    }
    if reached.len() != commits.len() {
        return None;
    }
    Some(commits.iter().any(|c| c.parents.iter().any(|p| p == base)))
}

/// Whether `sha` is a whole SHA-1 or SHA-256 commit ID in the lowercase hex Forgejo writes. Forgejo
/// takes only such an ID as given; it looks anything else up as a name first
/// (`routers/api/v1/utils/git.go` `ConvertToObjectID`), so a branch or tag could stand in for it.
pub fn full_commit_id(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64)
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
