# Reproducible builds

Every push and pull request runs the locked Rust workspace on native GitHub
Actions runners for Ubuntu, macOS, and Windows. Each runner:

1. tests the complete workspace;
2. treats all Clippy warnings as errors;
3. creates an optimized `ascry` application with `Cargo.lock` enforced;
4. runs the platform capability probe; and
5. uploads the runnable binary as a commit-addressed artifact for 14 days.

Artifact names have the form `ascry-OPERATING_SYSTEM-COMMIT_SHA`. These are
development artifacts rather than signed installers. Their commit suffix and
the workflow run provide traceability to source, tests, toolchain, and native
build platform.

## Local equivalent

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked --bin ascry
cargo run --release --locked --bin ascry
```

On a Windows development machine where the C++ workload is installed at
`C:\BuildTools`, `packaging\windows\build-msvc.cmd` enters the x64 developer
environment and performs the native test, strict-lint, and optimized-build
sequence. `packaging\windows\install-msvc-build-tools.ps1` installs that
prerequisite from Microsoft's signed bootstrapper when run as administrator.

The repository pins the Rust channel in `rust-toolchain.toml` and dependency
resolution in `Cargo.lock`. Platform signing, notarization, installer creation,
and long-term release retention remain alpha distribution work.

## macOS releases

Releases are built and signed on a maintainer's Mac, not in CI. From a clean,
pushed `main`:

```sh
packaging/macos/release.sh
```

The script reads the version from `apps/ascry/Cargo.toml`, builds
`Ascry-VERSION-macos-arm64.zip` and `Ascry-VERSION-macos-universal.zip` plus
`SHA256SUMS.txt` in `dist/`, and publishes them as GitHub release `vVERSION`
with the GitHub CLI (`gh`). It refuses to publish uncommitted or unpushed
source or a version that already has a release, so bump the version before
each release. Pass `--no-upload` to build the same archives locally without
publishing.

Signing uses `ASCRY_CODESIGN_IDENTITY` when set, otherwise the first
`Apple Development` identity in the keychain. That certificate gives the app a
stable designated requirement, so Screen Recording and Accessibility grants
survive updates until the certificate itself is renewed. Release builds remap
the home directory and checkout path out of compiled paths, use a separate
`target/release-package` directory, and fail if any home-directory path remains
in the binary.

## macOS local signing

`packaging/macos/package-app.sh` defaults to ad-hoc signing (`-`), which pins
each bundle's designated requirement to its per-build `cdhash` and causes macOS
TCC permissions (Screen Recording and Accessibility) to reset after rebuilds.
For iterative local development, pass a persistent signing identity from your
Keychain (such as an `Apple Development` certificate) via
`ASCRY_CODESIGN_IDENTITY` and optionally `ASCRY_CODESIGN_KEYCHAIN`:

```sh
ASCRY_CODESIGN_IDENTITY="<signing-identity-or-sha1>" packaging/macos/package-app.sh
```

Bundles are signed inside-out (`Ascry Host.app` before `Ascry.app`) so both
bundles keep stable certificate-anchored designated requirements across
rebuilds.

## Per-user client installation

`ascry install-client CLIENT_CONFIG LAUNCHER_NAME` copies the running optimized
binary to the platform's stable per-user Ascry location and creates a launcher:

- Linux: `~/.local/bin/ascry` and a desktop entry;
- macOS: `~/Library/Application Support/Ascry/ascry` and a launcher under
  `~/Applications`;
- Windows: `%LOCALAPPDATA%\Ascry\ascry.exe` and a Desktop command launcher.

The installer validates the profile before writing, quotes configuration paths
for each platform's launcher grammar, and uses create-new semantics for the
launcher. It reuses a byte-identical binary when host and client share the
stable application path, but refuses to replace a different installed binary.
This conservative behavior prevents an accidental downgrade or replacement;
upgrades are a separate explicit operation.

## Atomic upgrades

Run `NEW_BINARY upgrade-installed` to update the stable client application, or
`NEW_BINARY upgrade-host` to update the shared application and restart its
native host supervisor. Running the command from the installed binary itself is
rejected because it cannot introduce a new version.

`upgrade-host` preflights the live supervisor registration before staging or
replacing anything. This prevents a shared client-only binary, an unactivated
service definition, or a missing scheduled task from being changed before the
requested restart is known to be available. Use `upgrade-installed` when only
client launchers are installed.

The updater stages a uniquely named file in the destination directory, applies
executable permissions on Unix, and runs the staged application's platform
probe. Failed probes and failed replacements remove the staged file. A passing
file is renamed over the destination on Unix or replaced with
`MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` on Windows,
which keeps the transition on one filesystem.

Linux live verification replaced a running user host, restarted systemd from
PID 1267493 to PID 1268277, and returned active with matching source and
installed hashes. Windows first established that replacing a running image is
denied. The final workflow validated before stopping Task Scheduler, replaced
the released image, restarted the host from PID 27024 to PID 20576 in session
2, left no staged files, and completed an authenticated pointer probe afterward.
The macOS client-only path was also exercised against a real stable install:
`upgrade-host` rejected the absent launchd service and left the installed
binary's SHA-256 unchanged, after which `upgrade-installed` updated it normally.

The current universal macOS app was rebuilt after the client adaptation fix.
The packaging script verified both architectures in the viewer and bundled
host, strict code signatures, Info.plists, ZIP integrity, and the extracted
bundle. On the Mac mini, the previous `~/Applications/Ascry.app` was copied
to `Ascry.app.pre-adaptation-20260924`; the verified new viewer app replaced
it without touching the separately installed `Ascry Host.app`. The packaged
client then completed an authenticated 300-frame H.264 loopback stream at
55.00 fps and retained the 20 Mbit/s, 60 fps adaptation targets. The host
listener remained active throughout. The temporary test identity and staged
archive were removed from the Mac mini after verification.
The separate stable client binary at
`~/Library/Application Support/Ascry/ascry`, used by installed profile
launchers, was also backed up and updated with `upgrade-installed`; its hash
matches the new packaged viewer, and this update did not restart the host.
The graphical app launched from the new bundle, displayed its computer list
in a decoded remote desktop capture, and was then closed; the host listener
remained active.

The 2026-09-24 early frame-request viewer build (`ed33bd1`) was also packaged
for both macOS architectures. The script verified both app signatures, both
Info.plists, and archive integrity. The archive SHA-256 is
`8b5cf9cae6a03f10ea4e9a1766df665c51c37c73a5c4e2ffcc33c1958fcecf69`.
On the Mac mini, the prior viewer app and stable profile executable were backed
up as `Ascry.app.pre-pacing-20260924` and `ascry.pre-pacing-20260924`, then the
new viewer and profile executable were installed. Both installed binaries hash
to `ba5bbdeb4e264d4646519aec3a50538d022400d2a3ed5d9b49bbea6c423032e7`.
The separate Mac mini host stayed listening throughout. An authenticated
600-frame H.264 Wi-Fi stream using the packaged viewer binary decoded every
frame at 44.84 fps with a 30.76 ms frame-interval p95. This verifies the
packaged client on the live connection; the Mac mini GUI itself was not measured
for this particular pacing change.

A later host-supervision candidate packages a managed
`KeepAlive` LaunchAgent inside the signed Ascry Host app. The universal archive
passed architecture, signature, plist, ZIP, and extracted-bundle checks. Its
host executable SHA-256 is
`b1fff5eb07e7ea596f1a7bc6f2ccb45776969601db75d39896d5ef709add2a42`.
The same hash was verified in the staged Mac mini bundle under
`~/Applications/ascry-host-agent-stage-20260924`. On the local Mac, the service
registered as enabled, appeared in `launchctl`, restarted once after an
intentional missing-configuration exit, accepted `kickstart -k`, and was then
unregistered. The Mac mini's working host bundle remains installed and
listening; candidate cutover awaits a person at that Mac to regrant Screen
Recording and Accessibility if macOS revokes them after replacement.

The bundle still declares macOS 12.0 support. Because `SMAppService` begins on
macOS 13, the host installer now writes a per-user `KeepAlive` LaunchAgent on
macOS 12 and bootstraps it into that user's GUI domain. It quotes the executable
path for XML and refuses to overwrite or remove a differing agent file. The
rendering and rejection test, workspace tests, and strict Clippy pass. This
fallback has not been run on a macOS 12 machine, so live startup and permission
behavior there remain unverified.
