use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    time::Duration,
};
use toml_edit::DocumentMut;
use uuid::Uuid;

type Map<T> = BTreeMap<String, T>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub bind: SocketAddr,
    pub online_mode: bool,
    pub forwarding_secret: String,
    pub compression_threshold: i32,
    pub login_timeout_seconds: u64,
    pub connections_per_ip: usize,
    pub handshakes_per_minute: u32,
    pub logins_per_minute: u32,
    pub trusted_proxies: Vec<IpAddr>,
    pub max_players: usize,
    pub log_level: String,
    pub motd: String,
    pub favicon: String,
    pub passthrough_status: bool,
    #[serde(rename = "try")]
    pub order: Vec<String>,
    pub servers: Map<String>,
    pub forced_hosts: Map<String>,
    pub groups: Map<Vec<String>>,
    pub players: BTreeMap<Uuid, Vec<String>>,
    #[serde(skip)]
    pub icon: Option<String>,
}

impl Config {
    pub fn fresh() -> Result<Self> {
        Ok(Self {
            bind: "0.0.0.0:25565".parse()?,
            online_mode: true,
            forwarding_secret: hex::encode(crate::auth::random::<32>()?),
            compression_threshold: 256,
            login_timeout_seconds: 20,
            connections_per_ip: 8,
            handshakes_per_minute: 120,
            logins_per_minute: 15,
            trusted_proxies: vec![],
            max_players: 100,
            log_level: "info".into(),
            motd: "A VanaRelay network".into(),
            favicon: String::new(),
            icon: None,
            passthrough_status: false,
            order: vec!["lobby".into()],
            servers: Map::from([("lobby".into(), "127.0.0.1:25566".into())]),
            forced_hosts: Map::new(),
            groups: Map::from([
                (
                    "default".into(),
                    vec!["vanarelay.server".into(), "vanarelay.glist".into()],
                ),
                ("admin".into(), vec!["vanarelay.*".into()]),
            ]),
            players: BTreeMap::new(),
        })
    }

