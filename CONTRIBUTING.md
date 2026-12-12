# Contributing to VanaRelay

Use English for code, documentation and commits. Maintain compatibility with Rust 1.89 and the pinned Minecraft release. The workspace denies unsafe code. Write original implementations. Keep server bundles, generated reports, packet tables, credentials and run directories out of commits.

## Local checks

```sh
cargo xtask extract-data
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Use a JDK 25 installation for extraction. Keep the report generator separate from the runtime. Review dependency and license changes using `cargo deny check` with the repository policy.

Add focused tests for protocol changes and a TCP regression for session transitions. Identify which endpoints were simulated. Only mark a row green when the stated scope was actually tested. Update the roadmap and add an ADR for architecture changes. Changes to forwarding must preserve the negotiated v1 format.

CI is test-only. It does not publish binaries, packages or generated data.
