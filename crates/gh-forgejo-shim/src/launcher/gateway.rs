//! The gateway inside a launched call (launcher spec §5): the fga-server router, one `Host` per
//! served host, behind a unix listener that only the launcher's own uid can use.

use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json};
use axum::Router;
use fga_core::forgejo::Forgejo;
use fga_core::map::WipPrefixes;
use fga_server::{AppState, Host};
use tokio::net::unix::SocketAddr;
use tokio::net::{UnixListener, UnixStream};
use url::Url;

use crate::repo::gh_hostname;

/// The GitHub Enterprise version the gateway reports, as fga-server's own default.
pub const GHES_VERSION: &str = "3.19.0";

/// One served host's gateway settings.
#[derive(Debug, Clone)]
pub struct GatewayHost {
    /// The allowlist entry: `forge.test` or `forge.test:3443`.
    pub entry: String,
    /// The forge's own base URL, where Forgejo's API lives.
    pub forgejo_url: Url,
    /// Extra CA roots for the forge, joining the built-in trust store (L4).
    pub roots: Vec<reqwest::Certificate>,
    /// The token gh presents: the per-call one, or the real one in a `--show-token` call.
    pub expected: String,
    /// The token the gateway sends upstream.
    pub upstream: String,
    /// Whether a ported entry also answers to its portless hostname. False when another served
    /// entry shares the hostname (§3 keeps those out of *S*, so this is a safeguard).
    pub answer_portless: bool,
    pub wip_prefixes: WipPrefixes,
}

/// Builds the router for every served host, and returns each host's upstream client in order.
/// A client shares its session cache with the router's, so a lookup through it (an `auth
/// status` login, §3) warms the cache for gh's own requests.
pub fn router(hosts: Vec<GatewayHost>) -> Result<(Router, Vec<Forgejo>), String> {
    let mut built = Vec::with_capacity(hosts.len());
    let mut clients = Vec::with_capacity(hosts.len());
    for host in hosts {
        let public_url = Url::parse(&format!("https://{}", host.entry))
            .map_err(|error| format!("{}: {error}", host.entry))?;
        let forgejo = Forgejo::new_with_roots(host.forgejo_url.clone(), host.roots.clone())
            .map_err(|error| format!("{}: {error}", host.entry))?;
        clients.push(forgejo.clone());
        let mut gateway_host = Host::new(public_url, forgejo, host.wip_prefixes.clone())
            .expecting(host.expected.clone())
            .upstream_token(host.upstream.clone());
        let hostname = gh_hostname(&host.entry);
        if host.answer_portless && hostname != host.entry {
            gateway_host = gateway_host
                .answering_to(&hostname)
                .map_err(|error| format!("{}: {error}", host.entry))?;
        }
        built.push(gateway_host);
    }
    let state = AppState::new(built, GHES_VERSION.to_string()).map_err(str::to_string)?;
    Ok((fga_server::app(state), clients))
}

/// The most of a GraphQL body [`refuse_repeated_pages`] reads, above fga-server's own 512 KiB
/// limit, so the gateway still answers an oversized body with its own refusal.
const MAX_PAGE_BODY: usize = 1024 * 1024;

/// The most pages one `--paginate` call may ask for: 10 million items at gh's usual 100 a page,
/// in about 2 MB of hashes.
const MAX_PAGES: usize = 100_000;

