# Security

This development build has no production support commitment. Report vulnerabilities privately to the VanaditeMC maintainers through an established private channel. There is no public reporting endpoint configured in this repository. Do not include production IPs, tokens, private keys, signed profiles or forwarding secrets in public reports.

Keep the proxy in online mode and restrict access to its working directory. On Windows apply an ACL for the service account. The generated secret and any environment override grant the ability to assert identities. Rotate compromised secrets across every backend.

Only accept backend traffic from the proxy on a protected network. A receiver must reject connections with missing or invalid signed data. Follow the [forwarding contract](docs/forwarding.md). Configure trusted PROXY peers explicitly and limit access to the listener when using a load balancer.

The online verifier contacts Mojang's session service over HTTPS with the requested username and session digest. It does not fall back to offline mode on error. Offline UUIDs are predictable. Never grant privileges based on those UUIDs on an untrusted network. Restrict permission to view IP addresses and reload settings.

The default configuration enables connection and login limits. Tune these limits for shared addresses and deployments behind a load balancer. Rate limits do not replace network-level abuse controls.
