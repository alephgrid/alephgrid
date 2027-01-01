#!/usr/bin/env bash
# The GitHub release of a version (docs/RELEASING.md). Needs GITHUB_TOKEN (contents: write).
#
#   tools/release/github.sh draft VERSION DIST   create (or replace) the draft release vVERSION
#                                                with every file in DIST; drafts are private
#   tools/release/github.sh publish VERSION SIGNATURES
#                                                make the draft public (after approval), if it still
#                                                holds exactly the signed files. SIGNATURES is the
#                                                folder that the job release-sign handed on
#
# The notes are CHANGELOG.md's "## VERSION" section.
# A version with a hyphen (X.Y.Z-rc.N) is marked as a pre-release and never made the latest one.
set -euo pipefail

repo=${GITHUB_REPOSITORY:-alephgrid/alephgrid}
api=https://api.github.com/repos/$repo
: "${GITHUB_TOKEN:?set GITHUB_TOKEN (a token with contents: write on $repo)}"
gh() { curl -fsS -H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: application/vnd.github+json" -H "X-GitHub-Api-Version: 2022-11-28" "$@"; }

mode=$1 version=$2 tag="v$2"
# A draft can be edited by everyone with write access to the repository. So before it is public, every
# file is fetched and compared with the signed list of this run, never with the list in the draft.
check_files() { # release id, folder with SHA256SUMS and the *.sigstore.json
  local id=$1 signed=$2 work assets f
  [ -s "$signed/SHA256SUMS" ] || { echo "no signed list at $signed/SHA256SUMS: not publishing" >&2; exit 1; }
  work=$(mktemp -d); mkdir "$work/files"
  awk '{ print $2; print $2 ".sha256" } END { print "SHA256SUMS" }' "$signed/SHA256SUMS" > "$work/expected"
  for f in "$signed"/*.sigstore.json; do basename "$f"; done >> "$work/expected"
  assets=$(gh "$api/releases/$id/assets?per_page=100")
  # The names first: only names we expect become files here.
  diff <(LC_ALL=C sort "$work/expected") <(jq -r '.[].name' <<<"$assets" | LC_ALL=C sort) ||
    { echo "the release on GitHub (>) does not hold the files that were signed (<): not publishing" >&2; exit 1; }
  # GitHub can show a label in place of a file's name.
  jq -e 'all(.[]; (.label // "") == "")' <<<"$assets" >/dev/null ||
    { echo "a file of the draft has a label: not publishing" >&2; exit 1; }
  while read -r id f; do
    curl -fsSL -H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: application/octet-stream" \
      -H "X-GitHub-Api-Version: 2022-11-28" -o "$work/files/$f" "$api/releases/assets/$id"
  done < <(jq -r '.[] | "\(.id) \(.name)"' <<<"$assets")
  (cd "$work/files" && sha256sum --strict -c -) < "$signed/SHA256SUMS" || { echo "a file on GitHub is not the signed one: not publishing" >&2; exit 1; }
  for f in "$signed/SHA256SUMS" "$signed"/*.sigstore.json; do
    cmp "$f" "$work/files/$(basename "$f")" || { echo "$(basename "$f") on GitHub is not the one of this run: not publishing" >&2; exit 1; }
  done
  # The install scripts read these.
  while read -r _ f; do
    awk -v f="$f" '$2 == f' "$signed/SHA256SUMS" | cmp - "$work/files/$f.sha256" || { echo "$f.sha256 on GitHub is not the signed checksum: not publishing" >&2; exit 1; }
  done < "$signed/SHA256SUMS"
  rm -rf "$work"
  echo "the release on GitHub holds exactly the signed files"
}

release_id() { gh "$api/releases?per_page=100" | jq -r --arg t "$tag" '[.[] | select(.tag_name == $t)][0].id // empty'; }

case "$mode" in
  draft)
    dist=$3
    notes=$(awk -v v="$version" '$0 ~ "^## " { if (found) exit; if ($0 == "## " v || index($0, "## " v " ") == 1) { found = 1; next } } found' CHANGELOG.md)
    [ -n "$notes" ] || { echo "CHANGELOG.md has no \"## $version\" section" >&2; exit 1; }
    old=$(release_id)
    if [ -n "$old" ]; then
      draft=$(gh "$api/releases/$old" | jq -r .draft)
      [ "$draft" = true ] || { echo "$tag is already published; not touching it" >&2; exit 1; }
      gh -X DELETE "$api/releases/$old" >/dev/null
    fi
    body=$(jq -n --arg t "$tag" --arg n "Alephgrid $version" --arg b "$notes" '{tag_name: $t, name: $n, body: $b, draft: true}')
    case "$version" in *-*) body=$(jq '. + {prerelease: true}' <<<"$body") ;; esac
    id=$(gh -X POST "$api/releases" -d "$body" | jq -r .id)
    for f in "$dist"/*; do
      gh -X POST -H "Content-Type: application/octet-stream" --data-binary @"$f" \
        "https://uploads.github.com/repos/$repo/releases/$id/assets?name=$(basename "$f")" >/dev/null
      echo "uploaded $(basename "$f")"
    done
    echo "draft release $tag ready: https://github.com/$repo/releases (drafts are visible only to maintainers)"
    ;;
  publish)
    signatures=${3:?usage: tools/release/github.sh publish VERSION SIGNATURES}
    id=$(release_id)
    [ -n "$id" ] || { echo "no release $tag" >&2; exit 1; }
    check_files "$id" "$signatures"
    change='{"draft": false, "make_latest": "true"}'
    case "$version" in *-*)
      change='{"draft": false, "prerelease": true, "make_latest": "false"}'
      echo "$version is a pre-release: GitHub marks it so, and the latest release stays the one it was" ;;
    esac
    gh -X PATCH "$api/releases/$id" -d "$change" | jq -r '"published " + .html_url'
    ;;
  *)
    sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
