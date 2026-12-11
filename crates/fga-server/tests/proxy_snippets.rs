//! The proxy configuration the project ships for server mode
//! (`packaging/gateway/nginx/fga-locations.conf`), checked for settings that work in plain nginx
//! but fail where operators paste it, such as Nginx Proxy Manager's Advanced field.
use std::path::Path;

fn nginx_snippet() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/gateway/nginx/fga-locations.conf");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Active directives, as nginx ends them: `#` comments dropped, a directive split at `;`, `{` and
/// `}` wherever it falls (several on one line, or one across lines), whitespace runs made one space.
fn directives(text: &str) -> Vec<String> {
    let active: String = text
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ");
    active
        .split([';', '{', '}'])
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|d| !d.is_empty())
        .collect()
}

fn is_log(directive: &str) -> bool {
    directive.starts_with("error_log ") || directive.starts_with("access_log ")
}

/// nginx opens a log path as a file. A path to a standard stream fails that open (ENXIO) when
/// nginx's own output is a socket, as when Nginx Proxy Manager runs `nginx -t` from node, and Nginx
/// Proxy Manager then takes the whole proxy host offline. A device such as `/dev/null` is handed to
/// nginx's worker user each time logs are reopened. Only real files and the `stderr` keyword pass.
#[test]
fn the_nginx_snippet_logs_to_no_device_path() {
    let devices: Vec<String> = directives(&nginx_snippet())
        .into_iter()
        .filter(|d| is_log(d))
        .filter(|d| d.contains("/dev/") || d.contains("/proc/"))
        .collect();
    assert!(
        devices.is_empty(),
        "use `stderr` or a file instead: {devices:?}"
    );
}

/// The media location keeps image links, which load private images to whoever holds them, out of
/// both logs: its only log directives are these two.
#[test]
fn the_media_location_writes_no_log() {
    let snippet = nginx_snippet();
    let start = snippet
        .find("location ^~ /api/v3/_fga/media/ {")
        .expect("the snippet has the media location");
    let end = start + snippet[start..].find("\n}").expect("the location closes");
    let mut logs: Vec<String> = directives(&snippet[start..end])
        .into_iter()
        .filter(|d| is_log(d))
        .collect();
    logs.sort();
    assert_eq!(logs, ["access_log off", "error_log stderr emerg"]);
}

#[test]
fn directives_split_as_nginx_reads_them() {
    let text = "  proxy_pass http://fga; error_log /dev/fd/2;\n# error_log /dev/stderr;\nerror_log\n\t/proc/self/fd/1 ;";
    assert_eq!(
        directives(text),
        [
            "proxy_pass http://fga",
            "error_log /dev/fd/2",
            "error_log /proc/self/fd/1"
        ]
    );
}
