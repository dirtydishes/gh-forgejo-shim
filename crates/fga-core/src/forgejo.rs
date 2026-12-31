use futures_util::StreamExt;
use reqwest::{Client, Method, StatusCode, header::AUTHORIZATION};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::OnceCell;
use url::Url;

mod cache;
mod commit_id;
mod glob;
mod reads;
mod types;
mod writes;
use cache::SessionCache;
pub use commit_id::*;
pub use types::*;
pub use writes::*;

#[derive(Clone, Debug, thiserror::Error)]
pub enum Error {
    #[error("Bad credentials")]
    Unauthorized,
    #[error("Not Found")]
    NotFound,
    #[error("Resource not accessible by token")]
    Forbidden,
    /// Forgejo's 403 for a token that lacks the route's scope (`read:issue` for `/issues/…`,
    /// `read:organization` for `/orgs/…`), as opposed to one the user may not see at all, with the
    /// scopes Forgejo named ([`crate::scopes::named_in`]). Clients get the same message as
    /// [`Error::Forbidden`].
    #[error("Resource not accessible by token")]
    MissingScope(String),
    #[error("Forgejo request timed out")]
    Timeout,
    #[error("Forgejo returned an invalid response")]
    Upstream,
    #[error(
        "Forgejo's reply is too large: the gateway reads at most {} MiB per response and {} MiB per request",
        MAX_RESPONSE_BYTES >> 20,
        MAX_REQUEST_BYTES >> 20
    )]
    TooLarge,
}

#[derive(Clone)]
pub struct Forgejo {
    client: Client,
    base: Url,
    sessions: Arc<Mutex<SessionCache>>,
    /// [`Session::page_size`] and when it was read; Forgejo changes it only on restart.
    page_size: Arc<Mutex<Option<(usize, Instant)>>>,
    /// How long a merge keeps retrying while Forgejo is still checking the PR.
    pub(crate) merge_wait: Duration,
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Error::Timeout
        } else {
            Error::Upstream
        }
    }
}

/// A fully read upstream response, so a deadline around the request also covers its body.
struct Reply {
    status: StatusCode,
    /// Whether Forgejo's `Link` header names a next page; `None` when it sent no links.
    next: Option<bool>,
    /// Forgejo's `X-Total-Count`, the size of the whole list a page came from.
    total: Option<u64>,
    body: Vec<u8>,
}

impl Reply {
    fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.body).map_err(|_| Error::Upstream)
    }
}

/// One upstream JSON body plus its [`Reply::next`].
type Page = (serde_json::Value, Option<bool>);
type Memo = Arc<Mutex<HashMap<String, Arc<OnceCell<Result<Page, Error>>>>>>;
type MediaMemo = Arc<Mutex<HashMap<[u8; 32], Arc<OnceCell<String>>>>>;

/// Credentials and memoized upstream data live only for the incoming request.
#[derive(Clone)]
pub struct Session {
    pub forgejo: Forgejo,
    authorization: String,
    token_hash: [u8; 32],
    pub viewer: User,
    memo: Memo,
    deadline: tokio::time::Instant,
    /// Bytes this request may still read from Forgejo, shared by its memoized and concurrent reads.
    budget: Arc<AtomicUsize>,
    /// Markdown work this request may still do (see [`Session::body_html`]).
    render_budget: Arc<AtomicUsize>,
    /// Commit counts this request may still ask Forgejo for ([`MAX_REQUEST_COMMIT_COUNTS`]).
    counts: Arc<AtomicUsize>,
    /// Reads made once for each item of a list ([`Session::item_read`]).
    items: Arc<ItemReads>,
    /// Calls this request may still make to Forgejo for PR media: image fetches and repository
    /// access checks ([`MAX_REQUEST_MEDIA_FETCHES`]).
    media_fetches: Arc<AtomicUsize>,
    /// Bytes this request may still read from Forgejo for PR media rewriting, separate from
    /// `budget` so image downloads never starve the rest of a GraphQL query.
    media_budget: Arc<AtomicUsize>,
    /// Markdown bytes this request may still parse for PR media rewriting.
    media_parse_budget: Arc<AtomicUsize>,
    /// Rewritten PR bodies coalesced across sibling fields (`body` + `bodyHTML`) and aliases.
    media_memo: MediaMemo,
}

/// Outcome of fetching one PR image from Forgejo under the dedicated media byte budget.
pub(crate) enum MediaBytesError {
    /// The single image exceeded `max_bytes` (safe to negatively cache).
    ImageTooLarge,
    /// The request's dedicated media byte budget ran out (transient; never negatively cached).
    BudgetExhausted,
    /// Upstream refused or lacked the file (404/403/missing scope; safe to negatively cache).
    Rejected,
    /// Timeout or upstream 5xx/transport error (transient; never negatively cached).
    Transient,
}

/// Reads one request may make once for each item of a list: a comment's reactions, an issue's
/// reaction pages, the issue or pull request a timeline reference came from. A list can be long
/// and a document can alias it many times, so the request gets an allowance and a few at a time;
/// past the allowance those fields read as unknown. T3 Code's issue view needs about 200: the
/// issue's reactions, its last 100 comments' reactions and up to 100 references.
pub const MAX_REQUEST_ITEM_READS: usize = 250;
/// How many of those reads one request runs at once.
const ITEM_READ_SLOTS: usize = 8;

/// What reading a pull request list's pages at once gave.
enum Pulls {
    Whole(Vec<serde_json::Value>),
    /// The list changed meanwhile.
    Changed,
    /// Nothing can tell whether it changed: Forgejo gave no size, or listed a pull request it can't
    /// load as null, and two nulls may be one read twice. Holds the first page.
    Unsure(Vec<serde_json::Value>),
}

struct ItemReads {
    left: AtomicUsize,
    slots: tokio::sync::Semaphore,
    /// For the pages of its pull request lists that a request reads at once.
    pull_pages: tokio::sync::Semaphore,
}
impl Default for ItemReads {
    fn default() -> Self {
        Self {
            left: AtomicUsize::new(MAX_REQUEST_ITEM_READS),
            slots: tokio::sync::Semaphore::new(ITEM_READ_SLOTS),
            pull_pages: tokio::sync::Semaphore::new(MAX_REQUEST_PULL_PAGES),
        }
    }
}

