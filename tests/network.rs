//! Real TCP sockets, simulated 26.4 client and two small forwarding backends.
//! Neither endpoint runs Mojang or Vanadite code.
use anyhow::{Result, ensure};
use aws_lc_rs::hmac;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use vanarelay::{
    PROTOCOL, VERSION,
    auth::Profile,
    config::Config,
    ids::{
        configuration::{clientbound as cc, serverbound as cs},
        handshake,
        login::{clientbound as lc, serverbound as ls},
        play::{clientbound as pc, serverbound as ps},
        status::{clientbound as sc, serverbound as ss},
    },
    runtime::Proxy,
    wire::{Encode, Link, Packet},
};

async fn listen() -> Result<TcpListener> {
    Ok(TcpListener::bind("127.0.0.1:0").await?)
}
async fn hello(addr: SocketAddr, intent: i32) -> Result<Link> {
    let mut link = Link::new(TcpStream::connect(addr).await?);
    link.send(
        handshake::serverbound::INTENTION,
        Vec::new()
            .var(PROTOCOL)
            .string("Play.Test.")
            .raw(&addr.port().to_be_bytes())
            .var(intent),
    )
    .await?;
    if intent == 2 {
        link.send(ls::HELLO, Vec::new().string("Steve").raw(&[0x99; 16]))
            .await?;
    }
    Ok(link)
}
async fn expect(link: &mut Link, id: i32) -> Result<Packet> {
    let p = link.recv().await?;
    p.expect(id)?;
    Ok(p)
}
fn world(n: u8) -> Vec<u8> {
    let mut body = vec![];
    body.raw(&(n as i32).to_be_bytes())
        .raw(&[0, 1])
        .string("minecraft:overworld")
        .raw(&[50, 8, 8, 0, 1, 0, 0])
        .string("minecraft:overworld")
        .raw(&[0, 0, 1, 0, 0, 63, 0, 0]);
    body
}
fn registry(n: u8) -> Vec<u8> {
    let mut b = vec![];
    b.string("minecraft:dimension_type")
        .var(1)
        .string(&format!("test:world{n}"))
        .push(0);
    b
}
fn chunk(n: u8) -> Vec<u8> {
    // Synthetic sections. Light masks have byte counts, never long counts.
    let mut b = vec![];
    b.raw(&[0; 8]).var(0).blob(&[n; 2048]).var(0);
    for mask in [&[][..], &[], &[255, 3], &[255, 3]] {
        b.blob(mask);
    }
    b.var(0).var(0);
    b
}

