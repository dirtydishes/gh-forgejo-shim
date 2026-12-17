//! Short-lived capability URLs for Forgejo-hosted images in pull request descriptions.
//!
//! Desktop clients such as T3 Code fetch a pull request over GraphQL with the user's token, then
//! load `<img src="...">` from their own webview with no Forgejo login or cookies. In a private
//! repository (or on an instance with `REQUIRE_SIGNIN_VIEW`), Forgejo answers `404` or redirects
//! to login, and T3 Code strips `data:` URIs in its Markdown sanitizer.
//!
//! In server mode, the gateway fetches each referenced Forgejo raster image using the caller's
//! incoming [`Session`] (so Forgejo enforces repository access and credentials never outlive the
//! request), verifies raster image magic bytes so non-image private files are never exposed, caches
//! the bytes in a bounded TTL store partitioned by token digest, and rewrites the image URL to an
//! unguessable capability URL under `/api/v3/_fga/media/<token>`. When a PR description is edited
//! back through the gateway, those URLs are restored to their original Forgejo URLs.

use crate::forgejo::{MediaBytesError, Session, climbs, is_ref_name};
use crate::map::markdown::{MAX_DEPTH, MAX_RENDERED_BYTES, MAX_TABLE_CELLS, table_cells_bound};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use comrak::arena_tree::NodeEdge;
use comrak::nodes::{AstNode, NodeValue};
use comrak::{Arena, Options, parse_document};
use futures_util::stream::{self, StreamExt};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use url::Url;

/// Path prefix served by `fga-server` for cached PR media. Lives under `/api/v3/` so existing
/// server-mode reverse proxy configs route it to the gateway without changes.
pub const MEDIA_PATH_PREFIX: &str = "/api/v3/_fga/media/";

/// Largest single image the media store will fetch and cache (4 MiB).
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// Total cached image bytes across the gateway (64 MiB).
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Most cached image entries held at once.
const MAX_CACHE_ENTRIES: usize = 256;

/// Non-sliding lifetime of a cached image capability URL (10 minutes).
pub const MEDIA_TTL: Duration = Duration::from_secs(600);

/// Non-sliding lifetime of a negative cache entry (404, non-image, oversized) so 30-second PR
/// watch polls do not keep re-fetching uncacheable URLs.
const NEGATIVE_TTL: Duration = Duration::from_secs(60);

/// Lifetime of the reverse map used to restore original Forgejo URLs when a PR body is edited.
const REVERSE_TTL: Duration = Duration::from_secs(24 * 3600);

/// Bytes the reverse map may hold, counting each URL plus [`REVERSE_ENTRY_OVERHEAD`] (16 MiB, a
/// few tens of thousands of typical image URLs). Bounded by bytes rather than entries so a burst
/// of short URLs never evicts a link a client may still send back in an edit.
const MAX_REVERSE_BYTES: usize = 16 * 1024 * 1024;

/// Rough per-entry cost of a reverse-map entry beyond its URL: keys, timestamps and table slack.
const REVERSE_ENTRY_OVERHEAD: usize = 128;

/// Longest image URL, as written in the body, that the gateway rewrites. Longer URLs are left
/// untouched, so a padded query string can't pin memory in the stores.
const MAX_ORIGINAL_URL_BYTES: usize = 2048;

/// How long an image link stays safe from eviction after a read hands it out: longer than any
/// request, so a response never carries a link it evicted, and long enough for the viewer to load
/// it. A full cache of such links takes no new images until they age.
const HANDED_OUT_PIN: Duration = Duration::from_secs(60);

/// Most distinct images rewritten in a single Markdown body.
const MAX_IMAGES_PER_BODY: usize = 16;

/// Largest Markdown body parsed for image rewriting: the size `map::markdown` still renders.
const MAX_REWRITE_BODY_BYTES: usize = MAX_RENDERED_BYTES;

/// Concurrent upstream image fetches per body.
const MEDIA_FETCH_CONCURRENCY: usize = 4;

/// Concurrent upstream image fetches across the gateway, so downloads in flight hold at most this
/// many times [`MAX_IMAGE_BYTES`] however many reads arrive at once.
const MAX_UPSTREAM_FETCHES: usize = 8;

/// Per-image upstream fetch timeout (bounded further by the request's remaining deadline).
const MEDIA_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// Length of a 32-byte random token encoded with base64url without padding.
const TOKEN_ENCODED_LEN: usize = 43;

/// Cached image bytes and their sniffed MIME type.
#[derive(Debug)]
pub struct CachedMedia {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
    /// The store's count of image bytes in memory, which this buffer leaves only when its last
    /// holder lets go: the cache, or a response still being read after eviction.
    resident: Arc<AtomicUsize>,
}

impl Drop for CachedMedia {
    fn drop(&mut self) {
        self.resident.fetch_sub(self.bytes.len(), Ordering::Relaxed);
    }
}

/// A live cache hit returned to the HTTP handler.
#[derive(Debug)]
pub struct MediaReply {
    pub media: Arc<CachedMedia>,
    pub remaining_secs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MediaKind {
    Raw,
    Media,
}

impl MediaKind {
    fn as_str(self) -> &'static str {
        match self {
            MediaKind::Raw => "raw",
            MediaKind::Media => "media",
        }
    }
}

/// Canonical upstream Forgejo target parsed from an image URL. Upstream requests are constructed
/// purely from these validated components, never from raw URL strings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MediaTarget {
    owner: String,
    repo: String,
    kind: MediaKind,
    rev: Option<String>,
    path: Vec<String>,
}

/// A user's view of one image as written: token digest, upstream target and the URL's spelling in
/// the body. Each spelling gets its own capability URL so restoring on edit puts back exactly what
/// the author wrote.
type UserKey = ([u8; 32], MediaTarget, String);

struct CacheEntry {
    media: Arc<CachedMedia>,
    user_key: UserKey,
    /// When a read last handed out this entry's URL; eviction drops the least recently used.
    last_used: Instant,
    expires_at: Instant,
}

enum UserTargetState {
    Cached {
        capability_token: String,
        cap_token_hash: [u8; 32],
        /// Forgejo's ID for the repository the image was fetched from.
        repo_id: i64,
    },
    Rejected,
}

struct UserTargetEntry {
    state: UserTargetState,
    inserted_at: Instant,
    expires_at: Instant,
}

enum UserLookup {
    /// The cached link and the ID of the repository its image came from.
    Hit(String, i64),
    Rejected,
    Miss,
}

struct ReverseEntry {
    original_url: String,
    expires_at: Instant,
}

fn reverse_cost(original_url: &str) -> usize {
    original_url.len() + REVERSE_ENTRY_OVERHEAD
}

struct StoreInner {
    by_token_hash: HashMap<[u8; 32], CacheEntry>,
    by_user_target: HashMap<UserKey, UserTargetEntry>,
    reverse: HashMap<([u8; 32], [u8; 32]), ReverseEntry>,
    /// Reverse keys in insertion order; every entry shares one TTL, so this is also expiry order.
    reverse_order: VecDeque<([u8; 32], [u8; 32])>,
    reverse_bytes: usize,
    /// Image bytes in memory, cached or still held by a response: see [`CachedMedia`].
    resident: Arc<AtomicUsize>,
}

impl StoreInner {
    fn new() -> Self {
        Self {
            by_token_hash: HashMap::new(),
            by_user_target: HashMap::new(),
            reverse: HashMap::new(),
            reverse_order: VecDeque::new(),
            reverse_bytes: 0,
            resident: Arc::default(),
        }
    }

    fn purge_expired(&mut self, now: Instant) {
        let mut expired = Vec::new();
        for (&cap_hash, entry) in &self.by_token_hash {
            if now >= entry.expires_at {
                expired.push(cap_hash);
            }
        }
        for cap_hash in expired {
            self.remove_entry(&cap_hash);
        }
        self.by_user_target
            .retain(|_, entry| now < entry.expires_at);
        while let Some(key) = self.reverse_order.front()
            && self
                .reverse
                .get(key)
                .is_none_or(|entry| now >= entry.expires_at)
        {
            let key = *key;
            self.pop_reverse_front(key);
        }
    }

    fn pop_reverse_front(&mut self, key: ([u8; 32], [u8; 32])) {
        self.reverse_order.pop_front();
        if let Some(removed) = self.reverse.remove(&key) {
            self.reverse_bytes = self
                .reverse_bytes
                .saturating_sub(reverse_cost(&removed.original_url));
        }
    }

    fn remove_entry(&mut self, cap_hash: &[u8; 32]) {
        // Dropping `removed` releases the cache's hold on the buffer (see `CachedMedia`).
        if let Some(removed) = self.by_token_hash.remove(cap_hash)
            && self.by_user_target.get(&removed.user_key).is_some_and(|e| {
                matches!(
                    e.state,
                    UserTargetState::Cached { cap_token_hash, .. } if cap_token_hash == *cap_hash
                )
            })
        {
            self.by_user_target.remove(&removed.user_key);
        }
    }

    /// Evicts the least recently used image no read handed out in the last [`HANDED_OUT_PIN`].
    fn evict_oldest(&mut self, now: Instant) -> bool {
        let Some(&oldest_key) = self
            .by_token_hash
            .iter()
            .filter(|(_, entry)| now.saturating_duration_since(entry.last_used) >= HANDED_OUT_PIN)
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(k, _)| k)
        else {
            return false;
        };
        self.remove_entry(&oldest_key);
        true
    }

    /// Records how to restore a freshly issued capability URL. `cap_hash` is new each time, so
    /// the key is never already present.
    fn insert_reverse(
        &mut self,
        user_hash: [u8; 32],
        cap_hash: [u8; 32],
        original_url: String,
        now: Instant,
        reverse_ttl: Duration,
        max_reverse_bytes: usize,
    ) {
        let key = (user_hash, cap_hash);
        let cost = reverse_cost(&original_url);
        while self.reverse_bytes + cost > max_reverse_bytes
            && let Some(&oldest) = self.reverse_order.front()
        {
            self.pop_reverse_front(oldest);
        }
        if let Some(replaced) = self.reverse.insert(
            key,
            ReverseEntry {
                original_url,
                expires_at: now + reverse_ttl,
            },
        ) {
            self.reverse_bytes = self
                .reverse_bytes
                .saturating_sub(reverse_cost(&replaced.original_url));
        } else {
            self.reverse_order.push_back(key);
        }
        self.reverse_bytes += cost;
    }
}