/// For `gh api graphql --paginate`: refuses a GraphQL request whose body repeats any earlier one
/// in the call. gh sends each reply's `pageInfo.endCursor` back as `$endCursor`, and paging that
/// moves on never sends one cursor twice. A body seen before means the query's first `pageInfo`
/// doesn't follow the connection `$endCursor` pages, so gh would go round the same pages, one or
/// several, until stopped; on GitHub only the rate limit ends it, and a forge may have none
/// (parallax sol-r1#2, sol-r2#3 on #416). It keeps a keyed 64-bit hash of each body, not the
/// body, and stops the call at [`MAX_PAGES`], so what it holds stays small however long the call
/// runs (sol-r3#4). Two bodies sharing a hash is a chance of about one in 2^64 per pair.
pub fn refuse_repeated_pages(router: Router) -> Router {
    let seen: Arc<Mutex<HashSet<u64>>> = Arc::default();
    // Keyed afresh for each call, so no body can be built to match another's hash.
    let keys = RandomState::new();
    router.layer(middleware::from_fn(move |request: Request, next: Next| {
        let seen = seen.clone();
        let keys = keys.clone();
        async move {
            if request.method() != Method::POST || request.uri().path() != "/api/graphql" {
                return next.run(request).await;
            }
            let (parts, body) = request.into_parts();
            let Ok(body) = to_bytes(body, MAX_PAGE_BODY).await else {
                return StatusCode::PAYLOAD_TOO_LARGE.into_response();
            };
            let refusal = page_refusal(
                &mut seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
                keys.hash_one(&body),
                MAX_PAGES,
            );
            if let Some(message) = refusal {
                return Json(serde_json::json!({
                    "data": null,
                    "errors": [{"type": "UNPROCESSABLE", "path": [], "message": message}],
                }))
                .into_response();
            }
            next.run(Request::from_parts(parts, Body::from(body))).await
        }
    }))
}

/// Why the page with hash `page` is refused, given the pages `seen` so far, or `None`, after
/// which it counts as seen.
fn page_refusal(seen: &mut HashSet<u64>, page: u64, max: usize) -> Option<String> {
    if seen.len() >= max {
        Some(format!("--paginate stopped after {max} pages"))
    } else if !seen.insert(page) {
        Some(
            "--paginate asked for the same page twice: the query's first pageInfo must belong \
             to the connection that takes after: $endCursor"
                .to_owned(),
        )
    } else {
        None
    }
}

/// A unix listener that drops any connection whose peer runs as another uid (§4). The 0700 run
/// directory is the real access control; this is a cheap second check.
pub struct PeerChecked {
    listener: UnixListener,
    uid: u32,
}

impl PeerChecked {
    pub fn new(listener: UnixListener) -> Self {
        Self {
            listener,
            uid: rustix::process::getuid().as_raw(),
        }
    }
}

impl axum::serve::Listener for PeerChecked {
    type Io = UnixStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.listener.accept().await {
                Ok((stream, addr)) => {
                    if stream.peer_cred().is_ok_and(|cred| cred.uid() == self.uid) {
                        return (stream, addr);
                    }
                }
                // As axum's own listeners do: a failed accept (EMFILE, a reset connection)
                // mustn't end the loop, and a short pause keeps it from spinning.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(entry: &str, answer_portless: bool) -> GatewayHost {
        GatewayHost {
            entry: entry.to_string(),
            forgejo_url: Url::parse(&format!("https://{entry}/")).expect("url"),
            roots: Vec::new(),
            expected: "per-call".to_string(),
            upstream: "real".to_string(),
            answer_portless,
            wip_prefixes: WipPrefixes::default(),
        }
    }

    #[test]
    fn pages_stop_at_a_repeat_or_the_cap() {
        let mut seen = HashSet::new();
        assert_eq!(page_refusal(&mut seen, 1, 3), None);
        assert!(page_refusal(&mut seen, 1, 3).is_some_and(|why| why.contains("twice")));
        assert_eq!(page_refusal(&mut seen, 2, 3), None);
        assert_eq!(page_refusal(&mut seen, 3, 3), None);
        assert_eq!(
            page_refusal(&mut seen, 4, 3).as_deref(),
            Some("--paginate stopped after 3 pages")
        );
    }

    #[test]
    fn builds_for_default_and_ported_entries() {
        assert!(router(vec![host("forge.test", true), host("port.test:3443", true)]).is_ok());
    }

    #[test]
    fn refuses_an_empty_host_list() {
        assert!(router(Vec::new()).is_err());
    }

    #[test]
    fn two_hosts_answering_to_one_name_are_refused() {
        // §3 keeps such entries out of S; the gateway refuses them anyway (L1).
        assert!(router(vec![
            host("forge.test", true),
            host("forge.test:3443", true)
        ])
        .is_err());
        assert!(router(vec![
            host("forge.test", true),
            host("forge.test:3443", false)
        ])
        .is_ok());
    }
}
