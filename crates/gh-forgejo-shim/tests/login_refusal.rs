//! When the token check behind `gfj auth login --with-token` fails, the error is the shim's own
//! words: the status and what to try, never Forgejo's answer, which can quote the token back. The
//! login saves nothing then, and a token stored earlier stays. Every token here is synthetic.
// Shared with cli_scaffold; this file uses only the fixture.
#[allow(dead_code)]
mod support;

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use support::{CliFixture, TestResult};

/// A token as Forgejo issues them: 40 hex digits.
const HEX_TOKEN: &str = "5ca1ab1e0ddba11c0ffee5eed5a1ad5ca1e5d0c5";
/// A token with characters JSON escapes (`"`, `\`, `/`) and a URL percent-encodes.
const ODD_TOKEN: &str = r#"gfj-synthetic/0123"4567\89abcdef"#;
/// The token a login stored before the one under test.
const STORED_TOKEN: &str = "earlier-stored-token";

/// What the stand-in Forgejo answers, given the token it was sent: the status line, any further
/// header lines, and the body.
type Answer = fn(&str) -> (&'static str, String, String);

/// A stand-in Forgejo that answers one request with `answer(token)` and stops. Its thread returns
/// once it has answered, or with an error when no request came within the deadline, so it never
/// outlives the test; join it to prove the login asked exactly once.
fn stand_in(answer: Answer) -> std::io::Result<(String, JoinHandle<std::io::Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = format!("http://{}", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = std::thread::spawn(move || {
        // Generous: under a loaded parallel suite the shim can take seconds to start.
        let deadline = Instant::now() + Duration::from_secs(30);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => return Err(error),
            }
        };
        // An accepted socket can keep the listener's non-blocking mode (macOS).
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        let mut reader = BufReader::new(stream);
        let mut token = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Err(std::io::Error::other("incomplete HTTP request"));
            }
            if line == "\r\n" {
                break;
            }
            if line
                .to_ascii_lowercase()
                .starts_with("authorization: token ")
            {
                token = line.trim_end()["authorization: token ".len()..].to_string();
            }
        }
        let (status, headers, body) = answer(&token);
        write!(
            reader.get_mut(),
            "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    });
    Ok((address, server))
}

/// Waits for the stand-in to stop, and fails if it saw no request or broke off.
fn stopped(server: JoinHandle<std::io::Result<()>>) -> TestResult {
    server
        .join()
        .map_err(|_| std::io::Error::other("stand-in panicked"))??;
    Ok(())
}

/// A fixture whose `forge.test` is served by `api` and already has [`STORED_TOKEN`].
fn fixture_with_stored_token(api: &str) -> std::io::Result<CliFixture> {
    let fixture = CliFixture::new()?;
    let config = fixture.home().join(".config/gh-forgejo-shim");
    fs::create_dir_all(&config)?;
    fs::write(
        config.join("config.toml"),
        format!("hosts = [\"forge.test\"]\n[host.\"forge.test\"]\napi_url = \"{api}\"\n"),
    )?;
    fs::write(
        config.join("auth.json"),
        format!(r#"{{"hosts":{{"forge.test":{{"token":"{STORED_TOKEN}"}}}}}}"#),
    )?;
    Ok(fixture)
}

/// `gfj auth login forge.test --with-token`, with `token` on stdin and tracing on.
fn login(fixture: &CliFixture, token: &str) -> std::io::Result<Output> {
    let mut child = fixture
        .command("gfj")?
        .env_remove("FJ_SHIM_HOSTS")
        // The fixture sets this too; repeated here because a login that reached the macOS
        // Keychain would write the user's real one.
        .env("FJ_SHIM_AUTH_STORE", "file")
        .env("FJ_SHIM_TRACE", "1")
        .args(["auth", "login", "forge.test", "--with-token"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(format!("{token}\n").as_bytes())?;
    child.wait_with_output()
}

/// The shim's files under `dir`, as `(path, contents)`.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push((
                path.display().to_string(),
                fs::read(&path).expect("read file"),
            ));
        }
    }
    found.sort();
    found
}

/// Logs in with `token` against a forge that answers `answer`, and checks the login failed with
/// exactly `expected` on stderr, nothing on stdout, and every file under the home as it was.
fn refused(answer: Answer, token: &str, expected: &str) -> TestResult {
    let (api, server) = stand_in(answer)?;
    let fixture = fixture_with_stored_token(&api)?;
    let before = files(fixture.home());

    let output = login(&fixture, token)?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr, format!("gh-forgejo-shim: {expected}\n"), "{token}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "", "{token}");
    assert_eq!(output.status.code(), Some(1), "{token}: {stderr}");
    assert_eq!(
        files(fixture.home()),
        before,
        "{token}: the failed login changed a file"
    );
    stopped(server)
}

const REFUSED: &str = "Forgejo refused the token for forge.test (HTTP 401): check that you \
                       copied all of it and that it hasn't expired or been revoked. Nothing was \
                       saved.";

