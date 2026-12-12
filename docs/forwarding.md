# Identity forwarding

VanaRelay speaks Velocity Modern Forwarding v1 (MODERN_DEFAULT). No VanaRelay extension is defined. The integration suite uses fake servers while the Vanadite receiver is pending.

## Operator contract

Keep `online_mode = true` on VanaRelay. Start it once to create `vanarelay.toml`. Copy the exact `forwarding_secret` text to each backend using a private channel. When `VANARELAY_SECRET` is set, its value takes precedence over the file. The default is 32 random bytes represented by 64 hex characters. Use those characters as UTF-8 bytes without hex decoding or a trailing newline.

The expected Vanadite configuration is shown below. This is a proposed server-side setting. Do not expose an offline backend to the public internet.

```toml
[server]
online_mode = false

[proxy]
mode = "velocity"
secret = "<same secret as on the proxy>"
```

Restrict backend ingress to the proxy, for example through a private network and firewall. The signature authenticates the profile data. It does not encrypt backend traffic or bind it to a nonce. Anyone with the secret can sign profiles. Rotate it across the network if disclosed. Use a separate secret for each independent network.

## Login exchange

1. VanaRelay sends a protocol 778 handshake and a login hello with the resolved name and UUID. The public client's claimed UUID is ignored.
2. Before login finishes, Vanadite sends a clientbound `custom_query`. Its body is the VarInt transaction ID, the identifier `velocity:player_info`, and exactly one unsigned byte with the highest supported version.
3. VanaRelay sends `custom_query_answer` with that transaction ID, a true presence flag, a 32-byte HMAC-SHA256 tag, and the payload below. There is no inner length around the tag or payload. An unknown channel receives the transaction ID and a false presence flag. Missing, duplicate, malformed and version-zero forwarding requests fail the login.
4. Vanadite must verify the tag over the entire remaining payload in constant time before trusting any field. Reject unsigned connections, malformed fields, unsupported versions, trailing data and inconsistent identities. Return the forwarded UUID and name in `login_finished`. VanaRelay checks both before acknowledging.
5. The backend may negotiate 26.4 compression. It must leave online authentication to the proxy. The proxy uses a new signed exchange for every backend connection, including fallback.

| Signed field | Wire representation |
| --- | --- |
| Version | VarInt, currently 1 for any offer of 1 or higher |
| Client IP | String, canonical IPv4 or IPv6 without a port |
| Player ID | 16 bytes, UUID in network order |
| Player name | String |
| Property count | VarInt |
| Each property | String name, String value, Boolean signature present, then String signature if present |

Strings contain a VarInt byte length followed by UTF-8. The transaction ID, presence flag and tag are outside the MAC input. Property order and signatures are preserved. In explicit offline mode VanaRelay derives a version-3 UUID from `OfflinePlayer:<name>` and forwards zero properties. The MAC cannot make an offline identity trustworthy.

## Verification

Run `cargo test --test network` and `cargo test --lib backend::tests`. The fake receiver checks the MAC, negotiated version, IP, UUID, name and property count. Separate tests cover signed properties, tampering and invalid offers. Once Vanadite implements the receiver, run two private instances with distinct addresses, repeat login and switching, and verify rejection with a different secret and with a direct unsigned client. A real Vanadite run is still outstanding.