/// Bounded, per-token-hash-isolated in-memory store for proxied Forgejo raster images.
#[derive(Clone)]
pub struct MediaStore {
    inner: Arc<Mutex<StoreInner>>,
    ttl: Duration,
    reverse_ttl: Duration,
    max_image_bytes: usize,
    max_cache_bytes: usize,
    max_cache_entries: usize,
    max_reverse_bytes: usize,
    fetch_slots: Arc<tokio::sync::Semaphore>,
}

impl Default for MediaStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreInner::new())),
            ttl: MEDIA_TTL,
            reverse_ttl: REVERSE_TTL,
            max_image_bytes: MAX_IMAGE_BYTES,
            max_cache_bytes: MAX_CACHE_BYTES,
            max_cache_entries: MAX_CACHE_ENTRIES,
            max_reverse_bytes: MAX_REVERSE_BYTES,
            fetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_UPSTREAM_FETCHES)),
        }
    }

    #[cfg(test)]
    fn with_limits(
        ttl: Duration,
        reverse_ttl: Duration,
        max_image_bytes: usize,
        max_cache_bytes: usize,
        max_cache_entries: usize,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreInner::new())),
            ttl,
            reverse_ttl,
            max_image_bytes,
            max_cache_bytes,
            max_cache_entries,
            max_reverse_bytes: MAX_REVERSE_BYTES,
            fetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_UPSTREAM_FETCHES)),
        }
    }

    /// Look up cached raster image bytes for a presented capability token.
    pub fn lookup(&self, token: &str) -> Option<MediaReply> {
        self.lookup_at(token, Instant::now())
    }

    fn lookup_at(&self, token: &str, now: Instant) -> Option<MediaReply> {
        if !is_valid_token(token) {
            return None;
        }
        let cap_hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let mut inner = self.inner.lock().expect("media store lock");
        let entry = inner.by_token_hash.get(&cap_hash)?;
        if now >= entry.expires_at {
            inner.purge_expired(now);
            return None;
        }
        let remaining_secs = entry
            .expires_at
            .saturating_duration_since(now)
            .as_secs()
            .max(1);
        Some(MediaReply {
            media: Arc::clone(&entry.media),
            remaining_secs,
        })
    }

    fn get_for_user(
        &self,
        user_hash: [u8; 32],
        target: &MediaTarget,
        spelling: &str,
        now: Instant,
    ) -> UserLookup {
        let mut inner = self.inner.lock().expect("media store lock");
        inner.purge_expired(now);
        let key = (user_hash, target.clone(), spelling.to_owned());
        let Some(existing) = inner.by_user_target.get(&key) else {
            return UserLookup::Miss;
        };
        if now >= existing.expires_at {
            return UserLookup::Miss;
        }
        let (token, cap_hash, repo_id) = match &existing.state {
            UserTargetState::Cached {
                capability_token,
                cap_token_hash,
                repo_id,
            } => (capability_token.clone(), *cap_token_hash, *repo_id),
            UserTargetState::Rejected => return UserLookup::Rejected,
        };
        match inner.by_token_hash.get_mut(&cap_hash) {
            Some(entry) => {
                entry.last_used = now;
                UserLookup::Hit(token, repo_id)
            }
            None => UserLookup::Miss,
        }
    }

    /// The ID of the repository `owner/repo`, while the caller can read its files. One of the
    /// request's media calls, under a gateway-wide fetch slot.
    async fn readable_repository(&self, session: &Session, owner: &str, repo: &str) -> Option<i64> {
        if !session.take_media_fetch() {
            return None;
        }
        let check = async {
            let _slot = self.fetch_slots.acquire().await.ok()?;
            session.repository(owner, repo).await.ok()
        };
        let repository = tokio::time::timeout(MEDIA_FETCH_TIMEOUT, check)
            .await
            .ok()
            .flatten()?;
        repository
            .permissions
            .is_some_and(|p| p.pull)
            .then_some(repository.id)
    }

    /// Drops this caller's cached copy of an image, and its link.
    fn forget(&self, user_hash: [u8; 32], target: &MediaTarget, spelling: &str) {
        let mut inner = self.inner.lock().expect("media store lock");
        let key = (user_hash, target.clone(), spelling.to_owned());
        if let Some(UserTargetEntry {
            state: UserTargetState::Cached { cap_token_hash, .. },
            ..
        }) = inner.by_user_target.remove(&key)
        {
            inner.remove_entry(&cap_token_hash);
        }
    }

    /// Whether `token` still names a cached image. A read checks its links once more before it
    /// answers, since storing a new image can evict one it found earlier.
    fn is_live(&self, token: &str, now: Instant) -> bool {
        let cap_hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let inner = self.inner.lock().expect("media store lock");
        inner
            .by_token_hash
            .get(&cap_hash)
            .is_some_and(|entry| now < entry.expires_at)
    }

    fn insert_rejected(
        &self,
        user_hash: [u8; 32],
        target: MediaTarget,
        spelling: String,
        now: Instant,
    ) {
        let mut inner = self.inner.lock().expect("media store lock");
        inner.purge_expired(now);
        let max_user_entries = self.max_cache_entries.saturating_mul(2).max(16);
        let user_key = (user_hash, target, spelling);
        // A concurrent read may have cached this image while this one failed; keep its live URL.
        if let Some(existing) = inner.by_user_target.get(&user_key)
            && let UserTargetState::Cached { cap_token_hash, .. } = &existing.state
            && inner.by_token_hash.contains_key(cap_token_hash)
        {
            return;
        }
        if inner.by_user_target.len() >= max_user_entries
            && !inner.by_user_target.contains_key(&user_key)
        {
            let oldest_rejected = inner
                .by_user_target
                .iter()
                .filter(|(_, e)| matches!(e.state, UserTargetState::Rejected))
                .min_by_key(|(_, e)| e.inserted_at)
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest_rejected {
                inner.by_user_target.remove(&key);
            } else {
                return;
            }
        }
        let ttl = NEGATIVE_TTL.min(self.ttl);
        inner.by_user_target.insert(
            user_key,
            UserTargetEntry {
                state: UserTargetState::Rejected,
                inserted_at: now,
                expires_at: now + ttl,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_for_user(
        &self,
        user_hash: [u8; 32],
        target: MediaTarget,
        repo_id: i64,
        content_type: &'static str,
        mut bytes: Vec<u8>,
        original_url: String,
        now: Instant,
    ) -> Option<String> {
        let size = bytes.len();
        if size > self.max_image_bytes || size > self.max_cache_bytes {
            return None;
        }
        // The download grew by doubling; drop the slack so the byte cap counts what's held.
        bytes.shrink_to_fit();
        let mut inner = self.inner.lock().expect("media store lock");
        inner.purge_expired(now);
        let user_key = (user_hash, target, original_url.clone());
        // If a concurrent poll for the same user populated this target while we were fetching,
        // keep its token so the URL stays stable.
        if let Some(existing) = inner.by_user_target.get(&user_key)
            && now < existing.expires_at
            && let UserTargetState::Cached {
                capability_token,
                cap_token_hash,
                repo_id: cached_repo,
            } = &existing.state
            && *cached_repo == repo_id
            && inner.by_token_hash.contains_key(cap_token_hash)
        {
            return Some(capability_token.clone());
        }

        let token = generate_token()?;
        let cap_hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();

        // Evicting drops the cache's hold on a buffer; one a response is still sending keeps
        // counting until it ends, so slow readers can't push image memory past the cap.
        let resident = |inner: &StoreInner| inner.resident.load(Ordering::Relaxed);
        while inner.by_token_hash.len() >= self.max_cache_entries
            || resident(&inner) + size > self.max_cache_bytes
        {
            if !inner.evict_oldest(now) {
                break;
            }
        }
        if inner.by_token_hash.len() >= self.max_cache_entries
            || resident(&inner) + size > self.max_cache_bytes
        {
            return None;
        }

        let expires_at = now + self.ttl;
        inner.resident.fetch_add(size, Ordering::Relaxed);
        let media = Arc::new(CachedMedia {
            content_type,
            bytes,
            resident: Arc::clone(&inner.resident),
        });
        inner.by_token_hash.insert(
            cap_hash,
            CacheEntry {
                media,
                user_key: user_key.clone(),
                last_used: now,
                expires_at,
            },
        );
        inner.by_user_target.insert(
            user_key,
            UserTargetEntry {
                state: UserTargetState::Cached {
                    capability_token: token.clone(),
                    cap_token_hash: cap_hash,
                    repo_id,
                },
                inserted_at: now,
                expires_at,
            },
        );
        inner.insert_reverse(
            user_hash,
            cap_hash,
            original_url,
            now,
            self.reverse_ttl,
            self.max_reverse_bytes,
        );
        Some(token)
    }

    /// Rewrites Forgejo-hosted raster image URLs in `body` to short-lived gateway capability URLs
    /// for the caller's `session`. Unreadable, oversized, non-image or over-cap URLs are left
    /// untouched so a PR read never fails because of an image.
    pub async fn rewrite_markdown(
        &self,
        body: &str,
        session: &Session,
        public_url: &Url,
    ) -> String {
        if body.is_empty()
            || body.len() > MAX_REWRITE_BODY_BYTES
            || (!body.contains("![") && !contains_ascii_ci(body.as_bytes(), b"<img"))
            || !session.take_media_parse_bytes(body.len())
        {
            return body.to_owned();
        }
        let spans = extract_image_spans(body, public_url);
        if spans.is_empty() {
            return body.to_owned();
        }

        let user_hash = session.token_hash();
        let now = Instant::now();
        // Distinct images, keyed by target and spelling: see [`UserKey`].
        let mut keys: Vec<(MediaTarget, String)> = Vec::new();
        for span in &spans {
            let key = (span.target.clone(), span.original_without_fragment.clone());
            if keys.contains(&key) {
                continue;
            }
            if keys.len() >= MAX_IMAGES_PER_BODY {
                break;
            }
            keys.push(key);
        }

        // Each image's repository, checked once: its ID while the caller can read its files.
        let mut access: HashMap<(String, String), Option<i64>> = HashMap::new();
        for (target, _) in &keys {
            let repo = (target.owner.clone(), target.repo.clone());
            if let std::collections::hash_map::Entry::Vacant(slot) = access.entry(repo) {
                slot.insert(
                    self.readable_repository(session, &target.owner, &target.repo)
                        .await,
                );
            }
        }

        let mut resolved: HashMap<(MediaTarget, String), String> = HashMap::new();
        let mut to_fetch: Vec<((MediaTarget, String), i64)> = Vec::new();
        for key in keys {
            let Some(repo_id) = access[&(key.0.owner.clone(), key.0.repo.clone())] else {
                // The caller can't read the repository now, so no cached copy stands in for it.
                self.forget(user_hash, &key.0, &key.1);
                continue;
            };
            match self.get_for_user(user_hash, &key.0, &key.1, now) {
                // A cached image counts only for the repository it came from, so one moved away
                // and replaced at its old path can't vouch for it.
                UserLookup::Hit(token, cached_repo) if cached_repo == repo_id => {
                    resolved.insert(key, token);
                }
                UserLookup::Rejected => {}
                UserLookup::Hit(..) | UserLookup::Miss => {
                    self.forget(user_hash, &key.0, &key.1);
                    if session.take_media_fetch() {
                        to_fetch.push((key, repo_id));
                    }
                }
            }
        }

        if !to_fetch.is_empty() {
            let max_image_bytes = self.max_image_bytes;
            let fetched = stream::iter(to_fetch.into_iter().map(|(key, repo_id)| async move {
                // A gateway-wide slot covers the download until its bytes are cached or dropped,
                // so a finished download never waits outside the caps. Waiting for the slot
                // counts against the fetch's own time.
                let work = async {
                    let _slot = self.fetch_slots.acquire().await.ok()?;
                    let outcome = fetch_target(session, &key.0, max_image_bytes).await;
                    let at = Instant::now();
                    match outcome {
                        Ok(bytes) => match sniff_image(&bytes) {
                            Some(content_type) => self.insert_for_user(
                                user_hash,
                                key.0.clone(),
                                repo_id,
                                content_type,
                                bytes,
                                key.1.clone(),
                                at,
                            ),
                            None => {
                                self.insert_rejected(user_hash, key.0.clone(), key.1.clone(), at);
                                None
                            }
                        },
                        Err(MediaBytesError::ImageTooLarge | MediaBytesError::Rejected) => {
                            self.insert_rejected(user_hash, key.0.clone(), key.1.clone(), at);
                            None
                        }
                        // Transient upstream errors and per-request media budget exhaustion are
                        // never negatively cached.
                        Err(MediaBytesError::BudgetExhausted | MediaBytesError::Transient) => None,
                    }
                };
                let token = tokio::time::timeout(MEDIA_FETCH_TIMEOUT, work)
                    .await
                    .ok()
                    .flatten();
                (key, token)
            }))
            .buffer_unordered(MEDIA_FETCH_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;
            for (key, token) in fetched {
                if let Some(token) = token {
                    resolved.insert(key, token);
                }
            }
        }

        let now = Instant::now();
        resolved.retain(|_, token| self.is_live(token, now));
        if resolved.is_empty() {
            return body.to_owned();
        }

        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for span in spans {
            let Some(token) = resolved.get(&(span.target, span.original_without_fragment)) else {
                continue;
            };
            let replacement = build_media_url(public_url, token, span.fragment.as_deref());
            edits.push((span.range, replacement));
        }
        apply_edits(body, edits)
    }

    /// Restores any gateway capability media URLs issued to this caller back to their original
    /// Forgejo URLs so editing a PR description never persists ephemeral media URLs.
    ///
    /// A capability URL this caller can't restore (another token's, or one the gateway forgot
    /// after a restart, eviction or expiry) fails the whole call, so it never reaches Forgejo.
    pub fn restore_markdown(
        &self,
        body: &str,
        session: &Session,
        public_url: &Url,
    ) -> Result<String, Unrestorable> {
        self.restore_markdown_at(body, session.token_hash(), public_url, Instant::now())
    }

    fn restore_markdown_at(
        &self,
        body: &str,
        user_hash: [u8; 32],
        public_url: &Url,
        now: Instant,
    ) -> Result<String, Unrestorable> {
        // Host names ignore case, so `HTTPS://FORGE.TEST/...` reaches the same route. ASCII
        // lowercasing keeps byte offsets, so matches index the original text.
        let prefix = media_url_prefix(public_url).to_ascii_lowercase();
        let lowered = body.to_ascii_lowercase();
        let mut inner = self.inner.lock().expect("media store lock");
        inner.purge_expired(now);
        let mut out = String::with_capacity(body.len());
        let mut cursor = 0;
        while let Some(rel) = lowered[cursor..].find(&prefix) {
            let start = cursor + rel;
            let token_start = start + prefix.len();
            let token_end = token_start + TOKEN_ENCODED_LEN;
            if let Some(token) = body.get(token_start..token_end)
                && is_valid_token(token)
                && body
                    .as_bytes()
                    .get(token_end)
                    .is_none_or(|&b| !is_token_byte(b))
            {
                let cap_hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
                if let Some(entry) = inner.reverse.get(&(user_hash, cap_hash))
                    && now < entry.expires_at
                {
                    out.push_str(&body[cursor..start]);
                    out.push_str(&entry.original_url);
                    cursor = token_end;
                    continue;
                }
                return Err(Unrestorable);
            }
            out.push_str(&body[cursor..token_start]);
            cursor = token_start;
        }
        out.push_str(&body[cursor..]);
        // Any other spelling of a live link (another host form, percent-escapes) would still load
        // the image, so the text may carry no live token in any form.
        if holds_live_token(&out, &inner, now) {
            return Err(Unrestorable);
        }
        Ok(out)
    }
}

/// Whether `text`, percent-decoded, holds a run of exactly one token's length that names a live
/// cached image.
fn holds_live_token(text: &str, inner: &StoreInner, now: Instant) -> bool {
    if inner.by_token_hash.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = bytes.get(i + 1..i + 3)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            decoded.push(byte);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    decoded
        .split(|&b| !is_token_byte(b))
        .filter(|run| run.len() == TOKEN_ENCODED_LEN)
        .any(|run| {
            let cap_hash: [u8; 32] = Sha256::digest(run).into();
            inner
                .by_token_hash
                .get(&cap_hash)
                .is_some_and(|entry| now < entry.expires_at)
        })
}

/// Text written back holds a gateway image link that the gateway can't turn back into its
/// original Forgejo URL for this caller.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "The text holds an image link from this gateway that has expired or wasn't issued to this login. Read the pull request again and redo the change."
)]
pub struct Unrestorable;

async fn fetch_target(
    session: &Session,
    target: &MediaTarget,
    max_image_bytes: usize,
) -> Result<Vec<u8>, MediaBytesError> {
    let mut segments: Vec<&str> = Vec::with_capacity(4 + target.path.len());
    segments.push("repos");
    segments.push(&target.owner);
    segments.push(&target.repo);
    segments.push(target.kind.as_str());
    for part in &target.path {
        segments.push(part.as_str());
    }
    let query: Vec<(&str, String)> = target.rev.iter().map(|rev| ("ref", rev.clone())).collect();
    session
        .media_bytes(&segments, &query, max_image_bytes, MEDIA_FETCH_TIMEOUT)
        .await
}

fn generate_token() -> Option<String> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).ok()?;
    Some(URL_SAFE_NO_PAD.encode(raw))
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Validates a 256-bit base64url-no-pad capability token.
pub fn is_valid_token(token: &str) -> bool {
    token.len() == TOKEN_ENCODED_LEN && token.bytes().all(is_token_byte)
}