#[test]
fn a_refusal_that_quotes_the_token_is_not_shown() -> TestResult {
    let answers: [Answer; 5] = [
        // As sent.
        |token| {
            let body = serde_json::json!({ "message": format!("invalid token {token}") });
            ("401 Unauthorized", String::new(), body.to_string())
        },
        // Written as JSON does, with every `/` escaped.
        |token| {
            let body = serde_json::json!({ "message": token }).to_string();
            ("401 Unauthorized", String::new(), body.replace('/', "\\/"))
        },
        // Percent-encoded, in a page that isn't JSON.
        |token| {
            let encoded = token
                .bytes()
                .map(|byte| format!("%{byte:02X}"))
                .collect::<String>();
            let body = format!("<a href=\"/login?token={encoded}\">sign in</a>");
            ("401 Unauthorized", String::new(), body)
        },
        // Part of it, with a terminal escape.
        |token| {
            let body =
                serde_json::json!({ "message": format!("\u{1b}[2Jno token {}", &token[..12]) });
            ("401 Unauthorized", String::new(), body.to_string())
        },
        // Echoing the header it came in.
        |token| {
            let body = format!("Authorization: token {token}");
            ("401 Unauthorized", String::new(), body)
        },
    ];
    for answer in answers {
        for token in [HEX_TOKEN, ODD_TOKEN] {
            refused(answer, token, REFUSED)?;
        }
    }
    Ok(())
}

/// Forgejo answers 403 both for a token without `read:user` and for an account it won't let in
/// (prohibited from signing in, or not yet active), and only its words, left out here, say which.
const FORBIDDEN: &str = "Forgejo refused the token for forge.test (HTTP 403): check that it has \
                         the read:user scope and that its account may sign in. Nothing was saved.";

#[test]
fn a_403_names_the_scope_and_the_account_and_no_write_scope() -> TestResult {
    let answers: [Answer; 3] = [
        |token| {
            let body = serde_json::json!({
                "message": format!("token {token} does not have at least one of required scope(s): [read:user]"),
            });
            ("403 Forbidden", String::new(), body.to_string())
        },
        |token| {
            let body =
                serde_json::json!({ "message": format!("user {token} is prohibited from login") });
            ("403 Forbidden", String::new(), body.to_string())
        },
        |token| {
            let body = serde_json::json!({ "message": format!("user {token} is not activated") });
            ("403 Forbidden", String::new(), body.to_string())
        },
    ];
    for answer in answers {
        refused(answer, HEX_TOKEN, FORBIDDEN)?;
    }
    assert!(!FORBIDDEN.contains("write:"), "{FORBIDDEN}");
    Ok(())
}

#[test]
fn a_server_error_says_to_try_again() -> TestResult {
    let answers: [(Answer, &str); 2] = [
        (
            |token| {
                (
                    "500 Internal Server Error",
                    String::new(),
                    format!("panic: {token}"),
                )
            },
            "500",
        ),
        (
            |token| {
                (
                    "502 Bad Gateway",
                    String::new(),
                    format!("<h1>{token}</h1>"),
                )
            },
            "502",
        ),
    ];
    for (answer, status) in answers {
        refused(
            answer,
            HEX_TOKEN,
            &format!(
                "Forgejo for forge.test answered the token check with HTTP {status}, a server \
                 error: try again later. Nothing was saved."
            ),
        )?;
    }
    Ok(())
}

#[test]
fn another_answer_names_only_its_status() -> TestResult {
    refused(
        |token| ("404 Not Found", String::new(), format!("no route {token}")),
        HEX_TOKEN,
        "Forgejo for forge.test answered the token check with HTTP 404: check that the host's \
         api_url points to Forgejo. Nothing was saved.",
    )?;
    refused(
        |token| {
            (
                "429 Too Many Requests",
                String::new(),
                format!("slow down {token}"),
            )
        },
        HEX_TOKEN,
        "Forgejo for forge.test answered the token check with HTTP 429. Nothing was saved.",
    )
}

#[test]
fn a_redirect_names_no_part_of_its_target() -> TestResult {
    refused(
        |token| {
            let location = format!("location: http://{token}.elsewhere.test/{token}\r\n");
            ("302 Found", location, String::new())
        },
        HEX_TOKEN,
        "Forgejo for forge.test answered the token check with HTTP 302, a redirect that the shim \
         didn't follow: check that the host's api_url points to Forgejo. Nothing was saved.",
    )
}

#[test]
fn an_answer_that_is_not_user_data_still_fails_as_before() -> TestResult {
    refused(
        |token| ("200 OK", String::new(), format!("<html>{token}</html>")),
        HEX_TOKEN,
        "Forgejo API returned invalid JSON",
    )?;
    refused(
        |token| {
            (
                "200 OK",
                String::new(),
                serde_json::json!([token]).to_string(),
            )
        },
        HEX_TOKEN,
        "Forgejo API returned unexpected user data",
    )
}

#[test]
fn an_accepted_token_replaces_the_stored_one() -> TestResult {
    let (api, server) = stand_in(|token| {
        if token == HEX_TOKEN {
            (
                "200 OK",
                String::new(),
                r#"{"id":1,"login":"me"}"#.to_string(),
            )
        } else {
            ("401 Unauthorized", String::new(), String::new())
        }
    })?;
    let fixture = fixture_with_stored_token(&api)?;

    let output = login(&fixture, HEX_TOKEN)?;
    stopped(server)?;

    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("logged in"), "{stdout}");
    let stored = fs::read_to_string(fixture.home().join(".config/gh-forgejo-shim/auth.json"))?;
    assert!(stored.contains(HEX_TOKEN), "the token wasn't saved");
    assert!(!stored.contains(STORED_TOKEN), "the old token stayed");
    Ok(())
}
