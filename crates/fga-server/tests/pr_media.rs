//! Server-mode PR description images: authorized Forgejo raster images are cached in memory and
//! served via short-lived capability URLs under `/api/v3/_fga/media/{token}`, isolated per token
//! digest, and restored to their canonical URLs when the PR description is edited.
use axum::{
    Json, Router,
    extract::Path,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, patch, post},
};
use fga_core::{forgejo::Forgejo, map::WipPrefixes};
use fga_server::{AppState, Host, app};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const SHA: &str = "01e96ba35c7f7269c444eb762f9151d4987d3a9c";
/// The smallest files the gateway takes as whole images: a 1x1 PNG's chunks to `IEND`, and a
/// JPEG's segments to `EOI`.
const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\
    \x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x06IDATpixels\x00\x00\x00\x00\
    \x00\x00\x00\x00IEND\x00\x00\x00\x00";
const JPEG_BYTES: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\
    \xff\xda\x00\x08\x01\x01\x00\x00\x3f\x00\x12\x34\xff\xd9";

struct Harness {
    addr: SocketAddr,
    image_fetches: Arc<AtomicUsize>,
    saved_bodies: Arc<Mutex<Vec<String>>>,
    /// Once set, Carol can still read the PR but no longer the repository's files.
    carol_revoked: Arc<AtomicBool>,
    /// Once set, `org/priv` is another repository: a new ID, readable, without the old files.
    replaced: Arc<AtomicBool>,
}