/// Paged reads ask Forgejo for this many items per page.
pub(crate) const PAGE_SIZE: usize = 50;
/// A list longer than this many pages is treated as an upstream fault, not read forever.
pub(crate) const MAX_PAGES: usize = 200;
/// How many pages of a pull request list are read at once. Forgejo loads both repositories, the
/// labels and the reviewers of each pull request, so a page of 50 can take over a second, and a
/// long list read page by page outlasts the request's deadline.
const PULL_PAGES_AT_ONCE: usize = 4;
/// How many of those pages one request reads at once, for all its lists together. Each list's first
/// page is outside this.
const MAX_REQUEST_PULL_PAGES: usize = 8;
/// Diffs, comments and timelines are read unpaged, so every body is capped, and so is the total one
/// incoming request reads; the messages in [`Error::TooLarge`] name both.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;
/// Markdown work one request does, shared by every `bodyHTML` it serves: each body's length and
/// parsed nodes, and the HTML rendered from it (see [`crate::map::body_html_within`]). A document
/// with more, such as a long timeline, shows the rest as escaped paragraphs, so its cost stays
/// bounded however many bodies it holds.
const MAX_REQUEST_RENDERED_BYTES: usize = 1024 * 1024;
/// Distinct commit counts one request may ask Forgejo for. Each makes Forgejo walk the history
/// between two commits to return one number, work no output or document limit sees, so a
/// document that names many pull requests counts only the first few. T3 Code asks for one.
pub const MAX_REQUEST_COMMIT_COUNTS: usize = 4;
/// Calls one request may make to Forgejo for server-mode PR description images: up to 16 image
/// fetches and a repository access check for each repository the images come from.
pub const MAX_REQUEST_MEDIA_FETCHES: usize = 24;
/// Total image bytes one request may read from Forgejo for PR media rewriting, isolated from
/// [`MAX_REQUEST_BYTES`] so PR images can never starve sibling GraphQL fields.
const MAX_REQUEST_MEDIA_BYTES: usize = 16 * 1024 * 1024;
/// Total Markdown bytes one request may parse when scanning for Forgejo-hosted PR images.
const MAX_REQUEST_MEDIA_PARSE_BYTES: usize = 256 * 1024;

/// Map Forgejo's error statuses onto the gateway's errors; success passes through.
fn ok(reply: Reply) -> Result<Reply, Error> {
    match reply.status {
        StatusCode::UNAUTHORIZED => Err(Error::Unauthorized),
        StatusCode::FORBIDDEN => Err(
            // `routers/api/v1/api.go` `tokenRequiresScopes`, Forgejo 15.
            match reply.json::<serde_json::Value>().ok().and_then(|body| {
                body["message"]
                    .as_str()
                    .filter(|message| {
                        message.starts_with("token does not have at least one of required scope(s)")
                    })
                    .map(crate::scopes::named_in)
            }) {
                Some(scopes) => Error::MissingScope(scopes),
                None => Error::Forbidden,
            },
        ),
        StatusCode::NOT_FOUND => Err(Error::NotFound),
        status if !status.is_success() => Err(Error::Upstream),
        _ => Ok(reply),
    }
}

/// Whether a path segment could leave the base path once a proxy in front of Forgejo decodes and
/// resolves it before choosing where to send the request, as nginx does: it is `.` or `..`, or
/// holds `/` or `\`, as written or after up to three rounds of percent-decoding (each proxy in a
/// chain may decode once). Such a segment would take the token to another service behind the same
/// proxy, so it is never sent. A tab, CR or LF counts too: the URL parser drops them, so `.\t.`
/// would go out as `..`. Names never need one; multi-part paths are split into segments. The
/// shim's built-in client refuses the same segments.
pub fn climbs(segment: &str) -> bool {
    let mut text = segment.to_owned();
    for _ in 0..=3 {
        if matches!(text.as_str(), "." | "..") || text.contains(['/', '\\', '\t', '\r', '\n']) {
            return true;
        }
        let decoded = percent_decode(&text);
        if decoded == text {
            return false;
        }
        text = decoded;
    }
    // Still decoding after three rounds: refuse rather than guess what a proxy will make of it.
    true
}

/// Whether `name` could name a commit: a SHA, or a branch or tag name as `git check-ref-format`
/// allows one, the rule Forgejo applies to `git/commits/{sha}` (`modules/git/ref.go`
/// `IsValidRefPattern`). It holds no `..`, no part starting with `.`, no `\`, no control character
/// or any other character git refuses, and so no part [`climbs`]. As there, each of up to three
/// rounds of percent-decoding must pass too, so `%2e%2e` and its double-encoded forms are refused
/// like `..`. Forgejo resolves a name sent in a query without checking it, so the gateway checks.
pub fn is_ref_name(name: &str) -> bool {
    let mut text = name.to_owned();
    for _ in 0..=3 {
        if !ref_format(&text) {
            return false;
        }
        let decoded = percent_decode(&text);
        if decoded == text {
            return true;
        }
        text = decoded;
    }
    false
}

fn ref_format(name: &str) -> bool {
    !name.is_empty()
        && name != "@"
        && !name.starts_with(['/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains([' ', '~', '^', ':', '?', '*', '[', '\\'])
        && !name.chars().any(|c| c.is_ascii_control())
        && !["/.", "..", "//", "@{", ".lock/"]
            .iter()
            .any(|part| name.contains(part))
}

/// One round of percent-decoding; an escape that isn't two hex digits stays as written.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (
            bytes[i],
            bytes.get(i + 1).and_then(|&b| hex(b)),
            bytes.get(i + 2).and_then(|&b| hex(b)),
        ) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Forgejo {
    /// A client for the Forgejo at `base`, the forge's own address. A base with a path, such as a
    /// forge served under `/forgejo/`, keeps it: every API call goes below it, to `{base}/api/v1/...`.
    pub fn new(base: Url) -> Result<Self, reqwest::Error> {
        Self::new_with_roots(base, Vec::new())
    }

    /// [`Forgejo::new`], also trusting `roots`, for a forge behind a private CA. The roots join the
    /// built-in trust store; certificate and hostname checks stay on. The caller checks `base`: an
    /// HTTP or HTTPS URL without credentials, query or fragment, as fga-server's config does.
    pub fn new_with_roots(
        base: Url,
        roots: Vec<reqwest::Certificate>,
    ) -> Result<Self, reqwest::Error> {
        let mut client = Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        for root in roots {
            client = client.add_root_certificate(root);
        }
        Ok(Self {
            client: client.build()?,
            base,
            sessions: Arc::default(),
            page_size: Arc::default(),
            merge_wait: Duration::from_secs(5),
        })
    }

    /// The same client, retrying a merge for `wait` while Forgejo is still checking the PR, and never
    /// into the last 2 s of the request's 10 s deadline. The default, 5 s, leaves a merge that
    /// succeeds on its last attempt at least 5 s to do its git work and read the PR back.
    pub fn with_merge_wait(mut self, wait: Duration) -> Self {
        self.merge_wait = wait;
        self
    }

    pub async fn authenticate(&self, authorization: &str) -> Result<Session, Error> {
        let (scheme, token) = authorization.split_once(' ').ok_or(Error::Unauthorized)?;
        if !(scheme.eq_ignore_ascii_case("token") || scheme.eq_ignore_ascii_case("bearer"))
            || token.is_empty()
            || token.chars().any(char::is_whitespace)
        {
            return Err(Error::Unauthorized);
        }
        let key: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let cached = self
            .sessions
            .lock()
            .expect("session cache lock")
            .get(&key, Instant::now());
        // The identity lookup on a cache miss is part of this request, so it draws on its budget.
        let budget = Arc::new(AtomicUsize::new(MAX_REQUEST_BYTES));
        let viewer = match cached {
            Some(viewer) => viewer,
            None => {
                let viewer: User = ok(self
                    .send::<()>(Method::GET, &["user"], &[], None, authorization, &budget)
                    .await?)?
                .json()?;
                self.sessions.lock().expect("session cache lock").insert(
                    key,
                    viewer.clone(),
                    Instant::now(),
                );
                viewer
            }
        };
        Ok(Session {
            forgejo: self.clone(),
            authorization: authorization.to_owned(),
            token_hash: key,
            viewer,
            memo: Arc::default(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            budget,
            render_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_RENDERED_BYTES)),
            counts: Arc::new(AtomicUsize::new(MAX_REQUEST_COMMIT_COUNTS)),
            items: Arc::default(),
            media_fetches: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_FETCHES)),
            media_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_BYTES)),
            media_parse_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_PARSE_BYTES)),
            media_memo: Arc::default(),
        })
    }

    /// The one upstream request path: URL, credentials, transport errors and the whole body, read
    /// within [`MAX_RESPONSE_BYTES`] and charged to `budget`.
    /// Callers map statuses with [`ok`], or first claim the statuses whose bodies they interpret.
    async fn send<B: serde::Serialize + ?Sized>(
        &self,
        method: Method,
        segments: &[&str],
        query: &[(&str, String)],
        body: Option<&B>,
        authorization: &str,
        budget: &AtomicUsize,
    ) -> Result<Reply, Error> {
        if segments.iter().any(|segment| climbs(segment)) {
            return Err(Error::NotFound);
        }
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Error::Upstream)?
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(segments);
        let mut request = self
            .client
            .request(method, url)
            .query(query)
            .header(AUTHORIZATION, authorization);
        if let Some(body) = body {
            request = request.json(body);
        }
        let mut response = request.send().await?;
        // Kept as a flag only: following an upstream-provided URL could send the token elsewhere.
        let next = response.headers().get(reqwest::header::LINK).map(|h| {
            h.to_str()
                .is_ok_and(|h| h.split(',').any(|link| link.contains("rel=\"next\"")))
        });
        let total = response
            .headers()
            .get("x-total-count")
            .and_then(|h| h.to_str().ok()?.parse().ok());
        let status = response.status();
        // A declared length past the cap fails before any of the body is read.
        if response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
        {
            return Err(Error::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES
                || budget
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                        left.checked_sub(chunk.len())
                    })
                    .is_err()
            {
                return Err(Error::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply {
            status,
            next,
            total,
            body,
        })
    }
}

