#!/usr/bin/env bash
# Tests for the scope rule of tools/ci.sh: what the PR tier runs for a change (docs/CI.md, "Scope").
#
#   tools/test-ci-scope.sh
#
# It needs git, and no network or token. Part 1 gives lists of files to the rule. Part 2 makes
# small repositories in a temp folder and asks for the scope of their branches.
set -u

here=$(cd "$(dirname "$0")" && pwd)
ci="$here/ci.sh"
ran=0
failed=0

is() { # NAME, EXPECTED SCOPE, what the rule printed
  ran=$((ran + 1))
  if [ "${3%% *}" = "$2" ]; then echo "ok   $1: $2"; else echo "FAIL $1: expected $2, got '$3'"; failed=$((failed + 1)); fi
}
files() { # NAME, EXPECTED SCOPE, FILE...
  local name=$1 want=$2; shift 2
  is "$name" "$want" "$(printf '%s\n' "$@" | "$ci" scope-of-files)"
}

# ------------------------------------------------------------------ 1. lists of files

files "a document" docs docs/CI.md
files "a picture of the README" docs docs/assets/readme/hero-dark.gif
files "documents, the plugin and notices" docs README.md CHANGELOG.md plugins/alephgrid/.mcp.json .claude-plugin/marketplace.json LICENSE NOTICE THIRD-PARTY-NOTICES.md npm-launcher/README.md
files "the browser client" web web/src/main.ts
files "a browser test and a document" web docs/CI.md web/e2e/journey.spec.ts
files "the minutes of the browser tests" web web/e2e/minutes.json
files "npm packages" web web/package-lock.json
files "the server" server crates/alephgrid-server/src/http.rs
files "a server test" server crates/alephgrid-server/tests/teams.rs
files "the server, the client and documents" server CHANGELOG.md web/src/main.ts crates/alephgrid-server/src/ws.rs docs/PROTOCOL.md
files "a text file inside the server" server crates/alephgrid-server/tests/fixtures/oidc/notes.md

files "the engine" all crates/alephgrid-core/src/lib.rs
files "the engine's data, which the client reads too" all crates/alephgrid-core/data/function_catalog.json
files "the key crate" all crates/alephgrid-auth/src/lib.rs
files "a crate no rule names" all crates/alephgrid-new/src/lib.rs
files "the vendored sheet engine" all vendor/ironcalc_base/src/lib.rs
files "a document in vendor" all vendor/ironcalc_base/ALEPHGRID_PATCHES.md
files "the lock file" all Cargo.lock
files "the workspace" all Cargo.toml
files "the server's dependencies" all crates/alephgrid-server/Cargo.toml
files "cargo's settings" all .cargo/config.toml
files "the toolchain" all rust-toolchain.toml
files "the CI configuration" all .circleci/config.yml
files "the test runner's settings" all .config/nextest.toml
files "a tool" all tools/ci.sh
files "a document in tools" all tools/bench/README.md
files "the protocol file" all web/src/protocol.ts
files "the verifier's test vector" all web/src/verify/vector.json
files "the sample a test opens" all docs/samples/analyst-sample.xlsx
files "a path no rule names" all something/new.txt
files "a new file at the top" all Dockerfile
files "a name git had to quote" all '"docs/caf\303\251.md"'
files "one wide file first" all Cargo.lock docs/CI.md web/src/main.ts
files "one wide file last" all docs/CI.md web/src/main.ts Cargo.lock
files "folders that only look alike" all website/index.html documents/x.txt crates/alephgrid-server-extra/src/lib.rs
is "no files" all "$("$ci" scope-of-files </dev/null)"
is "a last line without its end" all "$(printf 'docs/CI.md\nCargo.lock' | "$ci" scope-of-files)"

# ------------------------------------------------------------------ 2. branches

tmp=$(mktemp -d "${TMPDIR:-/tmp}/ci-scope.XXXXXX") || exit 1
trap 'rm -rf "$tmp"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
git init -q --bare "$tmp/origin"
git init -q "$tmp/work"
cd "$tmp/work" || exit 1
git remote add origin "$tmp/origin"
git checkout -q -b main
mkdir -p .circleci docs web crates/alephgrid-core
printf 'parameters:\n  run_check:\n    type: boolean\n' > .circleci/config.yml
echo text > docs/a.md; echo code > web/a.ts; echo engine > crates/alephgrid-core/lib.rs
git add . && git commit -q -m "before the scopes"
git branch old
printf '  scope:\n    type: enum\n' >> .circleci/config.yml
git commit -q -a -m "scopes"

change() { # BRANCH: commit what is in the folder on a new branch, push it, go back to main
  git checkout -q -b "$1" && git add -A && git commit -q -m "$1" && git push -q origin "$1" && git checkout -q main
}
branch() { # NAME, EXPECTED SCOPE, BRANCH
  is "$1" "$2" "$("$ci" scope "$3" 2>/dev/null | sed 's/^Scope: //')"
}
verify() { # NAME, GIVEN SCOPE, passes|fails: for the commit that is checked out
  local got=fails
  "$ci" verify-scope "$2" >/dev/null 2>&1 && got=passes
  is "$1" "$3" "$got"
}

git push -q origin main
echo more >> docs/a.md; change words
echo more >> web/a.ts; change client
git rm -q crates/alephgrid-core/lib.rs; change removed
git mv crates/alephgrid-core/lib.rs docs/lib.md; change moved
git branch same && git push -q origin same
git checkout -q old && echo more >> docs/a.md && git commit -q -a -m old && git push -q origin old && git checkout -q main

branch "a branch with a document" docs words
branch "a branch with the client" web client
branch "a file removed from the engine" all removed
branch "a file moved from the engine to the documents" all moved
branch "a branch without changes" all same
branch "main" all main
branch "a branch that is not on origin" all missing
branch "a branch from before the scopes" all old

# What counts is the difference from the merge base, not from where main is now.
echo more >> crates/alephgrid-core/lib.rs; git commit -q -a -m "main moves on"; git push -q origin main
branch "main moved on since" docs words

git checkout -q client
verify "CI accepts the right scope" web passes
verify "CI accepts a wider scope" server passes
verify "CI refuses a scope that is too narrow" docs fails
verify "CI refuses a scope it does not know" webb fails
verify "CI accepts the full scope" all passes
git checkout -q main
verify "CI refuses to guess when nothing changed" server fails

echo "$ran checks, $failed failed"
[ "$failed" -eq 0 ]
