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

In server mode, replace the media location you took from the 0.7.2
[nginx locations snippet](../packaging/gateway/nginx/fga-locations.conf), or paste it now if you
held off. The wrapper and the gateway have no other changes; both ship as 0.7.3, and the gateway
image is `ghcr.io/dirtydishes/fga-server:0.7.3`.

- **The nginx snippet's media location no longer takes a proxy host offline.** 0.7.2 sent that
  location's error log to `/dev/stderr`, which nginx can't open where its own output is a socket.
  In Nginx Proxy Manager's Advanced field, the config test then failed and Nginx Proxy Manager took
  the whole proxy host, forge included, offline. The location now writes only emergencies with
  `error_log stderr emerg;`, which uses the error output nginx already has and opens no path, so
  image links still stay out of both logs. (`/dev/null` would be handed to nginx's worker user each
  time logs are reopened.) A test checks the snippet names no device in a log directive (#412).
  Including the snippet makes nginx leave its standard error where it is instead of sending it to
  the main error log, so stray output from modules goes to the journal or the container's log;
  nginx's own log lines don't change.

The v0.7.2 notes follow.

# gh-forgejo-shim v0.7.2

Upgrade both the wrapper and the gateway. The gateway image is
`ghcr.io/dirtydishes/fga-server:0.7.2`. In server mode, also update the
[nginx locations snippet](../packaging/gateway/nginx/fga-locations.conf) in your proxy (in Nginx
Proxy Manager, the host's **Advanced** field): its new `/api/v3/_fga/media/` location keeps image
links out of the proxy's logs.

- **Images in pull request descriptions show in T3 Code, private repositories included.** T3 Code
  loads a description's images without a Forgejo login, so images from a private repository showed
  as unavailable. In server mode, the gateway now fetches each image the description links from the
  repository's own files (`/raw/` and `/media/` links) with the reader's own token, keeps it in
  memory for ten minutes, and points the description at a short-lived link under
  `/api/v3/_fga/media/` that loads without a login. Only whole PNG, JPEG, GIF, WebP and AVIF files
  are served, each link works only for an image its reader can still see, and memory and upstream
  calls stay bounded. Titles, descriptions, comments and commit messages written back through the
  gateway get the original links back; text holding an image link the gateway can't restore is
  refused, with a request to read the pull request again. Images attached by drag and drop (#396)
  and reference-style images (#398) are left as written for now; see
  [apps.md](apps.md#t3-code) (#395).

- **`gh pr list --search "merged:…"` works.** The gateway reads GitHub's date forms for `merged:`
  (`>=2026-11-01`, `2026-11-01..2026-11-30`, a time with an offset or a fraction of a second) and
  lists the closed pull requests merged in that range. A second `merged:` in one search is refused,
  since GitHub doesn't narrow by it. Thanks to @TheTrustedAdvisor, who reported #375 (#400).

- **`gfj server check --help` prints the usage** instead of checking a forge named `--help`, and
  any other flag where the address belongs is a usage error (#336, #401).

- **serde_json 1.0.157** fixes a stack overflow when parsing deeply nested JSON from untrusted
  input (RUSTSEC-2026-0650), which a request to the gateway could trigger, and a `RawValue` read
  from a map that skipped JSON validation (RUSTSEC-2026-0649) (#407).

The v0.7.1 notes follow.

# gh-forgejo-shim v0.7.1

Upgrade the gateway (the wrapper has no CLI changes, and both ship as 0.7.1). The gateway image is
`ghcr.io/dirtydishes/fga-server:0.7.1`.

- **T3 Code's issue view opens Forgejo issues.** The gateway now serves the GraphQL fields T3 Code's
  issue view reads: issue and comment reactions (`Reactable` / `reactionGroups`), `viewerCanUpdate`,
  `viewerCanClose`, `viewerCanReopen`, `closedByPullRequestsReferences(includeClosedPrs:)`, and
  `Issue.timelineItems` (close, reopen, label, assign, rename and cross-reference events). Per-item
  reaction and reference reads stay within a 250-read per-request allowance, eight at a time. Writes
  from the issue view remain for later releases (#392).

- **Comment reactions in `gh pr view --comments` and `gh issue view --comments`.**
  `IssueComment.reactionGroups` now reads Forgejo's reactions instead of returning empty groups
  (#392).

- **Cargo dependency patch updates:** `regex`, `toml`, `toml_edit`, `yaml-rust2` and `axum-server`.

The v0.7.0 notes follow.

# gh-forgejo-shim v0.7.0

Upgrade both the wrapper and the gateway. The gateway image is `ghcr.io/dirtydishes/fga-server:0.7.0`.

- **T3 Code's pull request panel, `pull_request_read` and PR watch work in server mode.** T3 Code
  sends GitHub GraphQL to `https://<forge>/api/graphql` itself, not through `gh`, so only the
  gateway can answer it. The gateway now serves every field those reads ask for, from Forgejo's own
  data or as an empty value where Forgejo has none (no stacked pull requests, no merge queue), and a
  watched pull request wakes its thread when Forgejo's checks finish. Client-only mode can't help T3
  Code. Review threads, reactions and some issue reads are still unserved (#379); see
  [apps.md](apps.md#t3-code) (#382).

- **Larger GraphQL documents are accepted.** One document may select 2,000 fields and cost 20,000
  steps, up from 500 and 5,000, so T3 Code's batches of 25 pull requests or 50 branch lookups fit.
  The 16 MB response budget is unchanged, and the reads that could make Forgejo do much work for a
  short document are capped: a branch comparison counts at most four commit ranges per request, and
  a commit's parents read nothing further (#382).

- **`actions/runs?status=action_required` lists the runs Forgejo holds for approval**, a fork pull
  request's runs that wait for a maintainer, instead of refusing the status. Pull request runs name
  their pull request in `pull_requests` (#382).

- **`gh label list` and label edits work.** `gh pr edit --add-label/--remove-label`,
  `gh issue edit --add-label/--remove-label` and `gh label list` run through the gateway, with the
  repository's and its organization's labels (#366).

- **Forge remotes stay routed when SSH maps the host elsewhere.** When `~/.ssh/config` gives the
  forge's name another `HostName`, the wrapper still routes the checkout to the forge, and a
  host-less `gh api` no longer goes to github.com. `gfj doctor` warns about the setup (#346).

- **url 2.5.9** fixes a stack overflow in URL parsing (RUSTSEC-2026-0592) (#386).

The v0.6.0 notes follow.

# gh-forgejo-shim v0.6.0

Upgrade the wrapper. The gateway has no changes; its image is published as 0.6.0 to keep the
versions together.

- **An agent can install the shim for you.** The README has a prompt to paste into Claude Code,
  Codex or another coding agent, opened in your Forgejo repository. The agent follows
  [`docs/agent-install.md`](agent-install.md): it asks which apps you use, installs gh and the
  shim, runs `gfj bootstrap` and its fixes with your OK, logs the shim in, and for Claude Code or
  Claude desktop checks server mode with `gfj server check`. Your token never passes through the
  chat: an agent that can ask you for a secret pipes it to `--with-token`, and one that can't gives
  you the command to run in your own terminal. It changes nothing on your forge's server (#330).

- **`gfj auth login --with-token` reads the token from stdin**, as `gh auth login --with-token`
  does, so a script, a password manager or an agent's secret tool can log the shim in without
  anyone typing at the prompt: `gfj auth login --hostname HOST --with-token < FILE`. The host must
  be on the command line, stdin can't be a terminal, and it must hold one token of at most 64 KiB;
  anything else is refused without echoing what was read. `auth login` also takes the host in each
  form gh does: `HOST`, `-h HOST`, `--hostname HOST` and `--hostname=HOST` (#328).

- **`gfj server check FORGE` says whether server mode is set up.** It replaces the `curl` checks at
  the end of server mode setup. It sends no token, so it runs before anyone logs in, and it asks
  the forge's version, the REST and GraphQL routes and a PR link, then says for each whether it
  reaches the gateway and, if not, what answered and what to change in the proxy or the gateway's
  settings. It exits 0 when nothing needs fixing (#329).

- **A refused TLS certificate says why.** Commands that reach a forge used to report a certificate
  TLS refused as "couldn't be reached". They now say whether the certificate comes from a CA the
  shim doesn't trust, names another host, has expired, isn't valid yet or was revoked (#329).

The v0.5.1 notes follow.

# gh-forgejo-shim v0.5.1

Upgrade straight from 0.4.0: 0.5.0's archives were published, but its gateway image and Homebrew
formula never were. The [v0.5.0 notes](https://github.com/dirtydishes/gh-forgejo-shim/releases/tag/v0.5.0)
list everything new since 0.4.0.

- **Every dependency is current, and stays so.** The build moves to Rust 1.99.1 and the newest
  compatible release of every crate, and drops `ureq`, which nothing called, with the older copy
  of the bundled root certificates it pulled in. The gateway image builds on the same toolchain.
  Dependabot now opens a PR the day a security advisory names a dependency, and weekly PRs keep
  the rest current. TLS still uses `rustls` with the bundled roots, as before.

The v0.5.0 notes follow.

# gh-forgejo-shim v0.5.0

Upgrade the wrapper and, in server mode, the gateway image.

- **Usage reports now say which agent hit each missing feature, and count failed requests too.**
  A 0.4.0 report put every agent's counts together. Reports now use schema 2: each count sits
  under the agent whose `gh` call caused it, and a new `failed` field counts requests for features
  the gateway has that failed on its side, so a feature that starts to break shows up as well as
  one that's missing. fga-server can't tell agents apart, so its counts stay by name alone.

  ```json
  {"schema":2,"version":"0.5.0","os":"macos","arch":"aarch64","mode":"client","client":"codex","forge":"forgejo","forge_major":15,"gh":"2.103","first_week":"2026-W45","unsupported":{"codex":{"graphql:Repository.projectsV2":2}},"failed":{"chatgpt":{"rest:repos.pulls":1}}}
  ```

  Reports still hold no host, repository, command, token, address, user name, error text or
  install ID, and names still come only from the fixed list in `contract/telemetry.json`. Counts
  a 0.4.0 wrapper kept but hadn't sent are deleted on upgrade, unsent, since they don't say which
  agent asked. The first-run notice and fga-server's startup line now say why reports exist.
  `gfj telemetry off` and `gfj telemetry show` work as before (#296).

- **`gh pr checkout` no longer replaces a local branch with someone else's commits.** Several
  setups could reset a branch, dropping unpushed commits, while the checkout exited 0:
  - In server mode, a PR from a branch named like a ref, such as `refs/heads/main`, replaced the
    local `main` under `--force`. The gateway now shows such a PR's head as its own ref,
    `refs/pull/N/head` (#302).
  - The wrapper's built-in checkout, used for a PR URL, `--recurse-submodules` and non-Unix
    builds, fetched a fork PR's branch from the base repository, so a fork PR from `main` reset
    the local `main`. It now makes gh's choices of remote, ref and local branch name (#320).
  - The same path could reset a branch through a remote's configured fetch mapping, or fetch an
    old commit from a local mirror. It now fetches only the ref it names, checks the fetched
    commit against the PR's head before any branch moves, and refuses otherwise (#322).

  Real gh has the last two problems for a numeric `gh pr checkout` too, and the shim can't change
  the git commands gh runs. [docs/gateway/MAPPING.md](gateway/MAPPING.md) lists these and the
  remaining macOS case (#305, #321).

- **Writes reach a renamed repository.** For a renamed repository, `gh pr comment`, `pr create` and
  `issue create` through the built-in client turned the write into a read and reported success.
  The client now sends the write again, unchanged, to the new name, and fails if Forgejo doesn't
  return what it created. A PR or issue URL now picks its repository over `-R`, as gh does (#318).

- **A GraphQL mutation selected twice under one name writes once.** A document that selected the
  same mutation twice, for example through two fragments, created two issues. The gateway now
  merges the repeats before running them, and refuses repeats that differ (#319, #324).

- **`gh run list` works on Forgejo 17.** A run that hadn't started yet made the list fail with a
  502 (#297).

The v0.4.0 notes follow.

# gh-forgejo-shim v0.4.0

- **gh-forgejo-shim now sends one anonymous usage report a day, so I can find what breaks in agents
  I can't test.** The shim has one maintainer. The report says which agent ran `gh`, which forge
  answered, and which GitHub features the gateway lacked when an agent asked for them. It's on by
  default. `gfj telemetry off` stops it for good (or set `GFJ_TELEMETRY=0` or `DO_NOT_TRACK=1`;
  `FGA_TELEMETRY=0` for fga-server), and `gfj telemetry show` prints exactly what would be sent.
  Machines with `CI` set never report. A report holds only these fields:

  ```json
  {"schema":1,"version":"0.4.0","os":"macos","arch":"aarch64","mode":"client","client":"codex","forge":"forgejo","forge_major":15,"gh":"2.103","first_week":"2026-W45","unsupported":{}}
  ```

  That's the version, OS and chip, client-only or server mode, which agent ran `gh` (from a fixed
  list of six names), the forge's software and major version, `gh`'s version, the week of the first
  report, and how often the gateway lacked a GitHub feature, by GitHub's own names. It never holds
  a host, repository, command, token, address, user name or install ID. The wrapper sends it in
  the background, so a `gh` call is never slowed or changed. The counts stay private to the
  maintainer; [telemetry.dirtydishes.dev/v1/stats](https://telemetry.dirtydishes.dev/v1/stats)
  publishes only finished weeks' figures, one field at a time, rounded to the nearest 10.
  [docs/telemetry.md](telemetry.md) has the details.

- **Branch names with a slash work in server mode.** Comparing `main...feature/topic`, and GraphQL
  `object(expression: "feature/topic")`, returned a 404 or null; most branches are named that way.
  The gateway now resolves each branch to a commit before comparing. Names that git itself refuses,
  such as ones with `..`, are still refused before any request reaches Forgejo (#263).

The v0.3.1 notes follow.

# gh-forgejo-shim v0.3.1

A security release. Upgrade the wrapper and, in server mode, the gateway image. Thanks to
@pikos-apikos, who reported #272–#275.

- **TLS verification no longer trusts distrusted intermediates.** The TLS crates move past three
  RustSec advisories: `rustls-webpki` 0.103.16 and `webpki-roots` 1.0.11 (RUSTSEC-2026-0382,
  RUSTSEC-2026-0381, CVE-2026-111943) and `rustls` 0.23.46 (RUSTSEC-2026-0285). CI and the release
  workflow now check `Cargo.lock` against the advisory database, so the next advisory fails a
  build before anything is packaged (#272).

- **The gateway can no longer be crashed or flooded by one GraphQL request.** An argument nested a
  few hundred levels deep overflowed a worker thread's stack and aborted the whole gateway, from
  one request under 1 KB. Documents nested past 64 levels, with a name or number over 256
  characters, or with an unclosed `"""` string are now refused before they are parsed. Documents
  are measured before validation and refused past 5,000 steps, validation lists at most 100
  errors, request bodies stop at 512 KiB, and a response stops at 16 MB with one
  `RESOURCE_LIMITS_EXCEEDED` error. Every `gh` and ChatGPT document the project has captured stays
  well inside these limits (#273).

- **The token follows only a renamed repository's redirect.** The built-in client sent the token
  after any redirect on the forge's origin, such as one to another service behind the same proxy.
  It now follows only the redirect Forgejo gives for a renamed or moved repository, so commands on
  a renamed repository keep working, and returns any other redirect as an error. `auth login`'s
  token check uses the same rule (#274).

- **`.` and `..` can't move a request out of the repository's path.** The built-in client sent
  `gh repo view forge.example/../..` to the forge's API root with the token. It now refuses any
  owner, repository or commit segment that would climb out of the path, as written or
  percent-encoded, before it makes a request. The gateway already refused these (#275).

The v0.3.0 notes follow.

# gh-forgejo-shim v0.3.0

- **Server mode no longer sends host-less commands to github.com.** In a checkout of a forge's
  repository, with gh logged in to both the forge and github.com, commands such as
  `gh repo delete OWNER/REPO`, `gh repo clone OWNER/REPO`, `gh search` and `gh gist` went to
  github.com, while the wrapper's trace named the forge. They now go to the forge, and the trace
  names the host gh used. `gh gist` and other GitHub-only commands fail there; run them outside the
  checkout to reach github.com. `gh pr create` stops with an error when git would push the forge's
  commits to another host, through a remote's push URL, a `pushInsteadOf` rule or an SSH host alias.
  That check reads gh's `git_protocol` from gh's own files, so setups where gh uses https for the
  forge aren't refused over an SSH alias. Without `ssh` on `PATH`, it refuses an SSH push when git
  connects through its own SSH command (`GIT_SSH_COMMAND`, `GIT_SSH` or `core.sshCommand`), which it
  can't check. The check is best effort (#255). In a forge checkout, `gh repo create` with
  `--push`, or when it prompts, stops too: create the repository without `--push`, then push with
  git (#231, #256).

- **PR descriptions and comments render as Markdown.** The gateway's `bodyHTML` is now
  GitHub-flavoured Markdown rendered and sanitized in the gateway, so headings, lists, tables, task
  lists, links and code blocks show formatted in ChatGPT desktop's PR view, with no extra Forgejo
  requests (#166). Images show only when the forge itself hosts them, at its full address.

- **The gh commands coding agents run on a pull request work through the gateway.** `gh pr view
  --json files` (and `mergeCommit`, `potentialMergeCommit`, `closingIssuesReferences`), review
  comments' `path` and `line` in GraphQL, and `gh api` for a PR's review comments, reviews, files,
  commits and conversation no longer fail. ChatGPT desktop's PR-code tab can read a comparison, its
  diff, file contents at a commit and `.gitattributes` blobs. `gh pr diff --patch` prints a patch,
  not JSON. MAPPING.md §11 lists what Forgejo can't supply. `gh run view --log` still fails (#161).

- **A missing token scope is named.** `gfj doctor` asks each host's Forgejo which of the four
  required scopes its token has, and names any that's missing and what breaks without it. Where a
  missing scope hides data, such as a pull request's comments, the gateway logs one warning per
  scope, in fga-server's log or the wrapper's trace. The README lists the scopes in one place
  (#250, #217).

- **Known gap: host-less `gh api` in server mode.** Without the wrapper, a `gh api` call with no
  `--hostname` goes to github.com when gh is also logged in there, because that's how gh picks a
  host. Agents run such calls, so install the wrapper as well, or have the agent pass `--hostname`
  (#265).

The v0.2.2 notes follow.

# gh-forgejo-shim v0.2.2

- **The gateway ships as a ready-made image.** Each release publishes `fga-server` for
  linux/amd64 and linux/arm64 as `ghcr.io/dirtydishes/fga-server`, tagged with the version; the
  newest stable release also moves `latest`. Server mode no longer needs a source checkout or a
  local `docker build`.
- **Server-mode setup starts from the image.** The README and `docs/gateway/server-mode.md` list what
  you need, then the steps: copy the compose file, set two addresses and the network, start it,
  route three paths, check, log in. Upgrading means changing the image tag; rolling back means
  changing it back. The example compose file names a real release.
- **The trace docs describe redaction accurately.** Redaction hides credentials in common git and
  gh forms but not every form (#232, #233), so read a trace before you share it (#239).

The v0.2.1 notes follow.

# gh-forgejo-shim v0.2.1

A small follow-up to v0.2.0:

- **Linux downloads run on older systems.** They now need glibc 2.34 or newer, so they run on
  Ubuntu 22.04 and later, Debian 12 and later, and RHEL 9 and later. v0.2.0's Linux downloads
  needed glibc 2.39 and didn't start on those systems. macOS is unchanged.
- **The gateway keeps permission errors as errors.** It treats only Forgejo's refusal for a
  missing token scope as an empty answer; any other 401 or 403 stays an error (#219).
- **The README introduces server mode near the top** (#224).

The v0.2.0 notes follow.

# gh-forgejo-shim v0.2.0

## What's new: a rewrite around real gh

Until now the shim imitated gh by hand. It reimplemented each `gh pr` and `gh issue` command
against Forgejo's API and printed output shaped like gh's. Every flag and every field had to be
copied, and anything not copied was missing.

This release runs the real GitHub CLI instead, and translates GitHub's API into Forgejo's. gh sends
the same REST and GraphQL requests it sends to github.com; a gateway answers them from Forgejo. So
gh's own flags, output, JSON fields, prompts and exit codes come with it, because they are gh's.

The gateway runs in one of two places:

```text
client-only (the gh wrapper)              server mode (the gateway on the forge)

  your tool                                 your tool
     | gh pr view                              | gh pr view
  gh wrapper                                real gh, logged in to the forge
     | starts, for this call only              | HTTPS
  real gh --private socket--> gateway       forge.example.com /api/v3, /api/graphql
                                 |              |
                             Forgejo API     gateway --> Forgejo API
```

- **Client-only.** The `gh` wrapper on your machine starts the gateway inside its own process, on a
  private socket, points the real gh at it, and exits with gh's status. Nothing keeps running
  afterwards, and nothing changes on the forge.
- **Server mode.** The gateway, `fga-server`, runs beside Forgejo and answers on the forge's own
  hostname. Any gh logged in to the forge works with no wrapper, and so do tools that call the
  GitHub API without gh.

## What you need: gh 2.103.3 or newer

The wrapper runs the real gh, so it needs gh 2.103.3 or newer. `gfj bootstrap` and
`gfj install-shim` check the gh they find, by running `gh --version`, and stop without changing
anything when it is missing, older, or a pre-release of 2.103.3. `gfj doctor` reports the same
check.

Many distributions ship an older gh. Ubuntu's own package, for one, was 2.103.2 when this release
was made. To get a current gh:

- **Ubuntu and Debian:** add GitHub's own apt repository (`cli.github.com/packages`), as
  [gh's Linux install guide](https://github.com/cli/cli/blob/trunk/docs/install_linux.md) shows,
  then `sudo apt install gh`.
- **macOS and Linux with Homebrew:** `brew install gh`, or `brew upgrade gh`. The formula for this
  shim depends on gh, so `brew install dirtydishes/tap/gh-forgejo-shim` installs it too.
- **Anywhere else:** a release archive from
  [gh's releases page](https://github.com/cli/cli/releases).

Check with `gh --version`. A gh you built yourself may report `DEV` or a `git describe` version
that can't be compared. To go ahead with it, set `FJ_SHIM_ALLOW_UNKNOWN_GH=1`; `doctor` then
shows a warning. A gh that reports an older version is refused even then.

## What runs real gh now

In an allowlisted Forgejo checkout, these commands run the real gh through the gateway, in the
forms listed. `-R`/`--repo` works with all of them; a pull request or issue given as a URL keeps
the shim's own code.

| Command | Flags |
|---|---|
| `gh pr view`, `pr list` | all |
| `gh pr checks` | all but `--watch`, `--interval`, `--fail-fast` and `--web` |
| `gh pr create` | `--head`, `--base`, `--title`, `--body`, `--draft` |
| `gh pr comment`, `pr edit` | `--body`; `pr edit` also `--title` |
| `gh pr merge` | exactly one of `--merge`, `--squash`, `--rebase`, with `--auto`, `--match-head-commit`, `--delete-branch` |
| `gh pr ready` | `--undo` |
| `gh pr close` | `--delete-branch` |
| `gh pr reopen` | none |
| `gh pr checkout` | `--branch`, `--detach`, `--force` |
| `gh issue list` | `--state`, `--limit`, `--json`, `--jq`, `--author`, `--assignee`, `--label`, and `--mention` without `--label` |
| `gh issue view` | with `--json`, and `--jq` |
| `gh issue create` | `--title`, with `--body` or `--body-file` |
| `gh issue comment` | `--body`, `--body-file` |
| `gh run list` | `--json`, `--jq`, `--limit`, `--status`, `--branch`, `--event`, `--commit`, `--all` |
| `gh run view` | a run ID, with `--json`, `--jq` |
| `gh api` | `user`, `rate_limit`, and `graphql` in the shape ChatGPT desktop sends (one read-only `query`) |
| `gh auth token`, `gh auth status` | all |

A few forms stay on the shim's own code even within those commands: `gh pr merge --auto` with
`--delete-branch`, `issue list --search`, `issue view` without `--json`, a `--json` naming `jobs`,
`attempt`, `blockedBy`, `blocking` or `reactionGroups`, and `run view`'s text form. Every other Forgejo command (`pr status`,
`pr diff`, `repo view` and others) is also answered by the shim's own code, as before. GitHub
repositories, and commands such as `gh --version`, `gh config` and `gh auth login`, go to real gh
unchanged.

**Stepping aside to a logged-in gh.** When your gh is itself logged in to the forge, as it is in
server mode, the wrapper steps aside and runs plain gh, which talks to the forge's own gateway. It
removes `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN` first, so
none of them reaches the forge, and a call naming another host never steps aside.

## Other changes

**Tokens.** For each host the shim reads, in order:

1. its stored token;
2. the variable named by the host's `token_env`;
3. `FJ_SHIM_TOKEN`, `FORGEJO_TOKEN`, `GITEA_TOKEN` and `FJ_TOKEN`, only when exactly one host is
   configured.

Normal commands no longer read `fj`, `tea` or `gitea` config files. To copy a token from one of
them, run `gfj auth import --from fj` or `--from tea` once. Without a token for the host, a
command exits 4 and says to run `gfj auth login HOST`.

**Configuration.** A `[host."NAME"]` table in `config.toml` sets `api_url`, `token_env`, `ca_file`
and `wip_prefixes` for one host. `gfj config add-host` refuses a GitHub host. `bootstrap`
allowlists a remote's web port with its host (`git.example.com:3000`) when every web URL in the
checkout for that host names the same one.

**Pull request links** use GitHub's `/{owner}/{repo}/pull/{n}` layout, and `--web` and `gh browse`
open Forgejo's `/pulls/{n}` page. The README has a redirect for the forge's reverse proxy, so that
tools opening the `/pull/` link reach the page.

**Commands:**

- `gfj auth import` takes `--from fj|tea [--hostname HOST]`; Gitea is no longer a source.
- `gfj uninstall-shim` also removes managed wrappers in `PATH` directories under `$HOME`.
- A `gh` that leads back to the shim stops with exit 127 and names `FJ_SHIM_REAL_GH`.
- Trace files are created owner-only (0600), and redaction errs toward hiding: some harmless
  values show as `<redacted>`, to keep secrets out.

## Upgrading

The binary names, the config file (`~/.config/gh-forgejo-shim/config.toml`) and stored tokens
(Keychain, or `~/.config/gh-forgejo-shim/auth.json`) stay where they were, and the managed `gh`
wrapper keeps working.

1. Make sure `gh --version` reports 2.103.3 or newer (above).
2. Upgrade the shim: `brew upgrade gh-forgejo-shim`, or unpack the new release archive in place of
   the old binaries.
3. From inside your Forgejo checkout, run `gfj bootstrap`, then `gfj doctor`.
4. If you relied on a token in an `fj`, `tea` or `gitea` config file, or on a generic token
   variable with more than one host configured, run `gfj auth login HOST`, or
   `gfj auth import --from fj|tea` once.

**Tested.** Before this release, the upgrade and the rollback were rehearsed on macOS in a
scratch home directory, against a local Forgejo 15, using a build of the previous version (0.1.2)
and of this one, with gh 2.103.3:

- The previous build installed the wrapper, listed the host and found its stored token.
- Copying this release's binaries over it left `config.toml` and the token file byte for byte
  unchanged. The wrapper kept working, `gfj bootstrap` kept the token, and `gfj doctor` passed
  the gh version check.
- `gh pr list`, `gh pr view`, `gh issue list` and `gh api user` then worked through the wrapper.
  That Forgejo served plain HTTP, so it needed a `[host]` table with an `api_url`.
- Putting the previous binaries back left the token file unchanged. The previous build still
  listed the host and found the token, ignoring the `[host]` table, and the wrapper kept working.

## Rolling back

1. **Clear the generic token variables first** if you have more than one Forgejo host. The
   previous version uses `FJ_SHIM_TOKEN`, `FORGEJO_TOKEN`, `GITEA_TOKEN` and `FJ_TOKEN` before a
   host's stored token, for every host, so a token meant for one forge would go to another.
   Remove them from your shell profile, unset them in the shell you're using
   (`unset FJ_SHIM_TOKEN FORGEJO_TOKEN GITEA_TOKEN FJ_TOKEN`), and check that
   `env | grep -E '^(FJ_SHIM_TOKEN|FORGEJO_TOKEN|GITEA_TOKEN|FJ_TOKEN)='` prints nothing and that
   `gfj auth status HOST` finds a stored token for each host. Do the same in any app or service
   that sets them.
2. Install the previous version's binaries in place of these: an earlier Homebrew formula, or the
   previous archive. Config and tokens live outside the install path.
3. Recreate the managed wrapper from the rolled-back binary, because the wrapper names the
   binary by its full path, which under Homebrew includes the version:
   `gh-forgejo-shim install-shim --force --bin-dir DIR`, where `DIR` holds your managed `gh`.
   Check that the wrapper's `exec` line names the rolled-back binary.

A host configured only through a `[host."NAME"]` table loses its settings under the previous
version, which doesn't read those tables. To return to plain gh altogether, run
`gfj uninstall-shim`: it removes only the shim's own wrapper and never touches gh's own config.

## Server mode: the gateway on your forge

Server mode runs the gateway, `fga-server`, next to Forgejo and mounts the GitHub Enterprise API on
the forge's own hostname. The forge then answers `https://forge.example.com/api/v3` and
`/api/graphql`, and clients need no wrapper: a plain `gh auth login --hostname forge.example.com`
with a Forgejo token is enough.

**Who needs it.** Use server mode if you use Claude Code or Claude desktop. Their pull request
status calls the forge's GitHub API itself, outside any `gh` process, so only a gateway on the
forge can answer it. The client-only wrapper still covers agents that run `gh`, including
Claude's agent in a shell. You can run both. Server mode needs control of the forge's reverse
proxy, so a hosted forge such as Codeberg can't use it.

**What it serves.** The `gh` commands that coding tools use against pull requests, issues, checks
and Actions runs, through gh 2.103.3's own REST and GraphQL requests: `pr view`, `list`, `status`,
`checks`, `diff`, `checkout`, `create`, `edit`, `comment`, `ready`, `close`, `reopen` and `merge`
(including `--auto`); `issue list`, `view`, `create` and `comment`; `run list` (including
`--workflow`) and `run view`. It also serves Claude's REST lookups for a branch's pull request,
and the read documents ChatGPT desktop's pull request view sends, and its merge; the review pane's
own mutations (review threads, pending reviews) aren't served yet.

**Pull request links.** In server mode the gateway redirects `/{owner}/{repo}/pull/{n}` links to
Forgejo's `/pulls/{n}` page.

**Setting it up.** Build the image from the release's checkout, start it with the example compose
file (`packaging/gateway/compose.yaml`), and route `/api/v3/`, `/api/graphql` and
`/{owner}/{repo}/pull/{n}` to it in the forge's own site block. The repository ships an nginx
snippet, which also works in Nginx Proxy Manager, and a Caddy site block. See the README's
"Server Mode" section and `docs/gateway/server-mode.md`.

**Upgrading and rolling back.** The gateway keeps no state. Tag each image with its release and
keep the previous image and compose file: an upgrade switches to the new tag, and a rollback
switches back.

## Known limits

**Client-only, in a Forgejo checkout:**

- `gh auth status` without `--hostname` shows your other hosts, github.com included, as failing.
- Changes gh makes to its own config during a routed call, such as an alias that runs
  `gh config set`, are lost.
- Installed gh extensions run through plain gh.
- Git started by a child of gh, such as an alias's shell or an editor, gets credentials only for
  the forge.
- `gh pr checkout` can't authenticate private GitHub submodules, may fetch from a remote named
  `github`, and with `--force` runs `git reset --hard`. A pull request made with AGit, or whose
  branch was deleted, checks out from its own ref.
- `pr ready` fails when `wip_prefixes` doesn't match the forge's own draft prefixes.
- Each gateway request has about 10 seconds, or about 20 when it must also authenticate.
- In client-only mode, ChatGPT's "Open pull request in browser" reaches a 404 unless the forge
  redirects `/pull/` links (see the README).

**Both modes:**

- Forgejo answers "still checking" and "conflicts" the same way, so a conflicting merge takes
  about 5 seconds to report.
- Actions runs have no jobs, logs or artifacts through Forgejo 15's API, and every run is
  attempt 1.
- `gh api rate_limit` answers with fixed numbers.
- ChatGPT desktop's pull request card runs `gh pr list --head <branch> --author @me`. On a gateway
  older than this release, that search needed a Forgejo token with `read:issue`, and failed with
  "Resource not accessible by token (search)" without it. This release answers it from the pull
  list, so it works with repository scope alone. If you can't upgrade the gateway yet, give gh's
  Forgejo token issue scope. Other searches by label, keyword or assignee still need `read:issue`.
- With a token that can merge but lacks `read:issue`, ChatGPT can't see or cancel a scheduled
  auto-merge; use `gh pr merge --disable-auto` or the web UI, or give the token `read:issue`.
- Auto-merge can show as enabled after Forgejo has dropped the schedule.
- A closed or merged pull request, or one whose branch is no longer its head, checks out from its
  own ref (`refs/pull/{n}/head`).
- One gateway serves one forge.

Server mode's differences from GitHub are in `docs/gateway/MAPPING.md` and
`docs/gateway/DESIGN.md`. Known gaps that didn't block this release are the repository's issues
labelled
[`post-release`](https://github.com/dirtydishes/gh-forgejo-shim/issues?q=label%3Apost-release).

## Security fixes in this release

- Trace redaction hides credentials in common git and gh forms: URL passwords, Authorization
  headers, `-c http.extraHeader`, JSON bodies, `gh secret set --body` (also after `-R`) and gh's
  secret flags. Some forms still get through (#232, #233), so read a trace before you share it.
- Trace files, a new `config.toml` and the token file are owner-only, the directories the shim
  creates are writable only by their owner, and the installed wrapper is never group- or
  world-writable.
- `install-shim --force` never overwrites the real gh it found, and a dangling `gh` symlink needs
  `--force` like any other file.
- Discovery recognises a copy of this release's shim and doesn't take it for real gh, and
  recursion guards stop the wrapper calling itself through any other copy.
- The minimum-gh check runs `gh --version` without `GH_TOKEN`, `GITHUB_TOKEN`,
  `GH_ENTERPRISE_TOKEN` or `GITHUB_ENTERPRISE_TOKEN`, and with gh's update notices and telemetry
  off.
- A token is never sent to a GitHub host: `config add-host` and an `api_url` pointing at GitHub
  are refused.
- Stepping aside to a logged-in gh removes GitHub token variables first.
- `bootstrap` keeps a forge's web port, so the token goes to the server on that port, not the
  default one.
- In server mode, the gateway refuses any host but the forge's own with `421` before a token is
  used, stores no token, and needs a token on every API route.

## Thanks

[@pikos-apikos](https://github.com/pikos-apikos) contributed private CA support (#30):
`FJ_SHIM_CA_FILE`, which carries into this release alongside the per-host `ca_file` setting.
