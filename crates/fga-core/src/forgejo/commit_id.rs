//! Which commit names Forgejo takes as given. The wrapper and the gateway read a PR's statuses and
//! its behind check only by such names.

/// Whether `sha` is a whole SHA-1 or SHA-256 commit ID in the lowercase hex Forgejo writes. Forgejo
/// takes only such an ID as given; it looks anything else up as a name first
/// (`routers/api/v1/utils/git.go` `ConvertToObjectID`), so a branch or tag could stand in for it.
pub fn full_commit_id(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64)
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
