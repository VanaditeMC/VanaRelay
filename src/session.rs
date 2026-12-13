use crate::{
    PROTOCOL, VERSION, admission,
    auth::{self, Profile},
    backend,
    commands::{self, Response},
    config::Config,
    display::{self, Display},
    ids::{
        configuration::{clientbound as cc, serverbound as cs},
        handshake, login,
        play::{clientbound as pc, serverbound as ps},
        status,
    },
    runtime::{Action, Event, Proxy},
    wire::{Encode, Link, Packet},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinSet,
    time::timeout,
};

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Handshake,
    Login,
    Config,
    Play,
}

impl Proxy {
    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        let mut stop = self.stop.subscribe();
        let mut tasks = JoinSet::new();
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        while !*stop.borrow() {
            tokio::select! {
                _ = stop.changed() => break,
                _ = tick.tick() => self.limits.prune(),
                Some(joined) = tasks.join_next() => {
                    if let Err(e) = joined { tracing::error!("Session failed: {e}"); }
                },
                socket = listener.accept() => {
                    let (stream, addr) = socket?;
                    let proxy = self.clone();
                    if tasks.len() >= 8192 { continue; }
                    tasks.spawn(async move {
                        if let Err(e) = proxy.accept(stream, addr.ip()).await {
                            tracing::debug!("Connection ended: {e}");
                        }
                    });
                }
            }
        }
        let _ = timeout(Duration::from_secs(5), async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        Ok(())
    }

    async fn accept(&self, mut stream: TcpStream, peer: IpAddr) -> Result<()> {
        let c = self.config();
        let mut stop = self.stop.subscribe();
        if *stop.borrow() {
            return Ok(());
        }
        let ip = timeout(c.timeout(), admission::address(&mut stream, peer, &c)).await??;
        let lease = self.limits.enter(ip, &c)?;
        let mut client = Link::new(stream);
        let mut phase = Phase::Handshake;
        let mut reason = "Invalid handshake.";
        let run = async {
            let p = timeout(c.timeout(), client.recv()).await??;
            let mut r = p.expect(handshake::serverbound::INTENTION)?;
            let protocol = r.var()?;
            let host = r.string(255)?.to_string();
            ensure!(
                !host.is_empty() && !host.contains(char::is_control),
                "invalid host"
            );
            r.take(2)?;
            let intent = r.var()?;
            r.end()?;
            if intent == 1 {
                return timeout(c.timeout(), self.status(&mut client, &host, &c)).await?;
            }
            ensure!(matches!(intent, 2 | 3), "invalid intent");
            phase = Phase::Login;
            reason = "Please use Minecraft 26.4.";
            ensure!(protocol == PROTOCOL, "wrong version");
            reason = "Too many logins. Please retry later.";
            lease.login(&c)?;
            reason = "Login failed. Check your username and Minecraft session.";
            let profile =
                match timeout(c.timeout(), auth::authenticate(&mut client, c.online_mode)).await {
                    Ok(p) => p?,
                    Err(e) => {
                        reason = "Login timed out.";
                        return Err(e.into());
                    }
                };
            reason = "Player already connected or proxy full.";
            let (_member, rx) = self.register(&profile, ip)?;
            self.events.observe(Event::Login(&profile));
            let mut session = Session {
                proxy: self,
                ip,
                host,
                profile,
                rx,
                display: Display::default(),
                tree: None,
                info: None,
            };
            reason = "No compatible backend available.";
            let (name, mut back) = timeout(c.timeout(), session.next(&c, None)).await??;
            reason = "Login acknowledgement failed or timed out.";
            timeout(c.timeout(), self.finish(&mut client, &session.profile, &c)).await??;
            phase = Phase::Config;
            reason = "Backend connection lost. No fallback available.";
            session.run(&mut client, &mut back, name, &mut phase).await
        };
        let result = tokio::select! {
            _ = stop.changed() => {
                reason = "VanaRelay is shutting down.";
                Ok(())
            }
            result = run => result,
        };
        if phase != Phase::Handshake {
            let _ = disconnect(&mut client, phase, reason).await;
        }
        result
    }

    async fn status(&self, link: &mut Link, host: &str, c: &Config) -> Result<()> {
        link.ack(status::serverbound::STATUS_REQUEST).await?;
        let mut json = serde_json::json!({
            "version":{"name":VERSION,"protocol":PROTOCOL},
            "description":{"text":c.motd},
            "players":{"online":self.count(),"max":c.max_players},
            "enforcesSecureChat":false
        });
        if let Some(icon) = &c.icon {
            json["favicon"] = icon.clone().into();
        }
        let mut response = json.to_string();
        if c.passthrough_status {
            for name in c.route(host) {
                if let Ok(Ok(s)) = timeout(
                    Duration::from_secs(2),
                    backend::status(&c.servers[&name], host),
                )
                .await
                {
                    response = s;
                    break;
                }
            }
        }
        link.send(
            status::clientbound::STATUS_RESPONSE,
            Vec::new().string(&response),
        )
        .await?;
        let ping = link.recv().await?;
        let time = ping
            .expect(status::serverbound::PING_REQUEST)?
            .array::<8>()?;
        link.send(status::clientbound::PONG_RESPONSE, &time).await
    }

