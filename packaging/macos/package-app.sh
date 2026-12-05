#!/bin/sh
# Build and sign Ascry.app, then zip it into dist/.
#
# Usage: packaging/macos/package-app.sh [universal|arm64]   (default: universal)
#
# Environment:
#   ASCRY_CODESIGN_IDENTITY   signing identity name or SHA-1 (default: ad-hoc "-")
#   ASCRY_CODESIGN_KEYCHAIN   keychain holding that identity (optional)
#   ASCRY_PACKAGE_TARGET_DIR  Cargo target directory (default: target)
set -eu

variant=${1:-universal}
case "$variant" in
    universal)
        rust_targets="aarch64-apple-darwin x86_64-apple-darwin"
        architectures="arm64 x86_64"
        ;;
    arm64)
        rust_targets="aarch64-apple-darwin"
        architectures="arm64"
        ;;
    *)
        echo "usage: $0 [universal|arm64]" >&2
        exit 2
        ;;
esac

repository_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$repository_root"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' apps/ascry/Cargo.toml | head -n 1)
[ -n "$version" ] || { echo "could not read version from apps/ascry/Cargo.toml" >&2; exit 1; }

target_directory=${ASCRY_PACKAGE_TARGET_DIR:-$repository_root/target}
output_directory="$repository_root/dist"
staging_directory="$output_directory/$variant"
bundle="$staging_directory/Ascry.app"
archive="$output_directory/Ascry-$version-macos-$variant.zip"
host_bundle="$bundle/Contents/Resources/Ascry Host.app"
codesign_identity=${ASCRY_CODESIGN_IDENTITY:--}
codesign_keychain=${ASCRY_CODESIGN_KEYCHAIN:-}

sign_bundle() {
    if [ -n "$codesign_keychain" ]; then
        codesign --force --keychain "$codesign_keychain" --sign "$codesign_identity" "$1"
    else
        codesign --force --sign "$codesign_identity" "$1"
    fi
}

binaries=""
for rust_target in $rust_targets; do
    cargo build --release --locked --bin ascry --target "$rust_target" \
        --target-dir "$target_directory"
    binaries="$binaries $target_directory/$rust_target/release/ascry"
done

rm -rf "$staging_directory" "$archive"
mkdir -p "$bundle/Contents/MacOS" "$host_bundle/Contents/MacOS" \
    "$host_bundle/Contents/Library/LaunchAgents"
cp packaging/macos/Info.plist "$bundle/Contents/Info.plist"
cp packaging/macos/Host-Info.plist "$host_bundle/Contents/Info.plist"
cp packaging/macos/HostAgent.plist \
    "$host_bundle/Contents/Library/LaunchAgents/dev.ascry.preview.host.agent.plist"
for plist in "$bundle/Contents/Info.plist" "$host_bundle/Contents/Info.plist"; do
    plutil -replace CFBundleShortVersionString -string "$version" "$plist"
done
# shellcheck disable=SC2086 # one path per target; paths contain no spaces
lipo -create $binaries -output "$bundle/Contents/MacOS/ascry"
chmod 755 "$bundle/Contents/MacOS/ascry"
cp "$bundle/Contents/MacOS/ascry" "$host_bundle/Contents/MacOS/ascry-host"
chmod 755 "$host_bundle/Contents/MacOS/ascry-host"

sign_bundle "$host_bundle"
sign_bundle "$bundle"
codesign --verify --strict "$host_bundle"
codesign --verify --deep --strict "$bundle"
for architecture in $architectures; do
    lipo "$bundle/Contents/MacOS/ascry" -verify_arch "$architecture"
    lipo "$host_bundle/Contents/MacOS/ascry-host" -verify_arch "$architecture"
done
plutil -lint "$bundle/Contents/Info.plist"
plutil -lint "$host_bundle/Contents/Info.plist"
plutil -lint "$host_bundle/Contents/Library/LaunchAgents/dev.ascry.preview.host.agent.plist"

ditto -c -k --norsrc --keepParent "$bundle" "$archive"
unzip -tq "$archive"
verification_directory=$(mktemp -d "${TMPDIR:-/tmp}/ascry-package.XXXXXX")
trap 'rm -rf "$verification_directory"' EXIT HUP INT TERM
ditto -x -k "$archive" "$verification_directory"
codesign --verify --deep --strict "$verification_directory/Ascry.app"
printf '%s\n' "$archive"
