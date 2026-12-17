#!/usr/bin/env bash
# Find the latest gh release and stable Forgejo image for the weekly upstream run, then write
# E2E_GH_VERSION and E2E_FORGEJO_IMAGE to $GITHUB_ENV and a summary to $GITHUB_STEP_SUMMARY.
#
# Each network lookup gets five retries, 30 seconds apart, so a brief outage at GitHub or
# Codeberg doesn't cost a week of coverage. When the retries run out, the error names the
# service and the lookup; it never prints a command line, so tokens stay out of the log.
set -euo pipefail

retries=5
delay=30

# retry SERVICE OPERATION COMMAND...
# Prints COMMAND's output only once it succeeds, so a failed attempt's partial output never
# becomes a version.
retry() {
  local service="$1" operation="$2" attempt=1 attempts=$((retries + 1)) out
  shift 2
  while true; do
    if out="$("$@")"; then
      printf '%s\n' "$out"
      return 0
    fi
    if [ "$attempt" -ge "$attempts" ]; then
      echo "::error::$service: $operation failed after $attempts attempts" >&2
      return 1
    fi
    echo "$service: $operation failed (attempt $attempt of $attempts); retrying in ${delay}s" >&2
    sleep "$delay"
    attempt=$((attempt + 1))
  done
}

registry='https://codeberg.org/v2'

# GitHub's latest release skips drafts and prereleases.
latest_gh_tag() {
  gh api repos/cli/cli/releases/latest --jq .tag_name
}

registry_token() {
  curl -fsS "$registry/token?service=container_registry&scope=repository:forgejo/forgejo:pull" |
    # Validate one RFC 6750 bearer token before Bash can strip NULs or trailing newlines.
    jq -ser 'select(length == 1) | .[0].token | strings |
      select(test("^[A-Za-z0-9._~+/-]+=*\\z"))' 2>/dev/null
}

# The header goes in on stdin, so the token never appears in a process listing.
forgejo_tags() {
  curl -fsS -H @- "$registry/forgejo/forgejo/tags/list?n=10000" \
    <<<"Authorization: Bearer $token" | jq -er '.tags[]'
}

gh_tag="$(retry GitHub 'find the latest gh release' latest_gh_tag)"
gh_version="${gh_tag#v}"
[[ "$gh_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "unexpected gh tag: $gh_tag" >&2; exit 1; }

token="$(retry 'Codeberg registry' 'get a pull token' registry_token)"
# Actions hides the token in any later log line.
echo "::add-mask::$token"

# Forgejo's registry tags each stable release X.Y.Z; release candidates and rootless images
# carry a suffix.
tags="$(retry 'Codeberg registry' 'list Forgejo image tags' forgejo_tags)"
forgejo_version="$(printf '%s\n' "$tags" | { grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' || true; } |
  sort -V | tail -n 1)"
[ -n "$forgejo_version" ] || { echo 'no stable Forgejo tag found' >&2; exit 1; }

forgejo_image="codeberg.org/forgejo/forgejo:$forgejo_version"
retry 'Codeberg registry' "pull $forgejo_image" docker pull -q "$forgejo_image" >/dev/null
forgejo_digest="$(docker image inspect --format '{{index .RepoDigests 0}}' "$forgejo_image")"

{
  echo "E2E_GH_VERSION=$gh_version"
  echo "E2E_FORGEJO_IMAGE=$forgejo_image"
} >> "$GITHUB_ENV"
{
  echo '### Upstream versions under test'
  echo
  echo "- gh $gh_version"
  echo "- Forgejo $forgejo_version, \`$forgejo_digest\`"
} >> "$GITHUB_STEP_SUMMARY"