/// Where capability URLs live: the gateway's routes sit at the root of the forge's host, as
/// GitHub's do, even when Forgejo itself is served under a path.
fn media_url_prefix(public_url: &Url) -> String {
    format!(
        "{}{MEDIA_PATH_PREFIX}",
        public_url.origin().ascii_serialization()
    )
}

/// `fragment` is one [`parse_forge_media_url`] accepted, so it reads the same in any context.
fn build_media_url(public_url: &Url, token: &str, fragment: Option<&str>) -> String {
    let mut url = media_url_prefix(public_url);
    url.push_str(token);
    if let Some(fragment) = fragment {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

/// Names the raster format of `bytes` when the whole file is that format's structure, from its
/// signature to its proper end: PNG chunks to `IEND`, JPEG segments to `EOI`, GIF blocks to the
/// trailer, and WebP and AVIF containers whose sizes add up to the file. A signature alone, or
/// anything appended after the image, isn't an image. Never accepts SVG, HTML, text, JSON, Git LFS
/// pointers or other repository files. Pixels aren't decoded: the response's headers keep a
/// browser from treating the bytes as anything but an image.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png_is_whole(bytes).then_some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg_is_whole(bytes).then_some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return gif_is_whole(bytes).then_some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return webp_is_whole(bytes).then_some("image/webp");
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return avif_is_whole(bytes).then_some("image/avif");
    }
    None
}

fn be32(bytes: &[u8], at: usize) -> Option<usize> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()
}

fn le32(bytes: &[u8], at: usize) -> Option<usize> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok()
}

/// `IHDR` first, then chunks (length, type, data, CRC) until `IEND` ends the file.
fn png_is_whole(bytes: &[u8]) -> bool {
    let mut at = 8;
    let mut first = true;
    loop {
        let (Some(len), Some(kind)) = (be32(bytes, at), bytes.get(at + 4..at + 8)) else {
            return false;
        };
        if !kind.iter().all(u8::is_ascii_alphabetic) || (first && (kind != b"IHDR" || len != 13)) {
            return false;
        }
        first = false;
        let Some(end) = len.checked_add(at + 12).filter(|&end| end <= bytes.len()) else {
            return false;
        };
        if kind == b"IEND" {
            return end == bytes.len();
        }
        at = end;
    }
}

