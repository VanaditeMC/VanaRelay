# VanaRelay

VanaRelay is an independent Rust proxy for Minecraft Java Edition **26.4 (protocol 778)**. It terminates the client login and connects to private backends using Velocity Modern Forwarding v1. The proxy runs as one native executable. There is no telemetry, plugin runtime or JVM requirement at runtime.

**Development status.** There are no published releases. The network tests use a simulated client and two small TCP backends. Local checks also cover Vanadite backends and a Fabric 26.4 login. Read [Compatibility](COMPATIBILITY.md) before deploying.

## Build and run

Use stable Rust (minimum 1.89), a native C toolchain, CMake and JDK 25. On Windows install the MSVC build tools and Windows SDK. Windows ARM64 builds also need the ARM64 libraries and clang-cl. For Linux static binaries use a matching musl toolchain.

```sh
cargo xtask extract-data
cargo test --locked --workspace
cargo build --locked --release
cargo run --locked --release
```

The first command downloads the pinned official server bundle and checks its SHA-1 against the value from Mojang's 26.4 metadata. To reuse an existing bundle, set `VANARELAY_SERVER_JAR` to its absolute path before extraction. Java runs the development-time report generator. The proxy embeds only the extracted packet and command IDs it needs.

For a specific target, install the matching Rust standard library with `rustup target add <target>` and run `cargo build --locked --release --target <target>`. Cross-compiling also requires the target C compiler, assembler and linker.

| OS | x86-64 | ARM64 |
| --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` |
| Linux | `x86_64-unknown-linux-musl` | `aarch64-unknown-linux-musl` |

The Windows configuration selects a static C runtime. Windows system DLLs are still required. Use the musl targets above for standalone Linux executables.

## First start

Start in a private working directory. VanaRelay creates `vanarelay.toml`, fills in missing top-level settings and generates a random forwarding secret. The default listener is `0.0.0.0:25565`. The initial backend is `127.0.0.1:25566`. Keep the file private and configure matching [backend forwarding](docs/forwarding.md) before attempting to join.

Here is a partial configuration. Edit the existing keys and tables in the generated file.

```toml
bind = "0.0.0.0:25565"
online_mode = true
try = ["lobby", "survival"]
motd = "VanaditeMC"
favicon = ""
passthrough_status = false
max_players = 100
compression_threshold = 256
login_timeout_seconds = 20
connections_per_ip = 8
handshakes_per_minute = 120
logins_per_minute = 15
trusted_proxies = []
log_level = "info"

[servers]
lobby = "127.0.0.1:25566"
survival = "127.0.0.1:25567"

[forced_hosts]
"play.example.org" = "survival"

[groups]
default = ["vanarelay.server", "vanarelay.glist"]
admin = ["vanarelay.*"]

[players]
# "your-verified-player-uuid" = ["admin"]
```

- A forced host is tried first, then the remaining names in `try`. A kick or closed backend advances the order, skipping the failed target. Rapid repeated failures are bounded. Forced hosts affect routing only.
- The proxy serves its own status by default. For a favicon, set a path relative to the configuration file to a 64×64 PNG up to 21 KiB. Passthrough tries the selected backends and falls back to local status.
- A threshold of `-1` disables client compression. The backend negotiates its own threshold. The timeout bounds individual login and configuration stages. Connection counts and fixed one-minute windows apply per source IP.
- For HAProxy, set `trusted_proxies` to the exact IP addresses of the load balancers. This makes PROXY v1/v2 TCP headers mandatory and rejects other peers. An empty list disables header parsing.
- `SERVER_PORT` overrides the listener port. `VANARELAY_SECRET` overrides the TOML secret without persisting the environment value. Never pass the secret on the command line.
- Keep online mode enabled. Offline mode lets anyone claim a name and its offline UUID. Use it only for isolated tests.

## Commands

Every player inherits the default group's grants. Assign extra groups by UUID. Grants are additive and support exact names, `*` and namespace wildcards such as `vanarelay.*`.

| Command | Permission | Effect |
| --- | --- | --- |
| `/server [name]` | `vanarelay.server` | List servers with player counts (click one to move there) or move to one |
| `/glist` | `vanarelay.glist` | Show connected players and servers |
| `/send <player\|all\|current> <server>` | `vanarelay.send` | Queue transfers for one player, everyone or the sender's server |
| `/find <player>` | `vanarelay.find` | Show the current backend |
| `/alert <message>` | `vanarelay.alert` | Broadcast a system message |
| `/ip <player>` | `vanarelay.ip` | Reveal the source IP to authorized operators |
| `/vanarelay [version\|info]` | `vanarelay.admin` | Show proxy information |
| `/vanarelay reload` | `vanarelay.admin` and `vanarelay.reload` | Reload the configuration |

Proxy command names are reserved. Other commands go to the backend. The proxy augments standard root-first command trees. Suggestions are filtered by permission.

The console accepts `version`, `info`, `reload` and `stop`. Ctrl+C and Unix SIGTERM initiate shutdown. Reload rejects changes to `bind`, `trusted_proxies` or `online_mode` until restart. Existing connections keep negotiated settings. Updated routing, permissions and logging apply to subsequent operations. A failed reload keeps the last working settings.

See [Contributing](CONTRIBUTING.md), [Security](SECURITY.md), [Architecture](docs/adr/) and the [Roadmap](ROADMAP.md). Licensed under [GPL-3.0-only](LICENSE).
