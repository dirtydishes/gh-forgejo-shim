//! Which commit names Forgejo takes as given. The wrapper and the gateway read a PR's statuses and
//! its behind check only by such names.

/// Whether `sha` is a full commit ID in the lowercase hex Forgejo writes: 40 digits for SHA-1.
/// Forgejo's SHA-256 repositories, still experimental there, write 64; this accepts those too,
/// but nothing here has been tested against one. Forgejo and git read only a full ID as that
/// commit; anything else, such as a branch name or an abbreviated SHA, they look up as a name
/// first (`routers/api/v1/utils/git.go` `ConvertToObjectID`), so a branch or tag could stand in
/// for it.
pub fn full_commit_id(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64)
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