async fn fake(socket: &TcpListener, secret: &str, n: u8) -> Result<Link> {
    let mut b = Link::new(socket.accept().await?.0);
    let handshake = expect(&mut b, handshake::serverbound::INTENTION).await?;
    let mut r = handshake.reader();
    assert_eq!(r.var()?, PROTOCOL);
    assert_eq!(r.string(255)?, "Play.Test.");
    let hello = expect(&mut b, ls::HELLO).await?;
    let mut r = hello.reader();
    assert_eq!(r.string(16)?, "Steve");
    let id = r.uuid()?;
    assert_eq!(id.to_string(), "5627dd98-e6be-3c21-b8a8-e92344183641");
    b.send(
        lc::CUSTOM_QUERY,
        Vec::new().var(500).string("velocity:player_info").raw(&[5]),
    )
    .await?;
    let reply = expect(&mut b, ls::CUSTOM_QUERY_ANSWER).await?;
    let mut r = reply.reader();
    assert_eq!(r.var()?, 500);
    assert_eq!(r.byte()?, 1);
    let tag = r.take(32)?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    ensure!(hmac::verify(&key, r.0, tag).is_ok(), "invalid MAC");
    assert_eq!(r.var()?, 1);
    assert_eq!(r.string(64)?, "127.0.0.1");
    assert_eq!(r.uuid()?, id);
    assert_eq!(r.string(16)?, "Steve");
    assert_eq!(r.var()?, 0);
    r.end()?;
    let compressed = n.is_multiple_of(2);
    if compressed {
        b.send(lc::SETUP_COMPRESSION, &[16]).await?;
    }
    b.send(
        lc::LOGIN_FINISHED,
        Vec::new()
            .raw(id.as_bytes())
            .string("Steve")
            .var(0)
            .raw(&[n; 16])
            .raw(&[if compressed { 2 } else { 0 }]),
    )
    .await?;
    b.ack(ls::LOGIN_ACKNOWLEDGED).await?;
    if compressed {
        b.compression = Some(16);
    }
    expect(&mut b, cs::CLIENT_INFORMATION).await?;
    let mut packs = vec![];
    packs
        .var(1)
        .string("minecraft")
        .string("core")
        .string(VERSION);
    b.send(cc::SELECT_KNOWN_PACKS, &packs).await?;
    assert_eq!(expect(&mut b, cs::SELECT_KNOWN_PACKS).await?.body, packs);
    b.send(cc::REGISTRY_DATA, &registry(n)).await?;
    b.send(cc::UPDATE_TAGS, &[0]).await?;
    b.send(cc::FINISH_CONFIGURATION, &[]).await?;
    b.ack(cs::FINISH_CONFIGURATION).await?;
    b.send(pc::LOGIN, &world(n)).await?;
    b.send(pc::COMMANDS, &[2, 0, 1, 1, 5, 0, 2, b't', b'p', 0])
        .await?;
    b.send(pc::LEVEL_CHUNK_WITH_LIGHT, &chunk(n)).await?;
    b.send(
        pc::PLAYER_INFO_UPDATE,
        Vec::new()
            .raw(&[1, 1])
            .raw(id.as_bytes())
            .string("Steve")
            .var(0),
    )
    .await?;
    b.send(pc::KEEP_ALIVE, &[n; 8]).await?;
    assert_eq!(expect(&mut b, ps::KEEP_ALIVE).await?.body, [n; 8]);
    Ok(b)
}

async fn join(c: &mut Link, n: u8) -> Result<()> {
    if n == 1 {
        expect(c, lc::SETUP_COMPRESSION).await?;
        let p = expect(c, lc::LOGIN_FINISHED).await?;
        let mut r = p.reader();
        assert_eq!(Profile::read(&mut r)?, Profile::offline("Steve"));
        r.uuid()?;
        assert_eq!(r.byte()?, 2);
        c.send(ls::LOGIN_ACKNOWLEDGED, &[]).await?;
        c.compression = Some(32);
        c.send(
            cs::CLIENT_INFORMATION,
            Vec::new().string("en_us").raw(&[8, 0, 1, 127, 1, 0, 1, 0]),
        )
        .await?;
    } else {
        assert_eq!(
            expect(c, pc::PLAYER_INFO_REMOVE).await?.body[1..],
            Profile::offline("Steve").id.as_bytes()[..]
        );
        expect(c, pc::TAB_LIST).await?;
        assert_eq!(expect(c, pc::CLEAR_TITLES).await?.body, [1]);
        c.ack(pc::START_CONFIGURATION).await?;
        c.send(ps::CLIENT_TICK_END, &[]).await?;
        c.send(ps::CONFIGURATION_ACKNOWLEDGED, &[]).await?;
    }
    let packs = expect(c, cc::SELECT_KNOWN_PACKS).await?;
    c.send(cs::SELECT_KNOWN_PACKS, &packs.body).await?;
    assert_eq!(expect(c, cc::REGISTRY_DATA).await?.body, registry(n));
    assert_eq!(expect(c, cc::UPDATE_TAGS).await?.body, [0]);
    c.ack(cc::FINISH_CONFIGURATION).await?;
    c.send(cs::FINISH_CONFIGURATION, &[]).await?;
    assert_eq!(expect(c, pc::LOGIN).await?.body, world(n));
    expect(c, pc::COMMANDS).await?;
    let tree = expect(c, pc::COMMANDS).await?.body;
    assert!(tree.windows(2).any(|s| s == b"tp") && tree.windows(6).any(|s| s == b"server"));
    assert_eq!(expect(c, pc::LEVEL_CHUNK_WITH_LIGHT).await?.body, chunk(n));
    expect(c, pc::PLAYER_INFO_UPDATE).await?;
    let ping = expect(c, pc::KEEP_ALIVE).await?;
    c.send(ps::KEEP_ALIVE, &ping.body).await?;
    Ok(())
}

