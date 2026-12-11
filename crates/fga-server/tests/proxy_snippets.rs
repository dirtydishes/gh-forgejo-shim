//! The proxy configuration the project ships for server mode
//! (`packaging/gateway/nginx/fga-locations.conf`), checked for settings that work in plain nginx
//! but fail where operators paste it, such as Nginx Proxy Manager's Advanced field.
use std::path::Path;

fn nginx_snippet() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/gateway/nginx/fga-locations.conf");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Active directives, with `#` comments dropped.
fn directives(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// nginx opens a log path as a file at its config test. `/dev/stderr` and `/dev/stdout` fail
/// that open (ENXIO) when nginx's own output is a socket, as when Nginx Proxy Manager runs
/// `nginx -t` from node, and Nginx Proxy Manager then takes the whole proxy host offline.
#[test]
fn the_nginx_snippet_logs_to_no_standard_stream() {
    let snippet = nginx_snippet();
    let streams: Vec<String> = directives(&snippet)
        .into_iter()
        .filter(|d| d.starts_with("error_log") || d.starts_with("access_log"))
        .filter(|d| d.contains("/dev/stderr") || d.contains("/dev/stdout"))
        .collect();
    assert!(
        streams.is_empty(),
        "log to /dev/null or a file instead: {streams:?}"
    );
}

/// The media location keeps image links, which load private images to whoever holds them, out of
/// both logs.
#[test]
fn the_media_location_writes_no_log() {
    let snippet = nginx_snippet();
    let start = snippet
        .find("location ^~ /api/v3/_fga/media/ {")
        .expect("the snippet has the media location");
    let end = start + snippet[start..].find("\n}").expect("the location closes");
    let block = directives(&snippet[start..end]);
    assert!(block.iter().any(|d| d == "access_log off;"), "{block:?}");
    assert!(
        block.iter().any(|d| d == "error_log /dev/null;"),
        "{block:?}"
    );
}
