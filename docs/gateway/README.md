# Gateway: fga-server and fga-core

A stateless gateway that serves GitHub Enterprise API routes for Forgejo. It forwards each client's
Forgejo token to the upstream server and maps Forgejo responses to GitHub's JSON and GraphQL types.
It was built as the separate forgejo-github-api repository and moved here with its history.

The gateway supports `gh auth login`, `gh api user`, `gh pr view` with wide JSON field sets,
`gh pr checks`, and `gh pr status` with gh 2.103.3. It also serves the repository and branch-to-PR
REST lookups Claude Code uses. [G2a findings](G2A-FINDINGS.md) records the draft PR differences
and Forgejo API limits. See [the design](DESIGN.md) for later milestones.

Run with Rust 1.99.1:

```sh
FGA_FORGEJO_URL=http://127.0.0.1:3000 \
FGA_PUBLIC_URL=https://forge.example.com \
cargo run --locked -p fga-server
```

Mount `/api/v3/*`, `/api/graphql` and `/{owner}/{repo}/pull/{n}` on the Forgejo hostname through your
reverse proxy; [server-mode.md](server-mode.md) shows how for nginx, Caddy and Nginx Proxy Manager. The
gateway listens on `127.0.0.1:8080` by default. Set `FGA_LISTEN` to change it.

The gateway answers only requests addressed to `FGA_PUBLIC_URL`'s host and port, so the proxy must pass
the client's `Host` through. Traefik does by default. nginx needs `proxy_set_header Host $http_host`,
because `$host` drops the port. Caddy rewrites `Host` for an HTTPS upstream, so set it explicitly, as
the shipped [Caddyfile](../../packaging/gateway/caddy/Caddyfile) does (`header_up Host {hostport}`).
Any other host, or a request without one, gets `421 Misdirected Request` before its token is used. gh can send every host's requests to one
gateway, each with that host's token, and this check keeps a GitHub or second forge's token from
reaching Forgejo. `X-Forwarded-Host` is ignored.

Embedded in a launcher, the router serves several forges at once (`fga_server::Host`), each with its
own upstream, public URL and, optionally, the one token it accepts: any other credential for that
host gets 401 without reaching Forgejo. With `.upstream_token(token)`, a host
sends that token to Forgejo in place of the admitted one: a launcher gives gh a random per-call token
for a forge on a custom port and keeps the real one for git. A host can't substitute a token without
expecting one. A host can also answer to a second name
(`Host::answering_to`): gh drops a remote's port, so a forge on `:3443` is asked for as plain
`forge.test`, or with the port when the user writes it, while its links keep the port. The gateway libraries never print to stdout or stderr; a panic still reaches stderr through the
panic hook, so an embedding launcher installs its own.

`FGA_GHES_VERSION` defaults to `3.19.0`. For direct HTTPS, set both `FGA_TLS_CERT` and
`FGA_TLS_KEY` to PEM file paths.
`FGA_WIP_PREFIXES` sets the comma-separated draft title prefixes, default `WIP:,[WIP]`.
REST and GraphQL strip the first matching prefix, ignoring case, and any following whitespace
when the PR is a draft. An empty list disables stripping. Set it to the forge's own
`[repository.pull-request] WORK_IN_PROGRESS_PREFIXES`, which no API exposes. When they differ,
`gh pr ready` and `gh pr ready --undo` fail rather than report a change Forgejo didn't make.
`gh pr ready` fails before writing anything. `gh pr ready --undo` has already retitled the PR when
Forgejo shows it isn't a draft, and the error names the title the PR now has. The gateway doesn't
put the old title back, because Forgejo's edit has no conditional write and could overwrite someone
else's edit. Draft mergeability stays `UNKNOWN`
because Forgejo's boolean cannot prove whether a draft has conflicts.
The upstream and public URLs must use HTTP or HTTPS and contain no credentials, query or fragment.
Upstream requests do not follow redirects. Each authenticated request shares a ten-second deadline
across its upstream reads, including the mergeability retry.
The gateway reads at most 16 MiB of each upstream reply and 64 MiB across one incoming request's reads. Past
either, the request fails with `502` (REST) or an `INTERNAL` GraphQL error saying so, which is what
a very large `gh pr diff` gets.

