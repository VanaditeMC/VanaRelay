# ADR 0002 — Keep extensions behind host interfaces

Accepted, 2026-12-12

A session emits borrowed login, server-change, chat and command events through the Rust `Events` trait. The default observer logs server changes only. Observers run inline and must return promptly. The built-in group resolver implements `Permissions`. The command tree and command execution consult the current configuration.

Future work will define versioned WIT types and a Wasmtime Component Model adapter. The host will need explicit capabilities, bounded queues, execution budgets and a separate decision interface for cancellable operations. Forwarding keys and network handles stay in the host. There is no plugin loader or WASM runtime today.

Any extension to forwarding requires a separate ADR, an explicit negotiation mechanism and compatibility with the v1 exchange.