/// Segments after `SOI`, with each scan's entropy-coded data, until `EOI` ends the file.
fn jpeg_is_whole(bytes: &[u8]) -> bool {
    let mut at = 2;
    loop {
        if bytes.get(at) != Some(&0xFF) {
            return false;
        }
        while bytes.get(at) == Some(&0xFF) {
            at += 1;
        }
        let Some(&marker) = bytes.get(at) else {
            return false;
        };
        at += 1;
        match marker {
            0xD9 => return at == bytes.len(),
            0xD0..=0xD7 | 0x01 => {}
            0x00 | 0xD8 => return false,
            _ => {
                let Some(len) = bytes
                    .get(at..at + 2)
                    .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                    .filter(|&len| len >= 2)
                else {
                    return false;
                };
                at += len;
                if at > bytes.len() {
                    return false;
                }
                if marker == 0xDA {
                    // Entropy-coded data runs to the next marker that isn't a stuffed `FF 00`,
                    // a restart marker or fill.
                    loop {
                        let Some(ff) = bytes[at..].iter().position(|&b| b == 0xFF) else {
                            return false;
                        };
                        at += ff;
                        match bytes.get(at + 1) {
                            Some(0x00 | 0xD0..=0xD7) => at += 2,
                            Some(0xFF) => at += 1,
                            Some(_) => break,
                            None => return false,
                        }
                    }
                }
            }
        }
    }
}

/// The screen descriptor and colour table, then image and extension blocks until the trailer
/// ends the file.
fn gif_is_whole(bytes: &[u8]) -> bool {
    fn colour_table(packed: u8) -> usize {
        if packed & 0x80 == 0 {
            0
        } else {
            3 << ((packed & 0x07) + 1)
        }
    }
    fn sub_blocks(bytes: &[u8], mut at: usize) -> Option<usize> {
        loop {
            let size = usize::from(*bytes.get(at)?);
            at += 1;
            if size == 0 {
                return Some(at);
            }
            at += size;
            if at > bytes.len() {
                return None;
            }
        }
    }
    let Some(&packed) = bytes.get(10) else {
        return false;
    };
    let mut at = 13 + colour_table(packed);
    loop {
        let next = match bytes.get(at) {
            Some(0x3B) => return at + 1 == bytes.len(),
            Some(0x21) if bytes.get(at + 1).is_some() => sub_blocks(bytes, at + 2),
            Some(0x2C) => match bytes.get(at + 9) {
                Some(&packed) => {
                    let data = at + 10 + colour_table(packed);
                    // The LZW minimum code size, then the image data.
                    bytes.get(data).and_then(|_| sub_blocks(bytes, data + 1))
                }
                None => None,
            },
            _ => None,
        };
        match next {
            Some(next) => at = next,
            None => return false,
        }
    }
}

/// A RIFF size that matches the file, filled exactly by chunks, the first an image chunk.
fn webp_is_whole(bytes: &[u8]) -> bool {
    if le32(bytes, 4).and_then(|size| size.checked_add(8)) != Some(bytes.len()) {
        return false;
    }
    let mut at = 12;
    let mut first = true;
    while at < bytes.len() {
        let (Some(kind), Some(size)) = (bytes.get(at..at + 4), le32(bytes, at + 4)) else {
            return false;
        };
        if first && !matches!(kind, b"VP8 " | b"VP8L" | b"VP8X") {
            return false;
        }
        first = false;
        match (at + 8)
            .checked_add(size)
            .and_then(|end| end.checked_add(size & 1))
            .filter(|&end| end <= bytes.len())
        {
            Some(end) => at = end,
            None => return false,
        }
    }
    !first
}

/// ISO boxes that fill the file exactly, the first an `ftyp` naming an AVIF brand, with the `meta`
/// box that describes the image.
fn avif_is_whole(bytes: &[u8]) -> bool {
    let mut at = 0;
    let mut first = true;
    let mut meta = false;
    while at < bytes.len() {
        let (Some(size), Some(kind)) = (be32(bytes, at), bytes.get(at + 4..at + 8)) else {
            return false;
        };
        let (header, size) = match size {
            0 => (8, bytes.len() - at),
            1 => match bytes
                .get(at + 8..at + 16)
                .and_then(|b| usize::try_from(u64::from_be_bytes(b.try_into().ok()?)).ok())
            {
                Some(large) => (16, large),
                None => return false,
            },
            size => (8, size),
        };
        let Some(end) = at
            .checked_add(size)
            .filter(|&end| size >= header && end <= bytes.len())
        else {
            return false;
        };
        if first {
            // Major brand, minor version, then compatible brands.
            let brands = &bytes[at + header..end];
            let named = |b: &[u8]| b == b"avif" || b == b"avis";
            if kind != b"ftyp"
                || brands.len() < 8
                || !(named(&brands[..4]) || brands[8..].as_chunks::<4>().0.iter().any(|b| named(b)))
            {
                return false;
            }
        }
        first = false;
        meta |= kind == b"meta";
        at = end;
    }
    meta
}

struct ImageSpan {
    range: Range<usize>,
    target: MediaTarget,
    original_without_fragment: String,
    fragment: Option<String>,
}

fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    haystack
        .windows(needle_lower.len())
        .any(|window| window.eq_ignore_ascii_case(needle_lower))
}

fn apply_edits(body: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(body.len());
    let mut cursor = 0;
    for (range, replacement) in edits {
        if range.start < cursor || range.end > body.len() || range.start > range.end {
            continue;
        }
        out.push_str(&body[cursor..range.start]);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&body[cursor..]);
    out
}

/// Parses `body` as GFM and collects exact byte spans of Forgejo-hosted image URLs in inline
/// Markdown images (`![alt](url)`) and raw HTML `<img>` tags, skipping code blocks, inline code,
/// plain links and alt text. Uses an iterative traversal bounded by [`MAX_DEPTH`] and disables
/// tables past [`MAX_TABLE_CELLS`] so hostile Markdown cannot OOM or overflow the stack.
fn extract_image_spans(body: &str, public_url: &Url) -> Vec<ImageSpan> {
    let mut options = Options::default();
    options.extension.strikethrough = true;
    options.extension.table = table_cells_bound(body) <= MAX_TABLE_CELLS;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.render.r#unsafe = true;

    let arena = Arena::new();
    let root = parse_document(&arena, body, &options);
    let lines = line_starts(body);
    let mut spans = Vec::new();
    let mut depth = 0usize;
    for edge in root.traverse() {
        match edge {
            NodeEdge::Start(node) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    continue;
                }
                match &node.data.borrow().value {
                    NodeValue::Image(link) => {
                        if let Some(node_range) = node_byte_range(node, body, &lines)
                            && let Some(dest_range) = inline_image_dest_range(body, node_range)
                        {
                            let raw_dest = &body[dest_range.clone()];
                            let raw_unescaped = unescape_markdown_dest(raw_dest);
                            if let Some((target, original_without_fragment, fragment)) =
                                parse_forge_media_url(&link.url, raw_dest, public_url)
                                && let Some((raw_target, _, raw_fragment)) =
                                    parse_forge_media_url(&raw_unescaped, raw_dest, public_url)
                                && raw_target == target
                                && raw_fragment == fragment
                            {
                                spans.push(ImageSpan {
                                    range: dest_range,
                                    target,
                                    original_without_fragment,
                                    fragment,
                                });
                            }
                        }
                    }
                    NodeValue::HtmlInline(_) | NodeValue::HtmlBlock(_) => {
                        if let Some(node_range) = node_byte_range(node, body, &lines) {
                            extract_html_img_spans(body, node_range, public_url, &mut spans);
                        }
                    }
                    _ => {}
                }
            }
            NodeEdge::End(_) => {
                depth = depth.saturating_sub(1);
            }
        }
    }
    spans
}

fn line_starts(body: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, byte) in body.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

/// Converts a 1-based `(line, column)` from comrak's `sourcepos` to a 0-based byte offset.
fn sourcepos_offset(body: &str, lines: &[usize], line: usize, col: usize) -> Option<usize> {
    if line == 0 || col == 0 {
        return None;
    }
    let line_start = *lines.get(line - 1)?;
    let line_end = lines.get(line).copied().unwrap_or(body.len());
    let offset = line_start.checked_add(col - 1)?;
    (offset <= line_end && body.is_char_boundary(offset)).then_some(offset)
}

fn node_byte_range(node: &AstNode<'_>, body: &str, lines: &[usize]) -> Option<Range<usize>> {
    let sp = node.data.borrow().sourcepos;
    if sp.start.line == 0 || sp.end.line == 0 || sp.end.column == 0 {
        return None;
    }
    let start = sourcepos_offset(body, lines, sp.start.line, sp.start.column)?;
    // comrak's `end.column` is 1-based inclusive on the last byte of the node; `line_start +
    // end.column` is the exclusive byte offset. Advance to the next char boundary if `end.column`
    // landed inside a multi-byte UTF-8 character.
    let end_line_start = *lines.get(sp.end.line - 1)?;
    let end_line_end = lines.get(sp.end.line).copied().unwrap_or(body.len());
    let mut end = end_line_start.checked_add(sp.end.column)?;
    while end < end_line_end && !body.is_char_boundary(end) {
        end += 1;
    }
    (start < end && end <= end_line_end && body.is_char_boundary(end)).then_some(start..end)
}

