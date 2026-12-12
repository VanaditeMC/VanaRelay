# ADR 0001 — Pin one wire version and forward opaque packets

Accepted, 2026-12-12

VanaRelay supports Minecraft Java Edition 26.4, protocol 778. The development task verifies the exact server bundle against the SHA-1 in the official version metadata and runs its data generator. Packet and command registry IDs are compiled from local reports. No jar, report or ID table belongs in Git. The executable contains no JVM dependency.

Each TCP session owns independent frontend and backend codecs. The proxy inspects the fields needed for identity, routing, commands, phase transitions and UI cleanup. It relays registry, tag, chunk and most play data byte for byte after removing framing. This avoids translating world data or maintaining a second registry model.

The 26.4 jar was inspected locally with `javap` for the login query and key packets, connection options, commands and suggestions, player list updates, team and objective operations, and light masks. The light codec uses byte-length BitSets. Player update actions are a separate fixed-width EnumSet. The cryptographic test fixture is from the Vanadite project's recorded 26.4 key exchange.

The client stays connected during a transfer. After backend login the proxy clears tracked UI state, requests configuration, waits for the play acknowledgement, and forwards the next configuration and world login. The new backend owns registry and world synchronization. A target that rejects login leaves the old connection active during an explicit switch. Failure after the transition starts uses the configured fallback order.
