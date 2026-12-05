#!/bin/sh
# Build signed macOS release archives on this Mac and publish them as a
# GitHub release tagged v<version>, where <version> comes from
# apps/ascry/Cargo.toml.
#
# Usage: packaging/macos/release.sh [--no-upload]
#
# Produces in dist/:
#   Ascry-<version>-macos-arm64.zip
#   Ascry-<version>-macos-universal.zip
#   SHA256SUMS.txt
#
# Signing uses ASCRY_CODESIGN_IDENTITY if set, otherwise the first
# "Apple Development" identity in the keychain.
set -eu

fail() {
    echo "release: $*" >&2
    exit 1
}

upload=1
case "${1:-}" in
    "") ;;
    --no-upload) upload=0 ;;
    *) fail "usage: $0 [--no-upload]" ;;
esac

repository_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$repository_root"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' apps/ascry/Cargo.toml | head -n 1)
[ -n "$version" ] || fail "could not read version from apps/ascry/Cargo.toml"
tag="v$version"

# Published releases must come from committed, pushed source.
if [ "$upload" -eq 1 ]; then
    git diff --quiet && git diff --cached --quiet ||
        fail "commit or stash your changes first"
    command -v gh >/dev/null 2>&1 || fail "install the GitHub CLI: brew install gh && gh auth login"
    gh auth status >/dev/null 2>&1 || fail "sign in to GitHub first: gh auth login"
    git fetch --quiet origin
    git merge-base --is-ancestor HEAD origin/main ||
        fail "push this commit to origin/main first"
    if gh release view "$tag" >/dev/null 2>&1; then
        fail "release $tag already exists; bump version in apps/ascry/Cargo.toml"
    fi
fi

if [ -z "${ASCRY_CODESIGN_IDENTITY:-}" ]; then
    ASCRY_CODESIGN_IDENTITY=$(security find-identity -v -p codesigning |
        awk '/"Apple Development/ { print $2; exit }')
    [ -n "$ASCRY_CODESIGN_IDENTITY" ] ||
        fail "no Apple Development signing identity found; set ASCRY_CODESIGN_IDENTITY"
fi
export ASCRY_CODESIGN_IDENTITY

# Keep local paths (home directory, checkout location) out of the binaries.
export RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$repository_root=ascry"
export CFLAGS="-ffile-prefix-map=$HOME=~ -ffile-prefix-map=$repository_root=ascry"
# Separate target directory so these flags don't force dev rebuilds.
export ASCRY_PACKAGE_TARGET_DIR="$repository_root/target/release-package"

rm -rf dist
for variant in arm64 universal; do
    packaging/macos/package-app.sh "$variant"
done

for binary in dist/*/Ascry.app/Contents/MacOS/ascry; do
    if strings -a "$binary" | grep -qF "$HOME"; then
        fail "$binary still contains paths under $HOME"
    fi
done

(cd dist && shasum -a 256 Ascry-*.zip > SHA256SUMS.txt)
echo
cat dist/SHA256SUMS.txt

if [ "$upload" -eq 0 ]; then
    echo "release: built $tag locally (not uploaded)"
    exit 0
fi

gh release create "$tag" \
    --target "$(git rev-parse HEAD)" \
    --title "Ascry $version" \
    --generate-notes \
    dist/Ascry-"$version"-macos-arm64.zip \
    dist/Ascry-"$version"-macos-universal.zip \
    dist/SHA256SUMS.txt
git fetch --quiet --tags origin
echo "release: published $tag"
