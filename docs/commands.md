# Commands and output

The shim installs a durable management command named `gh-forgejo-shim` plus a shorter daily-use
alias named `gfj`. When you opt in, it can also place a user-local `gh` wrapper in front of the real
GitHub CLI. Real GitHub repositories still delegate to the real `gh`. In allowlisted Forgejo
repositories, the pull request, issue, run and API commands that coding tools use run the real `gh`
too, against a gateway the wrapper starts for the call; the shim's own code answers the rest of a
narrow set of repository, pull request, issue and check commands. The wrapper needs `gh` 2.103.3 or
newer ([Requirements](installation.md#requirements)).

This is not full `gh` emulation. It is compatibility glue for the `gh` calls and repository probes
that GitHub-style development tools commonly use.

## Routed commands

Only commands in allowlisted Forgejo repositories are routed. Everything else delegates to the real GitHub CLI unchanged.

These run the real `gh`, against a gateway the wrapper starts for the call, with the flags the gateway serves:

```sh
gh pr view | checks | list | create | comment | edit | merge | ready | close | reopen | checkout
gh issue list | view | create | comment | edit
gh label list
gh run list | view
gh api
gh auth token | status
```

With any other flag, those commands, and these, are answered by the shim's own code:

```sh
gh pr diff | status
gh repo view
```

gh's short forms (`pr co`, `pr new`, `issue ls`, `issue new`, `label ls`) are routed too.

Unsupported commands and unsupported flags fail explicitly when routed, or delegate to the real `gh` when they are outside the shimmed Forgejo surface.

## Pull requests

`gh pr create` and `gh pr new` support the common flags coding tools tend to use:

```text
--title/-t
--body/-b
--body-file/-F
--base/-B
--head/-H
--repo/-R
--json
--fill
--fill-first
--fill-verbose
--web/-w
--draft/-d
```

GitHub-only metadata flags such as reviewers, labels, assignees, projects, milestones, templates, recover, and maintainer-edit controls fail with a Forgejo-specific error.

By default, `gh pr create` prints the created pull request's URL.

Pull request URLs use GitHub's `/pull/<number>` layout;
[Pull request links](pull-request-links.md) explains why and has the redirect for the forge's
reverse proxy.

`gh pr list` runs the real `gh`, and the gateway applies its filters, including state, limit, head, base, author, assignee and label. `--search` takes GitHub's query syntax, and qualifiers that Forgejo has no equivalent for aren't applied.

`gh pr view` and `gh pr status` return successfully when the current branch has no open PR. For JSON output, `gh pr view --json ...` returns `{}`, and `gh pr status --json ...` returns the GitHub CLI status envelope with `"currentBranch": null`.

`gh pr diff` supports pull number or branch resolution, `--repo`, `--web`, `--name-only`, `--patch`, `--color`, and `--exclude`.

`gh pr edit` supports `--title`, `--body`, `--add-label` and `--remove-label`. Labels are
described under [Labels](#labels).

`gh pr comment` supports pull number or branch resolution, `--repo`, `--body`, `--body-file`, and `--web`.

`gh pr checkout` supports pull number or branch resolution, `--repo`, `--branch`, `--detach`, `--force`, and `--recurse-submodules`.

## Checks and statuses

When `statusCheckRollup` is requested, the shim fetches Forgejo commit statuses for the pull request head SHA and maps them into GitHub-style status context objects.

The same Forgejo status data powers:

```sh
gh pr checks
gh pr checks --json bucket,completedAt,conclusion,description,detailsUrl,link,name,startedAt,state,workflow
```

Forgejo status states are normalized into `pass`, `fail`, or `pending` buckets. When Forgejo returns repeated updates for the same context, the latest status per context is shown.

## Issues

`gh issue create` and `gh issue new` support:

```text
--title/-t
--body/-b
--body-file/-F
--repo/-R
--web/-w
--assignee/-a
--label/-l
--milestone/-m
```

Labels are resolved to Forgejo label IDs before issue creation. Milestones are passed through as numeric IDs.

`gh issue list` supports:

```text
--json
--repo/-R
--jq/-q
--template/-t
--state/-s
--limit/-L
--label/-l
--search/-S
--author/-A
--assignee/-a
--mention
--milestone/-m
--web/-w
```

`gh issue view` supports issue numbers or URLs, JSON output, repo selection, `--jq`, `--template`, `--comments`, and `--web`.

## Labels

`gh pr edit` and `gh issue edit` add and remove labels with `--add-label` and `--remove-label`.
`gh issue edit` takes only those two flags and `--repo`, and one or more issue numbers; its other
flags aren't served yet ([#365](https://github.com/dirtydishes/gh-forgejo-shim/issues/365)).

`gh label list` supports `--search`, `--sort`, `--order`, `--limit`, `--json` and `--jq`. Its JSON
fields are `id`, `name`, `color` and `description`; Forgejo has no `createdAt`, `updatedAt` or
`isDefault` for a label, and asking for one fails. `--sort created` follows the order Forgejo
created the labels in. `--search` matches a name or description and keeps the `--sort` order,
where GitHub sorts by best match.

Forgejo labels differ from GitHub's in two ways:

- **Organization labels.** A repository owned by an organization can use the organization's
  labels as well as its own. `gh label list` lists both, and `--add-label` accepts either. When a
  repository label and an organization label share a name, gh picks the repository's. Without
  the token's `read:organization` scope, the organization's labels are missing, and removing a
  label is refused: Forgejo could read the label as an organization label it can't check.
- **Scoped labels.** Forgejo can mark a label such as `kind/bug` as exclusive: adding it removes the
  issue's other `kind/…` labels. GitHub has nothing like it, so `gh` doesn't report the labels
  Forgejo removed.

`gh label create`, `edit`, `delete` and `clone`, and `gh pr create --label`, aren't served yet
([#364](https://github.com/dirtydishes/gh-forgejo-shim/issues/364),
[#365](https://github.com/dirtydishes/gh-forgejo-shim/issues/365)).

## API

Pass `--hostname <your forge host>` to every `gh api` call. The wrapper serves three endpoints:

- `gh api user`.
- `gh api rate_limit`, with `--jq` and `--include`.
- `gh api graphql` with one query as `-f query=…` and its variables as `-f` or `-F`. gh formats
  the reply with `--jq` or `--template`. With `--paginate`, gh sends the query again for each
  page, as on GitHub: the query takes an `$endCursor: String` variable, passes it as the paged
  connection's `after`, and selects `pageInfo { hasNextPage endCursor }` from that connection
  before any other. A query that asks for the same page twice stops with an error, where gh on
  GitHub would keep asking. `--slurp` wraps the pages in one array.

```sh
gh api graphql --hostname forge.example --paginate \
  -f owner=me -f name=project -F number=7 \
  -f query='query($owner: String!, $name: String!, $number: Int!, $endCursor: String) {
    repository(owner: $owner, name: $name) {
      pullRequest(number: $number) {
        reviewThreads(first: 50, after: $endCursor) {
          pageInfo { hasNextPage endCursor }
          nodes { path isResolved }
        }
      }
    }
  }' --jq '.data.repository.pullRequest.reviewThreads.nodes[].path'
```

Other endpoints, and `gh api graphql` with a mutation, a field read from a file or stdin
(`-F query=@file`, `-F n=@-`) or any other flag, fail with `"gh api" is not supported for Forgejo
host <host> yet` ([#189](https://github.com/dirtydishes/gh-forgejo-shim/issues/189)).

## JSON output

For `--json`, the shim emits GitHub-shaped subsets when Forgejo data is available.

Pull request fields:

```text
additions, deletions, number, title, state, isDraft, url,
headRefName, baseRefName, author, createdAt, updatedAt,
mergeable, mergeStateStatus, reviewDecision, reviewRequests,
statusCheckRollup
```

Check fields:

```text
bucket, completedAt, conclusion, description, detailsUrl, link,
name, startedAt, state, workflow
```

Issue fields:

```text
assignees, author, body, closed, closedAt,
closedByPullRequestsReferences, comments, createdAt, id, isPinned,
labels, milestone, number, projectCards, projectItems, reactionGroups,
state, stateReason, title, updatedAt, url
```

Repository fields:

```text
archivedAt, assignableUsers, codeOfConduct, contactLinks, createdAt,
defaultBranchRef, deleteBranchOnMerge, description, diskUsage, forkCount,
fundingLinks, hasDiscussionsEnabled, hasIssuesEnabled, hasProjectsEnabled,
hasWikiEnabled, homepageUrl, id, isArchived, isBlankIssuesEnabled,
isEmpty, isFork, isInOrganization, isMirror, isPrivate,
isSecurityPolicyEnabled, isTemplate, isUserConfigurationRepository,
issueTemplates, issues, labels, languages, latestRelease, licenseInfo,
mentionableUsers, mergeCommitAllowed, milestones, mirrorUrl, name,
nameWithOwner, openGraphImageUrl, owner, parent, primaryLanguage,
projects, projectsV2, pullRequestTemplates, pullRequests, pushedAt,
rebaseMergeAllowed, repositoryTopics, securityPolicyUrl,
squashMergeAllowed, sshUrl, stargazerCount, templateRepository,
updatedAt, url, usesCustomOpenGraphImage, viewerCanAdminister,
viewerDefaultCommitEmail, viewerDefaultMergeMethod, viewerHasStarred,
viewerPermission, viewerPossibleCommitEmails, viewerSubscription,
visibility, watchers
```

`gh pr status --json ...` follows the GitHub CLI status envelope:

```json
{
  "currentBranch": {
    "number": 7,
    "title": "Add Forgejo support",
    "url": "https://git.example.com/owner/repo/pull/7"
  },
  "createdBy": [],
  "needsReview": []
}
```
