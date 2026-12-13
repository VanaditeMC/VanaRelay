# Compatibility

Target: Minecraft Java Edition 26.4, protocol 778. Local verification on 2026-12-12 used Windows x86-64, Rust stable 1.100.1, Rust 1.89.0 and JDK 25.

On 2026-12-13, formatting, Clippy with warnings denied and all 16 workspace tests passed on Windows using the cached protocol data. The live client checked login and reconnect on a single backend.

🟢 Tested in the stated scope · 🟡 Partial or awaiting external validation · 🔴 Known limitation · ⚪ Not implemented

| Status | Scope | Evidence and limits |
| --- | --- | --- |
| 🟢 | Official data extraction | Ran the bundled 26.4 generator after checking the pinned SHA-1. Generated files stay local. |
| 🟢 | X25519, HKDF-SHA256 and AES-CFB8 | Reference transcript, invalid proofs and a simulated encrypted TCP exchange with a local verifier and zlib. |
| 🟡 | Authenticated client | Two Fabric 26.4 logins through online-mode VanaRelay to a local Vanadite Survival server succeeded on Windows on 2026-12-13. A stock client and authenticated server switching still need verification. |
| 🟢 | Modern Forwarding v1 on simulated backends | Verified HMAC, higher offers, signed properties, IP, UUID, tampering and missing queries. |
| 🟡 | Vanadite backend | Modern Forwarding v1 works with the Vanadite receiver in velocity mode. A Rust client joined and switched between two local Vanadite instances. The backend refused a direct login. Real-client coverage is limited to one backend. |
| 🟢 | Offline TCP routing and transfer scenario | Two fake backends, forced host, different compression thresholds, command switch, configuration acknowledgements, synthetic registries, tags, world login and chunk data, keep-alive, kick and TCP close. |
| 🟡 | World and UI transitions | Packet-level cleanup tests cover player list, teams, objectives, bossbars and titles. Real rendering, bundles, secure chat continuity and mid-configuration failures require client testing. |
| 🟢 | Commands and grants in the simulator | Tested command selection, administrative actions, selectors, permission checks, wildcard boundaries, root-first tree merge and suggestions. |
| 🟡 | Server selection in chat | `/server` lists destinations in plain text and `/server <name>` requests a switch. Clickable destinations, styling and a visual indication of the active server are pending. |
| 🔴 | Nonstandard command trees | Trees without the expected first root and final zero index are forwarded unchanged. Proxy completions may be absent. Avoid backend command names that collide with reserved proxy names. |
| 🟢 | Local status and backend passthrough | TCP JSON and ping/pong tests. The optimized Windows executable also returned the expected MOTD, count and full PNG data URL in a manual loopback check. |
| 🟢 | Admission checks | PROXY v1/v2 header fixtures, untrusted peer rejection, IP quotas, login timeout and invalid key rejection. |
| 🟡 | HAProxy deployment | No external load balancer tested. Only TCP4/TCP6 proxy headers are accepted. |
| 🟢 | Configuration and process control on Windows x64 | Missing defaults, secret persistence, error keys, reload rejection, console process, allocation port, shutdown disconnect and registry cleanup. |
| 🟢 | Windows x86-64 | Compiled, executed and tested. PE imports checked for static CRT linkage. |
| 🟡 | Windows ARM64 and Linux musl on both architectures | Cross-built on Windows using Rust 1.89.0. PE imports or ELF program headers checked. Execution on these targets is pending. |
| 🟡 | Panel installers | Both JSON files parsed. Installer scripts tested with mocked downloads, invalid tags and checksum failures. Live panels and release assets are unavailable. |
| ⚪ | WASM plugins | Rust observation points only. No Wasmtime runtime, WIT ABI or plugin loading. |

## Reproduce the automated checks

Run `cargo xtask extract-data`, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --locked --workspace`. The client and backends in `tests/network.rs` use the project's wire primitives and generated IDs. These tests can miss a framing error shared by both peers. Synthetic sections are opaque test payloads. No benchmark or production capacity claim is made.
