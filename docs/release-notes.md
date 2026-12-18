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

## What's fixed

- **The nginx snippet's media location no longer takes a proxy host offline.** 0.7.2's `error_log /dev/stderr emerg;` failed nginx's config test where nginx's error output is a socket, as in Nginx Proxy Manager, which then took the whole proxy host, forge included, offline; the line is now `error_log stderr emerg;`. ([#412](https://github.com/dirtydishes/gh-forgejo-shim/pull/412))

## Upgrading

In server mode, replace the media location you took from the 0.7.2 [nginx locations snippet](../packaging/gateway/nginx/fga-locations.conf) with this release's, or paste it now if you held off. With the snippet included, nginx leaves its standard error where it is, so stray output from modules goes to the journal or the container's log instead of the main error log; nginx's own log lines don't change.

The v0.7.2 notes follow.

# gh-forgejo-shim v0.7.2

> [!WARNING]
> **Don't paste this release's nginx media location as it stands.** Its `error_log /dev/stderr emerg;` line fails nginx's config test wherever nginx can't open its error output as a file, as in Nginx Proxy Manager, which then takes the whole proxy host, forge included, offline. Use `error_log stderr emerg;` in its place, or take the fixed snippet from [v0.7.3](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.7.3); don't use `/dev/null` either, since nginx hands it to its worker user each time logs are reopened.

## What's fixed

- **`gh pr list --search "merged:…"` lists merged pull requests.** The gateway reads GitHub's date forms for `merged:`, such as `>=2026-11-01` and `2026-11-01..2026-11-30`. Thanks to @TheTrustedAdvisor for reporting this. ([#375](https://github.com/dirtydishes/gh-forgejo-shim/issues/375), [#400](https://github.com/dirtydishes/gh-forgejo-shim/pull/400))
- **`gfj server check --help` prints the usage** instead of checking a forge named `--help`. ([#336](https://github.com/dirtydishes/gh-forgejo-shim/issues/336), [#401](https://github.com/dirtydishes/gh-forgejo-shim/pull/401))
- **serde_json 1.0.157 fixes two advisories in parsing untrusted JSON.** A deeply nested request to the gateway could overflow the stack (RUSTSEC-2026-0650), and a `RawValue` read from a map skipped JSON validation (RUSTSEC-2026-0649). ([#407](https://github.com/dirtydishes/gh-forgejo-shim/pull/407))

## What's new

- **Images in pull request descriptions show in T3 Code, private repositories included.** In server mode, the gateway serves images a description links from the repository's own files through short-lived links under `/api/v3/_fga/media/`, each only to a reader who can still see it; attached and reference-style images stay as written for now, as [apps.md](apps.md#t3-code) explains. ([#395](https://github.com/dirtydishes/gh-forgejo-shim/pull/395), [#396](https://github.com/dirtydishes/gh-forgejo-shim/issues/396), [#398](https://github.com/dirtydishes/gh-forgejo-shim/issues/398))

## Upgrading

In server mode, add the new `/api/v3/_fga/media/` location from the [nginx locations snippet](../packaging/gateway/nginx/fga-locations.conf) to your proxy (in Nginx Proxy Manager, the host's **Advanced** field), with the fix in the warning above. It keeps image links out of the proxy's logs.

The v0.7.1 notes follow.

# gh-forgejo-shim v0.7.1

## What's fixed

- **`gh pr view --comments` and `gh issue view --comments` show comment reactions.** They read Forgejo's reactions instead of returning empty groups. ([#392](https://github.com/dirtydishes/gh-forgejo-shim/pull/392))

## What's new

- **T3 Code's issue view opens Forgejo issues.** The gateway serves the reads it makes, including reactions, edit, close and reopen permissions, linked pull requests and the issue's timeline; writes from the issue view aren't served yet. ([#392](https://github.com/dirtydishes/gh-forgejo-shim/pull/392))

The v0.7.0 notes follow.

# gh-forgejo-shim v0.7.0

## What's fixed

- **Forge remotes stay routed when SSH maps the host elsewhere.** With another `HostName` for the forge in `~/.ssh/config`, the wrapper still routes the checkout to the forge and a host-less `gh api` no longer goes to github.com; `gfj doctor` warns about the setup. ([#346](https://github.com/dirtydishes/gh-forgejo-shim/pull/346))
- **url 2.5.9 fixes a stack overflow in URL parsing** (RUSTSEC-2026-0592). ([#386](https://github.com/dirtydishes/gh-forgejo-shim/pull/386))

## What's new

- **T3 Code's pull request panel, `pull_request_read` and PR watch work in server mode.** T3 Code sends its GraphQL to the forge itself, not through `gh`, so client-only mode can't serve it; review threads, reactions and some issue reads aren't served yet, as [apps.md](apps.md#t3-code) explains. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382), [#379](https://github.com/dirtydishes/gh-forgejo-shim/issues/379))
- **Larger GraphQL documents fit.** One document may select 2,000 fields and cost 20,000 steps, up from 500 and 5,000, so T3 Code's batches fit; the 16 MB response limit stays, and reads that could make Forgejo do much work for a short document are capped. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))
- **`gh label list` and label edits work.** `gh pr edit` and `gh issue edit` take `--add-label` and `--remove-label`, with the repository's and its organization's labels. ([#366](https://github.com/dirtydishes/gh-forgejo-shim/pull/366))
- **`actions/runs?status=action_required` lists runs that wait for a maintainer's approval**, such as a fork pull request's, instead of refusing the status; pull request runs now name their pull request in `pull_requests`. ([#382](https://github.com/dirtydishes/gh-forgejo-shim/pull/382))

The v0.6.0 notes follow.

# gh-forgejo-shim v0.6.0

## What's fixed

- **A refused TLS certificate says why.** Commands that reach a forge used to call it "couldn't be reached"; they now say whether the certificate comes from a CA the shim doesn't trust, names another host, has expired, isn't valid yet or was revoked. ([#329](https://github.com/dirtydishes/gh-forgejo-shim/pull/329))

## What's new

- **An agent can install the shim for you.** Paste the README's prompt into Claude Code, Codex or another coding agent opened in your Forgejo repository and it follows [agent-install.md](agent-install.md); your token never passes through the chat, and nothing changes on your forge's server. ([#330](https://github.com/dirtydishes/gh-forgejo-shim/pull/330))
- **`gfj auth login --with-token` reads the token from stdin**, as gh does: `gfj auth login --hostname HOST --with-token < FILE`. Anything but one token on stdin is refused without being echoed, and `auth login` now takes the host in each form gh does. ([#328](https://github.com/dirtydishes/gh-forgejo-shim/pull/328))
- **`gfj server check FORGE` says whether server mode is set up.** It replaces the `curl` checks at the end of setup, sends no token, and says what to change in the proxy or the gateway's settings. ([#329](https://github.com/dirtydishes/gh-forgejo-shim/pull/329))

The v0.5.1 notes follow.

# gh-forgejo-shim v0.5.1

> [!NOTE]
> **Upgrade straight from 0.4.0.** 0.5.0's archives were published, but its gateway image and Homebrew formula never were; the [v0.5.0 notes](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.5.0) list everything new since 0.4.0.

## What's new

- **Every dependency is current, and Dependabot keeps it so.** The build moves to Rust 1.99.1 and drops the unused `ureq` crate with the older root certificates it pulled in; TLS still uses `rustls` with the bundled roots.

The v0.5.0 notes follow.

# gh-forgejo-shim v0.5.0

> [!NOTE]
> **Use [v0.5.1](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.5.1) instead.** Only this release's archives were published; its gateway image and Homebrew formula never were.

## What's fixed

- **`gh pr checkout` no longer resets a local branch to someone else's commits.** A ref-named head in server mode, a fork pull request from `main`, a remote's fetch mapping or a local mirror could move a local branch, dropping unpushed commits, while the checkout exited 0. ([#302](https://github.com/dirtydishes/gh-forgejo-shim/pull/302), [#320](https://github.com/dirtydishes/gh-forgejo-shim/pull/320), [#322](https://github.com/dirtydishes/gh-forgejo-shim/pull/322))
- **Writes reach a renamed repository.** `gh pr comment`, `pr create` and `issue create` through the built-in client no longer report success without writing, and a PR or issue URL now picks its repository over `-R`, as gh does. ([#318](https://github.com/dirtydishes/gh-forgejo-shim/pull/318))
- **A GraphQL mutation selected twice under one name writes once.** Two fragments selecting one mutation created two issues; the gateway now merges such repeats and refuses repeats that differ. ([#319](https://github.com/dirtydishes/gh-forgejo-shim/pull/319), [#324](https://github.com/dirtydishes/gh-forgejo-shim/pull/324))
- **`gh run list` works on Forgejo 17.** A run that hadn't started no longer makes the list fail with a 502. ([#297](https://github.com/dirtydishes/gh-forgejo-shim/pull/297))

## What's new

- **Usage reports name the agent behind each count, and count failed requests.** Reports move to schema 2 and still hold no host, repository, command, token, address, user name, error text or install ID; `gfj telemetry show` prints one and `gfj telemetry off` stops them, as [telemetry.md](telemetry.md) explains. ([#296](https://github.com/dirtydishes/gh-forgejo-shim/pull/296))

## Known limits

- **Real gh can still reset a branch on a numeric `gh pr checkout`.** It shares the fork and fetch problems above, which the shim can't change; [MAPPING.md](gateway/MAPPING.md) lists these and a remaining macOS case. ([#305](https://github.com/dirtydishes/gh-forgejo-shim/issues/305), [#321](https://github.com/dirtydishes/gh-forgejo-shim/issues/321))

## Upgrading

Counts a 0.4.0 wrapper kept but hadn't sent are deleted on upgrade, unsent, since they don't say which agent asked.

The v0.4.0 notes follow.

# gh-forgejo-shim v0.4.0

> [!IMPORTANT]
> **gh-forgejo-shim now sends one anonymous usage report a day, on by default,** so the project can find what breaks in agents it can't test. A report says which agent ran `gh`, which forge answered and which GitHub features the gateway lacked, and never holds a host, repository, command, token, address, user name or install ID; the wrapper sends it in the background, so a `gh` call is never slowed or changed. `gfj telemetry show` prints exactly what would be sent, and `gfj telemetry off`, `GFJ_TELEMETRY=0` or `DO_NOT_TRACK=1` stops it (`FGA_TELEMETRY=0` for fga-server); machines with `CI` set never report. [telemetry.md](telemetry.md) has the details, and [the public stats](https://telemetry.dirtydishes.dev/v1/stats) show only finished weeks' figures, rounded to the nearest 10.

## What's fixed

- **Branch names with a slash work in server mode.** Comparing `main...feature/topic` and GraphQL `object(expression: "feature/topic")` no longer return a 404 or null. ([#263](https://github.com/dirtydishes/gh-forgejo-shim/issues/263))

The v0.3.1 notes follow.

# gh-forgejo-shim v0.3.1

> [!IMPORTANT]
> **A security release.** Upgrade the wrapper and, in server mode, the gateway image. Thanks to @pikos-apikos, who reported [#272](https://github.com/dirtydishes/gh-forgejo-shim/issues/272)–[#275](https://github.com/dirtydishes/gh-forgejo-shim/issues/275).

## What's fixed

- **TLS verification no longer trusts distrusted intermediates.** `rustls-webpki` 0.103.16 and `webpki-roots` 1.0.11 (RUSTSEC-2026-0382, RUSTSEC-2026-0381, CVE-2026-111943) and `rustls` 0.23.46 (RUSTSEC-2026-0285) move past three RustSec advisories, and CI and the release workflow now check `Cargo.lock` against the advisory database. ([#272](https://github.com/dirtydishes/gh-forgejo-shim/issues/272))
- **One GraphQL request can no longer crash or flood the gateway.** An argument nested a few hundred levels deep, in a request under 1 KB, aborted the whole gateway; documents nested past 64 levels or costing more than 5,000 steps are now refused, request bodies stop at 512 KiB and responses at 16 MB. ([#273](https://github.com/dirtydishes/gh-forgejo-shim/issues/273))
- **The token follows only a renamed repository's redirect.** The built-in client sent the token after any redirect on the forge's origin, such as one to another service behind the same proxy; it now returns any other redirect as an error, and `auth login`'s token check uses the same rule. ([#274](https://github.com/dirtydishes/gh-forgejo-shim/issues/274))
- **`.` and `..` can't move a request out of the repository's path.** The built-in client sent `gh repo view forge.example/../..` to the forge's API root with the token; it now refuses such segments, as written or percent-encoded, before it makes a request. ([#275](https://github.com/dirtydishes/gh-forgejo-shim/issues/275))

The v0.3.0 notes follow.

# gh-forgejo-shim v0.3.0

## What's fixed

- **Server mode no longer sends host-less commands to github.com.** In a forge checkout, with gh logged in to the forge and github.com, `gh repo delete OWNER/REPO`, `gh repo clone OWNER/REPO`, `gh search` and `gh gist` now go to the forge, so run `gh gist` and other GitHub-only commands outside the checkout. ([#231](https://github.com/dirtydishes/gh-forgejo-shim/issues/231))
- **`gh pr create` stops when git would push the forge's commits to another host**, through a push URL, a `pushInsteadOf` rule or an SSH host alias. The check is best effort, and `gh repo create --push` in a forge checkout stops too: create the repository without `--push`, then push with git. ([#255](https://github.com/dirtydishes/gh-forgejo-shim/issues/255), [#256](https://github.com/dirtydishes/gh-forgejo-shim/pull/256))
- **The gh commands coding agents run on a pull request work through the gateway.** `gh pr view --json files`, review comments' `path` and `line`, `gh api` for a PR's reviews, files and commits, and ChatGPT desktop's PR-code tab no longer fail, and `gh pr diff --patch` prints a patch, not JSON; [MAPPING.md](gateway/MAPPING.md#11-files-review-comments-comparisons-and-contents) lists what Forgejo can't supply.
- **`gfj doctor` names a missing token scope** and what breaks without it, and the gateway logs one warning per scope where a missing one hides data; the README lists the four required scopes. ([#250](https://github.com/dirtydishes/gh-forgejo-shim/pull/250), [#217](https://github.com/dirtydishes/gh-forgejo-shim/issues/217))

## What's new

- **PR descriptions and comments render as Markdown** in ChatGPT desktop's PR view, sanitized in the gateway. Images show only when the forge itself hosts them, at its full address. ([#166](https://github.com/dirtydishes/gh-forgejo-shim/issues/166))

## Known limits

- **In server mode without the wrapper, a host-less `gh api` call can reach github.com.** gh sends it there when it's also logged in to github.com; install the wrapper too, or have the agent pass `--hostname`. ([#265](https://github.com/dirtydishes/gh-forgejo-shim/issues/265))
- **`gh run view --log` still fails.** ([#161](https://github.com/dirtydishes/gh-forgejo-shim/issues/161))

The v0.2.2 notes follow.

# gh-forgejo-shim v0.2.2

## What's fixed

- **The trace docs describe redaction accurately.** Redaction hides credentials in common git and gh forms but not every form ([#232](https://github.com/dirtydishes/gh-forgejo-shim/issues/232), [#233](https://github.com/dirtydishes/gh-forgejo-shim/issues/233)), so read a trace before you share it. ([#239](https://github.com/dirtydishes/gh-forgejo-shim/pull/239))

## What's new

- **The gateway ships as a ready-made image,** `ghcr.io/dirtydishes/fga-server`, for linux/amd64 and linux/arm64, tagged with the version; the newest stable release also moves `latest`.
- **Server-mode setup starts from the image,** with no source checkout or local `docker build`. [server-mode.md](gateway/server-mode.md) lists the steps, and upgrading or rolling back means changing the image tag.

The v0.2.1 notes follow.

# gh-forgejo-shim v0.2.1

## What's fixed

- **Linux downloads run on older systems.** They now need glibc 2.34 or newer, so they run on Ubuntu 22.04, Debian 12, RHEL 9 and later, where v0.2.0's needed glibc 2.39.
- **The gateway keeps permission errors as errors.** Only Forgejo's refusal for a missing token scope reads as an empty answer; any other 401 or 403 stays an error. ([#219](https://github.com/dirtydishes/gh-forgejo-shim/pull/219))

## What's new

- **The README introduces server mode near the top.** ([#224](https://github.com/dirtydishes/gh-forgejo-shim/pull/224))

The v0.2.0 notes follow.

# gh-forgejo-shim v0.2.0

> [!IMPORTANT]
> **This release runs the real gh, so it needs gh 2.103.3 or newer, and it reads tokens differently.** Normal commands no longer read `fj`, `tea` or `gitea` config files, and `FJ_SHIM_TOKEN`, `FORGEJO_TOKEN`, `GITEA_TOKEN` and `FJ_TOKEN` count only when exactly one host is configured; Upgrading, below, has the steps.

## What's new

- **The shim runs the real GitHub CLI.** In an allowlisted Forgejo checkout, a gateway translates gh's own REST and GraphQL requests into Forgejo's, so gh's flags, output, JSON fields, prompts and exit codes come with it; [the full notes](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#what-runs-real-gh-now) list the commands and flags it covered.
- **Client-only mode changes nothing on the forge.** For each call, the `gh` wrapper starts the gateway inside its own process on a private socket, points the real gh at it and exits with gh's status.
- **Server mode runs the gateway, `fga-server`, beside Forgejo on the forge's own hostname.** Any gh logged in to the forge then works without the wrapper, as does the pull request status in Claude Code and Claude desktop; it needs control of the forge's reverse proxy, so a hosted forge such as Codeberg can't use it. ([Setup and what it serves](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#server-mode-the-gateway-on-your-forge))
- **A `[host."NAME"]` table in `config.toml` sets `api_url`, `token_env`, `ca_file` and `wip_prefixes` for one host.** `bootstrap` allowlists a remote's web port with its host when every web URL for that host names the same one.
- **Pull request links use GitHub's `/{owner}/{repo}/pull/{n}` layout.** `--web` and `gh browse` open Forgejo's `/pulls/{n}` page, and server mode redirects `/pull/` links; [the README](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/README.md) has a redirect for the forge's proxy in client-only setups.
- **Command changes.** `gfj auth import --from fj|tea [--hostname HOST]` copies a token once, with Gitea no longer a source; `gfj uninstall-shim` also removes managed wrappers in `PATH` directories under `$HOME`; and a `gh` that leads back to the shim stops with exit 127, naming `FJ_SHIM_REAL_GH`.

## Security fixes

- **Trace redaction hides credentials in common git and gh forms**, though some still get through ([#232](https://github.com/dirtydishes/gh-forgejo-shim/issues/232), [#233](https://github.com/dirtydishes/gh-forgejo-shim/issues/233)), so read a trace before you share it.
- **The shim's files stay private to their owner.** Trace files, a new `config.toml` and the token file are owner-only, the shim's directories are writable only by their owner, and the installed wrapper is never group- or world-writable.
- **A token reaches only the host it's for.** `config add-host` and an `api_url` pointing at GitHub are refused, `bootstrap` keeps a forge's web port so the token goes to the server on that port, and stepping aside to a logged-in gh or checking gh's version first removes `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN`.
- **`install-shim --force` never overwrites the real gh it found.** A dangling `gh` symlink needs `--force` like any other file, and recursion guards stop the wrapper calling itself through another copy of the shim.
- **In server mode, the gateway refuses any host but the forge's own with `421` before a token is used.** It stores no token and needs one on every API route.

## Known limits

- **Each mode differs from GitHub in known ways**, such as fixed `gh api rate_limit` numbers and Actions runs with no jobs, logs or artifacts. [The full notes](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#known-limits) list them, and issues labelled [`post-release`](https://github.com/dirtydishes/gh-forgejo-shim/issues?q=label%3Apost-release) track the gaps that didn't block this release.

## Upgrading

The config file and stored tokens stay where they were, and the managed `gh` wrapper keeps working.

1. Make sure `gh --version` reports 2.103.3 or newer; [the full notes](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#what-you-need-gh-21033-or-newer) say how to get one. A gh you built yourself needs `FJ_SHIM_ALLOW_UNKNOWN_GH=1`.
2. Upgrade the shim, then run `gfj bootstrap` and `gfj doctor` from inside your Forgejo checkout.
3. If you relied on a token in an `fj`, `tea` or `gitea` config file, or on a generic token variable with more than one host configured, run `gfj auth login HOST`, or `gfj auth import --from fj|tea` once.

To roll back with more than one Forgejo host, clear `FJ_SHIM_TOKEN`, `FORGEJO_TOKEN`, `GITEA_TOKEN` and `FJ_TOKEN` first: the previous version sends them to every host, so a token meant for one forge would go to another. Then recreate the managed wrapper from the rolled-back binary, as [Rolling back](https://github.com/dirtydishes/gh-forgejo-shim/blob/v0.2.0/docs/release-notes.md#rolling-back) explains; a host configured only through a `[host."NAME"]` table loses its settings.

## Thanks

Thanks to @pikos-apikos, who contributed private CA support, `FJ_SHIM_CA_FILE` ([#30](https://github.com/dirtydishes/gh-forgejo-shim/pull/30)); it carries into this release alongside the per-host `ca_file` setting.
