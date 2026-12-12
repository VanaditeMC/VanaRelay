use crate::config::Config;
use anyhow::{Result, bail, ensure};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt};

const WINDOW: Duration = Duration::from_secs(60);
struct Window {
    start: Instant,
    handshakes: u32,
    logins: u32,
    active: usize,
}
#[derive(Default)]
pub struct Limits(Mutex<HashMap<IpAddr, Window>>);
pub struct Lease<'a>(&'a Limits, IpAddr);
impl Limits {
    pub fn enter(&self, ip: IpAddr, c: &Config) -> Result<Lease<'_>> {
        let mut table = self.0.lock();
        ensure!(
            table.len() < 65536 || table.contains_key(&ip),
            "address table full"
        );
        let v = table.entry(ip).or_insert_with(|| Window {
            start: Instant::now(),
            handshakes: 0,
            logins: 0,
            active: 0,
        });
        v.roll();
        ensure!(
            v.handshakes < c.handshakes_per_minute,
            "handshake rate exceeded"
        );
        v.handshakes += 1;
        ensure!(v.active < c.connections_per_ip, "connection limit exceeded");
        v.active += 1;
        Ok(Lease(self, ip))
    }
    pub fn prune(&self) {
        self.0
            .lock()
            .retain(|_, v| v.active != 0 || v.start.elapsed() < WINDOW);
    }
}
impl Window {
    fn roll(&mut self) {
        if self.start.elapsed() >= WINDOW {
            self.start = Instant::now();
            self.handshakes = 0;
            self.logins = 0;
        }
    }
}
impl Lease<'_> {
    pub fn login(&self, c: &Config) -> Result<()> {
        let mut table = self.0.0.lock();
        let v = table.get_mut(&self.1).expect("live lease");
        v.roll();
        ensure!(v.logins < c.logins_per_minute, "login rate exceeded");
        v.logins += 1;
        Ok(())
    }
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Some(v) = self.0.0.lock().get_mut(&self.1) {
            v.active -= 1;
        }
    }
}

/// A non-empty allowlist makes a valid header mandatory on this listener.
pub async fn address(s: &mut (impl AsyncRead + Unpin), peer: IpAddr, c: &Config) -> Result<IpAddr> {
    if c.trusted_proxies.is_empty() {
        return Ok(peer.to_canonical());
    }
    ensure!(c.trusted_proxies.contains(&peer), "untrusted PROXY peer");
    let mut prefix = [0; 12];
    s.read_exact(&mut prefix).await?;
    if &prefix == b"\r\n\r\n\0\r\nQUIT\n" {
        ensure!(s.read_u8().await? == 0x21, "expected PROXY v2 command");
        let family = s.read_u8().await?;
        let n = s.read_u16().await? as usize;
        ensure!(n <= 4096, "PROXY v2 header too large");
        let mut data = vec![0; n];
        s.read_exact(&mut data).await?;
        return Ok(match family {
            0x11 if n >= 12 => IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(&data[..4])?)),
            0x21 if n >= 36 => {
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[..16])?)).to_canonical()
            }
            _ => bail!("expected TCP address"),
        });
    }
    ensure!(prefix.starts_with(b"PROXY "), "missing PROXY header");
    let mut line = prefix.to_vec();
    while !line.ends_with(b"\r\n") {
        ensure!(line.len() < 108, "PROXY v1 header too large");
        line.push(s.read_u8().await?);
    }
    let parts: Vec<_> = std::str::from_utf8(&line[..line.len() - 2])?
        .split(' ')
        .collect();
    let ["PROXY", kind, source, dest, sp, dp] = parts[..] else {
        bail!("invalid PROXY v1 header")
    };
    let ip: IpAddr = source.parse()?;
    ensure!(
        matches!(
            (kind, ip, dest.parse::<IpAddr>()?),
            ("TCP4", IpAddr::V4(_), IpAddr::V4(_)) | ("TCP6", IpAddr::V6(_), IpAddr::V6(_))
        ),
        "invalid PROXY address"
    );
    sp.parse::<u16>()?;
    dp.parse::<u16>()?;
    Ok(ip.to_canonical())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn proxy_and_limits() -> Result<()> {
        let mut c = Config::fresh()?;
        let peer = "127.0.0.1".parse()?;
        let ip = "192.0.2.1".parse()?;
        c.trusted_proxies.push(peer);
        let mut line = b"PROXY TCP4 192.0.2.1 127.0.0.1 456 25565\r\n!".as_slice();
        assert!(address(&mut line, ip, &c).await.is_err());
        assert_eq!(address(&mut line, peer, &c).await?, ip);
        assert_eq!(line, b"!");
        let mut v2 =
            b"\r\n\r\n\0\r\nQUIT\n\x21\x11\0\x0c\xc0\0\x02\x01\x7f\0\0\x01\0\x10\0\x20".as_slice();
        assert_eq!(address(&mut v2, peer, &c).await?, ip);
        c.connections_per_ip = 1;
        c.logins_per_minute = 1;
        c.handshakes_per_minute = 3;
        let l = Limits::default();
        let lease = l.enter(ip, &c)?;
        assert!(l.enter(ip, &c).is_err());
        lease.login(&c)?;
        drop(lease);
        assert!(l.enter(ip, &c)?.login(&c).is_err());
        assert!(l.enter(ip, &c).is_err());
        Ok(())
    }
}
