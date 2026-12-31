# Field mapping: Forgejo → GitHub (A3)

Status: v1.1, 2026-11-01 (Opus). v1 folds in the G2a evidence (`docs/G2A-FINDINGS.md`); v1.1 adds §8, web URLs. §11 (files, review comments, comparisons, contents) was added 2026-11-07. The gateway (`fga-core::map`) and gh-forgejo-shim share this spec.

**Sources:**
- GitHub's public GraphQL schema (`schema.docs.graphql`, fetched 2026-10-30).
- `cli/cli` at `v2.103.3`.
- GitHub REST docs.
- Forgejo 15 swagger (`/swagger.v1.json`).

Rules marked **decision** are ours, because GitHub doesn't document the behavior. Each can be revisited
when a live comparison against the GitHub twin disagrees.

## What clients actually read

| Field | gh | Claude | ChatGPT |
|---|---|---|---|
| `statusCheckRollup.contexts` (per check) | yes: `pr checks`, `pr view`, `pr status` | REST check data (TBD) | yes |
| `statusCheckRollup.state` (rollup) | **no**, never read | likely | yes |
| `mergeStateStatus` | `pr merge` (blocks on DIRTY/BLOCKED/BEHIND; merges now only on CLEAN/HAS_HOOKS/UNSTABLE), `pr status` (BEHIND) | ? | yes (merge button) |
| `mergeable` | `pr status` (UNKNOWN → "status unknown"), `pr update-branch` | ? | yes |
| `reviewDecision` | `pr status`, `pr view` labels | ? | yes |

**gh always sends introspection** (`__type(name:"PullRequest")`, `StatusCheckRollupContextConnection`,
`WorkflowRun`) and picks fields from the answer. The schema subset therefore has to be *honest*: list
only the fields we serve.

## 1. `PullRequest.state`, `isDraft`, `closed`, `merged`

| GitHub | Forgejo |
|---|---|
| `MERGED` | `merged == true` |
| `CLOSED` | `state == "closed" && !merged` |
| `OPEN` | `state == "open"` |
| `isDraft` | `draft`. Forgejo derives it from a WIP title prefix |
| `title` | **v1 decision:** when `draft`, strip the leading Forgejo WIP prefix (configured, default `WIP:` and `[WIP]`, case-insensitive, plus following whitespace) so titles match GitHub, where draft is a flag. Mutations that set a title on a draft must re-add the prefix (G3) |
| REST `state` | `open`/`closed`. Merged PRs are `closed`, with `merged: true` and `merged_at` set |

## 2. `mergeable`

**v1, from G2a evidence:** Forgejo 15's API `mergeable` is one boolean. `pr.Mergeable()` returns false
for *checking*, *conflict*, *error* and *WIP* alike, so the API can't prove a conflict.

| GitHub | Forgejo |
|---|---|
| `MERGEABLE` | open, and `mergeable == true` |
| `UNKNOWN` | open and `mergeable == false` after one re-read about 300 ms later within the deadline, **or** draft (WIP always reports false), **or** closed or merged |
| `CONFLICTING` | **Never emitted** until there's a source that proves a conflict. Candidate: a later Forgejo API field, or a dry-run merge check |

**Consequence:** `gh pr merge` attempts the merge on UNKNOWN, and Forgejo rejects a conflicting merge.
Return that rejection as a GitHub-shaped error (G3).
## 3. Check contexts (`statusCheckRollup.contexts`)

REST reuses this mapping: `GET commits/{ref}/check-runs` lists the Actions statuses as check runs,
with the same status and conclusion, and `GET commits/{ref}/status` combines the other statuses as
GitHub does (`failure` if any failed or errored, `pending` if any is pending or there are none).
Both echo `{ref}` as the commit (`sha`, `head_sha`) rather than resolving a branch name or short SHA,
and an unknown commit answers 200 with no statuses (pending, no check runs) where GitHub answers 422:
Forgejo lists statuses for an unresolved ref as empty. Claude desktop sends full head SHAs.

Forgejo has commit statuses only. Reads return the state in the field **`status`**, while POSTs send
`state`. (`GET repos/{o}/{r}/statuses/{sha}`; states `pending`,
`success`, `error`, `failure`, `warning`). Forgejo Actions jobs report through them, with context
`"<workflow> / <job> (<event>)"` and `target_url` pointing to the Actions run.

GraphQL and `gh pr checks` read a PR's head by SHA alone, from `statuses/{sha}`, never
`commits/{ref}/statuses`. Forgejo resolves the latter's `{ref}` as a branch, then a tag, then a
commit (`routers/api/v1/utils/git.go` `ResolveRefOrSha`), so a branch pushed under a PR's head SHA
would answer with another commit's statuses. The former takes a full commit ID as given.

REST `commits/{ref}/status` and `commits/{ref}/check-runs` send a full commit ID to
`statuses/{sha}` for the same reason, and any other `{ref}` to `commits/{ref}/statuses`, so a
branch name reads that branch even where a tag shares it. `statuses/{sha}` would resolve a name as
git does (`git cat-file`), preferring the tag. Both routes end in the same handler, so they answer
the same `CommitStatus` list, paged by `page` and `limit` with `Link` and `X-Total-Count` headers
(`routers/api/v1/repo/status.go`, identical in Forgejo 15.0.14, 16.0.7 and 17.0.4).