/// Finds the exact byte range of the URL destination inside an inline Markdown image
/// `![alt](dest "title")` or `![alt](<dest> "title")`. Returns `None` for reference-style images.
fn inline_image_dest_range(body: &str, node_range: Range<usize>) -> Option<Range<usize>> {
    let slice = &body[node_range.clone()];
    let bytes = slice.as_bytes();
    if !bytes.starts_with(b"![") || !bytes.ends_with(b")") {
        return None;
    }
    // Walk from `[` (index 1) to its matching `]`, respecting escapes, code spans and nested `[]`.
    let mut i = 1;
    let mut depth = 0usize;
    let mut close_bracket = None;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'`' => {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let ticks = i - start;
                // Find matching closing backtick run of the same length.
                let mut found = false;
                while i < bytes.len() {
                    if bytes[i] == b'`' {
                        let run_start = i;
                        while i < bytes.len() && bytes[i] == b'`' {
                            i += 1;
                        }
                        if i - run_start == ticks {
                            found = true;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                if !found {
                    // Unclosed backtick run is literal text in CommonMark; resume right after it.
                    i = start + ticks;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b'<' => {
                // Skip raw HTML tags or autolinks inside alt text (CommonMark §6.6), respecting
                // quoted attributes so `](` inside an attribute never ends the alt bracket early.
                if let Some(after_tag) = skip_html_or_autolink(bytes, i) {
                    i = after_tag;
                } else {
                    i += 1;
                }
            }
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close_bracket = Some(i);
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    let close = close_bracket?;
    if bytes.get(close + 1) != Some(&b'(') {
        return None;
    }
    let mut pos = close + 2;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() {
        return None;
    }
    let (dest_start, dest_end) = if bytes[pos] == b'<' {
        let start = pos + 1;
        let mut p = start;
        while p < bytes.len() {
            match bytes[p] {
                b'\\' if p + 1 < bytes.len() => p += 2,
                b'>' => break,
                b'\n' | b'\r' => return None,
                _ => p += 1,
            }
        }
        if bytes.get(p) != Some(&b'>') {
            return None;
        }
        (start, p)
    } else {
        let start = pos;
        let mut p = start;
        let mut parens = 0usize;
        while p < bytes.len() {
            match bytes[p] {
                b'\\' if p + 1 < bytes.len() => p += 2,
                b'(' => {
                    parens += 1;
                    p += 1;
                }
                b')' => {
                    if parens == 0 {
                        break;
                    }
                    parens -= 1;
                    p += 1;
                }
                b if b.is_ascii_whitespace() => break,
                _ => p += 1,
            }
        }
        (start, p)
    };
    if dest_start >= dest_end {
        return None;
    }
    let abs_start = node_range.start + dest_start;
    let abs_end = node_range.start + dest_end;
    (body.is_char_boundary(abs_start) && body.is_char_boundary(abs_end))
        .then_some(abs_start..abs_end)
}

/// Skips a raw HTML tag or autolink starting at `bytes[start] == b'<'`, respecting single- and
/// double-quoted attributes. Returns the index right after `>` if closed.
fn skip_html_or_autolink(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start + 1)?;
    if !(first.is_ascii_alphabetic() || matches!(first, b'/' | b'!' | b'?')) {
        return None;
    }
    let mut p = start + 2;
    let mut quote: Option<u8> = None;
    while p < bytes.len() {
        let b = bytes[p];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(p + 1);
        }
        p += 1;
    }
    None
}

/// Unescapes CommonMark backslash-escaped ASCII punctuation and basic HTML entities in a raw
/// inline image destination so it can be independently verified against comrak's `link.url`.
fn unescape_markdown_dest(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
            && next.is_ascii_punctuation()
        {
            out.push(next);
            chars.next();
            continue;
        }
        out.push(c);
    }
    unescape_html_attr(&out)
}

/// Scans an HTML inline/block slice for `<img ... src="...">` tags and records matching Forgejo
/// media spans. Skips HTML comments, and every tag's quoted attribute values.
fn extract_html_img_spans(
    body: &str,
    node_range: Range<usize>,
    public_url: &Url,
    spans: &mut Vec<ImageSpan>,
) {
    let slice = &body[node_range.clone()];
    let bytes = slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Skip HTML comments `<!-- ... -->`.
        if bytes[i..].starts_with(b"<!--") {
            if let Some(end) = slice[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }
        // A start tag: walk every tag's attributes, so a quoted value is never read as markup
        // (`<div title="<img src=...>">` holds no image), and take `src` only from `<img>`.
        if bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            let name_end = bytes[i + 1..]
                .iter()
                .position(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
                .map_or(bytes.len(), |n| i + 1 + n);
            let is_img = bytes[i + 1..name_end].eq_ignore_ascii_case(b"img");
            let mut pos = name_end;
            while pos < bytes.len() {
                while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b'/')
                {
                    pos += 1;
                }
                if pos >= bytes.len() || bytes[pos] == b'>' {
                    pos = (pos + 1).min(bytes.len());
                    break;
                }
                let name_start = pos;
                while pos < bytes.len()
                    && !bytes[pos].is_ascii_whitespace()
                    && !matches!(bytes[pos], b'=' | b'>' | b'/')
                {
                    pos += 1;
                }
                let attr_name = &bytes[name_start..pos];
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos < bytes.len() && bytes[pos] == b'=' {
                    pos += 1;
                    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                        pos += 1;
                    }
                    if pos >= bytes.len() {
                        break;
                    }
                    let (val_start, val_end, next_pos) = match bytes[pos] {
                        q @ (b'"' | b'\'') => {
                            let start = pos + 1;
                            let mut p = start;
                            while p < bytes.len() && bytes[p] != q {
                                p += 1;
                            }
                            let next = if p < bytes.len() { p + 1 } else { p };
                            (start, p, next)
                        }
                        _ => {
                            let start = pos;
                            let mut p = start;
                            while p < bytes.len()
                                && !bytes[p].is_ascii_whitespace()
                                && bytes[p] != b'>'
                            {
                                p += 1;
                            }
                            (start, p, p)
                        }
                    };
                    pos = next_pos;
                    if is_img && attr_name.eq_ignore_ascii_case(b"src") && val_start < val_end {
                        let abs_start = node_range.start + val_start;
                        let abs_end = node_range.start + val_end;
                        if body.is_char_boundary(abs_start) && body.is_char_boundary(abs_end) {
                            let raw_attr = &body[abs_start..abs_end];
                            let unescaped = unescape_html_attr(raw_attr);
                            if let Some((target, original_without_fragment, fragment)) =
                                parse_forge_media_url(&unescaped, raw_attr, public_url)
                            {
                                spans.push(ImageSpan {
                                    range: abs_start..abs_end,
                                    target,
                                    original_without_fragment,
                                    fragment,
                                });
                            }
                        }
                    }
                }
            }
            i = pos;
        } else {
            i += 1;
        }
    }
}

fn unescape_html_attr(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Parses an image URL into a canonical [`MediaTarget`] if and only if it targets a raw/media
/// repository file on `public_url`'s exact origin (or root-relative path under `public_url`) with
/// no path traversal or malformed escapes. Returns `(target, original_without_fragment, fragment)`.
fn parse_forge_media_url(
    candidate: &str,
    raw_in_body: &str,
    public_url: &Url,
) -> Option<(MediaTarget, String, Option<String>)> {
    if candidate.len() > MAX_ORIGINAL_URL_BYTES || raw_in_body.len() > MAX_ORIGINAL_URL_BYTES {
        return None;
    }
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.contains('\\') {
        return None;
    }
    let parsed = if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        public_url.join(trimmed).ok()?
    } else {
        let lower = trimmed.get(..8).unwrap_or(trimmed).to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return None;
        }
        Url::parse(trimmed).ok()?
    };

    if parsed.origin() != public_url.origin()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }

    let base_segments: Vec<&str> = public_url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let raw_segments: Vec<&str> = parsed.path_segments()?.collect();
    if raw_segments.iter().any(|s| s.is_empty()) || !raw_segments.starts_with(&base_segments) {
        return None;
    }
    let rest = &raw_segments[base_segments.len()..];

    let mut decoded = Vec::with_capacity(rest.len());
    for &seg in rest {
        if climbs(seg) {
            return None;
        }
        let dec = percent_decode_strict(seg)?;
        if dec.is_empty() || climbs(&dec) {
            return None;
        }
        decoded.push(dec);
    }

    let refs: Vec<&str> = decoded.iter().map(String::as_str).collect();
    let target = match refs.as_slice() {
        // Forgejo REST API: /api/v1/repos/{owner}/{repo}/(raw|media)/{path...}[?ref=...]
        [
            "api",
            "v1",
            "repos",
            owner,
            repo,
            kind @ ("raw" | "media"),
            path @ ..,
        ] if !path.is_empty() => {
            let rev = parsed
                .query_pairs()
                .find(|(k, _)| k == "ref")
                .map(|(_, v)| v.into_owned())
                .filter(|v| !v.is_empty());
            if let Some(ref r) = rev
                && !is_ref_name(r)
            {
                return None;
            }
            MediaTarget {
                owner: (*owner).to_owned(),
                repo: (*repo).to_owned(),
                kind: if *kind == "media" {
                    MediaKind::Media
                } else {
                    MediaKind::Raw
                },
                rev,
                path: path.iter().map(|s| (*s).to_owned()).collect(),
            }
        }
        // Forgejo web: /{owner}/{repo}/(raw|media)/commit/{sha}/{path...}
        [
            owner,
            repo,
            kind @ ("raw" | "media"),
            "commit",
            rev,
            path @ ..,
        ] if !path.is_empty() && !owner.eq_ignore_ascii_case("api") && is_ref_name(rev) => {
            MediaTarget {
                owner: (*owner).to_owned(),
                repo: (*repo).to_owned(),
                kind: if *kind == "media" {
                    MediaKind::Media
                } else {
                    MediaKind::Raw
                },
                rev: Some((*rev).to_owned()),
                path: path.iter().map(|s| (*s).to_owned()).collect(),
            }
        }
        // Forgejo web: /{owner}/{repo}/(raw|media)/tag/{tag}/{path...}. A full `refs/tags/` name
        // can't be read as a branch of the same name. A tag holding `/` is read as its first
        // segment, which Forgejo then can't find, so that image stays as written.
        [owner, repo, kind @ ("raw" | "media"), "tag", tag, path @ ..]
            if !path.is_empty() && !owner.eq_ignore_ascii_case("api") && is_ref_name(tag) =>
        {
            MediaTarget {
                owner: (*owner).to_owned(),
                repo: (*repo).to_owned(),
                kind: if *kind == "media" {
                    MediaKind::Media
                } else {
                    MediaKind::Raw
                },
                rev: Some(format!("refs/tags/{tag}")),
                path: path.iter().map(|s| (*s).to_owned()).collect(),
            }
        }
        // Forgejo web: /{owner}/{repo}/(raw|media)/branch/{branch...}/{path...}. A branch name may
        // hold `/`, so the URL alone can't say where it ends. Forgejo's API takes `{ref}/{path}`
        // as the file path and finds the ref the way its web pages do, branches first, so the
        // whole rest goes upstream as the path, with no `ref`.
        [owner, repo, kind @ ("raw" | "media"), "branch", rest @ ..]
            if rest.len() >= 2 && !owner.eq_ignore_ascii_case("api") =>
        {
            MediaTarget {
                owner: (*owner).to_owned(),
                repo: (*repo).to_owned(),
                kind: if *kind == "media" {
                    MediaKind::Media
                } else {
                    MediaKind::Raw
                },
                rev: None,
                path: rest.iter().map(|s| (*s).to_owned()).collect(),
            }
        }
        _ => return None,
    };

    // Keep the exact author-written URL, minus any `#fragment`, for restoring on edit. The
    // fragment is copied back after the capability URL, so it must read the same in every
    // context: keep only a plain one that is the URL's sole `#`. A `#` can also belong to a
    // character reference such as `&#39;`, so with no parsed fragment nothing is split off.
    let (original_without_fragment, fragment) = match parsed.fragment() {
        None => (raw_in_body.to_owned(), None),
        Some(parsed_fragment) => {
            let (before, raw_fragment) = raw_in_body.split_once('#')?;
            if raw_fragment != parsed_fragment
                || raw_fragment.is_empty()
                || !raw_fragment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
            {
                return None;
            }
            (before.to_owned(), Some(raw_fragment.to_owned()))
        }
    };
    // The original goes back wherever its capability URL stands when text is written back, which
    // may not be where it came from (a client can move a link). Rewrite only a URL that reads the
    // same bare in Markdown, inside `<...>` and in a quoted or unquoted HTML attribute (CommonMark
    // allows no `=` in an unquoted one).
    if !original_without_fragment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~:/?[]@!$%*+,;".contains(&b))
    {
        return None;
    }

    Some((target, original_without_fragment, fragment))
}

