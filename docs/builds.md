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