- **Decision: Actions statuses become `CheckRun`; everything else becomes `StatusContext`.** gh, ChatGPT
  and Claude render CheckRuns with workflow and event information. Identify an Actions status by its
  `target_url` pointing to `/{o}/{r}/actions/runs/{n}` and its context matching
  `^(.+) / (.+) \((.+)\)$`. Then:
  - `name` ← job, `checkSuite.workflowRun.workflow.name` ← workflow, `.event` ← event.
  - `workflowRun.runNumber` ← `{n}`, the run's number in the repository, which Forgejo's run links
    use. `workflow.id` is an ID for the workflow's name, all a status names it by, so every run of
    one workflow shares it. Two workflow files with the same `name:` share it too, as a status
    can't tell them apart. T3 Code reads both to drop a cancelled check a later run replaced.
  - `detailsUrl` ← `target_url`. Forgejo returns it **relative** (`/o/r/actions/runs/5/jobs/1`), so prefix the forge's public web base. `startedAt` ← `created_at`, `completedAt` ← `updated_at` when terminal.
  - `status`/`conclusion`:

    | Forgejo | `status` | `conclusion` |
    |---|---|---|
    | pending, description "Waiting to run" | `QUEUED` | null |
    | pending, description "Blocked by required conditions" | `WAITING` | null |
    | pending, other descriptions ("Has started running") | `IN_PROGRESS` | null |
    | success | `COMPLETED` | `SUCCESS` |
    | success, description "Has been skipped" | `COMPLETED` | `SKIPPED` |
    | failure, error or warning | `COMPLETED` | `FAILURE` (gh: fail) |
    | failure, error or warning, description "Has been cancelled" | `COMPLETED` | `CANCELLED` |

    A `warning` is a failure. Forgejo ranks it below pending and never lets it pass a required-status
    gate (`modules/structs/commit_status.go:23-29,55`), so `gh pr checks` exits 1 on one.
- **Non-Actions statuses** become `StatusContext {context, state, targetUrl, description, createdAt}`,
  with `state` mapped pending→PENDING, success→SUCCESS, error→ERROR, and failure and
  warning→FAILURE. StatusState has no "warning", and FAILURE is how Forgejo's own gate treats it.
- **Checks belong to the head commit.** gh reads them through `commits(last: 1)`. Forgejo lists PR
  commits newest first (`git log base..head`, `modules/git/repo_compare.go`), so reverse them into
  GitHub's oldest-first order; otherwise `last: 1` is the oldest commit and a fix pushed on a failing
  commit still reports the failure.
- **Latest per context only.** Forgejo returns status history, so keep the newest `updated_at` per
  `context`. gh dedupes too, but the rollup state must not count stale entries.
- **`isRequired(pullRequestId:)`** is true when the base branch's protection has `enable_status_check`
  and the context matches one of `status_check_contexts` (glob). With no patterns, every context is
  required, as in Forgejo (`services/pull/commit_status.go:23-71`).
- **Rollup `state`:** apply GitHub's documented combined-status rule to the mapped contexts:
  - any FAILURE or ERROR (and CheckRun conclusions FAILURE, TIMED_OUT, CANCELLED, ACTION_REQUIRED) → `FAILURE`;
  - else any pending (CheckRun not COMPLETED, StatusContext PENDING) → `PENDING`;
  - else, if there are contexts → `SUCCESS`;
  - **no contexts → `statusCheckRollup: null`**. gh then prints "no checks reported" (exit 1), matching
    the GitHub oracle for `s/nochecks`.

## 4. `reviewDecision`

**Decision:** null unless the base branch protection has `required_approvals > 0`,
`block_on_rejected_reviews` or `block_on_official_review_requests`. This matches the commonly observed
GitHub behavior, which is undocumented. When protection applies, follow Forgejo's own review gate
(`models/issues/pull.go:901-952`):

1. Count only **official** reviews: each reviewer's latest approval or rejection, made while they
   could write or were whitelisted (`models/issues/review.go:259-288,410-467`). Drop dismissed ones.
2. If `block_on_rejected_reviews` is set and any official review is REQUEST_CHANGES →
   `CHANGES_REQUESTED`.
3. Count the official APPROVED reviews, leaving out stale ones only when `ignore_stale_approvals` is
   set. If that count is below `required_approvals`, or `block_on_official_review_requests` is set and
   an official review request is open → `REVIEW_REQUIRED`.
4. Else, if the caller could read only the branch's protection summary (non-admins; see below) →
   null. The flags it hides can still fail the gate.
5. Else → `APPROVED`.

Forgejo serves the full protection rules only to repo admins. Everyone else gets the branch's summary
of its effective rule: status-check settings and `required_approvals`, but not the rejection,
stale-approval, review-request or outdated-branch flags. With that partial rule, `reviewDecision` is
null and `mergeStateStatus` is `UNKNOWN` (§5) wherever the visible gates pass. A base branch the
summary route can't find, or whose name can't go in an API path, has no rule to read, so
`mergeStateStatus` is `UNKNOWN` there too, not unprotected.

`latestReviews` is the latest non-pending review per user, in GitHub's `PullRequestReview` shape:
`state` maps APPROVED → APPROVED, REQUEST_CHANGES → CHANGES_REQUESTED, COMMENT → COMMENTED, and dismissed
reviews → DISMISSED.

## 5. `mergeStateStatus`

**Decision:** evaluate in this order and return the first that applies (open PRs only; closed or
merged → `UNKNOWN`):

1. `mergeable == UNKNOWN` → `UNKNOWN`.
2. `mergeable == CONFLICTING` → `DIRTY`.
2a. The head or base SHA isn't a full commit ID → `UNKNOWN`. Forgejo looks anything else, such as
   an abbreviated SHA, up as a name first, and gives a deleted base branch an empty SHA until it closes the PR. So is a head branch
   that's gone, before any check is read: Forgejo still lists the PR, with the saved commit as its
   head, but refuses to merge it.