    async fn finish(&self, link: &mut Link, profile: &Profile, c: &Config) -> Result<()> {
        use login::{clientbound as cb, serverbound as sb};
        let compression = usize::try_from(c.compression_threshold).ok();
        if compression.is_some() {
            link.send(
                cb::SETUP_COMPRESSION,
                Vec::new().var(c.compression_threshold),
            )
            .await?;
        }
        let mut b = vec![];
        profile.encode(&mut b);
        b.raw(&self.session)
            .push(if compression.is_some() { 2 } else { 0 });
        link.send(cb::LOGIN_FINISHED, &b).await?;
        let ack = link.recv().await?;
        if ack.id == sb::LOGIN_ACKNOWLEDGED {
            ack.reader().end()?;
        } else {
            ensure!(
                compression.is_some() && ack.id == 0,
                "bad login acknowledgement"
            );
            let mut r = ack.reader();
            ensure!(
                r.var()? == sb::LOGIN_ACKNOWLEDGED,
                "bad login acknowledgement"
            );
            r.end()?;
        }
        link.compression = compression;
        Ok(())
    }
}
async fn disconnect(link: &mut Link, phase: Phase, msg: &str) -> Result<()> {
    match phase {
        Phase::Handshake => Ok(()),
        Phase::Login => {
            link.send(
                login::clientbound::LOGIN_DISCONNECT,
                Vec::new().string(&serde_json::json!({"text":msg}).to_string()),
            )
            .await
        }
        Phase::Config => link.send(cc::DISCONNECT, &display::text(msg)).await,
        Phase::Play => link.send(pc::DISCONNECT, &display::text(msg)).await,
    }
}

struct Session<'a> {
    proxy: &'a Proxy,
    ip: IpAddr,
    host: String,
    profile: Profile,
    rx: mpsc::Receiver<Action>,
    display: Display,
    tree: Option<Vec<u8>>,
    info: Option<Vec<u8>>,
}
enum Transition {
    Move(String, Box<Link>),
    Lost,
    Reconfigure,
}

