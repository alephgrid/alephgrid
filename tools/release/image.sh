#!/usr/bin/env bash
# Build an image for amd64 and arm64, push it, sign it, and only then give it its tags
# (docs/RELEASING.md, "Signatures"):
#
#   tools/release/image.sh NAME DOCKERFILE CONTEXT TAG... [-- BUILDX OPTION...]
#
# The image is pushed without a tag first. If signing fails, no tag names it, so nobody gets it, and
# a tag that existed before stays where it was. It needs a docker buildx builder, a login to the
# registry, and what tools/release/sign.sh needs.
set -euo pipefail

usage="usage: tools/release/image.sh NAME DOCKERFILE CONTEXT TAG... [-- BUILDX OPTION...]"
name=${1:?$usage} dockerfile=${2:?$usage} context=${3:?$usage}
shift 3
tags=()
while [ $# -gt 0 ] && [ "$1" != -- ]; do tags+=("$1"); shift; done
[ $# -eq 0 ] || shift
[ ${#tags[@]} -gt 0 ] || { echo "$usage" >&2; exit 2; }

metadata=$(mktemp)
docker buildx build -f "$dockerfile" --platform linux/amd64,linux/arm64 "$@" \
  --output "type=image,name=$name,push-by-digest=true,name-canonical=true,push=true" \
  --metadata-file "$metadata" "$context"
digest=$(jq -er '."containerimage.digest"' "$metadata")
echo "pushed $name@$digest, without a tag yet"

"$(dirname "$0")/sign.sh" image "$name@$digest"

# From one image index this makes an exact copy, so the digest, and with it the signature, stays. One
# tag at a time, in the order given: if a digest does change, the tags after it are not touched. So
# name the version first and "latest" last.
for t in "${tags[@]}"; do
  docker buildx imagetools create -t "$name:$t" "$name@$digest"
  got=$(docker buildx imagetools inspect "$name:$t" --format '{{.Manifest.Digest}}')
  [ "$got" = "$digest" ] || { echo "$name:$t is $got, not the signed $digest" >&2; exit 1; }
  echo "$name:$t is the signed $digest"
done