3. ~~`isDraft` → `DRAFT`~~. **Removed in v1:** the GitHub twin reports `CLEAN` for a clean draft
   (`fixtures/oracle/probe-4.stdout`). Drafts follow the remaining steps, and because their `mergeable`
   is UNKNOWN (§2) they resolve to `UNKNOWN` at step 1.
4. Protection `block_on_outdated_branch` and the head doesn't contain the base → `BEHIND`. Forgejo's
   compare has no `behind_by` and doesn't say which commits it compared, so the gateway asks git
   directly: `GET repos/{o}/{r}/commits?sha={base sha}&not={head sha}&limit=1`, which Forgejo answers
   with `git log {base} --not {head}` (`routers/api/v1/repo/commits.go`, the same in Forgejo 15, 16
   and 17). One listed commit means the head lacks a base commit: `BEHIND`. An empty list proves the
   head holds the base. git reads a full commit ID as that commit even where a branch or tag shares
   its name, so neither a ref named like a SHA nor a branch that moved can change the answer. A
   base commit Forgejo can't find answers 404 and reads `UNKNOWN`, as does a head from a fork.
   Forgejo keeps a same-repository head under the PR's own ref, so it stays
   readable.
   - **Limit:** the answer is about the base and head commits Forgejo reported with the PR, which
     the checks were also read for. A base branch that moves on afterwards isn't seen until the PR
     is read again, so a PR can read `CLEAN` for a moment after its base gains a commit. It never
     reads `BEHIND` for a head that holds the base it reported.
5. Protection requirements unmet → `BLOCKED`. That means either `reviewDecision` ∈
   {REVIEW_REQUIRED, CHANGES_REQUESTED}, or required status contexts that are missing, pending or
   failing.
6. Only the partial protection summary was readable (§4), **or** the rule has protected-file patterns
   → `UNKNOWN`. Forgejo refuses a merge that changes a protected file (`services/pull/merge.go:544-547`),
   but the API doesn't say which files those are, and its matcher lowercases names and globs with both
   `.` and `/` as separators (`models/git/protected_branch.go:214`). Until a port of that matcher can
   report `BLOCKED` exactly, any non-blank pattern means `UNKNOWN`.
7. Any context non-passing (rollup ≠ SUCCESS, and not null) → `UNSTABLE`.
8. Otherwise → `CLEAN`.

Never emit `HAS_HOOKS`. `isMergeQueueEnabled` is always false. `viewerCanMergeAsAdmin` is not
implemented: the schema has no such field, and `Protection` doesn't read `apply_to_admins`.

## 6. Merge and auto-merge (G3)

| gh / GitHub | Forgejo |
|---|---|
| `mergePullRequest(pullRequestId, mergeMethod, commitHeadline, commitBody, expectedHeadOid)` | `POST pulls/{n}/merge {Do: merge\|squash\|rebase, MergeTitleField, MergeMessageField, head_commit_id}` |
| head mismatch | Forgejo returns 409. The gateway returns the GraphQL error `{"type":"UNPROCESSABLE","path":["mergePullRequest"],"message":"Head branch was modified. Review and try the merge again."}`. **Confirmed 2026-10-30** against the GitHub twin: gh prints `GraphQL: Head branch was modified. Review and try the merge again. (mergePullRequest)` and exits 1 |
| `enablePullRequestAutoMerge` | `POST pulls/{n}/merge {..., merge_when_checks_succeed: true}` |
| `disablePullRequestAutoMerge` | `DELETE pulls/{n}/merge` (cancel scheduled merge) |
| `autoMergeRequest` | The latest `pull_scheduled_merge` or `pull_cancel_scheduled_merge` event on the issue timeline. Non-null only for an open PR whose latest such event is a schedule ([G3 findings](G3-FINDINGS.md)). Forgejo's API has no read for the schedule itself |
| REST `PUT pulls/{n}/merge` | The same mapping (not needed by any captured client yet) |

**Limit: auto-merge can stay enabled after Forgejo drops the schedule (F16).** Forgejo's worker deletes
the schedule before it tries the merge, and writes no event when that merge fails
(`services/automerge/automerge.go:227-236`). It fails, for example, when the scheduled merge style was
disallowed in the meantime, or when the base moves under it. The timeline's latest event is then still
the schedule, so `autoMergeRequest` stays non-null for as long as the PR is open. Forgejo's own UI has the
same blind spot (the FIXME at `automerge.go:231`).

The gateway can't prove a schedule still exists. Forgejo 15 has no read for it, and the worker deletes it
only after passing statuses and `CheckPullMergeable`, which the gateway can't reproduce exactly. A guess
would trade a rare stale "enabled" for a wrong "disabled" on schedules that are still waiting.

`gh pr merge --disable-auto` doesn't clear it either. With no schedule, Forgejo answers the cancel with
404 and writes no cancel event (`RemoveScheduledAutoMerge`, `automerge.go:71-78`). The gateway reports
that 404 as success, so gh says auto-merge is disabled while `autoMergeRequest` still shows it.

To clear it, run `gh pr merge --auto` again. The gateway tries the merge at once (`merge` in
`crates/fga-core/src/graphql/mutations.rs`), so one of three things happens:

- the PR merges;
- gh shows the error the worker hit, such as a disallowed merge style, which the user can then fix;
- Forgejo refuses for a reason a later event can lift (branch protection, conflicts), and the gateway
  schedules afresh. A later `--disable-auto` then writes the cancel event.

## 7. IDs