impl Session {
    /// A body as `bodyHTML`, rendered while this request's render budget lasts and escaped after,
    /// keeping images only from `forge`, the forge's public web URL.
    pub fn body_html(&self, body: &str, forge: Option<&Url>) -> String {
        crate::map::body_html_within(body, forge, &self.render_budget)
    }

    /// [`Forgejo::send`] under this request's credentials and shared deadline.
    async fn send<B: serde::Serialize + ?Sized>(
        &self,
        method: Method,
        segments: &[&str],
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> Result<Reply, Error> {
        tokio::time::timeout_at(
            self.deadline,
            self.forgejo.send(
                method,
                segments,
                query,
                body,
                &self.authorization,
                &self.budget,
            ),
        )
        .await
        .map_err(|_| Error::Timeout)?
    }

    /// Run `fetch` once per key for this request. The `OnceCell` also coalesces concurrent
    /// GraphQL aliases; the map lock is never held across an await.
    async fn memoize<F: Future<Output = Result<Page, Error>>>(
        &self,
        key: String,
        fetch: impl FnOnce() -> F,
    ) -> Result<Page, Error> {
        let cell = self
            .memo
            .lock()
            .expect("request memo lock")
            .entry(key)
            .or_default()
            .clone();
        cell.get_or_init(fetch).await.clone()
    }

    /// Logs, once per process, that Forgejo refused this token for a missing `scope` and the
    /// answer goes without that data ([`crate::scopes`]).
    pub(crate) fn hidden(&self, scope: &str) {
        crate::scopes::warn_hidden(self.forgejo.base.as_str(), scope);
    }

    /// SHA-256 digest of this session's presented token, for partitioning per-token caches without
    /// retaining the credential itself.
    pub(crate) fn token_hash(&self) -> [u8; 32] {
        self.token_hash
    }

    /// Takes one of this request's media calls to Forgejo; false once they're spent.
    pub(crate) fn take_media_fetch(&self) -> bool {
        self.media_fetches
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }

    /// Coalesces concurrent PR body image rewrites (e.g. sibling `body` and `bodyHTML` fields or
    /// aliases) so each distinct body is parsed and fetched once per request.
    pub(crate) async fn memoize_media_body<F: Future<Output = String>>(
        &self,
        body: &str,
        rewrite: impl FnOnce() -> F,
    ) -> String {
        let key: [u8; 32] = Sha256::digest(body.as_bytes()).into();
        let cell = self
            .media_memo
            .lock()
            .expect("media memo lock")
            .entry(key)
            .or_default()
            .clone();
        cell.get_or_init(rewrite).await.clone()
    }

    /// Charges `bytes` against this request's Markdown parse budget for media rewriting.
    pub(crate) fn take_media_parse_bytes(&self, bytes: usize) -> bool {
        self.media_parse_budget
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .is_ok()
    }

    /// Takes one of this request's commit counts; false once they're spent.
    pub(crate) fn take_count(&self) -> bool {
        self.counts
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }

    /// Takes one of this request's item reads and waits for a slot to run it in; `None` once the
    /// reads are spent ([`MAX_REQUEST_ITEM_READS`]). Hold the permit for the read.
    pub(crate) async fn item_read(&self) -> Option<tokio::sync::SemaphorePermit<'_>> {
        self.items
            .left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(1)
            })
            .ok()?;
        self.items.slots.acquire().await.ok()
    }

    /// One memoized GET made for an item of a list, within [`Session::item_read`]'s allowance:
    /// `None` once it's spent. A read the allowance turned away stays turned away for the request.
    pub(crate) async fn item_page<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<Option<(T, Option<bool>)>, Error> {
        // Forgejo never answers a list with `false`, so it marks a read the allowance refused.
        const SPENT: serde_json::Value = serde_json::Value::Bool(false);
        let key =
            serde_json::to_string(&("item", segments, query)).expect("request key serializes");
        let (body, next) = self
            .memoize(key, || async {
                let Some(_slot) = self.item_read().await else {
                    return Ok((SPENT, None));
                };
                self.fetch(segments, query).await
            })
            .await?;
        if body == SPENT {
            return Ok(None);
        }
        Ok(Some((
            serde_json::from_value(body).map_err(|_| Error::Upstream)?,
            next,
        )))
    }

    /// Drop every memoized read; writes call this so later reads see their effect.
    fn forget_reads(&self) {
        self.memo.lock().expect("request memo lock").clear();
    }

    /// One unmemoized GET.
    async fn fetch(&self, segments: &[&str], query: &[(&str, String)]) -> Result<Page, Error> {
        let reply = ok(self.send::<()>(Method::GET, segments, query, None).await?)?;
        Ok((reply.json()?, reply.next))
    }

    /// One memoized GET, with whether Forgejo announced a next page.
    pub(crate) async fn page<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<(T, Option<bool>), Error> {
        let key = serde_json::to_string(&(segments, query)).expect("request key serializes");
        let (body, next) = self.memoize(key, || self.fetch(segments, query)).await?;
        Ok((
            serde_json::from_value(body).map_err(|_| Error::Upstream)?,
            next,
        ))
    }

    /// A single read. Use it for every endpoint whose swagger has no `page` parameter: such
    /// endpoints return the whole list on every request, so paging them would never end.
    pub async fn get<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<T, Error> {
        Ok(self.page(segments, query).await?.0)
    }

    /// How many items Forgejo returns per page when asked for [`PAGE_SIZE`]: it clamps every page to
    /// its `MAX_RESPONSE_ITEMS` (`services/convert/utils.go:15-20`), which may be lower.
    /// An upstream that hides the settings endpoint keeps Forgejo's default of 50.
    pub(crate) async fn page_size(&self) -> Result<usize, Error> {
        #[derive(serde::Deserialize)]
        struct ApiSettings {
            max_response_items: usize,
        }
        let cached = *self.forgejo.page_size.lock().expect("page size lock");
        if let Some((size, read)) = cached
            && read.elapsed() < Duration::from_secs(600)
        {
            return Ok(size);
        }
        let size = match self.get::<ApiSettings>(&["settings", "api"], &[]).await {
            Ok(settings) => settings.max_response_items.clamp(1, PAGE_SIZE),
            // A forge or proxy that hides the settings keeps the default; a failure that may pass
            // (a timeout, a 5xx) still fails the request and isn't cached.
            Err(Error::NotFound | Error::Forbidden) => PAGE_SIZE,
            Err(Error::MissingScope(scope)) => {
                self.hidden(&scope);
                PAGE_SIZE
            }
            Err(e) => return Err(e),
        };
        *self.forgejo.page_size.lock().expect("page size lock") = Some((size, Instant::now()));
        Ok(size)
    }

    /// Every item of a list endpoint whose swagger has `page` and `limit`.
    pub async fn pages<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<Vec<T>, Error> {
        let mut items = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut paged = query.to_vec();
            paged.extend([("limit", PAGE_SIZE.to_string()), ("page", page.to_string())]);
            let (batch, next): (Vec<T>, _) = self.page(segments, &paged).await?;
            let count = batch.len();
            items.extend(batch);
            // Forgejo's links are authoritative; endpoints that send none end on a short page.
            if !next.unwrap_or(count >= PAGE_SIZE) {
                return Ok(items);
            }
        }
        Err(Error::Upstream)
    }

    /// An unmemoized read of a raw body, such as a diff.
    pub async fn text(&self, segments: &[&str], query: &[(&str, String)]) -> Result<String, Error> {
        Ok(String::from_utf8_lossy(&self.bytes(segments, query).await?).into_owned())
    }

    /// An unmemoized read of a raw body as bytes, such as a file.
    pub async fn bytes(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<Vec<u8>, Error> {
        let reply = ok(self.send::<()>(Method::GET, segments, query, None).await?)?;
        Ok(reply.body)
    }

    /// An unmemoized media read capped at `max_bytes` per image and charged only to this
    /// request's dedicated media byte budget (`media_budget`), never to `self.budget`, so PR
    /// images can never starve sibling GraphQL reads.
    pub(crate) async fn media_bytes(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, MediaBytesError> {
        let cap = max_bytes.min(MAX_RESPONSE_BYTES);
        if segments.iter().any(|segment| climbs(segment)) {
            return Err(MediaBytesError::Rejected);
        }
        let mut url = self.forgejo.base.clone();
        url.path_segments_mut()
            .map_err(|_| MediaBytesError::Transient)?
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(segments);
        let deadline = self.deadline.min(tokio::time::Instant::now() + timeout);
        let read = async {
            let mut response = self
                .forgejo
                .client
                .request(Method::GET, url)
                .query(query)
                .header(AUTHORIZATION, &self.authorization)
                .send()
                .await
                .map_err(|_| MediaBytesError::Transient)?;
            let status = response.status();
            // A redirect (redirects are off, e.g. LFS served elsewhere) or a client error that a
            // retry won't change answers the same on the next poll: remember it. Timeouts, rate
            // limits and server errors may pass, so they're retried.
            if status.is_redirection()
                || (status.is_client_error()
                    && status != StatusCode::REQUEST_TIMEOUT
                    && status != StatusCode::TOO_MANY_REQUESTS)
            {
                return Err(MediaBytesError::Rejected);
            }
            if !status.is_success() {
                return Err(MediaBytesError::Transient);
            }
            if let Some(length) = response.content_length() {
                if length > cap as u64 {
                    return Err(MediaBytesError::ImageTooLarge);
                }
                if length > self.media_budget.load(Ordering::Relaxed) as u64 {
                    return Err(MediaBytesError::BudgetExhausted);
                }
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| MediaBytesError::Transient)?
            {
                if body.len() + chunk.len() > cap {
                    return Err(MediaBytesError::ImageTooLarge);
                }
                if self
                    .media_budget
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                        left.checked_sub(chunk.len())
                    })
                    .is_err()
                {
                    return Err(MediaBytesError::BudgetExhausted);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        };
        tokio::time::timeout_at(deadline, read)
            .await
            .map_err(|_| MediaBytesError::Transient)?
    }

    /// Every status on commit `sha`. Forgejo takes a full commit ID here as given, where
    /// `commits/{ref}/statuses` would first look for a branch or tag of that name
    /// (`routers/api/v1/repo/status.go`, `routers/api/v1/utils/git.go`), so a branch pushed under a
    /// PR's head SHA can't stand in its statuses. Anything that isn't a full commit ID, such as a
    /// branch name or an abbreviated SHA, Forgejo resolves as git does, preferring a tag to a
    /// branch of the same name; [`Self::ref_statuses`] reads a name.
    pub async fn statuses(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
    ) -> Result<Vec<CommitStatus>, Error> {
        self.pages(&["repos", owner, repo, "statuses", sha], &[])
            .await
    }

    /// Every status on the commit `reference` names, for a REST caller that may name a branch or
    /// tag as well as give a SHA. A full commit ID goes to [`Self::statuses`], which takes it as
    /// given. Anything else goes to `commits/{ref}/statuses`, where Forgejo looks for a branch,
    /// then a tag, then a commit (`routers/api/v1/utils/git.go` `ResolveRefOrSha`), so a branch
    /// name reads that branch even where a tag shares it.
    pub async fn ref_statuses(
        &self,
        owner: &str,
        repo: &str,
        reference: &str,
    ) -> Result<Vec<CommitStatus>, Error> {
        if full_commit_id(reference) {
            return self.statuses(owner, repo, reference).await;
        }
        self.pages(
            &["repos", owner, repo, "commits", reference, "statuses"],
            &[],
        )
        .await
    }

    pub async fn reviews(
        &self,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Result<Vec<Review>, Error> {
        // Forgejo pages reviews before hiding other users' pending ones and sends no links, so a
        // short page proves nothing; without `page` it returns them all
        // (`routers/api/v1/repo/pull_review.go:84-108`, `models/issues/review_list.go:126`).
        self.get(
            &[
                "repos",
                owner,
                repo,
                "pulls",
                &number.to_string(),
                "reviews",
            ],
            &[],
        )
        .await
    }

    pub async fn review_comments(
        &self,
        owner: &str,
        repo: &str,
        number: i32,
        review: i64,
    ) -> Result<Vec<ReviewComment>, Error> {
        // No `page` parameter in swagger: one request returns every comment.
        self.get(
            &[
                "repos",
                owner,
                repo,
                "pulls",
                &number.to_string(),
                "reviews",
                &review.to_string(),
                "comments",
            ],
            &[],
        )
        .await
    }

    pub async fn commits(
        &self,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Result<Vec<PullCommit>, Error> {
        self.pages(
            &[
                "repos",
                owner,
                repo,
                "pulls",
                &number.to_string(),
                "commits",
            ],
            &[],
        )
        .await
    }

    pub async fn comments(
        &self,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Result<Vec<Comment>, Error> {
        // No `page` parameter in swagger: one request returns every comment.
        self.get(
            &[
                "repos",
                owner,
                repo,
                "issues",
                &number.to_string(),
                "comments",
            ],
            &[],
        )
        .await
    }

    /// The rule on `branch`, or `None` when it's unprotected or the caller can't find it.
    pub async fn protection(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
    ) -> Result<Option<Protection>, Error> {
        Ok(self.rule(owner, repo, branch).await?.flatten())
    }

    /// The rule on `branch` as the caller can read it, `Some(None)` when the branch is
    /// unprotected. `None` when the caller reads the branch's summary and the forge can't find
    /// the branch, or its name can't go in a path: there is no rule to read, so whether one
    /// applies is unknown.
    pub async fn rule(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
    ) -> Result<Option<Option<Protection>>, Error> {
        // `/branch_protections` is admin-only (`routers/api/v1/api.go:864-872`) and unpaged. A token
        // limited to some repositories can't use admin rights even when the repository reports
        // them (`routers/api/v1/permissions/helpers.go:12-24`), so FORBIDDEN falls back too.
        let admin = self
            .repository(owner, repo)
            .await?
            .permissions
            .is_some_and(|p| p.admin);
        if admin {
            match self
                .get(&["repos", owner, repo, "branch_protections"], &[])
                .await
            {
                Ok(rules) => return Ok(Some(Protection::for_branch(rules, branch))),
                Err(Error::Forbidden) => {}
                Err(Error::MissingScope(scope)) => self.hidden(&scope),
                Err(e) => return Err(e),
            }
        }
        // Everyone else gets the branch's summary of its effective rule.
        Ok(self
            .branch_summary(owner, repo, branch)
            .await?
            .map(BranchSummary::protection))
    }

    /// The branch's summary for the caller, or `None` if it doesn't exist. The route's `*` takes the
    /// branch's slashes literally.
    pub async fn branch_summary(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
    ) -> Result<Option<BranchSummary>, Error> {
        let mut segments = vec!["repos", owner, repo, "branches"];
        segments.extend(branch.split('/'));
        match self.get(&segments, &[]).await {
            Ok(summary) => Ok(Some(summary)),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether head commit `head` lacks base commit `base`: whether `commits?sha={base}&not={head}`
    /// lists any commit. Forgejo answers that with `git log {base} --not {head}`
    /// (`routers/api/v1/repo/commits.go` `GetAllCommits`), and git reads a full commit ID as that
    /// commit even where a branch or tag shares its name. So the answer is about these two commits
    /// alone, however the PR's branches have moved since they were read. One listed commit settles
    /// it, so the read asks for one. An empty list proves `head` holds `base`. `None` when either
    /// isn't a full commit ID, or Forgejo can't find `base`.
    pub async fn head_lacks_base(
        &self,
        owner: &str,
        repo: &str,
        base: &str,
        head: &str,
    ) -> Result<Option<bool>, Error> {
        if !full_commit_id(base) || !full_commit_id(head) {
            return Ok(None);
        }
        let query = [
            ("sha", base.to_string()),
            ("not", head.to_string()),
            ("limit", "1".to_string()),
            ("stat", "false".to_string()),
            ("verification", "false".to_string()),
            ("files", "false".to_string()),
        ];
        match self
            .get::<Vec<serde_json::Value>>(&["repos", owner, repo, "commits"], &query)
            .await
        {
            Ok(commits) => Ok(Some(!commits.is_empty())),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn repository(&self, owner: &str, name: &str) -> Result<Repository, Error> {
        self.get(&["repos", owner, name], &[]).await
    }

    /// Forgejo's repository owner is a User-shaped object even for organizations. A token without
    /// `read:organization` gets 403 where an organization lookup would say 404, so the owner reads
    /// as a user then: its login and repositories stay right, and only its type can be wrong.
    pub async fn owner_type(&self, owner: &str) -> Result<&'static str, Error> {
        match self.get::<serde_json::Value>(&["orgs", owner], &[]).await {
            Ok(_) => Ok("Organization"),
            Err(Error::NotFound) => Ok("User"),
            Err(Error::MissingScope(scope)) => {
                self.hidden(&scope);
                Ok("User")
            }
            Err(error) => Err(error),
        }
    }

    pub async fn pull_request(
        &self,
        owner: &str,
        name: &str,
        number: i32,
    ) -> Result<PullRequest, Error> {
        let segments = ["repos", owner, name, "pulls", &number.to_string()];
        let key = format!("pull:{owner}/{name}/{number}");
        let (value, _) = self
            .memoize(key, || async {
                let (mut value, _) = self.fetch(&segments, &[]).await?;
                let pr: PullRequest =
                    serde_json::from_value(value.clone()).map_err(|_| Error::Upstream)?;
                // Forgejo 15's false also means checking or error. Retry once; a persistent
                // false remains UNKNOWN, because it does not prove a conflict. Drafts always
                // report false and map to UNKNOWN anyway, so they skip the wait.
                if pr.state == "open" && !pr.merged && !pr.mergeable && !pr.draft {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    value = self.fetch(&segments, &[]).await?.0;
                }
                Ok((value, None))
            })
            .await?;
        serde_json::from_value(value).map_err(|_| Error::Upstream)
    }

    /// Filter after traversing upstream pages: a match may occur past the first page.
    /// GitHub pagination applies to the filtered set, not Forgejo's unfiltered pages.
    pub async fn pull_requests(
        &self,
        owner: &str,
        name: &str,
        state: &str,
        head: Option<&str>,
        poster: Option<&str>,
    ) -> Result<Vec<PullRequest>, Error> {
        // Nearly every pull request is closed, so only the open ones are worth a list of their own.
        // Closing one also moves others in a list of closed ones, and none in a list of all.
        let listed = if state == "open" { "open" } else { "all" };
        let query = |state: &str| {
            let mut query = vec![("state", state.to_owned())];
            query.extend(poster.map(|poster| ("poster", poster.to_owned())));
            query
        };
        let segments = ["repos", owner, name, "pulls"];
        let key = |kind: &str, query: &[(&str, String)]| {
            serde_json::to_string(&(kind, segments, query)).expect("request key serializes")
        };
        let (listed, _) = self
            .memoize(key("pulls", &query(listed)), || async {
                let mut first = Vec::new();
                // A change while it reads is rare, and a second try costs less than reading in order.
                for _ in 0..2 {
                    match self.pulls_at_once(&segments, &query(listed)).await? {
                        Pulls::Whole(pulls) => return Ok((pulls.into(), None)),
                        Pulls::Changed => {}
                        Pulls::Unsure(page) => {
                            if listed == "all" {
                                first = page;
                            }
                            break;
                        }
                    }
                }
                let all = query("all");
                self.memoize(key("pulls in order", &all), || async {
                    let pulls = self.pulls_in_order(&segments, &all, first).await?;
                    Ok((pulls.into(), None))
                })
                .await
            })
            .await?;
        // Forgejo's converter returns nil for a PR whose issue or repos fail to load
        // (`services/convert/pull.go:31-50`), so list entries can be null.
        let pulls: Vec<Option<PullRequest>> =
            serde_json::from_value(listed).map_err(|_| Error::Upstream)?;
        let mut pulls: Vec<PullRequest> = pulls.into_iter().flatten().collect();
        pulls.retain(|pr| {
            let state_matches =
                state == "all" || (if pr.merged { "closed" } else { &pr.state }) == state;
            state_matches && head.is_none_or(|filter| pr.head_matches(filter))
        });
        // Numbers follow creation order; timestamps carry the server's offset and don't sort as text.
        pulls.sort_by_key(|pr| std::cmp::Reverse(pr.number));
        // One opened between two pages' reads moves the last of a page onto the next.
        pulls.dedup_by_key(|pr| pr.number);
        Ok(pulls)
    }

    /// One page of a pull request list, unmemoized, with Forgejo's next link and the list's size.
    async fn pull_page(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
        page: usize,
    ) -> Result<(Vec<serde_json::Value>, Option<bool>, Option<u64>), Error> {
        let mut paged = query.to_vec();
        paged.extend([("limit", PAGE_SIZE.to_string()), ("page", page.to_string())]);
        let reply = ok(self.send::<()>(Method::GET, segments, &paged, None).await?)?;
        Ok((reply.json()?, reply.next, reply.total))
    }

    /// A pull request list, reading the pages after the first a few at once. A pull request that
    /// joins or leaves the list meanwhile moves the older ones, and one that was listed all along can
    /// fall between two pages. The list is whole when every page gives the same size and the pull
    /// requests on them add up to it.
    ///
    /// In a list of all, one joins only at the top, which always shows. A list of open ones has a gap:
    /// an old one reopened while it is read can hide another, as Forgejo counts a page before it
    /// reads the rows.
    async fn pulls_at_once(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<Pulls, Error> {
        let (mut pulls, next, total) = self.pull_page(segments, query, 1).await?;
        if !next.unwrap_or(pulls.len() >= PAGE_SIZE) {
            return Ok(Pulls::Whole(pulls));
        }
        let first = pulls.len();
        let size = total.and_then(|total| usize::try_from(total).ok());
        let unsure = pulls.is_empty() || pulls.iter().any(serde_json::Value::is_null);
        let (Some(size), false) = (size, unsure) else {
            return Ok(Pulls::Unsure(pulls));
        };
        let last = size.div_ceil(first);
        if last > MAX_PAGES {
            return Err(Error::Upstream);
        }
        let rest = futures_util::stream::iter(2..=last)
            .map(|page| async move {
                let _slot = self.items.pull_pages.acquire().await;
                self.pull_page(segments, query, page).await
            })
            .buffered(PULL_PAGES_AT_ONCE);
        let mut rest = std::pin::pin!(rest);
        while let Some(page) = rest.next().await {
            let (page, _, now) = page?;
            if now != total {
                return Ok(Pulls::Changed);
            }
            if page.iter().any(serde_json::Value::is_null) {
                pulls.truncate(first);
                return Ok(Pulls::Unsure(pulls));
            }
            pulls.extend(page);
        }
        let numbers: std::collections::HashSet<i64> = pulls
            .iter()
            .filter_map(|pull| pull["number"].as_i64())
            .collect();
        Ok(if numbers.len() == size {
            Pulls::Whole(pulls)
        } else {
            Pulls::Changed
        })
    }

    /// A list of every pull request, a page at a time, after its `first` page if that is read
    /// already. One opened meanwhile can only repeat another, and closing one moves none.
    async fn pulls_in_order(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
        first: Vec<serde_json::Value>,
    ) -> Result<Vec<serde_json::Value>, Error> {
        let start = if first.is_empty() { 1 } else { 2 };
        let mut pulls = first;
        for page in start..=MAX_PAGES {
            let (batch, next, _) = self.pull_page(segments, query, page).await?;
            let more = next.unwrap_or(batch.len() >= PAGE_SIZE);
            pulls.extend(batch);
            if !more {
                return Ok(pulls);
            }
        }
        Err(Error::Upstream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Headers arrive at once and the body only after the deadline: the read still times out.
    #[tokio::test]
    async fn the_session_deadline_covers_the_response_body() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let upstream = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0; 4096]).unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n")
                .unwrap();
            std::thread::sleep(Duration::from_millis(300));
            let _ = socket.write_all(b"{}");
        });
        let session = Session {
            forgejo: Forgejo::new(base.parse().unwrap()).unwrap(),
            authorization: "token disposable".into(),
            token_hash: [0; 32],
            viewer: serde_json::from_value(serde_json::json!({"id":1,"login":"t","avatar_url":""}))
                .unwrap(),
            memo: Memo::default(),
            deadline: tokio::time::Instant::now() + Duration::from_millis(50),
            budget: Arc::new(AtomicUsize::new(MAX_REQUEST_BYTES)),
            render_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_RENDERED_BYTES)),
            counts: Arc::new(AtomicUsize::new(MAX_REQUEST_COMMIT_COUNTS)),
            items: Arc::default(),
            media_fetches: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_FETCHES)),
            media_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_BYTES)),
            media_parse_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_PARSE_BYTES)),
            media_memo: Arc::default(),
        };
        let result = session.get::<serde_json::Value>(&["slow"], &[]).await;
        assert!(matches!(result, Err(Error::Timeout)), "{result:?}");
        upstream.join().unwrap();
    }

    /// A reply that declares more than the cap fails on its headers, without waiting for a body.
    #[tokio::test]
    async fn a_declared_oversize_reply_fails_before_its_body() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let upstream = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0; 4096]).unwrap();
            let declared = MAX_RESPONSE_BYTES + 1;
            let _ = socket.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\n\r\n").as_bytes(),
            );
            // Hold the body back; the client should give up long before this.
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let _ = socket.read(&mut [0; 1]);
        });
        let session = Session {
            forgejo: Forgejo::new(base.parse().unwrap()).unwrap(),
            authorization: "token disposable".into(),
            token_hash: [0; 32],
            viewer: serde_json::from_value(serde_json::json!({"id":1,"login":"t","avatar_url":""}))
                .unwrap(),
            memo: Memo::default(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(2),
            budget: Arc::new(AtomicUsize::new(MAX_REQUEST_BYTES)),
            render_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_RENDERED_BYTES)),
            counts: Arc::new(AtomicUsize::new(MAX_REQUEST_COMMIT_COUNTS)),
            items: Arc::default(),
            media_fetches: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_FETCHES)),
            media_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_BYTES)),
            media_parse_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_PARSE_BYTES)),
            media_memo: Arc::default(),
        };
        let result = session.text(&["big.diff"], &[]).await;
        assert!(matches!(result, Err(Error::TooLarge)), "{result:?}");
        drop(session);
        // Join off the runtime, so the client's connection task can close the socket.
        tokio::task::spawn_blocking(move || upstream.join().unwrap())
            .await
            .unwrap();
    }

    /// A chunked reply declares no length, so the read itself stops at the per-reply cap.
    #[tokio::test]
    async fn a_chunked_reply_stops_at_the_response_cap() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let upstream = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0; 4096]).unwrap();
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            let chunk = vec![b'd'; 1024 * 1024];
            for _ in 0..17 {
                let sent = socket
                    .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                    .and_then(|()| socket.write_all(&chunk))
                    .and_then(|()| socket.write_all(b"\r\n"));
                if sent.is_err() {
                    return;
                }
            }
            let _ = socket.write_all(b"0\r\n\r\n");
        });
        let session = Session {
            forgejo: Forgejo::new(base.parse().unwrap()).unwrap(),
            authorization: "token disposable".into(),
            token_hash: [0; 32],
            viewer: serde_json::from_value(serde_json::json!({"id":1,"login":"t","avatar_url":""}))
                .unwrap(),
            memo: Memo::default(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            budget: Arc::new(AtomicUsize::new(MAX_REQUEST_BYTES)),
            render_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_RENDERED_BYTES)),
            counts: Arc::new(AtomicUsize::new(MAX_REQUEST_COMMIT_COUNTS)),
            items: Arc::default(),
            media_fetches: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_FETCHES)),
            media_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_BYTES)),
            media_parse_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_PARSE_BYTES)),
            media_memo: Arc::default(),
        };
        let result = session.text(&["big.diff"], &[]).await;
        assert!(matches!(result, Err(Error::TooLarge)), "{result:?}");
        drop(session);
        upstream.join().unwrap();
    }

    /// A forge served under a path keeps it: the identity read goes to `/forgejo/api/v1/user`,
    /// with or without a trailing slash on the base.
    #[tokio::test]
    async fn a_base_with_a_path_keeps_it() {
        let user = r#"{"id":1,"login":"t","avatar_url":""}"#;
        let upstream = axum::Router::new().route(
            "/forgejo/api/v1/user",
            axum::routing::get(move || async move { user }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        for base in [
            format!("http://{addr}/forgejo"),
            format!("http://{addr}/forgejo/"),
        ] {
            let forgejo = Forgejo::new(base.parse().unwrap()).unwrap();
            let session = forgejo.authenticate("token t").await.unwrap();
            assert_eq!(session.viewer.login, "t", "{base}");
        }
        server.abort();
    }

    /// A name that a proxy would resolve out of the base path never leaves the gateway: behind
    /// nginx, `..%2F..%2Foutside` under `/forgejo/` routes to `/outside`. A path with slashes
    /// still reaches Forgejo as segments.
    #[tokio::test]
    async fn names_that_climb_out_of_the_base_path_never_leave() {
        use std::sync::atomic::AtomicUsize;
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        let upstream = axum::Router::new()
            .route(
                "/forgejo/api/v1/user",
                axum::routing::get(|| async { r#"{"id":1,"login":"t","avatar_url":""}"# }),
            )
            .route(
                "/forgejo/api/v1/repos/o/r/contents/.forgejo/workflows",
                axum::routing::get(|| async { "[]" }),
            )
            .fallback(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                async { axum::http::StatusCode::NOT_FOUND }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let base = format!("http://{addr}/forgejo/").parse().unwrap();
        let session = Forgejo::new(base)
            .unwrap()
            .authenticate("token t")
            .await
            .unwrap();
        // Literal, once-encoded (a chain of two decoding proxies) and twice-encoded forms.
        for owner in [
            "../../outside",
            "..",
            ".",
            "a/b",
            "a\\b",
            "..%2F..%2Foutside",
            "%2e%2e",
            ".%2E",
            "a%5Cb",
            "%252e%252e%252foutside",
            "%25252e%25252e",
            // The URL parser drops tabs and newlines, so these would go out as `..`.
            ".\t.",
            "\n..",
            "..\r",
            ".%09.",
        ] {
            let result = session
                .get::<serde_json::Value>(&["repos", owner, "r"], &[])
                .await;
            assert!(
                matches!(result, Err(Error::NotFound)),
                "{owner}: {result:?}"
            );
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "a refused name reached the upstream"
        );
        let entries = session
            .get::<serde_json::Value>(
                &["repos", "o", "r", "contents", ".forgejo", "workflows"],
                &[],
            )
            .await
            .unwrap();
        assert_eq!(entries, serde_json::json!([]));
        server.abort();
    }

    /// Names with a `%` that never decodes to a separator or a dot segment still go out: a branch
    /// or file may be called `100%`, `a%zz` or `%2e.txt`.
    #[test]
    fn only_climbing_segments_are_refused() {
        for name in [
            "100%",
            "a%zz",
            "%2e.txt",
            "50%25off",
            "v1.2",
            "..x",
            "...",
            "%E2%9C%93",
        ] {
            assert!(!climbs(name), "{name}");
        }
        for name in [
            "..",
            "%2E%2E",
            "a%2Fb",
            "%5C",
            "%252F",
            "%25252F",
            "%2525252F",
            ".\t.",
            "a\nb",
            "%0D",
        ] {
            assert!(climbs(name), "{name}");
        }
    }

    /// Branch and tag names with slashes are names; anything `git check-ref-format` refuses, or
    /// that decodes to one, is not.
    #[test]
    fn only_names_git_allows_are_revisions() {
        for name in [
            "main",
            "feature/topic",
            "refs/heads/feature/topic",
            "release/v1.2",
            "HEAD",
            "d1af82ca1f38838d9316683eab5811e751b3474a",
            "100%",
            "50%25off",
            "a%2Fb",
            "fix-#12",
        ] {
            assert!(is_ref_name(name), "{name}");
        }
        for name in [
            "",
            "@",
            "..",
            "../x",
            "a/../b",
            "a/..",
            "a..b",
            ".hidden",
            "a/.b",
            "a/",
            "/a",
            "a//b",
            "a.",
            "a.lock",
            "a.lock/b",
            "a\\b",
            "a b",
            "a~1",
            "a^",
            "a:b",
            "a?",
            "a*",
            "a[",
            "a@{1}",
            "a\nb",
            "a\tb",
            "a\x7fb",
            "%2e%2e",
            "a/%2E%2E/b",
            "%252e%252e",
            "%25252e%25252e",
            "%2525252e",
            "a%5Cb",
            "a%255Cb",
            "a%0Ab",
            "a%2F%2Fb",
        ] {
            assert!(!is_ref_name(name), "{name:?}");
        }
    }

    /// A private CA's root is trusted only where passed, and hostname checks stay on: `new` refuses
    /// the forge's certificate, `new_with_roots` with its CA reads the user, and the same client
    /// refuses the certificate at a host it doesn't name. The fixtures are the shim's: a CA and a
    /// leaf for `localhost`.
    #[tokio::test]
    async fn extra_roots_are_trusted_with_hostname_checks_on() {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        fn serve() -> (u16, std::thread::JoinHandle<()>) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let cert =
                CertificateDer::from(include_bytes!("../tests/fixtures/test-server.der").to_vec());
            let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                include_bytes!("../tests/fixtures/test-server-key.der").to_vec(),
            ));
            let config = rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
            let handle = std::thread::spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let connection = rustls::ServerConnection::new(Arc::new(config)).unwrap();
                let mut stream = rustls::StreamOwned::new(connection, socket);
                let mut request = Vec::new();
                let mut byte = [0; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        return; // the client refused the handshake
                    }
                    request.push(byte[0]);
                }
                let body = r#"{"id":1,"login":"t","avatar_url":""}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
            (port, handle)
        }
        let join = |handle: std::thread::JoinHandle<()>| {
            tokio::task::spawn_blocking(move || handle.join().unwrap())
        };
        let ca = reqwest::Certificate::from_pem(include_bytes!("../tests/fixtures/test-ca.pem"))
            .unwrap();
        let (port, handle) = serve();
        let base = |host: &str| format!("https://{host}:{port}").parse().unwrap();
        assert!(
            Forgejo::new(base("localhost"))
                .unwrap()
                .authenticate("token t")
                .await
                .is_err()
        );
        join(handle).await.unwrap();
        let (port, handle) = serve();
        let base = |host: &str| format!("https://{host}:{port}").parse().unwrap();
        let session = Forgejo::new_with_roots(base("localhost"), vec![ca.clone()])
            .unwrap()
            .authenticate("token t")
            .await
            .unwrap();
        assert_eq!(session.viewer.login, "t");
        join(handle).await.unwrap();
        let (port, handle) = serve();
        let wrong_host = format!("https://127.0.0.1:{port}").parse().unwrap();
        let result = Forgejo::new_with_roots(wrong_host, vec![ca])
            .unwrap()
            .authenticate("token t")
            .await;
        assert!(result.is_err());
        join(handle).await.unwrap();
    }

    /// The identity lookup on a cache miss counts toward the request's budget (parallax r1#1).
    #[tokio::test]
    async fn authentication_draws_on_the_request_budget() {
        let user = r#"{"id":1,"login":"t","avatar_url":""}"#;
        let upstream = axum::Router::new().route(
            "/api/v1/user",
            axum::routing::get(move || async move { user }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let forgejo = Forgejo::new(base.parse().unwrap()).unwrap();
        let missed = forgejo.authenticate("token one").await.unwrap();
        assert_eq!(
            missed.budget.load(Ordering::Relaxed),
            MAX_REQUEST_BYTES - user.len()
        );
        let cached = forgejo.authenticate("token one").await.unwrap();
        assert_eq!(cached.budget.load(Ordering::Relaxed), MAX_REQUEST_BYTES);
        server.abort();
    }

    /// Every upstream read in one incoming request, memoized or concurrent, draws on one budget, and
    /// a read that concurrent callers share is charged once.
    #[tokio::test]
    async fn one_request_reads_at_most_its_byte_budget() {
        let upstream = axum::Router::new().route(
            "/api/v1/{name}",
            axum::routing::get(|| async { "12345678" }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let session = Session {
            forgejo: Forgejo::new(base.parse().unwrap()).unwrap(),
            authorization: "token disposable".into(),
            token_hash: [0; 32],
            viewer: serde_json::from_value(serde_json::json!({"id":1,"login":"t","avatar_url":""}))
                .unwrap(),
            memo: Memo::default(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            budget: Arc::new(AtomicUsize::new(20)),
            render_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_RENDERED_BYTES)),
            counts: Arc::new(AtomicUsize::new(MAX_REQUEST_COMMIT_COUNTS)),
            items: Arc::default(),
            media_fetches: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_FETCHES)),
            media_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_BYTES)),
            media_parse_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_PARSE_BYTES)),
            media_memo: Arc::default(),
        };
        let other = session.clone();
        let (a, b) = tokio::join!(
            session.get::<serde_json::Value>(&["same"], &[]),
            other.get::<serde_json::Value>(&["same"], &[])
        );
        assert_eq!((a.unwrap(), b.unwrap()), (12345678.into(), 12345678.into()));
        assert_eq!(session.budget.load(Ordering::Relaxed), 12);
        assert_eq!(session.text(&["one"], &[]).await.unwrap(), "12345678");
        let result = session.clone().text(&["two"], &[]).await;
        assert!(matches!(result, Err(Error::TooLarge)), "{result:?}");
        server.abort();
    }

    #[tokio::test]
    async fn media_bytes_uses_its_own_budget_and_distinguishes_oversize_from_exhaustion() {
        let upstream = axum::Router::new()
            .route("/api/v1/ok", axum::routing::get(|| async { "12345678" }))
            .route(
                "/api/v1/too-big",
                axum::routing::get(|| async { "1234567890123456" }),
            )
            .route(
                "/api/v1/status/{code}",
                axum::routing::get(
                    |axum::extract::Path(code): axum::extract::Path<u16>| async move {
                        StatusCode::from_u16(code).unwrap()
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let session = Session {
            forgejo: Forgejo::new(base.parse().unwrap()).unwrap(),
            authorization: "token disposable".into(),
            token_hash: [0; 32],
            viewer: serde_json::from_value(serde_json::json!({"id":1,"login":"t","avatar_url":""}))
                .unwrap(),
            memo: Memo::default(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            budget: Arc::new(AtomicUsize::new(10)),
            render_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_RENDERED_BYTES)),
            counts: Arc::new(AtomicUsize::new(MAX_REQUEST_COMMIT_COUNTS)),
            items: Arc::default(),
            media_fetches: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_FETCHES)),
            media_budget: Arc::new(AtomicUsize::new(12)),
            media_parse_budget: Arc::new(AtomicUsize::new(MAX_REQUEST_MEDIA_PARSE_BYTES)),
            media_memo: Arc::default(),
        };

        // Single image past per-image cap (10 bytes) -> ImageTooLarge, budgets untouched.
        assert!(matches!(
            session
                .media_bytes(&["too-big"], &[], 10, Duration::from_secs(2))
                .await,
            Err(MediaBytesError::ImageTooLarge)
        ));
        assert_eq!(session.budget.load(Ordering::Relaxed), 10);
        assert_eq!(session.media_budget.load(Ordering::Relaxed), 12);

        // First 8-byte image succeeds, leaving 4 bytes in media_budget and all 10 in budget.
        assert_eq!(
            session
                .media_bytes(&["ok"], &[], 10, Duration::from_secs(2))
                .await
                .ok()
                .as_deref(),
            Some(b"12345678".as_slice())
        );
        assert_eq!(session.budget.load(Ordering::Relaxed), 10);
        assert_eq!(session.media_budget.load(Ordering::Relaxed), 4);

        // Second 8-byte image exceeds remaining media_budget (4) -> BudgetExhausted (not
        // ImageTooLarge), and GraphQL's own `budget` still serves its 8-byte read.
        assert!(matches!(
            session
                .media_bytes(&["ok"], &[], 10, Duration::from_secs(2))
                .await,
            Err(MediaBytesError::BudgetExhausted)
        ));
        assert_eq!(session.text(&["ok"], &[]).await.unwrap(), "12345678");

        // Answers a retry won't change are rejected (and so remembered); the rest are transient.
        for (code, rejected) in [
            ("401", true),
            ("302", true),
            ("410", true),
            ("404", true),
            ("408", false),
            ("429", false),
            ("503", false),
        ] {
            let outcome = session
                .media_bytes(&["status", code], &[], 10, Duration::from_secs(2))
                .await;
            assert_eq!(
                matches!(outcome, Err(MediaBytesError::Rejected)),
                rejected,
                "{code}"
            );
        }
        server.abort();
    }
}
