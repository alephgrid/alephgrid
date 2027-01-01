#!/usr/bin/env bash
# Run CircleCI on demand (docs/CI.md). Nothing runs on push; this starts a pipeline.
#
#   tools/ci.sh check [--all] [branch]
#                                  the PR tier: build, Rust tests, clippy, licence notices,
#                                  test gate, Chromium browser journeys. Leaves out what the
#                                  changed files cannot break (docs/CI.md, "Scope"); --all runs
#                                  everything
#   tools/ci.sh scope   [branch]   show what check would run, and why; starts nothing
#   tools/ci.sh nightly [branch]   the nightly tier (also run by the CircleCI schedule): the PR
#                                  tier plus Firefox, WebKit, the install check, long property
#                                  and fuzz runs, repeated server suites, mutation testing
#                                  ("full" is the earlier name and still works)
#   tools/ci.sh windows [branch]   the native Windows build, tests and smoke test, nothing else
#   tools/ci.sh windows-release [branch]
#                                  the Windows part of a release: release build, zip, SBOM, and
#                                  installing the npm package, wheel and tools/install.ps1 from the
#                                  built files. Also the Windows tests, compiled without a cache
#                                  as in a release. Publishes nothing
#   tools/ci.sh sign-check [branch]
#                                  sign a throwaway file and image as a release does, verify them,
#                                  and print who the certificate names. Publishes nothing
#   tools/ci.sh tap-check [branch] install the public Homebrew formula on a Mac, and test and audit
#                                  it. Publishes nothing
#   tools/ci.sh windows-packages-check [branch]
#                                  install the public Windows release with the branch's Scoop and
#                                  winget files, use it and remove it. Publishes nothing
#   tools/ci.sh status [number]    the workflows of a pipeline (default: the latest)
#   tools/ci.sh release vX.Y.Z     build, test and package a release from tag vX.Y.Z (pushed);
#                                  publishes only after approval in CircleCI (docs/RELEASING.md).
#                                  vX.Y.Z-rc.N is a pre-release
#
# branch defaults to the current git branch, which must be pushed.
#
# Needs CIRCLECI_TOKEN (a personal API token: CircleCI → User settings → Personal API Tokens).
# Projects connected through CircleCI's GitHub OAuth app use the slug gh/alephgrid/alephgrid
# (the default). Projects connected through the CircleCI GitHub App need
#   CIRCLECI_PROJECT_SLUG=circleci/<organization id>/<project id>
#   CIRCLECI_DEFINITION_ID=<pipeline definition id>
# both shown under Project settings.

set -euo pipefail

API=https://circleci.com/api/v2
SLUG=${CIRCLECI_PROJECT_SLUG:-gh/alephgrid/alephgrid}
need() {
  : "${CIRCLECI_TOKEN:?set CIRCLECI_TOKEN to a CircleCI personal API token (see docs/CI.md)}"
  command -v jq >/dev/null || { echo "needs jq" >&2; exit 1; }
}

call() { # method path [json]
  curl -fsS -X "$1" "$API$2" -H "Circle-Token: $CIRCLECI_TOKEN" -H "Content-Type: application/json" ${3:+-d "$3"}
}

