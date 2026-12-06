//! The repo-scoped subset of GitHub search emitted by gh. Reject everything else.
use crate::forgejo;
use time::{Duration, OffsetDateTime, PrimitiveDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Pulls,
    Issues,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    All,
    Open,
    Closed,
    Merged,
}
impl State {
    pub fn upstream(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Open => "open",
            Self::Closed | Self::Merged => "closed",
        }
    }
    pub fn matches_pull(self, pr: &forgejo::PullRequest) -> bool {
        match self {
            Self::All => true,
            Self::Open => pr.state == "open" && !pr.merged,
            // Search state:closed includes merged PRs; Repository.pullRequests
            // uses the distinct CLOSED enum and filters it separately.
            Self::Closed => pr.state == "closed" || pr.merged,
            Self::Merged => pr.merged,
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub enum Sort {
    Relevance,
    #[default]
    CreatedDesc,
    CreatedAsc,
    UpdatedDesc,
    UpdatedAsc,
    CommentsDesc,
    CommentsAsc,
}
impl Sort {
    pub fn upstream(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::CreatedDesc => "latest",
            Self::CreatedAsc => "oldest",
            Self::UpdatedDesc => "recentupdate",
            Self::UpdatedAsc => "leastupdate",
            Self::CommentsDesc => "mostcomment",
            Self::CommentsAsc => "leastcomment",
        }
    }
}
#[derive(Debug)]
pub struct Search {
    pub owner: String,
    pub repo: String,
    pub kind: Kind,
    pub state: State,
    pub filters: Filters,
    pub head: Option<String>,
    pub base: Option<String>,
    pub reviewer: Option<String>,
    pub title_only: bool,
    /// `merged:`; Forgejo's pull list has no merge-time filter, so the gateway applies it.
    pub merged: Option<Range>,
}
/// A span of time from GitHub's date qualifiers, half open: `since` counts, `before` doesn't.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Range {
    pub since: Option<OffsetDateTime>,
    pub before: Option<OffsetDateTime>,
}
impl Range {
    /// GitHub's forms: `D`, `>D`, `>=D`, `<D`, `<=D`, `D..D`, `D..*` and `*..D`, where `D` is a
    /// day (`2026-11-01`, UTC) or a time (`2026-11-01T09:30:00`, UTC unless it names an offset).
    /// A day covers all of it and a time its whole second, so `<=2026-11-01` takes in that day.
    fn parse(value: &str) -> Result<Self, String> {
        let invalid = || format!("invalid date qualifier: {value}");
        let span = |text: &str| moment(text).ok_or_else(invalid);
        let (since, before) = if let Some((from, to)) = value.split_once("..") {
            let since = if from == "*" {
                None
            } else {
                Some(span(from)?.0)
            };
            let before = if to == "*" { None } else { Some(span(to)?.1) };
            if since.is_none() && before.is_none() {
                return Err(invalid());
            }
            (since, before)
        } else if let Some(text) = value.strip_prefix(">=") {
            (Some(span(text)?.0), None)
        } else if let Some(text) = value.strip_prefix('>') {
            (Some(span(text)?.1), None)
        } else if let Some(text) = value.strip_prefix("<=") {
            (None, Some(span(text)?.1))
        } else if let Some(text) = value.strip_prefix('<') {
            (None, Some(span(text)?.0))
        } else {
            let (start, end) = span(value)?;
            (Some(start), Some(end))
        };
        Ok(Self { since, before })
    }

    /// Both ranges at once, as GitHub joins repeated qualifiers: `merged:>=A merged:<B`.
    fn and(self, other: Self) -> Self {
        Self {
            since: self.since.max(other.since),
            before: match (self.before, other.before) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        }
    }