Node IDs are opaque base64 strings of `fga:<Type>:<owner>/<repo>:<number|id>`, per DESIGN.md.
`databaseId` holds the Forgejo numeric ID. `fullDatabaseId` is the same value as a string.
A `PullRequestReviewThread` ID ends in `<PR number>/<first comment id>`, since Forgejo finds a code
comment only through its pull request; `node(id:)` reads that pull request's reviews again to find the
thread. T3 Code pages a thread past its first 10 comments this way (`ConversationThreadComments`), and
its pull request watch drops every remark when that read fails. The gateway's thread IDs before 0.7.7
name no pull request, and read as null. A `PullRequestReviewComment` ID identifies its node within a
response, but `node(id:)` returns null for it.
A review thread's `viewerCanResolve` and `viewerCanUnresolve` follow Forgejo's `CanMarkConversation`:
the PR's author or a repository writer. Forgejo also lets an official reviewer without write access
resolve a conversation; the gateway reports `false` for them, since it can't tell cheaply.

The `viewerCan*` flags are hints for a client's buttons; Forgejo enforces every action. In an
archived repository every write flag is false, as on GitHub and in Forgejo's web UI. Forgejo v15's API
still accepts most of these writes there (only comment create and edit answer 423). Editing,
closing and reopening a PR or a comment, and resolving a conversation, need write access to Forgejo's
pull request or issue unit, but its API reports only code access (`permissions.push`). The gateway
uses code access for both (Kell, 2026-11-02, rather than rebuilding Forgejo's team and collaborator
rules from extra reads). That is exact for owners, admins, collaborators and personal repositories;
in an organization repository where a team grants different access to code and pull requests, a flag
can be wrong either way.

Auto-merge flags follow Forgejo's merge check. They are false in an archived repository, need code
write access as the request's token allows it, and ask the base branch's `user_can_merge`, which
reflects a merge allowlist; only code writers can join one. If the base branch is deleted, write
access decides. Two cases the gateway can't see, so a flag can be wrong (Kell, 2026-11-02):

- A user on the allowlist who later lost write access may still merge, schedule a merge or cancel
  one, but reads as a token limited to other repositories, which may not. Both report no code write and `user_can_merge: true`; the
  gateway answers `false` for both.
- After the base branch is deleted, a protection rule can still match its name. The gateway reads
  no rules here, for any viewer, so it answers by write access alone.