Use a Forgejo token with the scopes in [the README's token scopes](../../README.md#token-scopes).
The gateway accepts `token` and `bearer` authorization schemes. It advertises the GitHub scopes
`repo, read:org, workflow` for gh login; Forgejo enforces the token's actual permissions.
A bounded cache holds up to 256 viewer identities for 60 seconds, keyed by SHA-256 of the token.
It stores no plaintext tokens. A revoked token can retain its cached identity until expiry, but
Forgejo still checks each data request. Credentials and memoized data remain inside one incoming
request. Concurrent GraphQL fields share each upstream response, including errors.

The GraphQL subset covers gh's PR read documents, introspection, PR node lookup, checks, reviews,
review requests, an issue's pin (`isPinned`) and the open or merged PRs that close it on merge
(`closedByPullRequestsReferences`: each PR's newest `closes` or `reopens` reference on the issue's
timeline, as Forgejo applies it, and closed ones too with `includeClosedPrs`), what T3 Code's
issue view reads (an issue's and its comments' `reactionGroups`, `viewerCanUpdate`,
`viewerCanClose`, `viewerCanReopen`, and `timelineItems` for closed, reopened, labeled, unlabeled,
assigned, unassigned, renamed and cross-referenced events), and empty project connections: `projectItems`, and `projectCards`
for classic projects, which Forgejo lacks. Its mutations cover `gh pr create`, `comment`, `edit`,
`close`, `reopen`, `ready` (both ways) and `merge`, including auto-merge, `gh issue comment`, and a
non-interactive `gh issue create` with a title and body ([DESIGN.md](DESIGN.md) lists the flags it
refuses).
`search` supports the repo-scoped author and review-request queries from `pr status`. Unsupported
search qualifiers return an error. `merged:` takes GitHub's date ranges (`>=2026-11-01`,
`2026-11-01..2026-11-30` and the like, in UTC unless a time names an offset); Forgejo can't filter
by merge time, so the gateway lists closed pull requests and keeps those merged in the range. A pull
request search that filters only by repository, state, head, base, author, merge time or review
request reads Forgejo's pull list alone, so it works with a token that
has no issue scope, such as ChatGPT's `pr list --head … --author @me`. Labels, keywords, assignee
and other orders read the issue list, which Forgejo serves under issue scope. A token without it
still reads a pull request: its conversation `comments` and its review dismissals
(`timelineItems(itemTypes: [REVIEW_DISMISSED_EVENT])`) read as none, and `autoMergeRequest` as null
with both `viewerCan*AutoMerge` false, since Forgejo shows dismissals and a scheduled merge only on
the PR's timeline. Without `read:organization`, a repository's owner reads as a user. Each such answer logs
one warning per scope (see [token scopes](../../README.md#token-scopes)). Forgejo's other errors
stay errors. The [trimmed GitHub SDL](../../fixtures/github-g1.graphql) pins the
source commit and checksum. Its contract test checks type kinds, fields, nullability, arguments,
defaults, enums, interfaces, and unions. [The schema
example](../../crates/fga-core/examples/schema.rs) emits the implemented SDL, and
[pin-schema.py](../../scripts/oracle/pin-schema.py) trims the independent GitHub reference to it.
The full schema download remains ignored under `.local/`. It also writes
[github-required.txt](../../crates/fga-core/src/graphql/github-required.txt), the fields GitHub never
answers with null that the gateway doesn't serve;
[github-nullable.txt](../../crates/fga-core/src/graphql/github-nullable.txt), the ones it may, with
their arguments; and
[github-abstract.txt](../../crates/fga-core/src/graphql/github-abstract.txt), the interfaces and
unions that a served type belongs to and the gateway doesn't serve.

**Unserved fields.** A document that names a field outside the subset is refused, as on GitHub. T3
Code, known by its `User-Agent` (`t3code`), gets null instead where GitHub's schema lets the field be
null, or doesn't have it yet, with an entry in the response's `extensions.warnings`:

```json
{"type": "UNSERVED", "message": "Unknown field \"bio\" on type \"User\"; it reads as null."}
```

It ships several builds a day and shows no pull request at all when one field is refused. The gateway
still refuses a field GitHub always answers, an unknown argument or enum value, a fragment on an
unserved interface or union that a served type belongs to, and any unserved field in a mutation. A
field with an argument GitHub's doesn't take is refused as unserved. The gateway doesn't check what is
selected under a field that reads as null, or the arguments of one newer than its schema. `gh`
gets the refusal every time, so an agent that asks for a field by name hears that the gateway lacks
it. A daily workflow, [t3code.yml](../../.github/workflows/t3code.yml), holds the gateway to every
document the newest T3 Code build defines, and names each that is newly refused and each field that
is newly null; `scripts/upstream/t3code.sh` runs it by hand.

The pull-list route filters `head=owner:branch` after reading Forgejo's pages, then applies GitHub
`page` and `per_page` pagination and emits `Link` headers. It compares owner names without case and
branch names with case. This first version reads all upstream pages per lookup, which costs more
requests on repositories with many PRs. PR web URLs, and URLs under a PR, use GitHub's
`/pull/N` layout ([MAPPING §8](MAPPING.md#8-web-urls-v11)), which ChatGPT expects.
Forgejo has no `/pull/N` route, so links open only where the forge redirects them: server mode does
([server-mode.md](server-mode.md)).
Merged PRs have GraphQL state `MERGED`, REST state `closed`, and their upstream `merged_at`.
`GET /api/v3/rate_limit` answers GitHub's shape with fixed numbers, because Forgejo has no
rate-limit API and the gateway sets no limits of its own. It reports GitHub's per-user ceilings with
nothing used: 5000 an hour for `core` and `graphql`, and 30 and 10 a minute for `search` and
`code_search`, each with a reset at the end of its window. `rate` repeats `core`. A script that
paces itself by `remaining` never waits.
GraphQL's `rateLimit` answers the same way: a `cost` of 1, GitHub's 5000 an hour with nothing
used, and a `resetAt` an hour away. It has no `nodeCount`. T3 Code adds `rateLimit{cost}` to every
query, so without it each of T3 Code's reads fails.

Run the gates from the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
scripts/e2e.sh
```

The e2e script requires Docker, starts Forgejo 15 with SQLite, and runs the G1 assertions with v1's draft title.
It then seeds PRs 1 through 10 from the committed GitHub snapshot in a second private repository,
including passing, failing, draft, unchecked, merged, and closed PRs. It builds a test-only image with the
checksum-verified official gh 2.103.3 Linux release for the container architecture. A self-signed
certificate lets gh use the gateway as `https://forge.test`. No host gh config or credentials enter
the containers. Results and gh's query capture go under `.local/e2e/`; the script removes its
containers, network, and certificate volume on exit. Every test resource name starts with `fga-`.
CI runs the same gates. The oracle comparison checks exit code, stdout, and stderr for 42 read
cases and 14 write cases.
It fails on new differences and on an expected failure that starts passing.

To refresh the committed GitHub oracle, run `scripts/oracle/capture.sh` with a host gh login and
exactly gh 2.103.3. The script reads only `github.com/dirtydishes/gfj-oracle`. It obtains the token
from `gh auth token`, keeps it in the process environment, and accepts no command arguments.
The runner checks a read-only allowlist and verifies the expected exit codes before the script
replaces fixtures. It scrubs email addresses from stdout, stderr, and the seed snapshot before
writing them. The comparison uses the same email placeholder for both hosts. This capture is
separate from e2e, which needs no host GitHub credentials.
[The findings note](G2A-FINDINGS.md) lists the normalizers and every expected difference.

The shim in this repository (`crates/gh-forgejo-shim`) serves Forgejo hosts where you can't add
gateway routes. [The rewrite plan](../rewrite/plan-review-2026-11-01.md) makes this gateway its core.
