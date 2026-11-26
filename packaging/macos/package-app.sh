#!/bin/sh
set -eu

repository_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
output_directory="$repository_root/dist"
bundle="$output_directory/Ascry.app"
archive="$output_directory/Ascry-macos-universal.zip"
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

cd "$repository_root"
cargo build --release --locked --bin ascry --target aarch64-apple-darwin
cargo build --release --locked --bin ascry --target x86_64-apple-darwin

rm -rf "$bundle"
mkdir -p "$bundle/Contents/MacOS" "$host_bundle/Contents/MacOS" \
    "$host_bundle/Contents/Library/LaunchAgents"
cp packaging/macos/Info.plist "$bundle/Contents/Info.plist"
cp packaging/macos/Host-Info.plist "$host_bundle/Contents/Info.plist"
cp packaging/macos/HostAgent.plist \
    "$host_bundle/Contents/Library/LaunchAgents/dev.ascry.preview.host.agent.plist"
lipo -create \
    target/aarch64-apple-darwin/release/ascry \
    target/x86_64-apple-darwin/release/ascry \
    -output "$bundle/Contents/MacOS/ascry"
chmod 755 "$bundle/Contents/MacOS/ascry"
cp "$bundle/Contents/MacOS/ascry" "$host_bundle/Contents/MacOS/ascry-host"
chmod 755 "$host_bundle/Contents/MacOS/ascry-host"

sign_bundle "$host_bundle"
sign_bundle "$bundle"
codesign --verify --strict "$host_bundle"
codesign --verify --deep --strict "$bundle"
for architecture in arm64 x86_64; do
    lipo "$bundle/Contents/MacOS/ascry" -verify_arch "$architecture"
    lipo "$host_bundle/Contents/MacOS/ascry-host" -verify_arch "$architecture"
done
plutil -lint "$bundle/Contents/Info.plist"
plutil -lint "$host_bundle/Contents/Info.plist"
plutil -lint "$host_bundle/Contents/Library/LaunchAgents/dev.ascry.preview.host.agent.plist"

ditto -c -k --sequesterRsrc --keepParent "$bundle" "$archive"
unzip -tq "$archive"
verification_directory=$(mktemp -d "${TMPDIR:-/tmp}/ascry-package.XXXXXX")
trap 'rm -rf "$verification_directory"' EXIT HUP INT TERM
ditto -x -k "$archive" "$verification_directory"
codesign --verify --deep --strict "$verification_directory/Ascry.app"
printf '%s\n' "$archive"