A review thread's `originalLine` is the line the reviewer commented on, read from the end of the
comment's diff hunk. For a new-side comment, Forgejo's own `position` is the line in the commit that
last changed it, which differs once later commits move the line; an old-side position is the line
the reviewer chose. `line` is the same value while the PR's head is still the
commit the thread's review was made on, and null after a push: Forgejo's API doesn't say whether the
push moved or deleted the line. GitHub would still give a current line for a thread whose line
survived the push. Without a hunk (Forgejo's `CODE_COMMENT_LINES = 0`), a new-side thread's lines
are null; an old-side thread keeps its position, the line the reviewer chose.

Forgejo sets a pending review's commit to the head at submit time and doesn't update its comments'
hunks (`models/issues/review.go`). A review started before a push and submitted after it therefore
reads as current, and its threads keep their old line; only Forgejo's unexposed `Invalidated` flag
would tell (Kell, 2026-11-02).

## 8. Web URLs (v1.1)

**Decision:** every pull request web URL the gateway or the shim emits uses GitHub's layout,
`{web base}/{o}/{r}/pull/{n}`, not Forgejo's `/pulls/{n}`. That covers GraphQL `PullRequest.url`, REST
`html_url`, `pr list --json url`, and URLs derived from a PR (`#issuecomment-…`, `#discussion_r…`, and
`/files`). Other web URLs (issues, commits, runs, repos) keep Forgejo's paths; they already match GitHub's.
One exception: the wrapper's own `--web` commands give Forgejo's `/pulls/{n}`, a page that opens without a
redirect in a client-only install.

The gateway answers `GET /{o}/{r}/pull/{n}{rest}` with `301 Location: /{o}/{r}/pulls/{n}{rest}`, keeping
the query and fragment. The deployment's proxy routes that path pattern to the gateway (G5), so every
emitted link opens.

**Evidence** (live client probe, 2026-11-01):
- ChatGPT 22943 on a Forgejo remote received `pr list` output with `…/pulls/1`. It found the PR, then
  ignored it: no GraphQL followed, and no PR showed.
- With `…/pull/1`, the same app immediately sent all six of its GraphQL documents to
  `--hostname <forge>`. The bundle parses PR URLs with `\/pull\/(\d+)`.
- Forgejo has no `/pull/{n}` route: Codeberg (Forgejo 16) returns 404 for it and 200 for `/pulls/{n}`.

This replaces DESIGN.md's earlier "emit what Forgejo actually serves" rule for PR URLs.

## 9. Bodies (`bodyHTML`)

`bodyHTML` on pull requests, issue comments and review comments is the body rendered as
GitHub-flavoured Markdown, then sanitized, as GitHub serves it. Rendering happens in the gateway
(`crates/fga-core/src/map/markdown.rs`), so it costs no Forgejo request.

- **Rendering:** comrak, with GFM's tables, task lists, strikethrough, autolinks and fenced code
  (`<pre lang="…">`). A single newline is a line break, as in GitHub comments. Raw HTML in a body
  passes to the sanitizer, which decides what stays.
- **Sanitizing:** ammonia, with an allowlist close to GitHub's: headings, paragraphs, lists, tables,
  links, images, code, quotes, `details`/`summary`, and inline tags such as `kbd`, `sub` and `sup`.
  No `script`, `style`, `iframe`, `object`, `embed`, `form`, `base` or `meta`; no event handlers,
  `style`, `class`, `id`, `name` or `target` attributes; no comments. Links keep only `http`, `https`,
  `mailto` and relative URLs, and get `rel="nofollow noopener noreferrer"`. Images keep their
  source only when it is written out as `http://` or `https://` and has the forge's own origin
  (`FGA_PUBLIC_URL`'s scheme, host and port), in its parsed form; any other image keeps its `alt`
  and loses its `src`. An image loads by itself as soon as the client shows the body, with the
  viewer's cookies for its host, and the gateway can't know the client's own origin: a source
  elsewhere could be the client's own API, a service on the viewer's network or a tracker.
  `https:/path` and the like resolve against the client's page, so they don't count as the forge's.
  Without a public URL, no image keeps its source. Every `<input>` becomes a checkbox, as a task
  list item's is.
- **Limits:** the sanitizer's work grows with how deeply elements nest, so a body is shown as escaped
  paragraphs instead when it is over 64 KiB or its Markdown nests more than 64 levels deep, its raw
  HTML is shown as text when it holds more than 256 tags, and its tables are read as text when its
  pipes and lines could make more than 20,000 cells (short rows are filled out to the header's
  width). Rendered HTML over 256 KiB is shown as escaped paragraphs, because the sanitizer's time
  grows faster than its input in some shapes. One request has a 1 MiB budget for this work: each
  body it parses draws its length plus 4 bytes for every node of its parsed tree (a short sparse
  table parses into thousands of cells), and then the size of the HTML rendered from it, whether or
  not that HTML is shown. The body that runs the budget out comes back as escaped paragraphs, and
  so does every body after it, without being parsed. A body over 64 KiB draws nothing, since it
  isn't parsed.

**Differences from GitHub:** `#123` and `@user` aren't linked, headings get no anchors, footnotes
and emoji shortcodes (`:tada:`) aren't rendered, and `cite` attributes are dropped. Images hosted
anywhere but the forge don't show, where GitHub would fetch them through its image proxy. A
relative image source, such as a Forgejo attachment's `/attachments/…`, is dropped too, because the
client would resolve it against its own origin.

## 10. Head branch (`headRefName`, `headRepository`)

Forgejo's `head.label` holds the head branch's name, and `head.ref` holds it too only while the
branch exists. For an AGit PR, a deleted branch or a deleted fork, `head.ref` is `refs/pull/N/head`
(`services/convert/pull.go:106-110,165-231`). While the branch exists, `head.sha` is its tip, which
need not be the PR's head: the PR's own ref `refs/pull/N/head` in the base repository is.

| GitHub | Forgejo |
|---|---|
| `headRefName` | `head.label`, or `head.ref` for an AGit PR (empty label): always Forgejo's own name |
| `headRepositoryOwner` | `head.repo.owner`; null only for a deleted fork |
| `headRepository` | `head.repo`, but null unless the PR is open and unmerged, `head.ref` equals a non-empty `head.label` that doesn't start with `refs/`, **and** `head.sha` equals the commit of `refs/pull/N/head` (`GET repos/{o}/{r}/git/refs/pull/{n}/head`; unreadable counts as different) |
| `isCrossRepository` | true when `head.repo` differs from the base or is null (a deleted fork); for an open same-repository PR, false only when `headRepository` is reported, i.e. the branch is the PR's head; false for a closed or merged same-repository PR, as on GitHub |

**A deliberate difference from GitHub.** GitHub keeps `headRepository` when the head branch is
deleted and nulls it only for a deleted fork. `gh pr checkout` reads `headRepository` alone to
choose what to fetch: with one it fetches `refs/heads/{headRefName}`, without one `refs/pull/N/head`
from the base. So the gateway reports a head repository only when that branch is the PR's head and
stays so. An open PR moves with its branch: a push to it updates the PR. A closed or merged PR's
branch can move, or be deleted and created again, at any time, even between the gateway's answer
and gh's fetch, so only its own ref is offered. A PR reopened through Forgejo's API keeps its old
`refs/pull/N/head` while the branch may have moved, so even an open PR is checked against its ref.
The owner stays as GitHub reports it, which keeps gh's `owner:branch` labels and current-branch
matching.

**`isCrossRepository` follows the same test for an open PR.** `gh pr close -d` and `gh pr merge -d`
delete the head branch in the base repository when it's false (`close.go:150-157`,
`merge.go:519,592`). An open same-repository PR whose branch isn't the PR's head would have gh
delete whatever branch now carries the name: an AGit PR's `refs/pull/N/head`, or a branch deleted
and created again for other work. So such a PR counts as cross-repository, and gh leaves the branch
alone. Before Forgejo has caught up after a push, this errs toward keeping the branch. gh deletes no
remote branch for a closed or merged PR: `pr close` stops at one (`close.go:77-83`), and `pr merge`
skips the remote branch of one already merged (`merge.go:523`). So a closed or merged
same-repository PR is not cross-repository, as on GitHub, and `gh pr list` shows its branch without
an owner.

`headRefName` is Forgejo's own name. A made-up name could equal a real branch's, and gh's branch
finder (`gh pr checkout {branch}`) would then take one PR for the other. A branch named like a ref is
the one exception: a name starting with `refs/`, or with `heads/`, `tags/` or `remotes/`, which git
completes with only `refs/`. Such a branch counts as gone, so gh fetches the PR's own ref into a local
ref named by `headRefName`, and git reads `refs/heads/main` or `heads/main` there as the user's own
`main`, replacing it, unpushed commits and all, under `gh pr checkout --force`. So such a PR shows its
own ref, `refs/pull/N/head`, as an AGit PR does; no local branch can have that name, and it can't be
taken for another PR. `gh pr list --head` finds it by either name. REST `head.ref`, which Claude
desktop reads, keeps Forgejo's name.

**What `gh pr checkout` does for an AGit PR** (gh 2.103.3, pinned by `agit_checkout.rs`): it fetches
`refs/pull/N/head` from the base remote into the raw ref `refs/pull/N/head`, and checks that out. It
exits 0 with HEAD on the PR's head commit, **detached**: no local branch is made. The repository is
left with the ref `refs/pull/N/head`, and with `branch.refs/pull/N/head.remote`, `.pushremote` and
`.merge` in its config, which gh writes as it would for a branch. To work on the PR, make a branch
from there (`git switch -c topic`).

If the local branch already holds commits on top of the PR's head, gh keeps them: it merges the
fetched head with `--ff-only`, which leaves a branch that is ahead where it is. gh does the same
against GitHub, on either fetch path, so the gateway doesn't change it.

**The wrapper's built-in `gh pr checkout`**, which a PR URL, `--recurse-submodules`, a captured run
(`gh-forgejo-shim gh …`) and every checkout on a non-Unix build still take, makes gh's choices from
Forgejo's PR. A PR URL's repository wins over `-R`, as in gh's finder. It fetches from the remote
whose URL names the base repository (gh's `FindByRepo`), so in a fork's clone that is `upstream`,
not `origin`, and from the base's clone URL when no remote names it. Unlike gh, only the URL git
fetches from counts: the first `remote.<name>.url`, after `insteadOf`, never a push URL or a later
`url` (see the residues). It fetches the head branch by name only for an open PR whose head is that
branch in the base repository, and otherwise `refs/pull/N/head`: a fork's branch name, fetched from
the base, would be the base's branch of that name. Unlike gh, it fetches with an empty `--refmap`,
so the remote's configured fetch mapping doesn't also apply (see the residues). Unlike gh, the
fetched commit must be the PR's head as Forgejo reports it: `head.sha` for a branch fetched by name,
and for `refs/pull/N/head` that ref's commit (`GET repos/{o}/{r}/git/refs/pull/{n}/head`, or
`head.sha` if it can't be read), since `head.sha` follows a branch that may have moved on after the
PR closed. Otherwise the checkout fails before any branch moves, naming where git fetched from and
both commits, and saying so when it couldn't read the PR's own ref. That catches a mirror, however
git reaches it, that serves an older copy. Only then does a branch fetched by name from a remote
move its remote-tracking branch, as gh's fetch does, so `git status` doesn't count its commits as
unpushed after a fast-forward. The checkout and fast-forward then use the commit the check verified,
not `FETCH_HEAD`, which another fetch could rewrite meanwhile. Without `--branch` it names the local
branch after the head branch, with the head owner in front when that name is the base's default
branch, so a fork's `main` lands on `fork/main`. An existing local branch then moves only by `git
merge --ff-only`, as gh's does. When the branch has commits of its own, the checkout fails before
switching to it, so the user stays on their branch, as gh's refused fetch leaves them; `--force`
resets it. A head named like a ref, or `@`, checks out detached. Unlike gh, it compares the default
branch's name without case, and where git records that the filesystem ignores case
(`core.ignorecase`), it refuses a local branch whose name matches an existing one's only without
case.

**Residues:**

- **A force-push just before checkout.** For an open PR, Forgejo updates `refs/pull/N/head` after a
  push, in a queue. Between the push and that update, the branch tip and the PR's ref differ, so the
  gateway reports no head repository, and gh fetches the PR's ref, which is about to move. If the
  push lands just after the gateway's answer, gh fetches the branch by name and gets the new tip.
  Against GitHub, gh fetches an open PR's branch by name too and gets whatever it holds then.
- **A local branch named `refs/pull/N/head`.** gh fetches an AGit or ref-named PR into the ref
  `refs/pull/N/head`, then checks out that name. If the user's repository also has a branch with that
  literal name (`refs/heads/refs/pull/N/head`), git warns that the name is ambiguous and checks out
  the branch instead, leaving it as it was.
- **A fork's branch named as one of the user's own.** gh adds the owner only to a head named as the
  base's default branch (`checkout.go`'s `cmdsForMissingRemote`). A fork's PR from `develop`
  checks out to the user's `develop`. Without `--force`, that fails when `develop` has commits of
  its own, and otherwise fast-forwards it onto the fork's commits. `--force` resets it to the PR,
  unpushed commits and all, whatever remote it tracks. gh does the same against GitHub, and the
  built-in path follows it.
- **A fetch mapping into a local branch.** When git fetches a branch named on the command line,
  it also updates whatever the remote's configured mapping names for it. gh fetches a
  same-repository PR's branch as `+refs/heads/<name>:refs/remotes/<remote>/<name>`, with no
  `--refmap`. So with `remote.origin.fetch=+refs/heads/feature:refs/heads/feature`, or a mirror's
  `+refs/heads/*:refs/heads/*`, gh resets the user's `feature` to the forge's, unpushed commits and
  all, and its `--ff-only` merge then passes (pinned by `agit_checkout.rs`). gh does the same against
  GitHub. The built-in path passes `--refmap=` and keeps the branch.
- **A remote that fetches from one place and pushes to the forge.** gh takes a remote's
  repository from its fetch URL, or from its push URL when the fetch URL names none, such as a
  local path. It then fetches from that remote by name. So when `origin` fetches from a local
  mirror or cache and pushes to the forge (`remote.origin.pushurl`, or a second
  `remote.origin.url`), gh checks out the mirror's tip of the PR's branch, which may be older, and
  exits 0 (pinned by `agit_checkout.rs`). gh does the same against GitHub. The built-in path skips
  such a remote and fetches from the base's clone URL. An `insteadOf` rule can still send that
  fetch to the mirror; the built-in path then refuses the checkout when the mirror's commit isn't
  the PR's head. It also refuses when a push lands between Forgejo's answer and the fetch; running
  it again succeeds.
- **Branch names that differ only in case, on macOS.** For a PR with no head repository (closed, or
  its branch gone), gh fetches into the local branch of the head branch's name. On a filesystem that
  ignores case, as macOS's does by default, a PR from `Main` then writes the same file as the user's
  `main`, and `--force` replaces it. The gateway can't see local branch names to avoid it. The
  built-in path refuses such a branch name when `core.ignorecase` is true, which git sets at clone
  or init on such a filesystem, unless a branch of that exact name exists.

## 11. Files, review comments, comparisons and contents

These are what coding agents ask for when they read a pull request with gh, and what ChatGPT
desktop's PR-code tab reads to show the code. Where Forgejo has no data for a field, the gateway
returns GitHub's empty or null value, never an error.

**GraphQL.**

| GitHub | Forgejo |
|---|---|
| `PullRequest.files` | `GET pulls/{n}/files`, every page: `path`, `additions`, `deletions`; `changeType` from `status` (`changed`, Forgejo's word for a modification, is `MODIFIED`). `viewerViewedState` is always `UNVIEWED`: Forgejo keeps viewed files but doesn't serve them |
| `mergeCommit` | `merge_commit_sha` once merged, else null |
| `potentialMergeCommit` | always null: Forgejo makes a test merge but doesn't expose it |
| `closingIssuesReferences` | the issues the body's closing keywords name (`close`, `fix` and `resolve` in their forms, then `#N` or `owner/repo#N`), the references Forgejo closes on merge; at most 50. Pull requests and issues the viewer can't read are left out. `userLinkedOnly: true` lists none: Forgejo has no manual links. `orderBy` is ignored |
| `PullRequestReviewComment.path`, `diffHunk` | the comment's own |
| `line`, `originalLine` | the commented line as the reviewer saw it, from the comment's hunk (see the rule in `map/reviews.rs`); `line` is null once the comment is outdated |
| `outdated`, thread `isOutdated` | true once the PR's head is no longer the commit the review was made on. Forgejo's API doesn't say whether a push touched the line, so any later push makes it outdated |
| `commit`, `originalCommit` | the review's commit |
| `startLine`, `originalStartLine`, thread `startDiffSide` | null: a Forgejo comment covers one line |
| `subjectType` | `LINE` |
| thread `isCollapsed`, `resolvedBy` | resolved, and who resolved it |
| `Repository.object(expression:)` | `REV:PATH` is a `Blob` from `GET contents/{path}?ref=REV`; a bare `REV` is a `Commit`, resolved as a comparison's ends are (below); `HEAD` or an empty revision is the default branch. A missing path or revision is null, as on GitHub. A directory or a submodule is null too: the gateway serves no `Tree`. Look-ups by `oid` are null |
| `Blob.text` | the file's text, at most 1 MiB, with `isTruncated` past that. Null for a binary blob (one with a NUL byte or that isn't UTF-8) and when Forgejo sent no content |
| `Ref.compare(headRef:)` `behindBy` | only a pull request's `baseRef` against its own `refs/pull/N/head`: the base branch's commits the head lacks, counted by Forgejo's `commits?sha={base}&not={head}` (`X-Total-Count`) without listing them. The head is the commit of `refs/pull/N/head`, which can differ from the head branch's tip. Any other ref, or another pull request's, is null: a comparison the client chose would let one document make Forgejo walk any history, once per alias. Each count walks the history between the two commits, so one request counts at most 4 distinct pairs (`MAX_REQUEST_COMMIT_COUNTS`) and reads the rest as null |
| `PullRequest.headRef` | the head branch, while `headRepository` would show it (an open PR whose branch tip is the PR's head); else null |
| `Commit.parents` | the parents Forgejo lists with a pull request's commits, or with `Repository.object`'s. A commit read without them (a merge commit, or a parent itself) is an error, not another read: nested `parents` would otherwise cost one request per commit of history. A parent's `statusCheckRollup` is an error too: each distinct parent would be another status read for one selection |
| `comments(orderBy: {field: UPDATED_AT})` | by `updated_at` as a time, not as text (Forgejo writes the server's own offset, which moves with daylight saving), falling back to `created_at` |
| `IssueComment.lastEditedAt` | `updated_at` when it differs from `created_at`, else null |
| `PullRequestReview.lastEditedAt` | null: Forgejo's review `updated_at` also moves on a dismissal or a change to its code comments |
| `PullRequestReviewComment.lastEditedAt` | null: Forgejo moves a code comment's `updated_at` when its text is edited and also when a push marks its line changed, and its API doesn't say which. No head commit tells them apart, since a pending review's comment can be marked before the review is submitted on the new head, and a force-push can bring the head back |
| `PullRequestReviewComment.isMinimized` | false: Forgejo can't hide a comment |
| `PullRequest.latestOpinionatedReviews` | each reviewer's latest approval, rejection or dismissed review, which a later comment doesn't replace. `writersOnly: true` keeps Forgejo's `official` reviews |
| `PullRequest.statusCheckRollup` | the head commit's, as `commits(last: 1)` reads it |
| `GitActor.avatarUrl` | the avatar of the account Forgejo matched to the email, else Forgejo's default avatar |
| `viewerDidAuthor` | the viewer wrote the pull request |
| `viewerCanUpdateBranch` | false: the gateway doesn't serve `updatePullRequestBranch` |
| `Repository.autoMergeAllowed` | true: Forgejo has no switch for it, and anyone who may merge can schedule a merge |
| `Team.combinedSlug`, `avatarUrl` | `org/team`; null, as Forgejo teams have no avatar |
| `PullRequest.stack`, `stackEntry` | null: Forgejo has no stacked pull requests |
| `PullRequest.isInMergeQueue`, `mergeQueueEntry` | Forgejo has no merge queue, so `isInMergeQueue` is false and `mergeQueueEntry` is null |
| `timelineItems(itemTypes:)` | merge queue events, always none, since Forgejo has no merge queue; and `REVIEW_DISMISSED_EVENT`, from the timeline's `dismiss_review` events, oldest first. A dismissal's `dismissalMessage` is the event's text (null when empty), and its `review` is the review `reviews` lists under the same `id`, null once Forgejo no longer lists it. A page of dismissals names `first` or `last`, of at most 100, and takes no `since` or `skip`. Without `read:issue` the pull request reads as having none. Any other kind, or no `itemTypes` (absent or empty), is an error rather than an empty timeline the pull request may not have |
| `Issue.timelineItems(itemTypes:)` | the issue's timeline: `close` and `reopen`; `label` (body `1` adds, empty removes; a deleted label's event is left out); `assignees` (`removed_assignee` unassigns); `change_title`; `issue_ref`, `pull_ref` and `comment_ref` as `CrossReferencedEvent`, whose `source` is the issue or PR read under the caller's token, a null node when it can't be read. Those eight kinds only: any other, or none named, is an error. A page names `first` or `last`, of at most 100 |
| `Issue.reactionGroups`, `IssueComment.reactionGroups` | Forgejo's reactions (`issues/{n}/reactions`, `issues/comments/{id}/reactions`) in GitHub's eight groups, with `reactors` and `viewerHasReacted`. Reactions GitHub has no content for are left out. One request reads at most 250 reaction lists or reference sources (`MAX_REQUEST_ITEM_READS`), eight at a time, and the rest read as null |
| `Issue.viewerCanUpdate`, `viewerCanClose`, `viewerCanReopen` | the viewer wrote the issue or may push to the repository, which isn't archived |

**REST.** Each route reads everything from Forgejo, then pages it as GitHub does: `per_page` (30
unless asked, at most 100), `page`, and a `Link` header when there is more than one page, which
`gh api --paginate` follows. A comparison isn't paged yet: it comes whole on the first page (#262).

| Route | From Forgejo | Differences |
|---|---|---|
| `pulls/{n}/comments` | every listed review (not review requests, not others' pending reviews) and each one's comments, oldest first | `line`, `original_line` and `side` as above. `position` and `original_position`, GitHub's offsets into the diff, are null. `commit_id` and `original_commit_id` are the review's commit. `in_reply_to_id` points a later comment at the first comment of its conversation (one review's comments on the same path and line); the first has none |
| `pulls/{n}/reviews` | the same listed reviews, oldest first | `submitted_at` is null for a pending review |
| `pulls/{n}/files` | `pulls/{n}/files` and the PR's diff | `patch` is the file's hunks from `pulls/{n}.diff`; a binary file or a pure rename has none. `sha` is null: Forgejo gives no blob SHA per file. `status` uses GitHub's words (`removed`, `modified`) |
| `pulls/{n}/commits` | `pulls/{n}/commits` | oldest first, as on GitHub; Forgejo lists newest first |
| `issues/{n}/comments` | `issues/{n}/comments` | none |
| `pulls/{n}` with `Accept: …diff` or `…patch` | `pulls/{n}.diff`, `pulls/{n}.patch` | none (`gh pr diff`, `gh pr diff --patch`) |
| `compare/{base}...{head}` | each end's commit, the comparison of the two commits and the reverse comparison for `behind_by`, and `git/commits` for the merge base. An end is a SHA, branch or tag; one with a slash (`feature/topic`) is read from `commits?sha=`, which can't take it out of the repository's path, and one without from `git/commits` | Forgejo names no merge base. The gateway takes it from the compared commits' parents: the one outside the comparison that every other such parent is an ancestor of, proven with further comparisons when merges leave several. If no single parent is (a criss-cross merge), more than 20 parents are candidates, Forgejo cut the commit list short, or the two share no history, the comparison is a 404 rather than a guess. Files, their line counts and patches come from the pull request with the same head and merge base when there is one, as for ChatGPT's PR tab. Without one, files carry only their status, with zero counts and no patch. Two-dot comparisons are a 404, as on GitHub. So is an end git wouldn't accept as a ref name (`..`, a part starting with `.`, a backslash or a control character, also once percent-decoded), which is never sent to Forgejo. GitHub also takes `owner:branch`, `REV~N` and `REV^`; the gateway doesn't serve them |
| `compare/…` with `Accept: …diff` or `…patch` | the matching pull request's diff or patch | Forgejo's API serves no other comparison's diff, so one that is no pull request's is a 422 |
| `contents/{path}?ref=` | `contents/{path}` | a file's base64 `content` up to 1 MiB; past that, `content` is empty and `encoding` is `none`, as on GitHub. With `Accept: application/vnd.github.object+json` a directory is one object with `entries`; with `…raw` a file is its bytes (`raw/{path}`). `url` points at the gateway; `git_url` is null, as the gateway serves no `git/blobs` |

## Open items to verify against the live twin (G2/G3)

1. ~~Forgejo "checking" vs "conflict"~~: **resolved v1**. Not distinguishable; see §2.
2. ~~Actions status context format~~: **verified 2026-10-30** on the twin, for example `ci / lint (push)`.
   The history keeps several rows per context, and `target_url` is relative
   (`/dirtydishes/gfj-oracle/actions/runs/5/jobs/1`).
3. **Skipped-job reporting** in Forgejo Actions.
4. **Scheduled auto-merge discoverability** (`autoMergeRequest`).
5. ~~GitHub's exact head-mismatch error text~~: **confirmed**, see §6.
6. **`reviewDecision` null rule**, compared against the GitHub twin with and without branch protection.