    /// Whether a Forgejo timestamp falls in the range. A missing or unreadable one never does.
    pub fn contains(&self, at: Option<&str>) -> bool {
        at.and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
            .is_some_and(|at| {
                self.since.is_none_or(|since| at >= since)
                    && self.before.is_none_or(|before| at < before)
            })
    }
}
/// The span a GitHub date names: a whole UTC day, the second a time names, or the instant a
/// time with a fraction names.
fn moment(text: &str) -> Option<(OffsetDateTime, OffsetDateTime)> {
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    // Rfc3339 checks the calendar; the fixed shape keeps out forms it would also accept.
    let shape = date.len() == 10
        && date.char_indices().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !shape {
        return None;
    }
    let Some(time) = time else {
        let start = OffsetDateTime::parse(&format!("{date}T00:00:00Z"), &Rfc3339).ok()?;
        return Some((start, after(start, Duration::days(1))));
    };
    let full = if time.ends_with(['Z', 'z']) || time.contains(['+', '-']) {
        text.to_owned()
    } else {
        format!("{text}Z")
    };
    let start = OffsetDateTime::parse(&full, &Rfc3339).ok()?;
    // A time with a fraction names that instant; one without names its whole second.
    let length = if time.contains('.') {
        Duration::NANOSECOND
    } else {
        Duration::SECOND
    };
    Some((start, after(start, length)))
}
/// The end of a span that starts at `start`. The last day `time` can hold has no successor, so its
/// span runs to the last moment instead.
fn after(start: OffsetDateTime, length: Duration) -> OffsetDateTime {
    start
        .checked_add(length)
        .unwrap_or(PrimitiveDateTime::MAX.assume_utc())
}
#[derive(Debug, Default)]
pub struct Filters {
    pub author: Option<String>,
    pub assignee: Option<String>,
    pub mention: Option<String>,
    pub labels: Vec<String>,
    pub words: Vec<String>,
    pub sort: Sort,
}
impl Filters {
    pub fn upstream(&self, state: State, kind: Kind) -> Vec<(&'static str, String)> {
        let mut query = vec![
            ("state", state.upstream().into()),
            (
                "type",
                match kind {
                    Kind::Pulls => "pulls",
                    Kind::Issues => "issues",
                }
                .into(),
            ),
            ("sort", self.sort.upstream().into()),
        ];
        for (name, value) in [
            ("created_by", &self.author),
            ("assigned_by", &self.assignee),
            ("mentioned_by", &self.mention),
        ] {
            if let Some(value) = value {
                query.push((name, value.clone()));
            }
        }
        if !self.labels.is_empty() {
            query.push(("labels", self.labels.join(",")));
        }
        if !self.words.is_empty() {
            query.push(("q", self.keywords()));
        }
        query
    }

