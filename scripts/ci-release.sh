#!/usr/bin/env bash
# Used by the Build workflow (.github/workflows/build.yml) to publish a release. Not for a local release: that is
# scripts/publish-release.sh.
#
#   ci-release.sh check                  before building: this version can be published (prints the version)
#   ci-release.sh collect FROM TO        every system's files from the build artifacts, checked, into one folder
#   ci-release.sh sign FOLDER            the signed list of the packages installed copies update from (latest.json, .sig)
#   ci-release.sh publish FOLDER         the GitHub release, made public as the latest one
#
# Rules:
#   * a version already published is never touched: raise the version to publish again;
#   * a release is complete or it is not there: every system's package is needed, and the release is filled as a
#     draft, checked, and only then made public (nobody can meet a half-uploaded "latest").
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
die() { echo "ERROR: $*" >&2; exit 1; }

version="$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -1)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "no x.y.z version in Cargo.toml"
tag="v$version"

# The files users download, the same five as v2.0.1: "<name in the build>|<name on the release>". The release's names say
# the system first, so that nobody takes the other system's file.
FILES=(
  "VeloxFetch_${version}_x64-setup.exe|VeloxFetch-${version}-Windows-Setup.exe"
  "VeloxFetch-portable.zip|VeloxFetch-${version}-Windows-Portable.zip"
  "VeloxFetch_${version}_amd64.deb|VeloxFetch-${version}-Linux-Ubuntu-Debian.deb"
  "VeloxFetch-${version}-1.x86_64.rpm|VeloxFetch-${version}-Linux-Fedora-openSUSE.rpm"
  "VeloxFetch_${version}_amd64.AppImage|VeloxFetch-${version}-Linux-Any.AppImage"
)

# Refuses a version that is published, or whose tag names another commit.
check() {
  local code sha
  grep -q '^velox-update-key-v1 [0-9a-f]\{64\}$' apps/desktop/src-tauri/update-keys.txt ||
    die "apps/desktop/src-tauri/update-keys.txt has no key: copies of this version could never update themselves. Run: node scripts/update-key.mjs trust"
  code="$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$tag" --silent 2>&1 && echo published || true)"
  case "$code" in
    published) die "$tag is already published. Raise the version to publish a new release, or run the workflow with \"publish\" off to only build." ;;
    *"HTTP 404"*) ;;
    *) die "could not ask GitHub about $tag: $code" ;;
  esac
  sha="$(git ls-remote "https://github.com/$GITHUB_REPOSITORY.git" "refs/tags/$tag" "refs/tags/$tag^{}" | tail -1 | cut -f1)"
  [ -z "$sha" ] || [ "$sha" = "$GITHUB_SHA" ] || die "the tag $tag already exists on another commit ($sha)"
  echo "$version"
}

collect() {
  local from="$1" to="$2" f src dst found
  mkdir -p "$to"
  [ -z "$(ls -A "$to")" ] || die "$to is not empty"
  # What arrived is what each system built.
  for f in "$from"/*/; do
    [ -f "$f/SHA256SUMS.txt" ] || die "no SHA256SUMS.txt in $f"
    (cd "$f" && sha256sum --quiet -c SHA256SUMS.txt) || die "a file of $f is damaged"
  done
  for f in "${FILES[@]}"; do
    src="${f%%|*}"; dst="${f##*|}"
    found="$(find "$from" -mindepth 2 -maxdepth 2 -type f -name "$src")"
    [ -n "$found" ] || die "$src was not built: a release needs every system's package"
    [ "$(wc -l <<<"$found")" = 1 ] || die "$src was built more than once"
    cp "$found" "$to/$dst"
  done
  # GitHub shows each file's SHA-256 on the release page; the same list in the log.
  (cd "$to" && sha256sum -- *)
}

# Installed copies update themselves only from a list signed with the owner's key. Without it they still announce the new
# version and open its page, so a release that cannot be signed yet is published all the same, and says so loudly.
sign() {
  local dir="$1"
  if [ -z "${UPDATE_SIGNING_KEY:-}" ] || [ -z "${UPDATE_SIGNING_PASSPHRASE:-}" ]; then
    echo "::warning::This release is NOT signed (the secrets UPDATE_SIGNING_KEY and UPDATE_SIGNING_PASSPHRASE are not set): installed copies will only announce it, they cannot install it by themselves."
    return 0
  fi
  node scripts/update-key.mjs manifest --version "$version" --dir "$dir"
  node scripts/update-key.mjs ci-sign --manifest "$dir/latest.json"
  node scripts/update-key.mjs verify --manifest "$dir/latest.json"
}

publish() {
  local dir="$1" notes left have want
  check >/dev/null
  # A draft this workflow left behind when an earlier run stopped half-way. A draft made by hand is not touched.
  left="$(gh release view "$tag" --repo "$GITHUB_REPOSITORY" --json isDraft,author -q 'select(.isDraft) | .author.login' 2>/dev/null || true)"
  case "$left" in
    "") ;;
    github-actions | "github-actions[bot]") gh release delete "$tag" --repo "$GITHUB_REPOSITORY" --yes ;;
    *) die "a draft of $tag made by $left exists: publish it or delete it first" ;;
  esac
  notes="$(mktemp)"
  if [ -n "${RELEASE_NOTES:-}" ]; then printf "What's New in This Release\n\n%s\n\n" "$RELEASE_NOTES" > "$notes"; fi
  cat >> "$notes" <<EOF
### Which file do I need?

| Your computer | Download |
|---|---|
| **Windows** 10 or 11 | \`VeloxFetch-${version}-Windows-Setup.exe\` |
| **Windows**, without installing | \`VeloxFetch-${version}-Windows-Portable.zip\` |
| **Linux:** Ubuntu, Debian, Mint | \`VeloxFetch-${version}-Linux-Ubuntu-Debian.deb\` |
| **Linux:** Fedora, openSUSE | \`VeloxFetch-${version}-Linux-Fedora-openSUSE.rpm\` |
| **Linux:** any other | \`VeloxFetch-${version}-Linux-Any.AppImage\` |

Already have VeloxFetch? It offers the update by itself. (\`latest.json\` and \`latest.json.sig\` are for that: nothing to download.)

Thank you for using VeloxFetch!
EOF
  # The list of what changed since the last release is written by GitHub, under these notes.
  gh release create "$tag" "$dir"/* --repo "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA" \
    --title "VeloxFetch $tag" --notes-file "$notes" --generate-notes
  want="$(cd "$dir" && stat -c '%n %s' -- * | sort)"
  have="$(gh release view "$tag" --repo "$GITHUB_REPOSITORY" --json assets -q '.assets[] | "\(.name) \(.size)"' | sort)"
  [ "$have" = "$want" ] || die "the draft does not hold exactly the built files; it was not made public"
  gh release edit "$tag" --repo "$GITHUB_REPOSITORY" --draft=false --latest
  echo "published: https://github.com/$GITHUB_REPOSITORY/releases/tag/$tag"
}

case "${1:-}" in
  check) check ;;
  collect) collect "${2:?from}" "${3:?to}" ;;
  sign) sign "${2:?folder}" ;;
  publish) publish "${2:?folder}" ;;
  *) die "usage: ci-release.sh check | collect FROM TO | sign FOLDER | publish FOLDER" ;;
esac
