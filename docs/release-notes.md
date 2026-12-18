# gh-forgejo-shim v0.7.6

## What's fixed

- **T3 Code 0.1.17 reads pull requests again.** The gateway now answers the review comment edit times and review dismissals T3 Code 0.1.17 asks for at the start of every pull request read. ([#430](https://github.com/dirtydishes/gh-forgejo-shim/pull/430))

The v0.7.5 notes follow.

# gh-forgejo-shim v0.7.5

## What's fixed

- **T3 Code 0.1.17 loads pull requests again.** The gateway now answers the `rateLimit` field T3 Code 0.1.17 adds to every query. ([#427](https://github.com/dirtydishes/gh-forgejo-shim/pull/427))
- **`mergeStateStatus` reports the merge state in client-only mode.** It no longer always reads `UNKNOWN`. Thanks to @TheTrustedAdvisor for reporting this. ([#373](https://github.com/dirtydishes/gh-forgejo-shim/issues/373), [#399](https://github.com/dirtydishes/gh-forgejo-shim/pull/399))
- **`gh secret` no longer picks a repository when several remotes could be its target.** `gh secret set`, `list` and `delete` refuse and ask for `-R`, as gh does. ([#426](https://github.com/dirtydishes/gh-forgejo-shim/pull/426))
- **`gh pr checks` and merge state read only the pull request's own commits.** A branch named like the head commit can no longer stand in for it, and a missing head or base branch reads `UNKNOWN`. ([#428](https://github.com/dirtydishes/gh-forgejo-shim/pull/428))
- **A failed `gfj auth login` no longer prints the rejected token.** It names the HTTP status and what to check instead of repeating Forgejo's answer. ([GHSA-f2fw-47j7-f2cx](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx))

## Upgrading

If a failed `gfj auth login` printed your token, revoke that token in Forgejo and log in with a new one.

The v0.7.4 notes follow.

# gh-forgejo-shim v0.7.4

## What's fixed

- **T3 Code loads pull requests and checks again.** Fixed a compatibility issue introduced by T3 Code 0.1.16. ([#418](https://github.com/dirtydishes/gh-forgejo-shim/pull/418))
- **GraphQL queries now support `--jq`, `--template`, `--paginate` and `--slurp`.** Thanks to @TheTrustedAdvisor for reporting this. ([#374](https://github.com/dirtydishes/gh-forgejo-shim/issues/374))
- **GraphQL pagination no longer gets stuck on the same page.** Fixed response ordering that could cause `--paginate` to follow the wrong cursor. ([#416](https://github.com/dirtydishes/gh-forgejo-shim/pull/416))

The v0.7.3 notes follow.

# gh-forgejo-shim v0.7.3

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

Only the nginx snippet changed. The wrapper and the gateway image, `ghcr.io/dirtydishes/fga-server:0.7.3`, have no other changes.

## What's fixed

- **The nginx snippet's media location no longer takes a proxy host offline.** It now logs with `error_log stderr emerg;` instead of 0.7.2's `/dev/stderr` line, which failed nginx's config test in Nginx Proxy Manager. ([#412](https://github.com/dirtydishes/gh-forgejo-shim/pull/412))

## Upgrading

In server mode, replace the media location you took from the 0.7.2 [nginx locations snippet](../packaging/gateway/nginx/fga-locations.conf). If you held off, paste it now.

The snippet now leaves nginx's standard error where it is. Stray output from modules goes to the journal or the container's log, not the main error log. nginx's own log lines don't change.

The v0.7.2 notes follow.

# gh-forgejo-shim v0.7.2

> [!WARNING]
> **Don't paste this release's nginx media location as it stands.** Its `error_log /dev/stderr emerg;` line fails nginx's config test when nginx can't open its error output as a file. In Nginx Proxy Manager, that takes the whole proxy host offline, forge included. Use `error_log stderr emerg;` in its place, or take the fixed snippet from [v0.7.3](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.7.3). Don't use `/dev/null` either, because nginx hands it to its worker user each time logs are reopened.
>
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

This release changes the wrapper, the gateway image (`ghcr.io/dirtydishes/fga-server:0.7.2`) and the nginx snippet.

## What's fixed

- **`gh pr list --search "merged:…"` lists merged pull requests.** The gateway reads GitHub's date forms, such as `>=2026-11-01` and `2026-11-01..2026-11-30`. Thanks to @TheTrustedAdvisor for reporting this. ([#375](https://github.com/dirtydishes/gh-forgejo-shim/issues/375), [#400](https://github.com/dirtydishes/gh-forgejo-shim/pull/400))
- **`gfj server check --help` prints the usage.** It no longer checks a forge named `--help`. ([#336](https://github.com/dirtydishes/gh-forgejo-shim/issues/336), [#401](https://github.com/dirtydishes/gh-forgejo-shim/pull/401))
- **A deeply nested JSON request can no longer overflow the gateway's stack.** serde_json 1.0.157 fixes RUSTSEC-2026-0650. ([#407](https://github.com/dirtydishes/gh-forgejo-shim/pull/407))
- **serde_json no longer skips JSON validation for a `RawValue` read from a map.** Version 1.0.157 fixes RUSTSEC-2026-0649. ([#407](https://github.com/dirtydishes/gh-forgejo-shim/pull/407))

## What's new

- **Images in pull request descriptions show in T3 Code, private repositories included.** In server mode, the gateway fetches each whole PNG, JPEG, GIF, WebP or AVIF image with the reader's own token and serves it from a link under `/api/v3/_fga/media/`. ([#395](https://github.com/dirtydishes/gh-forgejo-shim/pull/395))
- **Text written back through the gateway gets the original image links back.** Text holding an image link the gateway can't restore is refused, with a request to read the pull request again. ([#395](https://github.com/dirtydishes/gh-forgejo-shim/pull/395))

## Known limits

- **A search with a second `merged:` qualifier is refused.** GitHub doesn't narrow a search by a second one. ([#400](https://github.com/dirtydishes/gh-forgejo-shim/pull/400))
- **Anyone who has an image link can load that image for ten minutes, without a login.** Keep the links out of proxy logs, as the step below does.
- **Attached and reference-style images aren't served yet.** [apps.md](apps.md#t3-code) explains. ([#396](https://github.com/dirtydishes/gh-forgejo-shim/issues/396), [#398](https://github.com/dirtydishes/gh-forgejo-shim/issues/398))

## Upgrading

1. In server mode, update both the wrapper and the gateway to 0.7.5 or later. The gateway serves the image links, and the wrapper needs the login fix.
2. Add the snippet's new media location to your proxy, with the fix from the warning above. In Nginx Proxy Manager, it goes in the host's **Advanced** field. The location keeps image links out of the proxy's logs.

The v0.7.1 notes follow.

# gh-forgejo-shim v0.7.1

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

Only the gateway changed. The wrapper ships as 0.7.1 with no CLI changes, and the gateway image is `ghcr.io/dirtydishes/fga-server:0.7.1`. In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **`gh pr view --comments` and `gh issue view --comments` show comment reactions.** They used to show empty reaction groups. ([#392](https://github.com/dirtydishes/gh-forgejo-shim/pull/392))

## What's new

- **T3 Code's issue view opens Forgejo issues.** The gateway serves its reads, including reactions, permissions, linked pull requests and the issue's timeline. ([#392](https://github.com/dirtydishes/gh-forgejo-shim/pull/392))

## Known limits

- **T3 Code's issue view can't make changes yet.** The gateway doesn't serve its writes. ([#392](https://github.com/dirtydishes/gh-forgejo-shim/pull/392))

The v0.7.0 notes follow.

# gh-forgejo-shim v0.7.0

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

This release changes both the wrapper and the gateway image, `ghcr.io/dirtydishes/fga-server:0.7.0`. In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **Forge remotes stay routed when `~/.ssh/config` gives the forge another `HostName`.** A host-less `gh api` there no longer goes to github.com, and `gfj doctor` warns about the setup. ([#346](https://github.com/dirtydishes/gh-forgejo-shim/pull/346))
- **URL parsing can no longer overflow the stack.** url 2.5.9 fixes RUSTSEC-2026-0592. ([#386](https://github.com/dirtydishes/gh-forgejo-shim/pull/386))

## What's new

- **T3 Code's pull request panel, `pull_request_read` and PR watch work in server mode.** T3 Code sends its GraphQL straight to the forge, so client-only mode can't serve it. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))
- **The gateway accepts larger GraphQL documents.** One document may now select 2,000 fields and cost 20,000 steps, up from 500 and 5,000, so T3 Code's batches fit. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))
- **Costly reads stay capped.** A branch comparison counts at most four commit ranges per request, and the 16 MB response limit stays. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))
- **`gh label list` and label edits work.** `gh pr edit` and `gh issue edit` take `--add-label` and `--remove-label`, with repository and organization labels. ([#366](https://github.com/dirtydishes/gh-forgejo-shim/pull/366))
- **`actions/runs?status=action_required` lists runs that wait for approval.** These include a fork pull request's runs that wait for a maintainer. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))
- **Pull request runs name their pull request in `pull_requests`.** ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))

## Known limits

- **T3 Code's review threads, reactions and some issue reads aren't served yet.** [apps.md](apps.md#t3-code) lists them. ([#379](https://github.com/dirtydishes/gh-forgejo-shim/issues/379))

The v0.6.0 notes follow.

# gh-forgejo-shim v0.6.0

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

Only the wrapper changed. The gateway image ships as 0.6.0 with no changes, to keep the versions together.

## What's fixed

- **A refused TLS certificate says why, not "couldn't be reached".** The message names an untrusted CA, another host's name, an expired or not-yet-valid certificate, or a revoked one. ([#329](https://github.com/dirtydishes/gh-forgejo-shim/pull/329))

## What's new

- **An agent can install the shim for you, without changing your forge's server.** Paste the README's prompt into a coding agent opened in your Forgejo repository, and it follows [agent-install.md](agent-install.md). ([#330](https://github.com/dirtydishes/gh-forgejo-shim/pull/330))
- **`gfj auth login --with-token` reads the token from stdin, as gh does.** Run `gfj auth login --hostname HOST --with-token < FILE`. ([#328](https://github.com/dirtydishes/gh-forgejo-shim/pull/328))
- **`--with-token` refuses anything but one token, without echoing what it read.** Stdin can't be a terminal, and the token can be at most 64 KiB. ([#328](https://github.com/dirtydishes/gh-forgejo-shim/pull/328))
- **`gfj auth login` takes the host in each form gh does.** These are `HOST`, `-h HOST`, `--hostname HOST` and `--hostname=HOST`. ([#328](https://github.com/dirtydishes/gh-forgejo-shim/pull/328))
- **`gfj server check FORGE` says whether server mode is set up.** It sends no token, and it says what to change in the proxy or the gateway's settings. ([#329](https://github.com/dirtydishes/gh-forgejo-shim/pull/329))

The v0.5.1 notes follow.

# gh-forgejo-shim v0.5.1

> [!NOTE]
> **This release publishes the gateway image and Homebrew formula that 0.5.0 lacked.** 0.5.0 published only its archives. The [v0.5.0 notes](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.5.0) list everything new since 0.4.0.

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's new

- **Every dependency is current, on Rust 1.99.1.** The build drops the unused `ureq` crate and its older root certificates, and TLS still uses `rustls` with the bundled roots.
- **Dependabot keeps dependencies current.** It opens a PR the day a security advisory names a dependency, and weekly PRs cover the rest.

The v0.5.0 notes follow.

# gh-forgejo-shim v0.5.0

> [!NOTE]
> **This release changes the wrapper and the gateway, but only its archives were published.** Its gateway image and Homebrew formula never were. [v0.5.1](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.5.1) published both, with these changes.

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **In server mode, a pull request from a branch named like a ref no longer replaces a local branch.** A head such as `refs/heads/main` used to replace the local `main` under `gh pr checkout --force`, and now shows as `refs/pull/N/head`. ([#302](https://github.com/dirtydishes/gh-forgejo-shim/pull/302))
- **The wrapper's built-in `gh pr checkout` no longer resets the local `main` for a fork pull request from `main`.** That path runs for a PR URL, `--recurse-submodules` and non-Unix builds, and now makes gh's choices of remote, ref and branch name. ([#320](https://github.com/dirtydishes/gh-forgejo-shim/pull/320))
- **The built-in checkout never moves a branch to a commit other than the pull request's head.** It fetches only the ref it names, so a remote's fetch mapping or a local mirror can't reset a branch. ([#322](https://github.com/dirtydishes/gh-forgejo-shim/pull/322))
- **Writes reach a renamed repository.** `gh pr comment`, `pr create` and `issue create` through the built-in client used to report success without writing. ([#318](https://github.com/dirtydishes/gh-forgejo-shim/pull/318))
- **A pull request or issue URL picks its repository over `-R`, as gh does.** ([#318](https://github.com/dirtydishes/gh-forgejo-shim/pull/318))
- **A GraphQL mutation selected twice under one name writes once.** The gateway merges such repeats and refuses ones that differ. ([#319](https://github.com/dirtydishes/gh-forgejo-shim/pull/319), [#324](https://github.com/dirtydishes/gh-forgejo-shim/pull/324))
- **`gh run list` works on Forgejo 17.** A run that hadn't started used to make it fail with a 502. ([#297](https://github.com/dirtydishes/gh-forgejo-shim/pull/297))

## What's new

- **Usage reports name the agent behind each count, and count failed requests too.** fga-server can't tell agents apart, so its counts stay by name alone. ([telemetry.md](telemetry.md), [#296](https://github.com/dirtydishes/gh-forgejo-shim/pull/296))
- **Reports still hold no host, repository, command, token, address, user name, error text or install ID.** `gfj telemetry show` prints one, and `gfj telemetry off` stops them. ([#296](https://github.com/dirtydishes/gh-forgejo-shim/pull/296))

## Known limits

- **A numeric `gh pr checkout` still runs real gh, which can reset a branch.** It has the fork and fetch problems the built-in checkout no longer has, and the shim can't change the git commands gh runs. ([MAPPING.md](gateway/MAPPING.md), [#321](https://github.com/dirtydishes/gh-forgejo-shim/issues/321))
- **On macOS, `gh pr checkout --force` of a pull request from `Main` can replace a local `main`.** [MAPPING.md](gateway/MAPPING.md) explains. ([#305](https://github.com/dirtydishes/gh-forgejo-shim/issues/305))

## Upgrading

Upgrading deletes the counts a 0.4.0 wrapper kept but hadn't sent. They don't say which agent asked, so they're never sent.

The v0.4.0 notes follow.

# gh-forgejo-shim v0.4.0

> [!IMPORTANT]
> **gh-forgejo-shim now sends one anonymous usage report a day, on by default.** The shim has one maintainer, and the reports help find what breaks in agents the maintainer can't test.
>
> A report holds the shim's version, the OS and chip, and whether it ran client-only or in server mode. It names the agent that ran `gh`, from a fixed list of six. It also holds the forge's software and major version, `gh`'s version and the week of the first report. Last, it counts how often the gateway lacked a GitHub feature, by GitHub's own names.
>
> A report never holds a host, repository, command, token, address, user name or install ID. The wrapper sends it in the background, so a `gh` call is never slowed or changed.
>
> Run `gfj telemetry show` to see exactly what would be sent. To stop reports, run `gfj telemetry off`, or set `GFJ_TELEMETRY=0` or `DO_NOT_TRACK=1`. For fga-server, set `FGA_TELEMETRY=0`. Machines with `CI` set never report.
>
> The counts stay private to the maintainer. The [public stats](https://telemetry.dirtydishes.dev/v1/stats) show only finished weeks' figures, one field at a time, rounded to the nearest 10. [telemetry.md](telemetry.md) has the details.

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **Branch names with a slash work in server mode.** Comparing `main...feature/topic` and GraphQL `object(expression: "feature/topic")` used to return a 404 or null. ([#263](https://github.com/dirtydishes/gh-forgejo-shim/issues/263))

The v0.3.1 notes follow.

# gh-forgejo-shim v0.3.1

> [!IMPORTANT]
> **This security release fixes both the wrapper and the gateway image.** Thanks to @pikos-apikos, who reported [#272](https://github.com/dirtydishes/gh-forgejo-shim/issues/272)–[#275](https://github.com/dirtydishes/gh-forgejo-shim/issues/275).

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **TLS verification no longer trusts distrusted intermediates.** `rustls-webpki` 0.103.16 and `webpki-roots` 1.0.11 fix RUSTSEC-2026-0382, RUSTSEC-2026-0381 and CVE-2026-111943, and `rustls` 0.23.46 fixes RUSTSEC-2026-0285. ([#272](https://github.com/dirtydishes/gh-forgejo-shim/issues/272))
- **A new advisory fails the build before anything is packaged.** CI and the release workflow check `Cargo.lock` against the advisory database. ([#272](https://github.com/dirtydishes/gh-forgejo-shim/issues/272))
- **One small GraphQL request can no longer crash the gateway.** An argument nested a few hundred levels deep, in under 1 KB, used to abort the whole gateway. ([#273](https://github.com/dirtydishes/gh-forgejo-shim/issues/273))
- **The gateway refuses malformed GraphQL before parsing it.** That covers nesting past 64 levels, a name or number over 256 characters, and an unclosed `"""` string. ([#273](https://github.com/dirtydishes/gh-forgejo-shim/issues/273))
- **One request can no longer flood the gateway.** Documents past 5,000 steps are refused, validation lists at most 100 errors, request bodies stop at 512 KiB and responses stop at 16 MB. ([#273](https://github.com/dirtydishes/gh-forgejo-shim/issues/273))
- **The built-in client sends the token only after a renamed repository's redirect.** It used to send it after any redirect on the forge's origin, such as one to another service behind the same proxy. ([#274](https://github.com/dirtydishes/gh-forgejo-shim/issues/274))
- **`auth login`'s token check follows the same redirect rule.** ([#274](https://github.com/dirtydishes/gh-forgejo-shim/issues/274))
- **`.` and `..` segments, plain or percent-encoded, can't move a request out of the repository's path.** The built-in client used to send `gh repo view forge.example/../..` to the forge's API root with the token. ([#275](https://github.com/dirtydishes/gh-forgejo-shim/issues/275))

The v0.3.0 notes follow.

# gh-forgejo-shim v0.3.0

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **Server mode no longer sends host-less commands to github.com.** In a forge checkout, `gh repo delete OWNER/REPO`, `gh repo clone OWNER/REPO`, `gh search` and `gh gist` now go to the forge. ([#231](https://github.com/dirtydishes/gh-forgejo-shim/issues/231))
- **`gh pr create` stops when git would push the forge's commits to another host.** It checks a remote's push URL, `pushInsteadOf` rules and SSH host aliases, as a best effort. ([#255](https://github.com/dirtydishes/gh-forgejo-shim/issues/255), [#256](https://github.com/dirtydishes/gh-forgejo-shim/pull/256))
- **`gh repo create --push` stops in a forge checkout.** Create the repository without `--push`, then push with git. ([#231](https://github.com/dirtydishes/gh-forgejo-shim/issues/231), [#256](https://github.com/dirtydishes/gh-forgejo-shim/pull/256))
- **The gh commands coding agents run on a pull request work through the gateway.** These include `gh pr view --json files`, review comments' `path` and `line`, and `gh api` for a PR's reviews, files and commits.
- **ChatGPT desktop's PR-code tab works.** It can read a comparison, its diff, file contents at a commit and `.gitattributes` blobs.
- **`gh pr diff --patch` prints a patch, not JSON.**
- **`gfj doctor` names a missing token scope and what breaks without it.** The README lists the four required scopes. ([#250](https://github.com/dirtydishes/gh-forgejo-shim/pull/250))
- **The gateway warns when a missing scope hides data.** It logs once per scope, in fga-server's log or the wrapper's trace. ([#250](https://github.com/dirtydishes/gh-forgejo-shim/pull/250), [#217](https://github.com/dirtydishes/gh-forgejo-shim/issues/217))

## What's new

- **PR descriptions and comments render as Markdown in ChatGPT desktop.** The gateway renders and sanitizes them, and shows images only when the forge itself hosts them. ([#166](https://github.com/dirtydishes/gh-forgejo-shim/issues/166))

## Known limits

- **GitHub-only commands such as `gh gist` fail in a forge checkout.** Run them outside it to reach github.com. ([#231](https://github.com/dirtydishes/gh-forgejo-shim/issues/231))
- **Without `ssh` on `PATH`, `gh pr create` refuses an SSH push through git's own SSH command.** The check can't inspect `GIT_SSH_COMMAND`, `GIT_SSH` or `core.sshCommand`. ([#255](https://github.com/dirtydishes/gh-forgejo-shim/issues/255))
- **In server mode without the wrapper, a host-less `gh api` call can reach github.com.** This happens when gh is also logged in there, so install the wrapper too or have the agent pass `--hostname`. ([#265](https://github.com/dirtydishes/gh-forgejo-shim/issues/265))
- **Forgejo can't supply some pull request data.** [MAPPING.md](gateway/MAPPING.md#11-files-review-comments-comparisons-and-contents) lists it.
- **`gh run view --log` still fails.** ([#161](https://github.com/dirtydishes/gh-forgejo-shim/issues/161))

The v0.2.2 notes follow.

# gh-forgejo-shim v0.2.2

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

## What's fixed

- **The trace docs describe redaction accurately.** Redaction misses some credential forms, so read a trace before you share it. ([#239](https://github.com/dirtydishes/gh-forgejo-shim/pull/239), [#232](https://github.com/dirtydishes/gh-forgejo-shim/issues/232), [#233](https://github.com/dirtydishes/gh-forgejo-shim/issues/233))

## What's new

- **The gateway ships as a ready-made image.** Each release publishes `ghcr.io/dirtydishes/fga-server` for linux/amd64 and linux/arm64, tagged with the version.
- **The newest stable release also moves the image's `latest` tag.**
- **Server-mode setup starts from the image.** [server-mode.md](gateway/server-mode.md) lists the steps, with no source checkout or local `docker build`.
- **Upgrading or rolling back the gateway means changing the image tag.**

The v0.2.1 notes follow.

# gh-forgejo-shim v0.2.1

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's fixed

- **Linux downloads run on systems with glibc 2.34 or newer.** v0.2.0's needed glibc 2.39, so they didn't start on Ubuntu 22.04, Debian 12 or RHEL 9.
- **The gateway keeps permission errors as errors.** Only Forgejo's refusal for a missing token scope reads as an empty answer. ([#219](https://github.com/dirtydishes/gh-forgejo-shim/pull/219))

## What's new

- **The README introduces server mode near the top.** ([#224](https://github.com/dirtydishes/gh-forgejo-shim/pull/224))

The v0.2.0 notes follow.

# gh-forgejo-shim v0.2.0

> [!IMPORTANT]
> **This release needs gh 2.103.3 or newer, and it reads tokens differently.** Normal commands no longer read `fj`, `tea` or `gitea` config files. `FJ_SHIM_TOKEN`, `FORGEJO_TOKEN`, `GITEA_TOKEN` and `FJ_TOKEN` count only when exactly one host is configured. Upgrading, below, has the steps.

> [!WARNING]
> **In [0.2.0 through 0.7.4](https://github.com/dirtydishes/gh-forgejo-shim/security/advisories/GHSA-f2fw-47j7-f2cx), a failed `gfj auth login` could print your token.** Revoke any token it printed and use 0.7.5 or later.

In server mode, update both the wrapper and the gateway to 0.7.5 or later.

## What's new

- **The shim runs the real GitHub CLI.** In an allowlisted Forgejo checkout, a gateway translates gh's requests into Forgejo's, so gh's own flags, output and exit codes come with it. ([Commands covered](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#what-runs-real-gh-now))
- **Client-only mode changes nothing on the forge.** The `gh` wrapper starts the gateway inside its own process, for one call at a time.
- **Server mode runs the gateway, `fga-server`, on the forge's own hostname.** Any gh logged in to the forge then works without the wrapper, and so does the pull request status in Claude Code and Claude desktop. ([Setup](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#server-mode-the-gateway-on-your-forge))
- **A `[host."NAME"]` table in `config.toml` holds one host's settings.** It sets `api_url`, `token_env`, `ca_file` and `wip_prefixes`.
- **`bootstrap` allowlists a remote's web port with its host.** It does so when every web URL for that host in the checkout names the same port.
- **Pull request links use GitHub's `/{owner}/{repo}/pull/{n}` layout.** Server mode redirects them to Forgejo's page, and [the README](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/README.md) has a redirect for client-only setups.
- **`--web` and `gh browse` open Forgejo's `/pulls/{n}` page.**
- **`gfj auth import --from fj|tea` copies a token once.** Gitea is no longer a source.
- **`gfj uninstall-shim` also removes managed wrappers in `PATH` directories under `$HOME`.**
- **A `gh` that leads back to the shim stops with exit 127.** The error names `FJ_SHIM_REAL_GH`.

## Security fixes

- **Trace redaction hides credentials in common git and gh forms.** Some forms still get through, so read a trace before you share it. ([#232](https://github.com/dirtydishes/gh-forgejo-shim/issues/232), [#233](https://github.com/dirtydishes/gh-forgejo-shim/issues/233))
- **Trace files, a new `config.toml` and the token file are owner-only.**
- **The shim's directories are writable only by their owner.** The installed wrapper is never group- or world-writable.
- **A token is never sent to a GitHub host.** `config add-host` and an `api_url` pointing at GitHub are refused.
- **`bootstrap` keeps a forge's web port.** The token then goes to the server on that port, not the default one.
- **Stepping aside to a logged-in gh removes GitHub token variables first.** These are `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN`, and the minimum-gh check runs without them too.
- **`install-shim --force` never overwrites the real gh it found.** A dangling `gh` symlink needs `--force` like any other file.
- **The wrapper can't call itself through another copy of the shim.** Discovery recognizes such a copy and doesn't take it for real gh.
- **In server mode, the gateway refuses any host but the forge's with `421` before it uses a token.** It stores no token and needs one on every API route.

## Known limits

- **Server mode needs control of the forge's reverse proxy.** A hosted forge such as Codeberg can't use it.
- **Each mode differs from GitHub in known ways.** [The full notes](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#known-limits) list them, and [`post-release`](https://github.com/dirtydishes/gh-forgejo-shim/issues?q=label%3Apost-release) issues track the gaps.

## Upgrading

The config file and stored tokens stay where they were, and the managed `gh` wrapper keeps working.

1. Check that `gh --version` reports 2.103.3 or newer. [The full notes](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#what-you-need-gh-21033-or-newer) say how to get it. For a gh you built yourself, set `FJ_SHIM_ALLOW_UNKNOWN_GH=1`.
2. After you upgrade the shim, run `gfj bootstrap` and `gfj doctor` from inside your Forgejo checkout.
3. If you relied on a token in an `fj`, `tea` or `gitea` config file, or on a generic token variable with more than one host, run `gfj auth login HOST`. You can instead run `gfj auth import --from fj|tea` once.

**Rolling back with more than one Forgejo host:** clear `FJ_SHIM_TOKEN`, `FORGEJO_TOKEN`, `GITEA_TOKEN` and `FJ_TOKEN` first. The previous version sends them to every host, so a token meant for one forge would go to another. Then follow [Rolling back](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#rolling-back) to recreate the managed wrapper. A host set only in a `[host."NAME"]` table loses its settings.

## Thanks

Thanks to @pikos-apikos, who contributed private CA support ([#30](https://github.com/dirtydishes/gh-forgejo-shim/pull/30)). Their `FJ_SHIM_CA_FILE` works in this release alongside the per-host `ca_file` setting.
