use crate::{admission::Limits, auth::Profile, config::Config};
use anyhow::{Result, ensure};
use parking_lot::{Mutex, RwLock};
use std::{collections::BTreeMap, net::IpAddr, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub enum Event<'a> {
    Login(&'a Profile),
    ServerChanged {
        player: Uuid,
        from: Option<&'a str>,
        to: &'a str,
    },
    Chat {
        player: Uuid,
        text: &'a str,
    },
    Command {
        player: Uuid,
        text: &'a str,
    },
}
pub trait Events: Send + Sync {
    fn observe(&self, event: Event<'_>);
}
struct Log;
impl Events for Log {
    fn observe(&self, event: Event<'_>) {
        if let Event::ServerChanged { player, to, .. } = event {
            tracing::info!(%player,server=to,"Connected");
        }
    }
}
pub(crate) enum Action {
    Switch(String),
    Message(String),
    Rich(crate::display::Nbt),
    Refresh,
    Consumed,
}
pub(crate) struct Player {
    pub id: Uuid,
    pub name: String,
    pub ip: IpAddr,
    pub server: String,
    pub tx: mpsc::Sender<Action>,
}
type SetLevel = Box<dyn Fn(tracing::level_filters::LevelFilter) -> Result<()> + Send + Sync>;
pub struct Proxy {
    config: RwLock<Arc<Config>>,
    file: PathBuf,
    reload_lock: Mutex<()>,
    pub(crate) players: Mutex<BTreeMap<String, Player>>,
    pub(crate) limits: Limits,
    pub(crate) stop: watch::Sender<bool>,
    pub(crate) events: Box<dyn Events>,
    pub(crate) session: [u8; 16],
    level: Option<SetLevel>,
}

pub(crate) struct Membership<'a>(&'a Proxy, String);
impl Drop for Membership<'_> {
    fn drop(&mut self) {
        self.0.players.lock().remove(&self.1);
    }
}
impl Proxy {
    pub fn new(c: Config, file: PathBuf) -> Result<Self> {
        c.validate()?;
        c.warn_offline();
        Ok(Self {
            config: RwLock::new(Arc::new(c)),
            file,
            reload_lock: Mutex::new(()),
            players: Mutex::default(),
            limits: Limits::default(),
            stop: watch::channel(false).0,
            events: Box::new(Log),
            session: *uuid::Builder::from_random_bytes(crate::auth::random()?)
                .into_uuid()
                .as_bytes(),
            level: None,
        })
    }
    pub fn with_events(mut self, sink: impl Events + 'static) -> Self {
        self.events = Box::new(sink);
        self
    }
    pub fn with_level(mut self, set: SetLevel) -> Self {
        self.level = Some(set);
        self
    }
    pub fn config(&self) -> Arc<Config> {
        self.config.read().clone()
    }
    pub fn reload(&self) -> Result<()> {
        let _guard = self.reload_lock.lock();
        ensure!(self.file.is_file(), "configuration file missing");
        let c = Config::load(&self.file)?;
        let old = self.config();
        ensure!(old.bind == c.bind, "bind requires restart");
        ensure!(
            old.online_mode == c.online_mode,
            "online_mode requires restart"
        );
        ensure!(
            old.trusted_proxies == c.trusted_proxies,
            "trusted_proxies requires restart"
        );
        if let Some(apply) = &self.level {
            apply(c.level()?)?;
        }
        c.warn_offline();
        *self.config.write() = Arc::new(c);
        for p in self.players.lock().values() {
            let _ = p.tx.try_send(Action::Refresh);
        }
        Ok(())
    }
    pub fn shutdown(&self) {
        self.stop.send_replace(true);
    }
    pub fn count(&self) -> usize {
        self.players.lock().len()
    }
    pub(crate) fn register(
        &self,
        profile: &Profile,
        ip: IpAddr,
    ) -> Result<(Membership<'_>, mpsc::Receiver<Action>)> {
        let max = self.config().max_players;
        let mut players = self.players.lock();
        ensure!(players.len() < max, "Proxy is full");
        let key = profile.name.to_ascii_lowercase();
        ensure!(
            !players.contains_key(&key) && !players.values().any(|p| p.id == profile.id),
            "Already connected"
        );
        let (tx, rx) = mpsc::channel(32);
        players.insert(
            key.clone(),
            Player {
                id: profile.id,
                name: profile.name.clone(),
                ip,
                server: String::new(),
                tx,
            },
        );
        Ok((Membership(self, key), rx))
    }
    pub(crate) fn connected(&self, p: &Profile, to: &str) {
        let Some(old) = self
            .players
            .lock()
            .get_mut(&p.name.to_ascii_lowercase())
            .map(|player| std::mem::replace(&mut player.server, to.into()))
        else {
            return;
        };
        self.events.observe(Event::ServerChanged {
            player: p.id,
            from: (!old.is_empty()).then_some(&old),
            to,
        });
    }
}
