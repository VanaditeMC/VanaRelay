use crate::{
    PROTOCOL,
    auth::Profile,
    config::Config,
    ids::{
        handshake,
        login::{clientbound as cb, serverbound as sb},
        status,
    },
    wire::{Encode, Link, Reader},
};
use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::hmac;
use std::net::IpAddr;
use tokio::net::TcpStream;

pub const CHANNEL: &str = "velocity:player_info";

async fn connect(address: &str, host: &str, intent: i32) -> Result<Link> {
    let s = TcpStream::connect(address).await?;
    let port = s.peer_addr()?.port();
    let mut link = Link::new(s);
    link.send(
        handshake::serverbound::INTENTION,
        Vec::new()
            .var(PROTOCOL)
            .string(host)
            .raw(&port.to_be_bytes())
            .var(intent),
    )
    .await?;
    Ok(link)
}
pub async fn status(address: &str, host: &str) -> Result<String> {
    let mut b = connect(address, host, 1).await?;
    b.send(status::serverbound::STATUS_REQUEST, &[]).await?;
    let packet = b.recv().await?;
    let json = packet
        .expect(status::clientbound::STATUS_RESPONSE)?
        .string(32767)?;
    serde_json::from_str::<serde_json::Value>(json)?;
    Ok(json.into())
}

fn answer(
    mut r: Reader<'_>,
    sent: &mut bool,
    secret: &str,
    ip: IpAddr,
    profile: &Profile,
) -> Result<Vec<u8>> {
    let mut answer = vec![];
    answer.var(r.var()?);
    if r.string(32767)? != CHANNEL {
        answer.push(0);
        return Ok(answer);
    }
    ensure!(
        !*sent && r.byte()? >= 1,
        "invalid or duplicate forwarding request"
    );
    r.end()?;
    let mut data = vec![];
    data.var(1).string(&ip.to_string());
    profile.encode(&mut data);
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    answer.push(1);
    answer.raw(hmac::sign(&key, &data).as_ref()).raw(&data);
    *sent = true;
    Ok(answer)
}

pub async fn login(
    c: &Config,
    name: &str,
    host: &str,
    ip: IpAddr,
    profile: &Profile,
) -> Result<Link> {
    let addr = c.servers.get(name).context("unknown backend")?;
    let mut b = connect(addr, host, 2).await?;
    b.send(
        sb::HELLO,
        Vec::new().string(&profile.name).raw(profile.id.as_bytes()),
    )
    .await?;
    let mut sent = false;
    let mut threshold = None;
    loop {
        let p = b.recv().await?;
        let mut r = p.reader();
        match p.id {
            cb::CUSTOM_QUERY => {
                let reply = answer(r, &mut sent, &c.forwarding_secret, ip, profile)?;
                b.send(sb::CUSTOM_QUERY_ANSWER, &reply).await?;
            }
            cb::SETUP_COMPRESSION => {
                threshold = Some(r.count(crate::wire::MAX_PACKET)?);
                r.end()?;
            }
            cb::LOGIN_FINISHED => {
                ensure!(sent, "backend did not request signed forwarding");
                let echo = Profile::read(&mut r)?;
                ensure!(
                    echo.id == profile.id && echo.name == profile.name,
                    "backend identity mismatch"
                );
                r.uuid()?;
                let flags = r.byte()?;
                r.end()?;
                ensure!(
                    flags == if threshold.is_some() { 2 } else { 0 },
                    "unexpected backend options"
                );
                b.send(sb::LOGIN_ACKNOWLEDGED, &[]).await?;
                b.compression = threshold;
                return Ok(b);
            }
            cb::LOGIN_DISCONNECT => bail!("backend rejected login"),
            cb::KEY => bail!("backend requires online mode"),
            _ => bail!("unexpected backend login packet"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Property;
    #[test]
    fn signed_properties_and_versions() -> Result<()> {
        let mut profile = Profile::offline("Alex");
        profile.properties.push(Property {
            name: "textures".into(),
            value: "data".into(),
            signature: Some("sig".into()),
        });
        let ip = "2001:db8::1".parse()?;
        for version in [0, 1, 4, 255] {
            let mut query = vec![];
            query.var(300).string(CHANNEL).push(version);
            let mut sent = false;
            let response = answer(Reader(&query), &mut sent, "key", ip, &profile);
            if version == 0 {
                assert!(response.is_err());
                continue;
            }
            let bytes = response?;
            let mut r = Reader(&bytes);
            assert_eq!(r.var()?, 300);
            assert_eq!(r.byte()?, 1);
            let signature = r.take(32)?;
            let key = hmac::Key::new(hmac::HMAC_SHA256, b"key");
            hmac::verify(&key, r.0, signature).unwrap();
            assert!(hmac::verify(&key, &r.0[1..], signature).is_err());
            assert_eq!(r.var()?, 1);
            assert_eq!(r.string(64)?, "2001:db8::1");
            assert_eq!(Profile::read(&mut r)?, profile);
            r.end()?;
            assert!(answer(Reader(&query), &mut sent, "key", ip, &profile).is_err());
        }
        Ok(())
    }
}