app_url() { # pipeline number
  case "$SLUG" in
    gh/*) echo "https://app.circleci.com/pipelines/github/${SLUG#gh/}/$1" ;;
    *) echo "https://app.circleci.com/pipelines/$SLUG/$1" ;;
  esac
}

# CircleCI reads the configuration only after it has answered. If it refuses it, no job ever starts, and
# nothing else says so.
refused() { # a pipeline as JSON; prints the reason
  [ "$(jq -r .state <<<"$1")" = errored ] || return 1
  echo "CircleCI refused the configuration, so nothing runs:"
  jq -r '.errors[].message' <<<"$1" | head -n 6
}

started() { # pipeline number; waits until CircleCI has read the configuration
  local pipeline
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    sleep 2
    pipeline=$(call GET "/project/$SLUG/pipeline/$1") || continue
    if refused "$pipeline" >&2; then exit 1; fi
    [ "$(jq -r .state <<<"$pipeline")" != created ] || return 0
  done
  echo "CircleCI has not read the configuration yet. Look again with: tools/ci.sh status $1" >&2
}

# ---- scope: what the PR tier runs for a change (docs/CI.md, "Scope"; tools/test-ci-scope.sh).
# From narrow to wide: docs, web, server, all. A change gets the widest scope of its files, and
# whatever no rule names is `all`: a mistake here may run too much, never too little.

rank() { case "$1" in docs) echo 0 ;; web) echo 1 ;; server) echo 2 ;; *) echo 3 ;; esac; }

scope_of_file() { # path from the repository root; the first rule that matches decides
  case "$1" in
    # Git quotes a name with unusual characters: do not guess.
    \"*) echo all ;;
    Cargo.*|*/Cargo.*|.cargo/*|*/.cargo/*|rust-toolchain*|*/rust-toolchain*) echo all ;;
    # Rust tests read these: the protocol drift check, the verifier's test vector, the sample.
    web/src/protocol.ts|web/src/verify/vector.json|docs/samples/*) echo all ;;
    crates/alephgrid-server/*) echo server ;;
    web/*) echo web ;;
    crates/*|vendor/*|tools/*|.circleci/*|.config/*) echo all ;;
    docs/*|plugins/*|.claude-plugin/*|*.md|LICENSE|NOTICE) echo docs ;;
    *) echo all ;;
  esac
}

scope_of_files() { # paths on stdin, one per line; prints "<scope> <reason>"
  local file scope widest=docs why=""
  while IFS= read -r file || [ -n "$file" ]; do
    [ -n "$file" ] || continue
    scope=$(scope_of_file "$file")
    if [ -z "$why" ] || [ "$(rank "$scope")" -gt "$(rank "$widest")" ]; then widest=$scope why=$file; fi
  done
  if [ -z "$why" ]; then echo "all no changed file found"; else echo "$widest because of $why"; fi
}

scope_of_commit() { # commit; compares it with its merge base with origin/main
  local base files
  base=$(git merge-base refs/remotes/origin/main "$1" 2>/dev/null) || { echo "all no merge base with origin/main"; return; }
  # Without renames a moved file counts under both names.
  files=$(git diff --name-only --no-renames "$base" "$1" --) || { echo "all the changed files are not known"; return; }
  scope_of_files <<<"$files"
}

scope_of_branch() { # a branch, as it is on origin
  if [ "$1" = main ]; then echo "all main is always checked in full"; return; fi
  git fetch --quiet origin "+refs/heads/main:refs/remotes/origin/main" "+refs/heads/$1:refs/remotes/origin/$1" ||
    { echo "all could not fetch main and $1 from origin"; return; }
  # A branch from before the scopes existed refuses the parameter.
  git show "refs/remotes/origin/$1:.circleci/config.yml" 2>/dev/null | grep '^  scope:' >/dev/null ||
    { echo "all the CI configuration of $1 has no scopes yet"; return; }
  scope_of_commit "refs/remotes/origin/$1"
}

case "${1:-}" in
  scope)
    found=$(scope_of_branch "${2:-$(git rev-parse --abbrev-ref HEAD)}")
    echo "Scope: ${found%% *} (${found#* })"
    ;;
  scope-of-files) # for tools/test-ci-scope.sh
    scope_of_files
    ;;
  verify-scope) # in CI: fail when the checked-out commit needs a wider scope than the one given
    given=${2:?usage: tools/ci.sh verify-scope SCOPE}
    # `rank` takes a name it does not know for `all`; here that would accept any change.
    case "$given" in docs|web|server|all) ;; *) echo "unknown scope $given" >&2; exit 2 ;; esac
    found=$(scope_of_commit HEAD)
    echo "This commit needs the scope ${found%% *} (${found#* }); this run has $given"
    [ "$(rank "${found%% *}")" -le "$(rank "$given")" ] || { echo "too little would run: use tools/ci.sh check --all" >&2; exit 1; }
    ;;
  check|pr|nightly|full|windows|windows-release|sign-check|tap-check|windows-packages-check)
    need
    command=$1; shift
    everything="" branch=""
    for a in "$@"; do
      case "$a" in
        --all) everything=1 ;;
        -*) echo "unknown option $a" >&2; exit 2 ;;
        *) branch=$a ;;
      esac
    done
    branch=${branch:-$(git rev-parse --abbrev-ref HEAD)}
    case "$command" in
      check|pr)
        if [ -n "$everything" ]; then found="all asked for with --all"; else found=$(scope_of_branch "$branch"); fi
        echo "Scope: ${found%% *} (${found#* })"
        params='{"run_check":true}'
        # `all` is the default of the parameter; older branches do not know it.
        [ "${found%% *}" = all ] || params=$(jq -nc --arg s "${found%% *}" '{run_check: true, scope: $s}')
        ;;
      windows) params='{"run_windows":true}' ;;
      windows-release) params='{"run_windows_release":true}' ;;
      sign-check) params='{"run_sign_check":true}' ;;
      tap-check) params='{"run_tap_check":true}' ;;
      windows-packages-check) params='{"run_windows_packages_check":true}' ;;
      *) params='{"run_nightly":true}' ;;
    esac
    if [ -n "${CIRCLECI_DEFINITION_ID:-}" ]; then
      body=$(jq -n --arg d "$CIRCLECI_DEFINITION_ID" --arg b "$branch" --argjson p "$params" \
        '{definition_id:$d, config:{branch:$b}, checkout:{branch:$b}, parameters:$p}')
      reply=$(call POST "/project/$SLUG/pipeline/run" "$body")
    else
      body=$(jq -n --arg b "$branch" --argjson p "$params" '{branch:$b, parameters:$p}')
      reply=$(call POST "/project/$SLUG/pipeline" "$body")
    fi
    number=$(jq -r '.number' <<<"$reply")
    echo "Started $command on $branch: pipeline $number"
    app_url "$number"
    started "$number"
    ;;
  release)
    need
    tag=${2:?usage: tools/ci.sh release vX.Y.Z or vX.Y.Z-rc.N}
    [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]] || { echo "a release tag looks like v0.1.0, or v0.1.0-rc.1 for a pre-release" >&2; exit 2; }
    # Release exactly the commit this checkout tagged: the tag on origin must name the same
    # commit as the local tag, and that commit must be on main. CircleCI builds (and runs
    # the release config of) whatever the remote tag names when it starts.
    # An annotated tag is listed twice; "^{}" is the commit it names.
    remote_commit=$(git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" | awk '{c=$1} /\^\{\}$/{p=$1} END{print (p ? p : c)}')
    [ -n "$remote_commit" ] || { echo "tag $tag is not on origin; push it first (docs/RELEASING.md)" >&2; exit 1; }
    local_commit=$(git rev-parse --verify --quiet "$tag^{commit}") || { echo "tag $tag is not in this checkout; git fetch --tags" >&2; exit 1; }
    [ "$remote_commit" = "$local_commit" ] || { echo "tag $tag on origin is $remote_commit, here it is $local_commit: not releasing" >&2; exit 1; }
    git fetch --quiet origin main
    git merge-base --is-ancestor "$local_commit" origin/main || { echo "tag $tag ($local_commit) is not on main: not releasing" >&2; exit 1; }
    echo "Releasing $tag at $local_commit"
    params=$(jq -n --arg v "${tag#v}" '{run_release: true, release_version: $v}')
    if [ -n "${CIRCLECI_DEFINITION_ID:-}" ]; then
      body=$(jq -n --arg d "$CIRCLECI_DEFINITION_ID" --arg t "$tag" --argjson p "$params" '{definition_id:$d, config:{tag:$t}, checkout:{tag:$t}, parameters:$p}')
      reply=$(call POST "/project/$SLUG/pipeline/run" "$body")
    else
      body=$(jq -n --arg t "$tag" --argjson p "$params" '{tag:$t, parameters:$p}')
      reply=$(call POST "/project/$SLUG/pipeline" "$body")
    fi
    number=$(jq -r '.number' <<<"$reply")
    echo "Started release $tag: pipeline $number. Approve \"approve-publish\" there once the draft release looks right."
    app_url "$number"
    started "$number"
    ;;
  status)
    need
    if [ -n "${2:-}" ]; then
      pipeline=$(call GET "/project/$SLUG/pipeline/$2")
    else
      pipeline=$(call GET "/project/$SLUG/pipeline" | jq '.items[0]')
    fi
    id=$(jq -r '.id' <<<"$pipeline"); number=$(jq -r '.number' <<<"$pipeline")
    echo "Pipeline $number"
    refused "$pipeline" || call GET "/pipeline/$id/workflow" | jq -r '.items[] | "  \(.name): \(.status)"'
    app_url "$number"
    ;;
  *)
    sed -n '2,33p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