    /// Forgejo's keyword syntax (`modules/indexer/issues/internal/qstring.go:47-110`): `+` makes
    /// a term required, as every GitHub term is. Quotes make it exact, so neither a fuzzy match
    /// nor one of Forgejo's own filters like `is:open`. Inside quotes, `\` escapes `"` and `\`.
    fn keywords(&self) -> String {
        self.words
            .iter()
            .map(|word| format!("+\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(" ")
    }
}
/// Terms, each marked if it opens with a quote: that makes it a keyword, while gh's
/// `label:"needs work"` stays a qualifier.
fn tokens(query: &str) -> Result<Vec<(String, bool)>, String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    let mut escaped = false;
    for c in query.chars() {
        if escaped {
            word.push(c);
            escaped = false;
        } else if c == '\\' && quoted {
            escaped = true;
        } else if c == '"' {
            was_quoted |= word.is_empty() && !quoted;
            quoted = !quoted;
        } else if c.is_whitespace() && !quoted {
            if !word.is_empty() {
                result.push((std::mem::take(&mut word), was_quoted));
            }
            was_quoted = false;
        } else {
            word.push(c);
        }
    }
    if quoted || escaped {
        return Err("unterminated search quote".into());
    }
    if !word.is_empty() {
        result.push((word, was_quoted));
    }
    Ok(result)
}
impl Search {
    pub fn parse(query: &str, viewer: &str) -> Result<Self, String> {
        let mut result = Self {
            owner: String::new(),
            repo: String::new(),
            kind: Kind::Pulls,
            state: State::All,
            filters: Filters::default(),
            head: None,
            base: None,
            reviewer: None,
            title_only: false,
            merged: None,
        };
        let mut repository = false;
        let mut kind = None;
        let mut state = None;
        let login = |value: &str| {
            if value == "@me" {
                viewer.to_owned()
            } else {
                value.to_owned()
            }
        };
        let mut depth = 0;
        let mut sort_explicit = false;
        for (term, quoted) in tokens(query)? {
            if quoted {
                result.filters.words.push(term);
                continue;
            }
            match term.as_str() {
                "(" => {
                    depth += 1;
                    continue;
                }
                ")" if depth > 0 => {
                    depth -= 1;
                    continue;
                }
                ")" => return Err("unmatched search parenthesis".into()),
                _ => {}
            }
            let Some((key, value)) = term.split_once(':') else {
                if matches!(term.as_str(), "OR" | "AND" | "NOT") || term.starts_with('-') {
                    return Err(format!("unsupported search term: {term}"));
                }
                result.filters.words.push(term);
                continue;
            };
            if value.is_empty() {
                return Err(format!("empty search qualifier: {key}"));
            }
            match (key, value) {
                ("repo", value) if !repository => {
                    let (owner, repo) = value
                        .split_once('/')
                        .filter(|(o, r)| !o.is_empty() && !r.is_empty() && !r.contains('/'))
                        .ok_or("invalid repo qualifier")?;
                    result.owner = owner.into();
                    result.repo = repo.into();
                    repository = true;
                }
                ("is" | "type", "pr" | "issue") => {
                    let next = if value == "pr" {
                        Kind::Pulls
                    } else {
                        Kind::Issues
                    };
                    if kind.is_some_and(|k| k != next) {
                        return Err("conflicting search types".into());
                    }
                    kind = Some(next);
                    result.kind = next;
                }
                ("is" | "state", "open" | "closed" | "merged") => {
                    let next = match value {
                        "open" => State::Open,
                        "closed" => State::Closed,
                        _ => State::Merged,
                    };
                    if state.is_some_and(|s| s != next) {
                        return Err("conflicting search states".into());
                    }
                    state = Some(next);
                    result.state = next;
                }
                ("author", value) if result.filters.author.is_none() => {
                    result.filters.author = Some(login(value))
                }
                ("assignee", value) if result.filters.assignee.is_none() => {
                    result.filters.assignee = Some(login(value))
                }
                ("review-requested", value) if result.reviewer.is_none() => {
                    result.reviewer = Some(login(value))
                }
                ("label", value) => result.filters.labels.push(value.into()),
                ("head", value) if result.head.is_none() => result.head = Some(value.into()),
                ("base", value) if result.base.is_none() => result.base = Some(value.into()),
                ("in", "title") => result.title_only = true,
                ("merged", value) => {
                    let range = Range::parse(value)?;
                    result.merged = Some(result.merged.map_or(range, |r| r.and(range)));
                }
                ("sort", value) if !sort_explicit => {
                    sort_explicit = true;
                    result.filters.sort = match value {
                        "created-desc" => Sort::CreatedDesc,
                        "created-asc" => Sort::CreatedAsc,
                        "updated-desc" => Sort::UpdatedDesc,
                        "updated-asc" => Sort::UpdatedAsc,
                        "comments-desc" => Sort::CommentsDesc,
                        "comments-asc" => Sort::CommentsAsc,
                        _ => return Err(format!("unsupported sort qualifier: {value}")),
                    }
                }
                _ => return Err(format!("unsupported search qualifier: {key}:{value}")),
            }
        }
        if depth != 0 {
            return Err("unmatched search parenthesis".into());
        }
        // Only a merged PR has a merge time. Asking Forgejo for closed PRs alone, not all, also
        // keeps open ones out of its pages.
        if result.merged.is_some() && state.is_none() {
            result.state = State::Merged;
        }
        if !sort_explicit && !result.filters.words.is_empty() {
            result.filters.sort = Sort::Relevance;
        }
        if !repository || (kind.is_none() && result.reviewer.is_none()) {
            return Err("search requires repo and type qualifiers".into());
        }
        if result.kind == Kind::Issues
            && (result.head.is_some()
                || result.base.is_some()
                || result.reviewer.is_some()
                || result.merged.is_some()
                || result.state == State::Merged)
        {
            return Err("PR qualifiers cannot filter issues".into());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_gh_qualifiers_and_rejects_unhandled_semantics() {
        let s = Search::parse("author:@me assignee:someone label:\"needs work\" head:s/pass base:main repo:o/r type:pr is:merged sort:updated-asc scenario in:title", "viewer").unwrap();
        assert_eq!(s.filters.author.as_deref(), Some("viewer"));
        assert_eq!(s.filters.labels, ["needs work"]);
        assert!(s.title_only);
        assert_eq!(
            s.filters.upstream(s.state, s.kind),
            vec![
                ("state", "closed".into()),
                ("type", "pulls".into()),
                ("sort", "leastupdate".into()),
                ("created_by", "viewer".into()),
                ("assigned_by", "someone".into()),
                ("labels", "needs work".into()),
                ("q", "+\"scenario\"".into())
            ]
        );
        let s = Search::parse(
            r#"repo:o/r type:issue "broken feature" "is:open" "say \"hi\"" plain"#,
            "viewer",
        )
        .unwrap();
        assert_eq!(s.state, State::All, "a quoted qualifier is a keyword");
        assert_eq!(
            s.filters.keywords(),
            r#"+"broken feature" +"is:open" +"say \"hi\"" +"plain""#
        );
        for term in [
            "unknown:x",
            "is:draft",
            "in:body",
            "sort:invalid",
            "repo:o/other",
            "author:a author:b",
            "is:open is:merged",
            "OR",
            "label:\"unclosed",
            "merged:yesterday",
            "merged:>=2026-11",
            "merged:>=2026-02-30",
            "merged:*..*",
            "merged:2026-11-01..",
            "merged:>=2026-11-01T25:00:00",
        ] {
            assert!(
                Search::parse(&format!("repo:o/r type:pr {term}"), "viewer").is_err(),
                "{term}"
            );
        }
    }

    /// gh passes `--search` through, so `pr list --state merged --search "merged:>=D"` reaches
    /// the gateway as one query with both (#375).
    #[test]
    fn merged_takes_githubs_date_ranges() {
        let matches = |range: &str, at: &str| {
            Search::parse(&format!("repo:o/r is:pr merged:{range}"), "viewer")
                .unwrap()
                .merged
                .unwrap()
                .contains(Some(at))
        };
        for (range, inside, outside) in [
            (
                ">=2026-11-01",
                "2026-11-01T00:00:00Z",
                "2026-10-31T23:59:59Z",
            ),
            (
                ">2026-11-01",
                "2026-11-02T00:00:00Z",
                "2026-11-01T23:59:59Z",
            ),
            (
                "<2026-11-01",
                "2026-10-31T23:59:59Z",
                "2026-11-01T00:00:00Z",
            ),
            (
                "<=2026-11-01",
                "2026-11-01T23:59:59Z",
                "2026-11-02T00:00:00Z",
            ),
            ("2026-11-01", "2026-11-01T12:00:00Z", "2026-11-02T00:00:00Z"),
            (
                "2026-11-01..2026-11-03",
                "2026-11-03T23:59:59Z",
                "2026-11-04T00:00:00Z",
            ),
            (
                "2026-11-01..*",
                "2027-01-01T00:00:00Z",
                "2026-10-31T23:59:59Z",
            ),
            (
                "*..2026-11-01",
                "2020-01-01T00:00:00Z",
                "2026-11-02T00:00:00Z",
            ),
            // Forgejo answers in its own offset: this is 2026-10-31T23:30:00Z.
            (
                ">=2026-11-01",
                "2026-11-01T09:00:00+09:00",
                "2026-11-01T08:30:00+09:00",
            ),
            (
                ">=2026-11-01T10:00:00",
                "2026-11-01T10:00:00Z",
                "2026-11-01T09:59:59Z",
            ),
            (
                ">2026-11-01T10:00:00+02:00",
                "2026-11-01T08:00:01Z",
                "2026-11-01T08:00:00Z",
            ),
            // A fraction names an instant inside its second.
            (
                "<2024-01-31T21:04:12.5Z",
                "2024-01-31T21:04:12Z",
                "2024-01-31T21:04:12.5Z",
            ),
            (
                ">=2024-01-31T21:04:12.5Z",
                "2024-01-31T21:04:12.5Z",
                "2024-01-31T21:04:12Z",
            ),
        ] {
            assert!(matches(range, inside), "{range} holds {inside}");
            assert!(!matches(range, outside), "{range} leaves out {outside}");
        }
        let s = Search::parse(
            "repo:o/r type:pr merged:>=2026-11-01 merged:<2026-11-03",
            "viewer",
        )
        .unwrap();
        let range = s.merged.unwrap();
        assert!(range.contains(Some("2026-11-02T23:59:59Z")));
        assert!(!range.contains(Some("2026-11-03T00:00:00Z")));
        assert!(!range.contains(Some("2026-10-31T00:00:00Z")));
        assert!(!range.contains(None), "an unmerged PR has no merge time");
        assert_eq!(s.state, State::Merged, "only merged PRs match merged:");
        assert_eq!(
            s.filters.upstream(s.state, s.kind)[0],
            ("state", "closed".into())
        );
        let s = Search::parse("repo:o/r type:pr is:open merged:>=2026-11-01", "viewer").unwrap();
        assert_eq!(
            s.state,
            State::Open,
            "GitHub answers this with no PRs, not an error"
        );
        assert!(Search::parse("repo:o/r type:issue merged:>=2026-11-01", "viewer").is_err());
    }

    /// The last day and second `time` can hold have no successor to end their span on.
    #[test]
    fn merged_takes_the_last_representable_day() {
        for range in [
            ">=9999-12-31",
            "<9999-12-31",
            "9999-12-31",
            ">9999-12-31",
            "9999-12-31T23:59:59Z",
            "2026-11-01..9999-12-31",
        ] {
            assert!(
                Search::parse(&format!("repo:o/r is:pr merged:{range}"), "viewer").is_ok(),
                "{range}"
            );
        }
        let s = Search::parse("repo:o/r is:pr merged:>=9999-12-31", "viewer").unwrap();
        assert!(!s.merged.unwrap().contains(Some("2026-11-01T00:00:00Z")));
    }
}