#[tokio::test]
async fn switch_kick_and_crash() -> Result<()> {
    timeout(Duration::from_secs(15), async {
        let front = listen().await?;
        let addr = front.local_addr()?;
        let lobby = listen().await?;
        let game = listen().await?;
        let mut config = Config::fresh()?;
        config.online_mode = false;
        config.compression_threshold = 32;
        config
            .servers
            .insert("lobby".into(), lobby.local_addr()?.to_string());
        config
            .servers
            .insert("game".into(), game.local_addr()?.to_string());
        config.order = vec!["game".into(), "lobby".into()];
        config
            .forced_hosts
            .insert("play.test".into(), "lobby".into());
        let secret = config.forwarding_secret.clone();
        let proxy = Arc::new(Proxy::new(config, "unused".into())?);
        let task = tokio::spawn(proxy.clone().serve(front));
        let mut client = hello(addr, 2).await?;
        let (_, mut first) = tokio::try_join!(join(&mut client, 1), fake(&lobby, &secret, 1))?;
        client
            .send(
                ps::COMMAND_SUGGESTION,
                Vec::new().var(17).string("/server ga"),
            )
            .await?;
        let reply = expect(&mut client, pc::COMMAND_SUGGESTIONS).await?;
        let mut r = reply.reader();
        assert_eq!([r.var()?, r.var()?, r.var()?, r.var()?], [17, 8, 2, 1]);
        assert_eq!(r.string(16)?, "game");
        client
            .send(ps::CHAT_COMMAND, Vec::new().string("ip Steve"))
            .await?;
        let denied = expect(&mut client, pc::SYSTEM_CHAT).await?;
        assert!(denied.body.windows(6).any(|s| s == b"denied"));
        // The server list is clickable; the current backend is listed without a click target.
        client
            .send(ps::CHAT_COMMAND, Vec::new().string("server"))
            .await?;
        let list = expect(&mut client, pc::SYSTEM_CHAT).await?;
        let has = |body: &[u8], needle: &[u8]| body.windows(needle.len()).any(|w| w == needle);
        for needle in [
            &b"/server game"[..],
            b"run_command",
            b"show_text",
            b"lobby (1)",
            b"game (0)",
        ] {
            assert!(
                has(&list.body, needle),
                "{}",
                String::from_utf8_lossy(needle)
            );
        }
        assert!(!has(&list.body, b"/server lobby"));
        client
            .send(ps::CHAT_COMMAND, Vec::new().string("glist"))
            .await?;
        let online = expect(&mut client, pc::SYSTEM_CHAT).await?;
        assert!(has(&online.body, b"Online (1)"));
        client
            .send(ps::CHAT_COMMAND, Vec::new().string("tp Alex"))
            .await?;
        assert_eq!(
            expect(&mut first, ps::CHAT_COMMAND)
                .await?
                .reader()
                .string(16)?,
            "tp Alex"
        );
        client
            .send(ps::CHAT_COMMAND, Vec::new().string("server game"))
            .await?;
        let (_, mut second) = tokio::try_join!(join(&mut client, 2), fake(&game, &secret, 2))?;
        assert!(first.recv().await.is_err());
        second.send(pc::DISCONNECT, &[8, 0, 0]).await?;
        let (_, third) = tokio::try_join!(join(&mut client, 3), fake(&lobby, &secret, 3))?;
        drop(third);
        let (_, last) = tokio::try_join!(join(&mut client, 4), fake(&game, &secret, 4))?;
        assert_eq!(proxy.count(), 1);
        proxy.shutdown();
        let bye = expect(&mut client, pc::DISCONNECT).await?;
        assert!(bye.body.windows(8).any(|s| s == b"shutting"));
        task.await??;
        assert_eq!(proxy.count(), 0);
        drop(last);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn status_reload_and_passthrough() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        let front = listen().await?;
        let addr = front.local_addr()?;
        let other = listen().await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("proxy.toml");
        let mut c = Config::load(&path)?;
        let proxy = Arc::new(Proxy::new(c.clone(), path.clone())?);
        let task = tokio::spawn(proxy.clone().serve(front));
        for pass in [false, true] {
            if pass {
                c.servers
                    .insert("lobby".into(), other.local_addr()?.to_string());
                c.passthrough_status = true;
                std::fs::write(&path, toml::to_string(&c)?)?;
                proxy.reload()?;
            }
            let mut client = hello(addr, 1).await?;
            client.send(ss::STATUS_REQUEST, &[]).await?;
            if pass {
                let mut backend = Link::new(other.accept().await?.0);
                expect(&mut backend, handshake::serverbound::INTENTION).await?;
                backend.ack(ss::STATUS_REQUEST).await?;
                backend
                    .send(
                        sc::STATUS_RESPONSE,
                        Vec::new().string(r#"{"description":"backend"}"#),
                    )
                    .await?;
            }
            let p = expect(&mut client, sc::STATUS_RESPONSE).await?;
            let json = p.reader().string(32767)?;
            if pass {
                assert!(json.contains("backend"));
            } else {
                assert!(json.contains(&c.motd));
            }
            client.send(ss::PING_REQUEST, &[42; 8]).await?;
            assert_eq!(expect(&mut client, sc::PONG_RESPONSE).await?.body, [42; 8]);
        }
        std::fs::write(&path, "online_mode = false")?;
        assert!(proxy.reload().is_err());
        assert!(proxy.config().online_mode);
        proxy.shutdown();
        task.await??;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn unsigned_backend_fails_closed() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let front = listen().await?;
        let addr = front.local_addr()?;
        let other = listen().await?;
        let mut c = Config::fresh()?;
        c.servers
            .insert("lobby".into(), other.local_addr()?.to_string());
        c.online_mode = false;
        let proxy = Arc::new(Proxy::new(c, "unused".into())?);
        let task = tokio::spawn(proxy.clone().serve(front));
        let mut client = hello(addr, 2).await?;
        let mut b = Link::new(other.accept().await?.0);
        expect(&mut b, handshake::serverbound::INTENTION).await?;
        expect(&mut b, ls::HELLO).await?;
        let mut profile = vec![];
        Profile::offline("Steve").encode(&mut profile);
        profile.extend([0; 17]);
        b.send(lc::LOGIN_FINISHED, &profile).await?;
        expect(&mut client, lc::LOGIN_DISCONNECT).await?;
        proxy.shutdown();
        task.await??;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn online_mode_requires_a_valid_key_and_bounds_wait_time() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        let front = listen().await?;
        let addr = front.local_addr()?;
        let mut c = Config::fresh()?;
        c.login_timeout_seconds = 1;
        c.logins_per_minute = 2;
        let proxy = Arc::new(Proxy::new(c, "unused".into())?);
        let task = tokio::spawn(proxy.clone().serve(front));
        let mut invalid = hello(addr, 2).await?;
        expect(&mut invalid, lc::KEY).await?;
        invalid.send(ls::KEY, &[0; 33]).await?;
        expect(&mut invalid, lc::LOGIN_DISCONNECT).await?;
        let mut slow = hello(addr, 2).await?;
        expect(&mut slow, lc::KEY).await?;
        let kick = expect(&mut slow, lc::LOGIN_DISCONNECT).await?;
        assert!(kick.reader().string(256)?.contains("timed out"));
        let mut limited = hello(addr, 2).await?;
        let kick = expect(&mut limited, lc::LOGIN_DISCONNECT).await?;
        assert!(kick.reader().string(256)?.contains("Too many logins"));
        assert_eq!(proxy.count(), 0);
        proxy.shutdown();
        task.await??;
        Ok(())
    })
    .await?
}
