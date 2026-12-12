use crate::{
    config::Permissions,
    ids::{
        command_argument_type as arg, command_suggestion_type as suggest, play::clientbound as cb,
    },
    runtime::{Action, Proxy},
    wire::{Encode, Packet, Reader},
};
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

const COMMANDS: [(&str, &[&str]); 7] = [
    ("server", &["server"]),
    ("glist", &[]),
    ("send", &["player", "server"]),
    ("find", &["player"]),
    ("alert", &["message"]),
    ("ip", &["player"]),
    ("vanarelay", &["action"]),
];

fn permitted(c: &dyn Permissions, id: Uuid, name: &str) -> bool {
    let node = if name == "vanarelay" { "admin" } else { name };
    c.allows(id, &format!("vanarelay.{node}"))
}

pub enum Response {
    Switch(String),
    Text(String),
}

impl Proxy {
    pub fn command(&self, id: Uuid, here: &str, line: &str) -> Option<Response> {
        let words: Vec<_> = line.split_ascii_whitespace().collect();
        let lower = words.first()?.to_ascii_lowercase();
        let cmd = lower.as_str();
        let (_, args) = COMMANDS.iter().find(|(name, _)| *name == cmd)?;
        let c = self.config();
        let reply = |s: &str| Some(Response::Text(s.into()));
        if !permitted(c.as_ref(), id, cmd) {
            return reply("Permission denied.");
        }
        let usage = || {
            reply(&format!(
                "Usage: /{cmd} {}",
                args.iter()
                    .map(|a| format!("<{a}>"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ))
        };
        let rest = &words[1..];
        let result = match (cmd, rest) {
            ("server", []) => format!(
                "Current: {here}. Servers: {}",
                c.servers.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
            ("server", [dest]) if c.servers.contains_key(*dest) => {
                return Some(Response::Switch(dest.to_string()));
            }
            ("server", [_]) => return reply("Unknown server."),
            ("glist", []) => {
                let players = self.players.lock();
                let list = players
                    .values()
                    .map(|p| format!("{} ({})", p.name, p.server))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Online ({}): {list}", players.len())
            }
            ("ip" | "find", [target]) => {
                let players = self.players.lock();
                let Some(p) = players.get(&target.to_ascii_lowercase()) else {
                    return reply("Player not found.");
                };
                if cmd == "ip" {
                    format!("{}: {}", p.name, p.ip)
                } else {
                    format!("{}: {}", p.name, p.server)
                }
            }
            ("send", [target, dest]) => {
                if !c.servers.contains_key(*dest) {
                    return reply("Unknown server.");
                }
                let mut count = 0;
                for p in self.players.lock().values() {
                    let selected = match *target {
                        "all" => true,
                        "current" => p.server == here,
                        name => p.name.eq_ignore_ascii_case(name),
                    };
                    if selected
                        && p.server != *dest
                        && p.tx.try_send(Action::Switch(dest.to_string())).is_ok()
                    {
                        count += 1;
                    }
                }
                format!("Queued {count} transfer(s).")
            }
            ("alert", [_, ..]) => {
                let body = format!("[Alert] {}", rest.join(" "));
                let count = self
                    .players
                    .lock()
                    .values()
                    .filter(|p| p.tx.try_send(Action::Message(body.clone())).is_ok())
                    .count();
                format!("Queued alert for {count} player(s).")
            }
            ("vanarelay", ["version"] | []) => format!(
                "VanaRelay {} / Minecraft {}",
                env!("CARGO_PKG_VERSION"),
                crate::VERSION
            ),
            ("vanarelay", ["info"]) => format!(
                "{} players, {} servers, online mode: {}",
                self.count(),
                c.servers.len(),
                c.online_mode
            ),
            ("vanarelay", ["reload"]) => {
                if !permitted(c.as_ref(), id, "reload") {
                    return reply("Permission denied.");
                }
                match self.reload() {
                    Ok(()) => "Configuration reloaded.".into(),
                    Err(e) => format!("Reload failed: {e}"),
                }
            }
            _ => return usage(),
        };
        Some(Response::Text(result))
    }

    pub fn suggestions(&self, id: Uuid, p: &Packet) -> Result<Option<Packet>> {
        let mut r = p.reader();
        let tx = r.var()?;
        let line = r.string(32767)?;
        r.end()?;
        let plain = line.strip_prefix('/').unwrap_or(line);
        let Some((before, partial)) = plain.rsplit_once(' ') else {
            return Ok(None);
        };
        let mut parts = before.split_ascii_whitespace();
        let cmd = parts.next().unwrap_or_default();
        let Some((_, args)) = COMMANDS.iter().find(|(name, _)| *name == cmd) else {
            return Ok(None);
        };
        let c = self.config();
        let mut values: Vec<String> = vec![];
        if permitted(c.as_ref(), id, cmd) {
            match args.get(parts.count()).copied() {
                Some("server") => values.extend(c.servers.keys().cloned()),
                Some("player") => {
                    values.extend(self.players.lock().values().map(|p| p.name.clone()));
                    if cmd == "send" {
                        values.extend(["all".into(), "current".into()]);
                    }
                }
                Some("action") => {
                    values.extend(["version".into(), "info".into()]);
                    if permitted(c.as_ref(), id, "reload") {
                        values.push("reload".into());
                    }
                }
                _ => {}
            }
        }
        let prefix = partial.to_ascii_lowercase();
        values.retain(|v| v.to_ascii_lowercase().starts_with(&prefix));
        values.truncate(1000);
        let n = partial.encode_utf16().count() as i32;
        let mut b = vec![];
        b.var(tx)
            .var(line.encode_utf16().count() as i32 - n)
            .var(n)
            .var(values.len() as i32);
        for v in values {
            b.string(&v).push(0);
        }
        Ok(Some(Packet::new(cb::COMMAND_SUGGESTIONS, b)))
    }
}

/// Keep backend node indices and parser-specific data intact. The vanilla
/// serializer visits the root first and writes its index after the node list.
pub fn merge(body: &[u8], permissions: &dyn Permissions, id: Uuid) -> Result<Vec<u8>> {
    let mut r = Reader(body);
    let count = r.count(1 << 20)?;
    ensure!(
        count > 0 && r.byte()? == 0,
        "expected root-first command tree"
    );
    let children = r.count(count)?;
    let start = r.0;
    for _ in 0..children {
        r.count(count - 1)?;
    }
    let links = &start[..start.len() - r.0.len()];
    let tail = r.0.strip_suffix(&[0]).context("nonzero command root")?;
    let mut extra = vec![];
    let mut roots = vec![];
    let mut next = count as i32;
    for (name, args) in COMMANDS {
        if !permitted(permissions, id, name) {
            continue;
        }
        roots.push(next);
        let executable = args.is_empty() || matches!(name, "server" | "vanarelay");
        extra.push(if executable { 5 } else { 1 });
        extra.var(i32::from(!args.is_empty()));
        if !args.is_empty() {
            extra.var(next + 1);
        }
        extra.string(name);
        next += 1;
        for (i, key) in args.iter().enumerate() {
            let last = i + 1 == args.len();
            let message = *key == "message";
            extra.push(2 | if last { 4 } else { 0 } | if message { 0 } else { 16 });
            extra.var(i32::from(!last));
            if !last {
                extra.var(next + 1);
            }
            extra.string(key);
            if message {
                extra.var(arg::GREEDY_STRING);
            } else {
                extra.var(arg::WORD).var(suggest::ASK_SERVER);
            }
            next += 1;
        }
    }
    let mut out = vec![];
    out.var(next)
        .var(0)
        .var((children + roots.len()) as i32)
        .raw(links);
    for idx in roots {
        out.var(idx);
    }
    out.raw(tail).raw(&extra).var(0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tree_keeps_backend_literals_and_hides_admin() -> Result<()> {
        let c = crate::config::Config::fresh()?;
        let b = merge(&[2, 0, 1, 1, 5, 0, 2, b't', b'p', 0], &c, Uuid::nil())?;
        assert_eq!(&b[..11], &[5, 0, 3, 1, 2, 4, 5, 0, 2, b't', b'p']);
        assert!(!b.windows(5).any(|s| s == b"alert"));
        assert!(b.windows(5).any(|s| s == b"glist"));
        Ok(())
    }
    #[test]
    fn administration_and_target_selection() -> Result<()> {
        let admin = crate::auth::Profile::offline("Alex");
        let guest = crate::auth::Profile::offline("Steve");
        let mut c = crate::config::Config::fresh()?;
        c.players.insert(admin.id, vec!["admin".into()]);
        c.servers.insert("game".into(), "127.0.0.1:25567".into());
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("proxy.toml");
        std::fs::write(&file, toml::to_string(&c)?)?;
        let proxy = Proxy::new(c, file)?;
        let ip = "127.0.0.1".parse()?;
        let (_a, mut a) = proxy.register(&admin, ip)?;
        let (_g, mut g) = proxy.register(&guest, ip)?;
        assert!(proxy.register(&guest, ip).is_err());
        proxy.connected(&guest, "lobby");
        proxy.connected(&admin, "lobby");
        for (command, expected) in [
            ("find Steve", "lobby"),
            ("ip steve", "127.0.0.1"),
            ("glist", "Online (2)"),
            ("vanarelay version", "VanaRelay"),
            ("vanarelay info", "2 players"),
            ("server", "game"),
            ("send Steve game", "Queued 1"),
            ("send current game", "Queued 2"),
            ("send all game", "Queued 2"),
            ("alert Server maintenance", "Queued alert"),
            ("vanarelay reload", "reloaded"),
        ] {
            let Some(Response::Text(text)) = proxy.command(admin.id, "lobby", command) else {
                panic!("{command}")
            };
            assert!(text.contains(expected), "{command} returned {text}");
        }
        for (queue, count) in [(&mut a, 2), (&mut g, 3)] {
            for _ in 0..count {
                assert!(matches!(queue.try_recv()?,Action::Switch(s) if s=="game"));
            }
            assert!(
                matches!(queue.try_recv()?,Action::Message(m) if m=="[Alert] Server maintenance")
            );
            assert!(matches!(queue.try_recv()?, Action::Refresh));
        }
        for line in [
            "/send ",
            "/send Steve ",
            "/ip ",
            "/find ",
            "/vanarelay ",
            "/server ",
        ] {
            let mut b = vec![];
            b.var(1).string(line);
            let result = proxy
                .suggestions(
                    admin.id,
                    &Packet::new(crate::ids::play::serverbound::COMMAND_SUGGESTION, b),
                )?
                .unwrap();
            let mut r = result.reader();
            r.var()?;
            r.var()?;
            r.var()?;
            assert!(r.var()? > 0);
        }
        Ok(())
    }
}