/// Strict single-pass percent decoder: rejects malformed `%` escapes and invalid UTF-8.
fn percent_decode_strict(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let high = (bytes.get(i + 1).copied()? as char).to_digit(16)?;
            let low = (bytes.get(i + 2).copied()? as char).to_digit(16)?;
            out.push(((high << 4) | low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    const JPEG_BYTES: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF";
    const GIF_BYTES: &[u8] = b"GIF89a\x01\x00\x01\x00";
    const WEBP_BYTES: &[u8] = b"RIFF\x24\x00\x00\x00WEBPVP8 ";
    const AVIF_BYTES: &[u8] = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1";
    const AVIF_COMPAT_BYTES: &[u8] = b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00miafavif";

    fn public() -> Url {
        Url::parse("https://forge.test").unwrap()
    }

    /// Minimal well-formed files of each format the gateway serves.
    pub(crate) fn whole_images() -> Vec<(&'static str, Vec<u8>)> {
        fn png_chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
            let mut c = (data.len() as u32).to_be_bytes().to_vec();
            c.extend_from_slice(kind);
            c.extend_from_slice(data);
            c.extend_from_slice(&[0; 4]);
            c
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(png_chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]));
        png.extend(png_chunk(b"IDAT", b"pixels"));
        png.extend(png_chunk(b"IEND", b""));

        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        jpeg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 0x3F, 0]);
        jpeg.extend_from_slice(&[0x12, 0x34, 0xFF, 0x00, 0x56, 0xFF, 0xD0, 0x78]);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        let mut gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec();
        gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        gif.extend_from_slice(&[0x21, 0xF9, 4, 0, 0, 0, 0, 0]);
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x4C, 0x01, 0, 0x3B]);

        let mut webp = b"RIFF\x12\x00\x00\x00WEBPVP8L\x05\x00\x00\x00".to_vec();
        webp.extend_from_slice(&[0x2F, 0, 0, 0, 0, 0]);

        let mut avif = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1".to_vec();
        avif.extend_from_slice(b"\x00\x00\x00\x0cmetainfo\x00\x00\x00\x0cmdatdata");
        let mut avif_compat = b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00miafavif".to_vec();
        avif_compat.extend_from_slice(b"\x00\x00\x00\x0cmetainfo\x00\x00\x00\x0cmdatdata");

        vec![
            ("image/png", png),
            ("image/jpeg", jpeg),
            ("image/gif", gif),
            ("image/webp", webp),
            ("image/avif", avif),
            ("image/avif", avif_compat),
        ]
    }

    #[test]
    fn sniff_accepts_whole_raster_images_and_rejects_everything_else() {
        for (content_type, image) in whole_images() {
            assert_eq!(sniff_image(&image), Some(content_type), "{content_type}");
            // Cut short, or with anything after its end, it isn't an image.
            assert_eq!(
                sniff_image(&image[..image.len() - 1]),
                None,
                "{content_type} cut"
            );
            let mut padded = image.clone();
            padded.extend_from_slice(b"SECRET_KEY=hunter2");
            assert_eq!(sniff_image(&padded), None, "{content_type} padded");
        }
        // A signature alone, as sol-r1#5 showed.
        for signature in [
            b"\x89PNG\r\n\x1a\n".as_slice(),
            PNG_BYTES,
            JPEG_BYTES,
            GIF_BYTES,
            b"GIF89a".as_slice(),
            WEBP_BYTES,
            AVIF_BYTES,
            AVIF_COMPAT_BYTES,
        ] {
            assert_eq!(sniff_image(signature), None, "{signature:?}");
        }
        assert_eq!(
            sniff_image(b"\x00\x00\x00\x1cftypmif1\x00\x00\x00\x00miafheic"),
            None
        );
        assert_eq!(sniff_image(b""), None);
        assert_eq!(
            sniff_image(b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>"),
            None
        );
        assert_eq!(
            sniff_image(b"<!doctype html><html><body>login</body></html>"),
            None
        );
        assert_eq!(sniff_image(b"SECRET_KEY=hunter2\n"), None);
        assert_eq!(
            sniff_image(b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\n"),
            None
        );
    }

    #[test]
    fn parses_forgejo_web_and_api_media_urls_and_rejects_untrusted_ones() {
        let base = public();
        let (target, orig, frag) = parse_forge_media_url(
            "https://forge.test/org/app/raw/commit/0123456789abcdef0123456789abcdef01234567/docs/my%20pic.png#gh-dark-mode-only",
            "https://forge.test/org/app/raw/commit/0123456789abcdef0123456789abcdef01234567/docs/my%20pic.png#gh-dark-mode-only",
            &base,
        )
        .expect("commit raw URL");
        assert_eq!(target.owner, "org");
        assert_eq!(target.repo, "app");
        assert_eq!(target.kind, MediaKind::Raw);
        assert_eq!(
            target.rev.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(target.path, vec!["docs", "my pic.png"]);
        assert_eq!(
            orig,
            "https://forge.test/org/app/raw/commit/0123456789abcdef0123456789abcdef01234567/docs/my%20pic.png"
        );
        assert_eq!(frag.as_deref(), Some("gh-dark-mode-only"));

        let (api_target, _, _) = parse_forge_media_url(
            "https://forge.test/api/v1/repos/org/app/media/img/a.png",
            "https://forge.test/api/v1/repos/org/app/media/img/a.png",
            &base,
        )
        .expect("api media URL");
        assert_eq!(api_target.kind, MediaKind::Media);
        assert_eq!(api_target.rev, None);
        assert_eq!(api_target.path, vec!["img", "a.png"]);
        // `?ref=` needs `=`, which can't be restored safely everywhere: left as written.
        let with_ref = "https://forge.test/api/v1/repos/org/app/media/img/a.png?ref=main";
        assert!(parse_forge_media_url(with_ref, with_ref, &base).is_none());

        // Subpath public_url
        let sub = Url::parse("https://forge.test/forgejo").unwrap();
        let (sub_target, _, _) = parse_forge_media_url(
            "https://forge.test/forgejo/org/app/raw/tag/v1.0/pic.png",
            "https://forge.test/forgejo/org/app/raw/tag/v1.0/pic.png",
            &sub,
        )
        .expect("subpath URL");
        // A tag link names the tag in full, so a branch of the same name can't stand in for it.
        assert_eq!(sub_target.rev.as_deref(), Some("refs/tags/v1.0"));
        assert_eq!(sub_target.path, vec!["pic.png"]);

        // A branch name holding `/` goes upstream whole, for Forgejo to resolve.
        let (slash_target, _, _) = parse_forge_media_url(
            "https://forge.test/org/app/raw/branch/feature/screenshots/a.png",
            "https://forge.test/org/app/raw/branch/feature/screenshots/a.png",
            &base,
        )
        .expect("slashed branch URL");
        assert_eq!(slash_target.rev, None);
        assert_eq!(slash_target.path, vec!["feature", "screenshots", "a.png"]);

        // Root-relative forge URL
        let (rel_target, _, _) = parse_forge_media_url(
            "/org/app/raw/branch/main/pic.png",
            "/org/app/raw/branch/main/pic.png",
            &base,
        )
        .expect("root-relative URL");
        assert_eq!(rel_target.owner, "org");
        assert_eq!(rel_target.path, vec!["main", "pic.png"]);

        // Rejected: other host, wrong scheme, wrong port, userinfo, traversal, non-raw page
        for bad in [
            "https://evil.test/org/app/raw/commit/abcd/pic.png",
            "http://forge.test/org/app/raw/commit/abcd/pic.png",
            "https://forge.test:8443/org/app/raw/commit/abcd/pic.png",
            "https://user@forge.test/org/app/raw/commit/abcd/pic.png",
            "https://forge.test/org/app/raw/commit/abcd/%2e%2e/secret.png",
            "https://forge.test/org/app/raw/commit/../secret.png",
            "https://forge.test/org/app/src/commit/abcd/pic.png",
            "https://forge.test/org/app/raw/commit/abcd/bad%ZZ.png",
            "//forge.test/org/app/raw/commit/abcd/pic.png",
            "docs/pic.png",
        ] {
            assert!(
                parse_forge_media_url(bad, bad, &base).is_none(),
                "should reject {bad}"
            );
        }
    }

    #[test]
    fn extracts_markdown_and_html_images_without_touching_code_or_links() {
        let base = public();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let md = format!(
            "Prefix — 🚀 ![First](https://forge.test/o/r/raw/commit/{sha}/a.png)\n\
             ![Second [nested]](<https://forge.test/o/r/raw/commit/{sha}/b%201.png> \"title\")\n\
             [![Linked](https://forge.test/o/r/raw/commit/{sha}/c.png)](https://forge.test/o/r/pulls/1)\n\
             [Not an image](https://forge.test/o/r/raw/commit/{sha}/link.png)\n\
             `![Inline code](https://forge.test/o/r/raw/commit/{sha}/code.png)`\n\
             ```md\n\
             ![Fenced](https://forge.test/o/r/raw/commit/{sha}/fenced.png)\n\
             <img src=\"https://forge.test/o/r/raw/commit/{sha}/fenced-html.png\">\n\
             ```\n\
             <p><img alt='src=\"decoy\"' src=\"https://forge.test/o/r/raw/commit/{sha}/d.png\" width=\"480\"></p>\n\
             <!-- <img src=\"https://forge.test/o/r/raw/commit/{sha}/commented.png\"> -->\n\
             <img src='https://forge.test/api/v1/repos/o/r/raw/e.png'>\n"
        );
        let spans = extract_image_spans(&md, &base);
        let paths: Vec<&str> = spans.iter().map(|s| s.target.path[0].as_str()).collect();
        assert_eq!(paths, vec!["a.png", "b 1.png", "c.png", "d.png", "e.png"]);
        assert_eq!(
            &md[spans[0].range.clone()],
            format!("https://forge.test/o/r/raw/commit/{sha}/a.png")
        );
        assert_eq!(
            &md[spans[1].range.clone()],
            format!("https://forge.test/o/r/raw/commit/{sha}/b%201.png")
        );
        assert_eq!(
            &md[spans[4].range.clone()],
            "https://forge.test/api/v1/repos/o/r/raw/e.png"
        );
    }

    #[test]
    fn store_isolates_users_expires_and_evicts_and_restores() {
        let store = MediaStore::with_limits(
            Duration::from_secs(60),
            Duration::from_secs(300),
            1024,
            24,
            2,
        );
        let now = Instant::now();
        let target = MediaTarget {
            owner: "o".into(),
            repo: "r".into(),
            kind: MediaKind::Raw,
            rev: Some("main".into()),
            path: vec!["a.png".into()],
        };
        let user_a = [1u8; 32];
        let user_b = [2u8; 32];
        let orig = "https://forge.test/o/r/raw/branch/main/a.png";

        let tok_a = store
            .insert_for_user(
                user_a,
                target.clone(),
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                orig.into(),
                now,
            )
            .expect("insert a");
        // Same user reuses token; different user does not see it.
        assert!(matches!(
            store.get_for_user(user_a, &target, orig, now + Duration::from_secs(10)),
            UserLookup::Hit(ref tok, 1) if tok == &tok_a
        ));
        assert!(matches!(
            store.get_for_user(user_b, &target, orig, now + Duration::from_secs(10)),
            UserLookup::Miss
        ));

        // Capability lookup succeeds before expiry and fails at/after expiry.
        let hit = store
            .lookup_at(&tok_a, now + Duration::from_secs(10))
            .expect("live hit");
        assert_eq!(hit.media.content_type, "image/png");
        assert_eq!(hit.media.bytes, PNG_BYTES);
        assert_eq!(hit.remaining_secs, 50);
        // A response that has finished lets go of its buffer.
        drop(hit);
        assert!(
            store
                .lookup_at(&tok_a, now + Duration::from_secs(60))
                .is_none()
        );

        // Restore works for user_a (preserving fragment) and not for user_b.
        let base = public();
        let rewritten = format!(
            "![pic]({})",
            build_media_url(&base, &tok_a, Some("gh-dark-mode-only"))
        );
        let restored_a = store
            .restore_markdown_at(&rewritten, user_a, &base, now + Duration::from_secs(120))
            .unwrap();
        assert_eq!(restored_a, format!("![pic]({orig}#gh-dark-mode-only)"));
        // Another caller's link is refused rather than saved.
        let restored_b =
            store.restore_markdown_at(&rewritten, user_b, &base, now + Duration::from_secs(120));
        assert_eq!(restored_b, Err(Unrestorable));

        // Byte budget (max_cache_bytes = 24, PNG_BYTES = 16 bytes): a link handed out moments ago
        // is never evicted, so the second image isn't cached.
        let target2 = MediaTarget {
            path: vec!["b.png".into()],
            ..target.clone()
        };
        let t1 = store
            .insert_for_user(
                user_a,
                target.clone(),
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                orig.into(),
                now + Duration::from_secs(70),
            )
            .expect("t1");
        let t2 = store.insert_for_user(
            user_a,
            target2,
            1,
            "image/png",
            PNG_BYTES.to_vec(),
            orig.into(),
            now + Duration::from_secs(71),
        );
        assert!(t2.is_none());
        assert!(
            store
                .lookup_at(&t1, now + Duration::from_secs(72))
                .is_some()
        );
    }

    #[test]
    fn hostile_sparse_tables_and_deep_nesting_do_not_oom_or_overflow_stack() {
        let base = public();
        // ~25M-cell sparse table attack (~30 KiB body): tables are disabled before parsing.
        let sparse = format!(
            "![a](https://forge.test/o/r/raw/branch/main/a.png)\n{}\n{}|\n{}",
            "|".repeat(5000),
            "|-".repeat(4999),
            "x\n".repeat(5000)
        );
        let spans = extract_image_spans(&sparse, &base);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].target.path, vec!["main", "a.png"]);

        // Deeply nested blockquotes: iterative traversal caps at MAX_DEPTH without stack overflow.
        let deep = format!(
            "![top](https://forge.test/o/r/raw/branch/main/top.png)\n\n{} ![deep](https://forge.test/o/r/raw/branch/main/deep.png)",
            ">".repeat(20_000)
        );
        let spans = extract_image_spans(&deep, &base);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].target.path, vec!["main", "top.png"]);
    }

    #[test]
    fn verifies_raw_dest_against_comrak_for_html_in_alt_and_multiline_blockquotes() {
        let base = public();
        // Raw HTML in alt text containing `](` must not mislocate the destination into the alt text.
        let html_alt =
            r#"![<a title="](foo)">x</a>](https://forge.test/o/r/raw/branch/main/a.png)"#;
        let spans = extract_image_spans(html_alt, &base);
        assert_eq!(spans.len(), 1);
        assert_eq!(
            &html_alt[spans[0].range.clone()],
            "https://forge.test/o/r/raw/branch/main/a.png"
        );

        // Blockquote-wrapped multiline image destination must never corrupt the `>` prefix.
        let bq = "> ![alt](\n> https://forge.test/o/r/raw/branch/main/a.png)";
        let spans = extract_image_spans(bq, &base);
        assert!(
            spans
                .iter()
                .all(|s| &bq[s.range.clone()] != ">" && !bq[s.range.clone()].contains('>')),
            "must never overwrite blockquote marker"
        );
    }

    fn png_target(name: &str) -> MediaTarget {
        MediaTarget {
            owner: "o".into(),
            repo: "r".into(),
            kind: MediaKind::Raw,
            rev: Some("main".into()),
            path: vec![name.into()],
        }
    }

    #[test]
    fn overlong_image_urls_are_left_untouched() {
        let base = public();
        let padded = format!(
            "![a](https://forge.test/o/r/raw/branch/main/a.png?pad={})",
            "A".repeat(MAX_ORIGINAL_URL_BYTES)
        );
        assert!(extract_image_spans(&padded, &base).is_empty());
        let html = format!(
            r#"<img src="https://forge.test/o/r/raw/branch/main/a.png?pad={}">"#,
            "A".repeat(MAX_ORIGINAL_URL_BYTES)
        );
        assert!(extract_image_spans(&html, &base).is_empty());
    }

    #[test]
    fn reverse_map_is_bounded_by_bytes_and_drops_oldest_first() {
        let mut store = MediaStore::with_limits(
            Duration::from_secs(60),
            Duration::from_secs(300),
            1024,
            1024,
            64,
        );
        store.max_reverse_bytes = 3 * reverse_cost("https://forge.test/o/r/raw/branch/main/0.png");
        let now = Instant::now();
        let user = [7u8; 32];
        let base = public();
        let mut tokens = Vec::new();
        for i in 0..4 {
            let orig = format!("https://forge.test/o/r/raw/branch/main/{i}.png");
            let token = store
                .insert_for_user(
                    user,
                    png_target(&format!("{i}.png")),
                    1,
                    "image/png",
                    PNG_BYTES.to_vec(),
                    orig,
                    now + Duration::from_secs(i),
                )
                .expect("insert");
            tokens.push(token);
        }
        {
            let inner = store.inner.lock().unwrap();
            assert_eq!(inner.reverse.len(), 3);
            assert_eq!(inner.reverse_order.len(), 3);
            assert!(inner.reverse_bytes <= store.max_reverse_bytes);
        }
        let at = now + Duration::from_secs(10);
        let first = build_media_url(&base, &tokens[0], None);
        assert_eq!(
            store.restore_markdown_at(&first, user, &base, at),
            Err(Unrestorable)
        );
        let last = build_media_url(&base, &tokens[3], None);
        assert_eq!(
            store.restore_markdown_at(&last, user, &base, at),
            Ok("https://forge.test/o/r/raw/branch/main/3.png".to_owned())
        );

        // Expired entries leave the map and give back their bytes.
        let later = now + Duration::from_secs(400);
        assert_eq!(
            store.restore_markdown_at(&last, user, &base, later),
            Err(Unrestorable)
        );
        let inner = store.inner.lock().unwrap();
        assert!(inner.reverse.is_empty());
        assert!(inner.reverse_order.is_empty());
        assert_eq!(inner.reverse_bytes, 0);
    }

    #[test]
    fn each_spelling_of_an_image_restores_to_itself() {
        let store = MediaStore::new();
        let now = Instant::now();
        let user = [3u8; 32];
        let base = public();
        let target = png_target("my pic.png");
        let angle = "<https://forge.test/o/r/raw/branch/main/my pic.png>";
        let escaped = "https://forge.test/o/r/raw/branch/main/my%20pic.png";
        let tok_angle = store
            .insert_for_user(
                user,
                target.clone(),
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                angle.into(),
                now,
            )
            .expect("angle");
        assert!(matches!(
            store.get_for_user(user, &target, escaped, now),
            UserLookup::Miss
        ));
        let tok_escaped = store
            .insert_for_user(
                user,
                target,
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                escaped.into(),
                now,
            )
            .expect("escaped");
        assert_ne!(tok_angle, tok_escaped);
        let body = format!(
            "![a]({}) ![b]({})",
            build_media_url(&base, &tok_angle, None),
            build_media_url(&base, &tok_escaped, None)
        );
        assert_eq!(
            store.restore_markdown_at(&body, user, &base, now),
            Ok(format!("![a]({angle}) ![b]({escaped})"))
        );
    }

    #[test]
    fn a_failed_fetch_never_replaces_a_live_cached_image() {
        let store = MediaStore::new();
        let now = Instant::now();
        let user = [4u8; 32];
        let target = png_target("a.png");
        let orig = "https://forge.test/o/r/raw/branch/main/a.png";
        let token = store
            .insert_for_user(
                user,
                target.clone(),
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                orig.into(),
                now,
            )
            .expect("insert");
        store.insert_rejected(user, target.clone(), orig.into(), now);
        assert!(matches!(
            store.get_for_user(user, &target, orig, now),
            UserLookup::Hit(ref t, 1) if t == &token
        ));
    }

    #[test]
    fn only_plain_fragments_are_carried_and_character_references_are_never_split() {
        let base = public();
        // A fragment that would end the Markdown destination or the HTML attribute early is
        // never copied after a capability URL: the image is left alone.
        let md = r"![a](https://forge.test/o/r/raw/branch/main/a.png#x\))";
        assert!(extract_image_spans(md, &base).is_empty());
        let html =
            "<img src='https://forge.test/api/v1/repos/o/r/raw/a.png#&#39;/onerror=alert(1)//'>";
        assert!(extract_image_spans(html, &base).is_empty());

        // A `#` inside a character reference isn't a fragment, and such a URL is left alone.
        let entity = r#"<img src="https://forge.test/o/r/raw/branch/main/a.png?x=&#39;">"#;
        assert!(extract_image_spans(entity, &base).is_empty());

        // A plain fragment is kept.
        let plain = "![a](https://forge.test/o/r/raw/branch/main/a.png#gh-dark-mode-only)";
        let spans = extract_image_spans(plain, &base);
        assert_eq!(spans.len(), 1);
        assert_eq!(
            spans[0].original_without_fragment,
            "https://forge.test/o/r/raw/branch/main/a.png"
        );
        assert_eq!(spans[0].fragment.as_deref(), Some("gh-dark-mode-only"));
    }

    #[test]
    fn capability_urls_sit_at_the_host_root_when_forgejo_is_under_a_path() {
        let under_path = Url::parse("https://forge.test:8443/forgejo/").unwrap();
        assert_eq!(
            build_media_url(&under_path, "TOKEN", Some("frag")),
            "https://forge.test:8443/api/v3/_fga/media/TOKEN#frag"
        );
        assert_eq!(
            media_url_prefix(&under_path),
            "https://forge.test:8443/api/v3/_fga/media/"
        );
    }

    #[test]
    fn img_markup_inside_another_tags_attribute_is_not_an_image() {
        let base = public();
        let html =
            r#"<div title="<img src='https://forge.test/o/r/raw/branch/main/a.png'>">x</div>"#;
        assert!(extract_image_spans(html, &base).is_empty());
        let unquoted = "<p data-x=<img src=https://forge.test/o/r/raw/branch/main/a.png>>y</p>";
        assert!(extract_image_spans(unquoted, &base).is_empty());
        // A real image after such a tag still counts, and so do `<img/src=...>` and upper case.
        let both = r#"<div title="<img src=x>"></div><IMG/src="https://forge.test/o/r/raw/branch/main/b.png">"#;
        let spans = extract_image_spans(both, &base);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].target.path, vec!["main", "b.png"]);
        // `<imgx>` is not `<img>`.
        let other = r#"<imgx src="https://forge.test/o/r/raw/branch/main/c.png">"#;
        assert!(extract_image_spans(other, &base).is_empty());
    }

    #[test]
    fn only_urls_that_read_the_same_in_every_context_are_rewritten() {
        let base = public();
        for written in [
            "![a](<https://forge.test/o/r/raw/branch/main/my pic.png>)",
            r#"<img src="https://forge.test/api/v1/repos/o/r/raw/e.png?ref=main&amp;x=1">"#,
            "![a](https://forge.test/o/r/raw/branch/main/a(1).png)",
            // `=` breaks an unquoted attribute the link could be moved into.
            "![a](https://forge.test/api/v1/repos/o/r/raw/a.png?ref=main)",
            r#"<img src="https://forge.test/o/r/raw/branch/main/a'.png">"#,
        ] {
            assert!(
                extract_image_spans(written, &base).is_empty(),
                "should leave {written} alone"
            );
        }
        let encoded = "![a](https://forge.test/o/r/raw/branch/main/my%20pic.png)";
        assert_eq!(extract_image_spans(encoded, &base).len(), 1);
    }

    #[test]
    fn a_full_cache_evicts_the_least_recently_used_image() {
        let store = MediaStore::with_limits(
            Duration::from_secs(600),
            Duration::from_secs(900),
            1024,
            1024,
            2,
        );
        let now = Instant::now();
        let user = [5u8; 32];
        let insert = |name: &str, at: u64| {
            let orig = format!("https://forge.test/o/r/raw/branch/main/{name}");
            store
                .insert_for_user(
                    user,
                    png_target(name),
                    1,
                    "image/png",
                    PNG_BYTES.to_vec(),
                    orig,
                    now + Duration::from_secs(at),
                )
                .expect("insert")
        };
        let a = insert("a.png", 0);
        let b = insert("b.png", 100);
        // A read hands out A again, so B is now the least recently used.
        assert!(matches!(
            store.get_for_user(
                user,
                &png_target("a.png"),
                "https://forge.test/o/r/raw/branch/main/a.png",
                now + Duration::from_secs(200)
            ),
            UserLookup::Hit(ref t, 1) if t == &a
        ));
        let c = insert("c.png", 300);
        let at = now + Duration::from_secs(301);
        assert!(store.is_live(&a, at));
        assert!(!store.is_live(&b, at));
        assert!(store.is_live(&c, at));
    }

    #[test]
    fn buffers_still_being_served_count_against_the_cap_after_eviction() {
        // Room for one 16-byte image.
        let store = MediaStore::with_limits(
            Duration::from_secs(60),
            Duration::from_secs(300),
            1024,
            24,
            8,
        );
        let now = Instant::now();
        let user = [6u8; 32];
        let insert = |name: &str, at: u64| {
            store.insert_for_user(
                user,
                png_target(name),
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                format!("https://forge.test/o/r/raw/branch/main/{name}"),
                now + Duration::from_secs(at),
            )
        };
        let a = insert("a.png", 0).expect("a");
        // A slow reader is still being sent A.
        let reading = store.lookup_at(&a, now).expect("a is cached");
        // Later, B would evict A, but A's bytes stay in memory until that reader is done: B isn't
        // cached.
        assert!(insert("b.png", 100).is_none());
        drop(reading);
        assert!(insert("b.png", 100).is_some());
        let inner = store.inner.lock().unwrap();
        assert_eq!(inner.resident.load(Ordering::Relaxed), PNG_BYTES.len());
    }

    #[test]
    fn a_live_link_in_any_other_spelling_is_refused() {
        let store = MediaStore::new();
        let now = Instant::now();
        let alice = [8u8; 32];
        let bob = [9u8; 32];
        let base = public();
        let orig = "https://forge.test/o/r/raw/branch/main/a.png";
        let token = store
            .insert_for_user(
                alice,
                png_target("a.png"),
                1,
                "image/png",
                PNG_BYTES.to_vec(),
                orig.into(),
                now,
            )
            .expect("insert");
        // The host's case doesn't matter: Alice's own link still restores.
        let upper = format!("![a](HTTPS://FORGE.TEST/api/v3/_fga/media/{token})");
        assert_eq!(
            store.restore_markdown_at(&upper, alice, &base, now),
            Ok(format!("![a]({orig})"))
        );
        // Under another login, or spelled in a way the prefix doesn't match, it's refused.
        let escaped = format!(
            "see https://forge.test/api/v3/%5Ffga/media/{}%{:02X}{}",
            &token[..10],
            token.as_bytes()[10],
            &token[11..]
        );
        for text in [upper.clone(), escaped] {
            assert_eq!(
                store.restore_markdown_at(&text, bob, &base, now),
                Err(Unrestorable),
                "{text}"
            );
        }
        // Text with no live token passes untouched.
        let plain = "a 43-char run that isn't a token: abcdefghijabcdefghijabcdefghijabcdefghij123";
        assert_eq!(
            store.restore_markdown_at(plain, bob, &base, now),
            Ok(plain.to_owned())
        );
    }
}
