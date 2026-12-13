# Roadmap

## Protocol and interoperability

- Automate the manual two-Vanadite routing checks, including direct-connection rejection, mismatched secrets, forwarded profile properties and backend kicks.
- Add a formatted, clickable `/server` list with an active server indicator and tests for permissions and destination validation.
- Validate a real authenticated client against Mojang, including skins, secure chat, world changes, resource packs, scoreboards and command completion.
- Exercise nonstandard command roots, duplicate command names, large registries, stalled configuration and concurrent transfers. Expand coverage for bundle boundaries and signed chat state across servers.

## Operations

- Run native tests on Linux and Windows ARM64. Validate a real HAProxy and import both hosting eggs into isolated panels.
- Add long-running load, memory, fuzz and failure-recovery tests. Review dependencies, security and licenses before distribution.

## Extensions

- Define a versioned WIT API, capability model, budgets and lifecycle before adding Wasmtime components. The Rust event observer is the current boundary.
- Keep Modern Forwarding v1 interoperable. Record any optional extension in a new ADR.

See [Compatibility](COMPATIBILITY.md) for the evidence behind current behavior.
