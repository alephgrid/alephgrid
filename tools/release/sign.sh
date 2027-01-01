#!/usr/bin/env bash
# Sign what a release publishes with Sigstore cosign, without a stored key (docs/RELEASING.md,
# "Signatures"). CircleCI gives the job a short-lived identity token, Sigstore gives a certificate
# for it that is valid for minutes, and cosign signs with that and records it in Sigstore's public log.
#
#   tools/release/sign.sh files OUT FILE...     sign each FILE into OUT/<its name>.sigstore.json
#   tools/release/sign.sh image NAME@sha256:…   sign an image that is in its registry, by digest
#   tools/release/sign.sh identity              no signing: check that the two values below are set,
#                                               and that the documents give the same ones
#
# Every signature is verified against the two values below as soon as it is made, as a user would do
# it. Any failure stops the script. The files are only read. It needs cosign and jq, and a CircleCI job.
#
# SIGN_CHECK=1 (tools/ci.sh sign-check, never in a release): while the values below are not filled
# in, take the ones this job's own token names, and print them.
set -euo pipefail

# Who signs: this project on CircleCI. People type these two values to verify a download, so they
# also stand in the files of `documents`. Change them in all places together. They are not secret:
# every certificate holds them.
issuer="https://oidc.circleci.com/org/88c3dc48-7d14-428d-9f5d-0e4a1c7c2a39"
identity="https://circleci.com/api/v2/projects/c4504935-cf49-492d-b833-4af3ee0f2dde/pipeline-definitions/266aeef3-3829-5fe0-adeb-65a667c49bf3"
documents="README.md docs/OPERATIONS.md"

fail() { echo "signing: $*" >&2; exit 1; }

filled_in() {
  local id='[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}'
  [[ $issuer =~ ^https://oidc\.circleci\.com/org/$id$ ]] &&
    [[ $identity =~ ^https://circleci\.com/api/v2/projects/$id/pipeline-definitions/$id$ ]]
}

# Never print the token, or a part of one. Its claims are not secret.
get_token() {
  SIGSTORE_ID_TOKEN=$(circleci run oidc get --claims '{"aud": "sigstore"}') || SIGSTORE_ID_TOKEN=""
  [ -n "$SIGSTORE_ID_TOKEN" ] || fail "CircleCI gave no identity token"
  export SIGSTORE_ID_TOKEN   # cosign reads it from here
}
claim() { # name: its value in the token, or nothing
  jq -rR --arg c "$1" 'split(".")[1] | gsub("-"; "+") | gsub("_"; "/") | . + "==="[0:(4 - length % 4) % 4]
    | @base64d | fromjson | .[$c] // empty' <<<"$SIGSTORE_ID_TOKEN" 2>/dev/null || true
}

expected_signer() {
  filled_in && return
  [ "${SIGN_CHECK:-}" = 1 ] ||
    fail "the issuer and the identity in tools/release/sign.sh are not filled in (docs/RELEASING.md, \"Signatures\")"
  local project definition
  project=$(claim oidc.circleci.com/project-id) definition=$(claim oidc.circleci.com/pipeline-definition-id)
  issuer=$(claim iss)
  identity="https://circleci.com/api/v2/projects/$project/pipeline-definitions/$definition"
  filled_in || fail "the token does not name an organization, a project and a pipeline definition: \"$issuer\", \"$identity\""
  echo "tools/release/sign.sh is not filled in yet. This job's token gives:"
  echo "  issuer=\"$issuer\""
  echo "  identity=\"$identity\""
}

show_certificate() { # bundle: its subject, and the claims Sigstore wrote into it
  echo "certificate in $(basename "$1"):"
  # .1.1 is the issuer, .1.12 the repository, .1.14 the branch or tag, .1.11 "ssh-rerun" for such a job.
  jq -er '.verificationMaterial.certificate.rawBytes' "$1" | base64 -d | openssl x509 -inform DER -noout -text |
    awk '/Not (Before|After)/ { print } /Subject Alternative Name|1\.3\.6\.1\.4\.1\.57264\.1\./ { print; getline; print }'
}

mode=${1:-}
case "$mode" in
  identity)
    filled_in || fail "the issuer and the identity in tools/release/sign.sh are not filled in (docs/RELEASING.md, \"Signatures\")"
    signer="--certificate-identity $identity --certificate-oidc-issuer $issuer "
    for d in $documents; do
      commands=$(grep -F 'cosign verify' "$d") || fail "$d has no command to verify a signature"
      while IFS= read -r line; do
        [[ $line == *"$signer"* ]] || fail "this command in $d does not name the signer of tools/release/sign.sh: $line"
      done <<<"$commands"
    done
    echo "the signer is filled in, and the documents name the same one"
    ;;
  files)
    out=${2:?usage: tools/release/sign.sh files OUT FILE...}
    shift 2
    [ $# -gt 0 ] || fail "no files to sign"
    for f in "$@"; do [ -f "$f" ] || fail "no file $f"; done
    get_token
    expected_signer
    mkdir -p "$out"
    for f in "$@"; do
      bundle="$out/$(basename "$f").sigstore.json"
      cosign sign-blob --yes --bundle "$bundle" "$f" >/dev/null
      show_certificate "$bundle"
      cosign verify-blob --bundle "$bundle" --certificate-identity "$identity" --certificate-oidc-issuer "$issuer" "$f"
      echo "signed and verified $f"
    done
    ;;
  image)
    image=${2:?usage: tools/release/sign.sh image NAME@sha256:...}
    [[ $image =~ @sha256:[0-9a-f]{64}$ ]] || fail "sign an image by its digest, not $image"
    get_token
    expected_signer
    bundle="$(mktemp -d)/image.sigstore.json"
    cosign sign --yes --bundle "$bundle" "$image"
    show_certificate "$bundle"
    cosign verify --certificate-identity "$identity" --certificate-oidc-issuer "$issuer" "$image" >/dev/null
    echo "signed and verified $image"
    ;;
  *)
    sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
