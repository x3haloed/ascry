# Ascry
**Ascry** — /əˈskraɪ/ — **uh-SCRY**
to see afar

Ascry is an open-source remote desktop for accessing your own computers. The
publication-ready target is any-to-any hosting and connection across macOS,
Windows, and popular Linux distributions, from high-performance local streaming
to constrained remote links.

The project is at its foundation stage. Its native core is a Rust workspace;
capture, input, media, transport, and user-interface decisions will be made from
working evidence rather than fixed up front.

## Build

Install the stable Rust toolchain, then run:

```sh
cargo test --workspace
cargo run --bin ascry
```

The executable currently probes the baseline capabilities of the build target.