async fn start_gateway(with_media: bool) -> Harness {
    let image_fetches = Arc::new(AtomicUsize::new(0));
    let saved_bodies = Arc::new(Mutex::new(Vec::new()));
    let fetches = image_fetches.clone();
    let media_fetches = image_fetches.clone();
    let saves = saved_bodies.clone();
    let created = saved_bodies.clone();
    let commented = saved_bodies.clone();
    let carol_revoked = Arc::new(AtomicBool::new(false));
    let revoked_repo = carol_revoked.clone();
    let revoked_raw = carol_revoked.clone();
    let revoked_media = carol_revoked.clone();
    let replaced = Arc::new(AtomicBool::new(false));
    let replaced_repo = replaced.clone();
    let replaced_raw = replaced.clone();

    let pr_body = format!(
        "## Evidence\n\n\
         - [ ] Review screenshots\n\
         - **Before:**\n\
           ![Built](https://forge.test/org/priv/raw/commit/{SHA}/docs/before.png#gh-dark-mode-only)\n\n\
           <img src=\"https://forge.test/org/priv/media/branch/main/docs/after.jpg\" width=\"480\">\n\n\
           ![External](https://example.com/external.png)\n\
           ![Secret](https://forge.test/org/priv/raw/commit/{SHA}/.env)\n\
           ![Svg](https://forge.test/org/priv/raw/commit/{SHA}/diagram.svg)\n\n\
         ```md\n\
         ![In code](https://forge.test/org/priv/raw/commit/{SHA}/docs/before.png)\n\
         ```"
    );
    let pr_body_clone = pr_body.clone();

    let repo_json = || {
        json!({
            "id": 1,
            "name": "priv",
            "full_name": "org/priv",
            "owner": {"id": 1, "login": "org", "avatar_url": "https://forge.test/a"},
            "private": true,
            "html_url": "https://forge.test/org/priv",
            "default_branch": "main",
            "fork": false,
            "archived": false,
            "allow_merge_commits": true,
            "allow_rebase": true,
            "allow_squash_merge": false,
            "permissions": {"admin": false, "push": true, "pull": true}
        })
    };
    let pull_json = move |body: String| {
        json!({
            "id": 42,
            "number": 1,
            "title": "Add screenshots",
            "body": body,
            "state": "open",
            "merged": false,
            "draft": false,
            "html_url": "https://forge.test/org/priv/pulls/1",
            "mergeable": true,
            "created_at": "2026-12-01T00:00:00Z",
            "updated_at": "2026-12-01T00:00:00Z",
            "head": {"ref": "feat", "label": "feat", "sha": SHA, "repo": repo_json()},
            "base": {"ref": "main", "label": "main", "sha": SHA, "repo": repo_json()},
            "user": {"id": 1, "login": "alice", "avatar_url": "https://forge.test/a"},
            "labels": [],
            "requested_reviewers": []
        })
    };
    let upstream = Router::new()
        .route(
            "/api/v1/repos/org/priv",
            get(move |headers: HeaderMap| {
                let revoked = revoked_repo.clone();
                let replaced = replaced_repo.clone();
                async move {
                    let mut repo = repo_json();
                    if replaced.load(Ordering::Relaxed) {
                        repo["id"] = json!(99);
                    }
                    if revoked.load(Ordering::Relaxed)
                        && headers.get("authorization").is_some_and(|v| v == "token carol")
                    {
                        repo["permissions"]["pull"] = json!(false);
                    }
                    Json(repo)
                }
            }),
        )
        .route(
            "/api/v1/user",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let (id, login) = match auth {
                    "token alice" => (1, "alice"),
                    "token bob" => (2, "bob"),
                    "token carol" => (3, "carol"),
                    _ => return StatusCode::UNAUTHORIZED.into_response(),
                };
                Json(json!({"id": id, "login": login, "full_name": "", "avatar_url": ""}))
                    .into_response()
            }),
        )
        .route(
            "/api/v1/repos/org/priv/pulls/1",
            get(move || {
                let body = pr_body_clone.clone();
                async move { Json(pull_json(body)) }
            }),
        )
        .route(
            "/api/v1/repos/org/priv/pulls/1",
            patch(move |Json(payload): Json<Value>| {
                let saves = saves.clone();
                async move {
                    let body = payload["body"].as_str().unwrap_or("").to_owned();
                    saves.lock().unwrap().push(body.clone());
                    Json(pull_json(body))
                }
            }),
        )
        .route(
            "/api/v1/repos/org/priv/issues/1/comments",
            post(move |Json(payload): Json<Value>| {
                let commented = commented.clone();
                async move {
                    let body = payload["body"].as_str().unwrap_or("").to_owned();
                    commented.lock().unwrap().push(body.clone());
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "id": 7, "body": body,
                            "user": {"id": 1, "login": "alice", "avatar_url": "https://forge.test/a"},
                            "created_at": "2026-12-01T00:00:00Z",
                            "html_url": "https://forge.test/org/priv/pulls/1#issuecomment-7"
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/repos/org/priv/pulls",
            post(move |Json(payload): Json<Value>| {
                let created = created.clone();
                async move {
                    let body = payload["body"].as_str().unwrap_or("").to_owned();
                    created.lock().unwrap().push(body.clone());
                    (StatusCode::CREATED, Json(pull_json(body)))
                }
            }),
        )
        .route(
            "/api/v1/repos/org/priv/raw/{*path}",
            get(move |headers: HeaderMap, Path(path): Path<String>| {
                let fetches = fetches.clone();
                let revoked = revoked_raw.clone();
                let replaced = replaced_raw.clone();
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth == "token bob"
                        || (auth == "token carol" && revoked.load(Ordering::Relaxed))
                        || replaced.load(Ordering::Relaxed)
                    {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    fetches.fetch_add(1, Ordering::Relaxed);
                    match path.as_str() {
                        "docs/before.png" => {
                            ([(axum::http::header::CONTENT_TYPE, "image/png")], PNG_BYTES)
                                .into_response()
                        }
                        ".env" => (
                            [(axum::http::header::CONTENT_TYPE, "text/plain")],
                            b"SECRET=hunter2".as_slice(),
                        )
                            .into_response(),
                        "diagram.svg" => (
                            [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
                            b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>"
                                .as_slice(),
                        )
                            .into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        )
        .route(
            "/api/v1/repos/org/priv/media/{*path}",
            get(move |headers: HeaderMap, Path(path): Path<String>| {
                let fetches = media_fetches.clone();
                let revoked = revoked_media.clone();
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth == "token bob"
                        || (auth == "token carol" && revoked.load(Ordering::Relaxed))
                    {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    fetches.fetch_add(1, Ordering::Relaxed);
                    match path.as_str() {
                        // Branch links go upstream as `{ref}/{path}` for Forgejo to resolve.
                        "main/docs/after.jpg" => (
                            [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
                            JPEG_BYTES,
                        )
                            .into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let forgejo = Forgejo::new(upstream_url.parse().unwrap()).unwrap();
    let mut host = Host::new(
        "https://forge.test".parse().unwrap(),
        forgejo,
        WipPrefixes::default(),
    );
    if with_media {
        host = host.with_media_proxy();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(vec![host], "3.19.0".into()).unwrap();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });

    Harness {
        addr,
        image_fetches,
        saved_bodies,
        carol_revoked,
        replaced,
    }
}

async fn graphql(addr: SocketAddr, token: &str, query: &str, variables: Value) -> (u16, Value) {
    let body = json!({ "query": query, "variables": variables }).to_string();
    let request = format!(
        "POST /api/graphql HTTP/1.1\r\nHost: forge.test\r\nAuthorization: token {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _, payload) = raw_http(addr, request).await;
    (status, serde_json::from_slice(&payload).unwrap())
}

async fn raw_http(addr: SocketAddr, request: String) -> (u16, String, Vec<u8>) {
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP header separator");
        let head = String::from_utf8(response[..split].to_vec()).unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head, response[split + 4..].to_vec())
    })
    .await
    .unwrap()
}

fn extract_media_tokens(body: &str) -> Vec<String> {
    let prefix = "https://forge.test/api/v3/_fga/media/";
    let mut tokens = Vec::new();
    let mut rest = body;
    while let Some(idx) = rest.find(prefix) {
        let after = &rest[idx + prefix.len()..];
        let tok: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        tokens.push(tok);
        rest = after;
    }
    tokens
}

#[tokio::test]
async fn server_mode_proxies_authorized_raster_images_isolates_users_and_restores_on_edit() {
    let harness = start_gateway(true).await;
    let query = r#"{ repository(owner:"org", name:"priv") { id pullRequest(number:1) { id body bodyHTML } } }"#;

    // 1. Alice reads the PR: PNG and JPEG rewrite to capability URLs; external, .env, .svg and
    //    fenced code block URLs stay untouched.
    let (status, reply) = graphql(harness.addr, "alice", query, json!({})).await;
    assert_eq!(status, 200);
    assert!(reply.get("errors").is_none(), "{reply}");
    let pr = &reply["data"]["repository"]["pullRequest"];
    let pr_id = pr["id"].as_str().unwrap().to_owned();
    let repo_id = reply["data"]["repository"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = pr["body"].as_str().unwrap().to_owned();
    let body_html = pr["bodyHTML"].as_str().unwrap().to_owned();

    let tokens = extract_media_tokens(&body);
    assert_eq!(
        tokens.len(),
        2,
        "expected 2 rewritten raster images: {body}"
    );
    assert!(
        body.contains(&format!(
            "![Built](https://forge.test/api/v3/_fga/media/{}#gh-dark-mode-only)",
            tokens[0]
        )),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            "<img src=\"https://forge.test/api/v3/_fga/media/{}\" width=\"480\">",
            tokens[1]
        )),
        "{body}"
    );
    assert!(body.contains("https://example.com/external.png"), "{body}");
    assert!(
        body.contains(&format!(
            "https://forge.test/org/priv/raw/commit/{SHA}/.env"
        )),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            "https://forge.test/org/priv/raw/commit/{SHA}/diagram.svg"
        )),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            "```md\n![In code](https://forge.test/org/priv/raw/commit/{SHA}/docs/before.png)\n```"
        )),
        "{body}"
    );
    assert!(body_html.contains(&tokens[0]), "{body_html}");
    assert!(body_html.contains(&tokens[1]), "{body_html}");

    // 2. Unauthenticated GET and HEAD on the capability URLs serve the cached bytes with strict
    //    security headers and sniffed Content-Type.
    let (s_png, h_png, b_png) = raw_http(
        harness.addr,
        format!(
            "GET /api/v3/_fga/media/{} HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n",
            tokens[0]
        ),
    )
    .await;
    assert_eq!(s_png, 200, "{h_png}");
    assert_eq!(b_png, PNG_BYTES);
    let h_png_lower = h_png.to_ascii_lowercase();
    assert!(h_png_lower.contains("content-type: image/png"), "{h_png}");
    assert!(
        h_png_lower.contains("x-content-type-options: nosniff"),
        "{h_png}"
    );
    assert!(
        h_png_lower.contains("content-security-policy: default-src 'none'; sandbox"),
        "{h_png}"
    );
    assert!(
        h_png_lower.contains("referrer-policy: no-referrer"),
        "{h_png}"
    );
    assert!(h_png_lower.contains("cache-control: private,"), "{h_png}");

    let (s_jpg, h_jpg, b_jpg) = raw_http(
        harness.addr,
        format!(
            "GET /api/v3/_fga/media/{} HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n",
            tokens[1]
        ),
    )
    .await;
    assert_eq!(s_jpg, 200, "{h_jpg}");
    assert_eq!(b_jpg, JPEG_BYTES);
    assert!(
        h_jpg
            .to_ascii_lowercase()
            .contains("content-type: image/jpeg"),
        "{h_jpg}"
    );

    let (s_head, _, b_head) = raw_http(
        harness.addr,
        format!(
            "HEAD /api/v3/_fga/media/{} HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n",
            tokens[0]
        ),
    )
    .await;
    assert_eq!(s_head, 200);
    assert!(b_head.is_empty());

    // 3. Wrong Host gets 421; unknown or malformed token gets 404.
    let (s_wrong_host, _, _) = raw_http(
        harness.addr,
        format!(
            "GET /api/v3/_fga/media/{} HTTP/1.1\r\nHost: other.test\r\nConnection: close\r\n\r\n",
            tokens[0]
        ),
    )
    .await;
    assert_eq!(s_wrong_host, 421);

    let (s_bad, _, _) = raw_http(
        harness.addr,
        "GET /api/v3/_fga/media/not-a-valid-token HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n"
            .into(),
    )
    .await;
    assert_eq!(s_bad, 404);

    // 4. Alice's second poll reuses the exact same capability URLs without refetching the images.
    let fetches_after_first = harness.image_fetches.load(Ordering::Relaxed);
    let (status2, reply2) = graphql(
        harness.addr,
        "alice",
        r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body } } }"#,
        json!({}),
    )
    .await;
    assert_eq!(status2, 200);
    let body2 = reply2["data"]["repository"]["pullRequest"]["body"]
        .as_str()
        .unwrap();
    assert_eq!(extract_media_tokens(body2), tokens);
    // Both cached images and negatively cached non-images (.env, diagram.svg) are skipped on the
    // second poll, so zero upstream media fetches occur.
    assert_eq!(
        harness.image_fetches.load(Ordering::Relaxed) - fetches_after_first,
        0
    );

    // 5. Bob (denied by Forgejo on the raw/media routes) never receives Alice's cached tokens.
    let (_, bob_reply) = graphql(
        harness.addr,
        "bob",
        r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body } } }"#,
        json!({}),
    )
    .await;
    let bob_body = bob_reply["data"]["repository"]["pullRequest"]["body"]
        .as_str()
        .unwrap();
    assert!(
        extract_media_tokens(bob_body).is_empty(),
        "bob must not see alice's tokens: {bob_body}"
    );
    assert!(
        bob_body.contains(&format!(
            "https://forge.test/org/priv/raw/commit/{SHA}/docs/before.png#gh-dark-mode-only"
        )),
        "{bob_body}"
    );

    // 6. Carol (authorized with a different token) gets her own distinct capability tokens.
    let (_, carol_reply) = graphql(
        harness.addr,
        "carol",
        r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body } } }"#,
        json!({}),
    )
    .await;
    let carol_tokens = extract_media_tokens(
        carol_reply["data"]["repository"]["pullRequest"]["body"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(carol_tokens.len(), 2);
    assert_ne!(carol_tokens[0], tokens[0]);
    assert_ne!(carol_tokens[1], tokens[1]);

    // 6b. Carol loses read access to the repository's files but can still read the PR: her next
    //     read hands out no image link, her old links stop working, and Alice's still work.
    harness.carol_revoked.store(true, Ordering::Relaxed);
    let (_, revoked_reply) = graphql(
        harness.addr,
        "carol",
        r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body } } }"#,
        json!({}),
    )
    .await;
    let revoked_body = revoked_reply["data"]["repository"]["pullRequest"]["body"]
        .as_str()
        .unwrap();
    assert!(
        extract_media_tokens(revoked_body).is_empty(),
        "{revoked_body}"
    );
    for (token, expected) in [(&carol_tokens[0], 404), (&tokens[0], 200)] {
        let (status, _, _) = raw_http(
            harness.addr,
            format!(
                "GET /api/v3/_fga/media/{token} HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, expected);
    }

    // 7. When Alice saves an edit (e.g. toggling a task checkbox), the gateway restores her
    //    capability URLs back to the canonical Forgejo URLs before sending PATCH to Forgejo.
    let edited = body.replace("- [ ] Review screenshots", "- [x] Review screenshots");
    let mutation = r#"mutation($id: ID!, $body: String!) {
        updatePullRequest(input: { pullRequestId: $id, body: $body }) {
            pullRequest { number }
        }
    }"#;
    let (m_status, m_reply) = graphql(
        harness.addr,
        "alice",
        mutation,
        json!({"id": pr_id, "body": edited}),
    )
    .await;
    assert_eq!(m_status, 200);
    assert!(m_reply.get("errors").is_none(), "{m_reply}");
    let saved = harness.saved_bodies.lock().unwrap().clone();
    assert_eq!(saved.len(), 1);
    assert!(
        saved[0].contains("- [x] Review screenshots"),
        "{}",
        saved[0]
    );
    assert!(
        saved[0].contains(&format!(
            "![Built](https://forge.test/org/priv/raw/commit/{SHA}/docs/before.png#gh-dark-mode-only)"
        )),
        "{}",
        saved[0]
    );
    assert!(
        saved[0].contains(
            "<img src=\"https://forge.test/org/priv/media/branch/main/docs/after.jpg\" width=\"480\">"
        ),
        "{}",
        saved[0]
    );
    assert!(
        extract_media_tokens(&saved[0]).is_empty(),
        "ephemeral URL leaked into saved body: {}",
        saved[0]
    );

    // 8. Opening a new PR with a description read through the gateway restores the same way.
    let create = r#"mutation($repo: ID!, $body: String!) {
        createPullRequest(input: {
            repositoryId: $repo, baseRefName: "main", headRefName: "feat",
            title: "Copy", body: $body
        }) { pullRequest { number } }
    }"#;
    let (c_status, c_reply) = graphql(
        harness.addr,
        "alice",
        create,
        json!({"repo": repo_id, "body": body}),
    )
    .await;
    assert_eq!(c_status, 200);
    assert!(c_reply.get("errors").is_none(), "{c_reply}");
    let saved = harness.saved_bodies.lock().unwrap().clone();
    assert_eq!(saved.len(), 2);
    assert!(
        saved[1].contains(&format!(
            "![Built](https://forge.test/org/priv/raw/commit/{SHA}/docs/before.png#gh-dark-mode-only)"
        )),
        "{}",
        saved[1]
    );
    assert!(
        extract_media_tokens(&saved[1]).is_empty(),
        "ephemeral URL leaked into created body: {}",
        saved[1]
    );

    // 9. Quoting the description in a comment restores the same way.
    let comment = r#"mutation($id: ID!, $body: String!) {
        addComment(input: { subjectId: $id, body: $body }) { commentEdge { node { id } } }
    }"#;
    let (a_status, a_reply) = graphql(
        harness.addr,
        "alice",
        comment,
        json!({"id": pr_id, "body": body}),
    )
    .await;
    assert_eq!(a_status, 200);
    assert!(a_reply.get("errors").is_none(), "{a_reply}");
    let saved = harness.saved_bodies.lock().unwrap().clone();
    assert_eq!(saved.len(), 3);
    assert!(
        extract_media_tokens(&saved[2]).is_empty(),
        "ephemeral URL leaked into a comment: {}",
        saved[2]
    );
    assert!(
        saved[2].contains("https://forge.test/org/priv/media/branch/main/docs/after.jpg"),
        "{}",
        saved[2]
    );

    // 10. Text holding links the gateway can't put back for this caller (Alice's links, sent
    //     with Bob's token) is refused, and nothing reaches Forgejo.
    let (r_status, r_reply) = graphql(
        harness.addr,
        "bob",
        comment,
        json!({"id": pr_id, "body": body}),
    )
    .await;
    assert_eq!(r_status, 200);
    assert!(
        r_reply["errors"][0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("Read the pull request again")),
        "{r_reply}"
    );
    assert_eq!(harness.saved_bodies.lock().unwrap().len(), 3);

    // 11. The same holds for every text a write sends, such as a landing's commit headline.
    let land = r#"mutation($id: ID!, $headline: String!) {
        mergePullRequest(input: { pullRequestId: $id, commitHeadline: $headline }) {
            pullRequest { number }
        }
    }"#;
    let alice_link = format!("https://forge.test/api/v3/_fga/media/{}", tokens[0]);
    let (h_status, h_reply) = graphql(
        harness.addr,
        "bob",
        land,
        json!({"id": pr_id, "headline": format!("Land {alice_link}")}),
    )
    .await;
    assert_eq!(h_status, 200);
    assert!(
        h_reply["errors"][0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("Read the pull request again")),
        "{h_reply}"
    );

    // 12. The repository moves away and a readable one with a new ID takes its path: Alice's
    //     cached PNG came from the old one, so her next read hands out no link for it and the old
    //     link stops working.
    harness.replaced.store(true, Ordering::Relaxed);
    let (_, moved_reply) = graphql(
        harness.addr,
        "alice",
        r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body } } }"#,
        json!({}),
    )
    .await;
    let moved_body = moved_reply["data"]["repository"]["pullRequest"]["body"]
        .as_str()
        .unwrap();
    assert!(
        !extract_media_tokens(moved_body).contains(&tokens[0]),
        "{moved_body}"
    );
    let (old_status, _, _) = raw_http(
        harness.addr,
        format!(
            "GET /api/v3/_fga/media/{} HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n",
            tokens[0]
        ),
    )
    .await;
    assert_eq!(old_status, 404);
}