    pub fn load(path: &Path) -> Result<Self> {
        let input = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut doc = input
            .parse::<DocumentMut>()
            .map_err(|e| field_error(&input, e.span(), e.message()))?;
        let mut defaults = Self::fresh()?;
        if let Some(servers) = doc.get("servers").and_then(toml_edit::Item::as_table_like) {
            defaults.order = servers.iter().map(|(name, _)| name.to_owned()).collect();
        }
        let defaults = toml::to_string(&defaults)?.parse::<DocumentMut>()?;
        let mut changed = false;
        for (k, v) in defaults.iter() {
            if !doc.contains_key(k) {
                doc.insert(k, v.clone());
                changed = true;
            }
        }
        let text = doc.to_string();
        let mut c: Self =
            toml::from_str(&text).map_err(|e| field_error(&text, e.span(), e.message()))?;
        if let Ok(secret) = std::env::var("VANARELAY_SECRET") {
            c.forwarding_secret = secret;
        }
        if let Ok(port) = std::env::var("SERVER_PORT") {
            c.bind
                .set_port(port.parse().context("bind: invalid SERVER_PORT")?);
        }
        c.validate()?;
        if !c.favicon.is_empty() {
            let bytes = fs::read(path.parent().unwrap_or(Path::new(".")).join(&c.favicon))
                .context("favicon: cannot open file")?;
            ensure!(
                bytes.len() <= 21504
                    && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                    && bytes.get(12..24) == Some(&b"IHDR\0\0\0@\0\0\0@"[..]),
                "favicon: expected a 64x64 PNG up to 21 KiB"
            );
            c.icon = Some(format!(
                "data:image/png;base64,{}",
                BASE64_STANDARD.encode(bytes)
            ));
        }
        if changed {
            use std::io::Write;
            let mut opts = fs::OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let tmp = path.with_extension("toml.tmp");
            let mut file = opts.open(&tmp).context("writing configuration defaults")?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(tmp, path)?;
        }
        Ok(c)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.forwarding_secret.trim().len() >= 32,
            "forwarding_secret: use at least 32 bytes"
        );
        ensure!(self.bind.port() != 0, "bind: invalid port");
        ensure!(
            (-1..=8_388_608).contains(&self.compression_threshold),
            "compression_threshold: expected -1 through 8388608"
        );
        ensure!(
            (1..=120).contains(&self.login_timeout_seconds),
            "login_timeout_seconds: expected 1 through 120"
        );
        ensure!(self.max_players > 0, "max_players: expected positive count");
        ensure!(
            self.connections_per_ip > 0,
            "connections_per_ip: expected positive count"
        );
        ensure!(
            self.handshakes_per_minute > 0,
            "handshakes_per_minute: expected positive count"
        );
        ensure!(
            self.logins_per_minute > 0,
            "logins_per_minute: expected positive count"
        );
        ensure!(
            self.motd.encode_utf16().count() <= 512,
            "motd: maximum 512 UTF-16 units"
        );
        self.level()?;
        ensure!(!self.order.is_empty(), "try: expected at least one backend");
        for name in &self.order {
            ensure!(
                self.servers.contains_key(name),
                "try: unknown server {name}"
            );
        }
        for (h, name) in &self.forced_hosts {
            ensure!(
                h == &normalize(h) && !h.is_empty() && self.servers.contains_key(name),
                "forced_hosts.{h}: use a lowercase hostname and a configured server"
            );
        }
        for (name, addr) in &self.servers {
            let valid = addr.rsplit_once(':').is_some_and(|(host, port)| {
                !host.is_empty()
                    && !host.contains(char::is_whitespace)
                    && port.parse::<u16>().is_ok_and(|p| p != 0)
            });
            ensure!(
                valid
                    && (1..=64).contains(&name.len())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)),
                "servers.{name}: expected simple name and host:port"
            );
        }
        for (id, groups) in &self.players {
            for group in groups {
                ensure!(
                    self.groups.contains_key(group),
                    "players.{id}: unknown group {group}"
                );
            }
        }
        Ok(())
    }

    pub fn level(&self) -> Result<tracing::level_filters::LevelFilter> {
        self.log_level
            .parse()
            .context("log_level: expected trace, debug, info, warn, error or off")
    }
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.login_timeout_seconds)
    }
    pub fn route(&self, host: &str) -> Vec<String> {
        let mut route = vec![];
        for name in self
            .forced_hosts
            .get(&normalize(host))
            .into_iter()
            .chain(&self.order)
        {
            if !route.contains(name) {
                route.push(name.clone());
            }
        }
        route
    }
    pub fn warn_offline(&self) {
        if !self.online_mode {
            eprintln!(
                "WARNING: OFFLINE MODE. Names are unverified. Anyone can impersonate players. Use only on an isolated test network."
            );
        }
    }
}
fn normalize(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn field_error(text: &str, span: Option<std::ops::Range<usize>>, message: &str) -> anyhow::Error {
    let line = span.map_or(0, |s| {
        text.as_bytes()[..s.start.min(text.len())]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
    });
    let key = text
        .lines()
        .nth(line)
        .and_then(|l| l.split_once('='))
        .map_or("TOML", |(k, _)| k.trim());
    if key.contains("forwarding_secret") {
        anyhow::anyhow!("forwarding_secret: invalid value")
    } else {
        anyhow::anyhow!("{key} at line {}: {message}", line + 1)
    }
}

pub trait Permissions: Send + Sync {
    fn allows(&self, id: Uuid, node: &str) -> bool;
}
impl Permissions for Config {
    fn allows(&self, id: Uuid, node: &str) -> bool {
        let matches = |p: &String| {
            p == "*"
                || p == node
                || p.strip_suffix(".*").is_some_and(|prefix| {
                    node.strip_prefix(prefix)
                        .is_some_and(|s| s.starts_with('.'))
                })
        };
        std::iter::once("default")
            .chain(
                self.players
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            )
            .filter_map(|g| self.groups.get(g))
            .flatten()
            .any(matches)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_roundtrip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("proxy.toml");
        fs::write(&file, "# preserved\nmotd = 'Hi'\n")?;
        let c = Config::load(&file)?;
        assert!(c.online_mode);
        assert_eq!(c.motd, "Hi");
        assert!(fs::read_to_string(&file)?.contains("# preserved"));
        assert_eq!(c.forwarding_secret, Config::load(&file)?.forwarding_secret);
        assert_ne!(c.forwarding_secret, Config::fresh()?.forwarding_secret);
        fs::write(&file, "[servers]\nhub = 'localhost:25570'\n")?;
        assert_eq!(Config::load(&file)?.order, ["hub"]);
        for key in ["logins_per_minute", "online_mode", "forwarding_secret"] {
            fs::write(&file, format!("{key} = -123"))?;
            assert!(Config::load(&file).err().unwrap().to_string().contains(key));
        }
        Ok(())
    }
    #[test]
    fn routing_permissions() -> Result<()> {
        let mut c = Config::fresh()?;
        c.servers.insert("game".into(), "localhost:1234".into());
        c.forced_hosts.insert("mc.test".into(), "game".into());
        assert_eq!(c.route("MC.TEST."), ["game", "lobby"]);
        let id = Uuid::nil();
        assert!(!c.allows(id, "vanarelay.ip"));
        c.players.insert(id, vec!["admin".into()]);
        assert!(c.allows(id, "vanarelay.ip"));
        assert!(!c.allows(id, "vanarelay2.ip"));
        c.order.push("missing".into());
        assert!(c.validate().is_err());
        Ok(())
    }
}