impl Session<'_> {
    async fn open(&self, c: &Config, name: &str) -> Result<Link> {
        timeout(
            c.timeout().min(Duration::from_secs(5)),
            backend::login(c, name, &self.host, self.ip, &self.profile),
        )
        .await?
    }
    async fn next(&self, c: &Config, failed: Option<&str>) -> Result<(String, Link)> {
        let mut names = c.route(&self.host);
        if let Some(i) = names.iter().position(|n| Some(n.as_str()) == failed) {
            names.rotate_left(i + 1);
        }
        for name in names {
            if Some(name.as_str()) == failed {
                continue;
            }
            match self.open(c, &name).await {
                Ok(link) => return Ok((name, link)),
                Err(e) => tracing::warn!(backend=%name,"Backend login failed: {e}"),
            }
        }
        bail!("all backends unavailable")
    }

    async fn run(
        &mut self,
        client: &mut Link,
        back: &mut Link,
        mut name: String,
        phase: &mut Phase,
    ) -> Result<()> {
        let mut failures = 0;
        loop {
            let c = self.proxy.config();
            if *phase == Phase::Play {
                timeout(c.timeout(), self.restart(client)).await??;
                *phase = Phase::Config;
            }
            self.tree = None;
            let ready = match timeout(c.timeout(), self.configure(client, back, phase)).await {
                Ok(result) => result?,
                Err(_) => {
                    tracing::warn!(backend=%name, "Configuration timed out");
                    false
                }
            };
            let since = Instant::now();
            let change = if ready {
                self.proxy.connected(&self.profile, &name);
                self.play(client, back, &name).await?
            } else {
                Transition::Lost
            };
            match change {
                Transition::Move(dest, new) => {
                    name = dest;
                    *back = *new;
                    failures = 0;
                }
                Transition::Reconfigure => {
                    timeout(c.timeout(), self.restart(client)).await??;
                    *phase = Phase::Config;
                    back.send(ps::CONFIGURATION_ACKNOWLEDGED, &[]).await?;
                }
                Transition::Lost => {
                    if since.elapsed() > Duration::from_secs(30) {
                        failures = 0;
                    }
                    failures += 1;
                    let latest = self.proxy.config();
                    ensure!(failures <= latest.servers.len(), "fallback loop");
                    (name, *back) =
                        timeout(latest.timeout(), self.next(&latest, Some(&name))).await??;
                }
            }
        }
    }

    async fn restart(&mut self, client: &mut Link) -> Result<()> {
        for packet in std::mem::take(&mut self.display).cleanup() {
            client.relay(&packet).await?;
        }
        client.send(pc::START_CONFIGURATION, &[]).await?;
        loop {
            let p = client.recv().await?;
            if p.id == ps::CONFIGURATION_ACKNOWLEDGED {
                return p.reader().end();
            }
            if p.id == ps::CLIENT_INFORMATION {
                self.info = Some(p.body);
            }
        }
    }
    fn commands(&self) -> Vec<u8> {
        let original = self.tree.as_deref().unwrap_or(&[1, 0, 0, 0]);
        match commands::merge(original, self.proxy.config().as_ref(), self.profile.id) {
            Ok(merged) => merged,
            Err(e) => {
                tracing::warn!("Command tree preserved without proxy commands: {e}");
                original.to_vec()
            }
        }
    }
    async fn configure(
        &mut self,
        client: &mut Link,
        back: &mut Link,
        phase: &mut Phase,
    ) -> Result<bool> {
        if let Some(info) = &self.info
            && back.send(cs::CLIENT_INFORMATION, info).await.is_err()
        {
            return Ok(false);
        }
        let mut finishing = false;
        loop {
            tokio::select! {
                p = back.recv(), if !finishing => {
                    let Ok(mut p) = p else { return Ok(false) };
                    if p.id == cc::DISCONNECT { return Ok(false) }
                    if p.id == cc::COMMANDS {
                        self.tree = Some(p.body);
                        p.body = self.commands();
                    }
                    finishing = p.id == cc::FINISH_CONFIGURATION;
                    client.relay(&p).await?;
                }
                p = client.recv() => {
                    let p = p?;
                    if p.id == cs::CLIENT_INFORMATION {
                        self.info = Some(p.body.clone());
                    }
                    if p.id == cs::FINISH_CONFIGURATION {
                        ensure!(finishing && p.body.is_empty(), "premature configuration ack");
                        *phase = Phase::Play;
                        if back.relay(&p).await.is_err() { return Ok(false) }
                        break
                    }
                    if back.relay(&p).await.is_err() { return Ok(false) }
                }
            }
        }
        let Ok(first) = back.recv().await else {
            return Ok(false);
        };
        if first.id != pc::LOGIN {
            return Ok(false);
        }
        client.relay(&first).await?;
        if self.tree.is_none() {
            client.send(pc::COMMANDS, &self.commands()).await?;
        }
        Ok(true)
    }
    async fn play(&mut self, client: &mut Link, back: &mut Link, here: &str) -> Result<Transition> {
        loop {
            let action = tokio::select! {
                p = back.recv() => {
                    let Ok(mut p) = p else { return Ok(Transition::Lost) };
                    match p.id {
                        pc::DISCONNECT => return Ok(Transition::Lost),
                        pc::START_CONFIGURATION => return Ok(Transition::Reconfigure),
                        pc::COMMANDS => {
                            self.tree = Some(p.body);
                            p.body = self.commands();
                        }
                        _ => self.display.observe(&p)?,
                    }
                    client.relay(&p).await?;
                    continue
                }
                p = client.recv() => {
                    let p = p?;
                    match self.intercept(&p, here, client).await? {
                        Some(a) => a,
                        None => {
                            if back.relay(&p).await.is_err() { return Ok(Transition::Lost) }
                            continue
                        }
                    }
                }
                a = self.rx.recv() => a.context("player removed")?
            };
            match action {
                Action::Switch(dest) => {
                    if dest == here {
                        client.relay(&display::chat("Already connected.")).await?;
                        continue;
                    }
                    match self.open(&self.proxy.config(), &dest).await {
                        Ok(new) => return Ok(Transition::Move(dest, Box::new(new))),
                        Err(e) => {
                            tracing::warn!(backend=%dest,"Transfer failed: {e}");
                            client.relay(&display::chat("Server unavailable.")).await?;
                        }
                    }
                }
                Action::Message(msg) => client.relay(&display::chat(&msg)).await?,
                Action::Rich(component) => client.relay(&display::rich(&component)).await?,
                Action::Consumed => {}
                Action::Refresh => client.send(pc::COMMANDS, &self.commands()).await?,
            }
        }
    }
    async fn intercept(
        &mut self,
        p: &Packet,
        here: &str,
        client: &mut Link,
    ) -> Result<Option<Action>> {
        let player = self.profile.id;
        match p.id {
            ps::CHAT_COMMAND | ps::CHAT_COMMAND_SIGNED => {
                let text = p.reader().string(32767)?;
                self.proxy.events.observe(Event::Command { player, text });
                if let Some(reply) = self.proxy.command(player, here, text) {
                    return Ok(Some(match reply {
                        Response::Switch(dest) => Action::Switch(dest),
                        Response::Text(msg) => Action::Message(msg),
                        Response::Rich(component) => Action::Rich(component),
                    }));
                }
            }
            ps::CHAT => self.proxy.events.observe(Event::Chat {
                player,
                text: p.reader().string(32767)?,
            }),
            ps::CLIENT_INFORMATION => self.info = Some(p.body.clone()),
            ps::COMMAND_SUGGESTION => {
                if let Some(reply) = self.proxy.suggestions(player, p)? {
                    client.relay(&reply).await?;
                    return Ok(Some(Action::Consumed));
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