#[tokio::test]
async fn launcher_mode_without_media_proxy_leaves_body_untouched_and_404s_media_route() {
    let harness = start_gateway(false).await;
    let query = r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body } } }"#;
    let (status, reply) = graphql(harness.addr, "alice", query, json!({})).await;
    assert_eq!(status, 200);
    let body = reply["data"]["repository"]["pullRequest"]["body"]
        .as_str()
        .unwrap();
    assert!(extract_media_tokens(body).is_empty(), "{body}");
    assert_eq!(harness.image_fetches.load(Ordering::Relaxed), 0);

    let (s_media, _, _) = raw_http(
        harness.addr,
        "GET /api/v3/_fga/media/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa HTTP/1.1\r\nHost: forge.test\r\nConnection: close\r\n\r\n"
            .into(),
    )
    .await;
    assert_eq!(s_media, 404);
}

/// A server-mode gateway in front of one private PR whose description is `body`, serving every
/// raw file as a PNG. Returns its address and the count of image fetches.
async fn start_single_pr_gateway(body: String) -> (SocketAddr, Arc<AtomicUsize>) {
    let fetches = Arc::new(AtomicUsize::new(0));
    let fetches_clone = fetches.clone();
    let repo_json = || {
        json!({
            "id": 1, "name": "priv", "full_name": "org/priv",
            "owner": {"id": 1, "login": "org", "avatar_url": ""},
            "private": true, "html_url": "https://forge.test/org/priv",
            "default_branch": "main", "fork": false, "archived": false,
            "allow_merge_commits": true, "allow_rebase": true, "allow_squash_merge": false,
            "permissions": {"admin": false, "push": true, "pull": true}
        })
    };
    let upstream = Router::new()
        .route(
            "/api/v1/user",
            get(|| async {
                Json(json!({"id": 1, "login": "alice", "full_name": "", "avatar_url": ""}))
            }),
        )
        .route(
            "/api/v1/repos/org/priv",
            get(move || async move { Json(repo_json()) }),
        )
        .route(
            "/api/v1/repos/org/priv/pulls/1",
            get(move || {
                let body = body.clone();
                async move {
                    Json(json!({
                        "id": 42, "number": 1, "title": "Images", "body": body,
                        "state": "open", "merged": false, "draft": false,
                        "html_url": "https://forge.test/org/priv/pulls/1", "mergeable": true,
                        "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
                        "head": {"ref": "feat", "label": "feat", "sha": SHA, "repo": repo_json()},
                        "base": {"ref": "main", "label": "main", "sha": SHA, "repo": repo_json()},
                        "user": {"id": 1, "login": "alice", "avatar_url": ""},
                        "labels": [], "requested_reviewers": []
                    }))
                }
            }),
        )
        .route(
            "/api/v1/repos/org/priv/raw/{*path}",
            get(move || {
                let fetches = fetches_clone.clone();
                async move {
                    fetches.fetch_add(1, Ordering::Relaxed);
                    ([(axum::http::header::CONTENT_TYPE, "image/png")], PNG_BYTES).into_response()
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let host = Host::new(
        "https://forge.test".parse().unwrap(),
        Forgejo::new(upstream_url.parse().unwrap()).unwrap(),
        WipPrefixes::default(),
    )
    .with_media_proxy();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(vec![host], "3.19.0".into()).unwrap();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    (addr, fetches)
}

const BODY_AND_HTML: &str =
    r#"{ repository(owner:"org", name:"priv") { pullRequest(number:1) { body bodyHTML } } }"#;

#[tokio::test]
async fn cold_cache_body_and_body_html_coalesce_fetches_for_sixteen_images() {
    let body: String = (0..16)
        .map(|i| format!("![img{i}](https://forge.test/org/priv/raw/commit/{SHA}/docs/img{i}.png)"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (addr, fetches) = start_single_pr_gateway(body).await;

    let (status, reply) = graphql(addr, "alice", BODY_AND_HTML, json!({})).await;
    assert_eq!(status, 200);
    assert!(reply.get("errors").is_none(), "{reply}");
    let pr = &reply["data"]["repository"]["pullRequest"];
    let md_tokens = extract_media_tokens(pr["body"].as_str().unwrap());
    let html_tokens = extract_media_tokens(pr["bodyHTML"].as_str().unwrap());
    assert_eq!(md_tokens.len(), 16);
    assert_eq!(html_tokens, md_tokens);
    assert_eq!(fetches.load(Ordering::Relaxed), 16);
}

#[tokio::test]
async fn body_html_still_renders_when_capability_urls_push_the_body_past_the_render_cap() {
    let images: String = (0..16)
        .map(|i| format!("![i{i}](https://forge.test/org/priv/raw/branch/main/i{i}.png)\n\n"))
        .collect();
    let mut body = images.clone();
    while body.len() < 65_400 {
        body.push_str("word ");
    }
    assert!(body.len() <= 64 * 1024);
    let (addr, _) = start_single_pr_gateway(body).await;

    let (status, reply) = graphql(addr, "alice", BODY_AND_HTML, json!({})).await;
    assert_eq!(status, 200);
    assert!(reply.get("errors").is_none(), "{reply}");
    let pr = &reply["data"]["repository"]["pullRequest"];
    let md = pr["body"].as_str().unwrap();
    assert_eq!(extract_media_tokens(md).len(), 16);
    assert!(md.len() > 64 * 1024, "the rewrite must cross the cap");
    let html = pr["bodyHTML"].as_str().unwrap();
    assert!(
        !html.contains("![i0]"),
        "rendered as escaped text: {html:.300}"
    );
    assert!(
        html.contains("https://forge.test/org/priv/raw/branch/main/i0.png"),
        "{html:.300}"
    );
}
