//! Length-delimited packets. A cancelled receive retains every byte for the next poll.
use aes::{Aes128, cipher::KeyIvInit};
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use uuid::Uuid;

const FRAME: usize = (1 << 21) - 1;
pub const MAX_PACKET: usize = 8 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub id: i32,
    pub body: Vec<u8>,
}
impl Packet {
    pub fn new(id: i32, body: impl Into<Vec<u8>>) -> Self {
        Self {
            id,
            body: body.into(),
        }
    }
    pub fn reader(&self) -> Reader<'_> {
        Reader(&self.body)
    }
    pub fn expect(&self, id: i32) -> Result<Reader<'_>> {
        ensure!(self.id == id, "expected packet {id}, received {}", self.id);
        Ok(self.reader())
    }
}

pub trait Encode {
    fn var(&mut self, n: i32) -> &mut Self;
    fn raw(&mut self, data: &[u8]) -> &mut Self;
    fn blob(&mut self, data: &[u8]) -> &mut Self {
        self.var(data.len() as i32).raw(data)
    }
    fn string(&mut self, s: &str) -> &mut Self {
        self.blob(s.as_bytes())
    }
}
impl Encode for Vec<u8> {
    fn var(&mut self, n: i32) -> &mut Self {
        let mut v = n as u32;
        while v >= 128 {
            self.push(v as u8 | 128);
            v >>= 7;
        }
        self.push(v as u8);
        self
    }
    fn raw(&mut self, data: &[u8]) -> &mut Self {
        self.extend_from_slice(data);
        self
    }
}

pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(n).context("truncated packet")?;
        self.0 = rest;
        Ok(part)
    }
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into()?)
    }
    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn var(&mut self) -> Result<i32> {
        let mut value = 0;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            ensure!(shift < 28 || b <= 15, "VarInt overflow");
            value |= i32::from(b & 127) << shift;
            if b < 128 {
                return Ok(value);
            }
        }
        bail!("invalid VarInt")
    }
    pub fn count(&mut self, max: usize) -> Result<usize> {
        let n = self.var()? as usize;
        ensure!(n <= max, "length exceeds {max}");
        Ok(n)
    }
    pub fn blob(&mut self, max: usize) -> Result<&'a [u8]> {
        let n = self.count(max)?;
        self.take(n)
    }
    pub fn string(&mut self, max: usize) -> Result<&'a str> {
        let s = std::str::from_utf8(self.blob(max * 3)?)?;
        ensure!(s.encode_utf16().count() <= max, "string exceeds {max}");
        Ok(s)
    }
    pub fn uuid(&mut self) -> Result<Uuid> {
        Ok(Uuid::from_bytes(self.array()?))
    }
    pub fn end(self) -> Result<()> {
        ensure!(self.0.is_empty(), "unexpected trailing data");
        Ok(())
    }
}

pub struct Link {
    stream: TcpStream,
    buffer: Vec<u8>,
    start: usize,
    pub compression: Option<usize>,
    encrypt: Option<cfb8::Encryptor<Aes128>>,
    decrypt: Option<cfb8::Decryptor<Aes128>>,
}

pub type KeyIv = ([u8; 16], [u8; 16]);
impl Link {
    pub fn new(stream: TcpStream) -> Self {
        let _ = stream.set_nodelay(true);
        Self {
            stream,
            buffer: Vec::new(),
            start: 0,
            compression: None,
            encrypt: None,
            decrypt: None,
        }
    }
    pub fn secure(&mut self, tx: KeyIv, rx: KeyIv) {
        self.encrypt = Some(cfb8::Encryptor::new(&tx.0.into(), &tx.1.into()));
        let mut dec = cfb8::Decryptor::new(&rx.0.into(), &rx.1.into());
        dec.decrypt(&mut self.buffer[self.start..]);
        self.decrypt = Some(dec);
    }
    pub async fn recv(&mut self) -> Result<Packet> {
        loop {
            if let Some((head, len)) = size(&self.buffer[self.start..])? {
                let end = self.start + head + len;
                if end <= self.buffer.len() {
                    let result = decode(&self.buffer[self.start + head..end], self.compression);
                    self.start = end;
                    return result;
                }
            }
            if self.start != 0 {
                self.buffer.drain(..self.start);
                self.start = 0;
            }
            self.buffer.reserve(8192);
            let used = self.buffer.len();
            ensure!(
                self.stream.read_buf(&mut self.buffer).await? != 0,
                "connection closed"
            );
            if let Some(dec) = &mut self.decrypt {
                dec.decrypt(&mut self.buffer[used..]);
            }
        }
    }
    pub async fn send(&mut self, id: i32, body: &[u8]) -> Result<()> {
        let mut payload = Vec::with_capacity(body.len() + 5);
        payload.var(id).raw(body);
        ensure!(payload.len() <= MAX_PACKET, "packet too large");
        let mut data = Vec::new();
        match self.compression {
            Some(t) if payload.len() >= t => {
                data.var(payload.len() as i32);
                let mut z = ZlibEncoder::new(data, Compression::fast());
                z.write_all(&payload)?;
                data = z.finish()?;
            }
            Some(_) => {
                data.push(0);
                data.extend(payload);
            }
            None => data = payload,
        }
        ensure!(data.len() <= FRAME, "frame too large");
        let mut wire = Vec::with_capacity(data.len() + 3);
        wire.var(data.len() as i32).raw(&data);
        if let Some(enc) = &mut self.encrypt {
            enc.encrypt(&mut wire);
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            self.stream.write_all(&wire),
        )
        .await??;
        Ok(())
    }
    pub async fn relay(&mut self, p: &Packet) -> Result<()> {
        self.send(p.id, &p.body).await
    }
    pub async fn ack(&mut self, id: i32) -> Result<()> {
        self.recv().await?.expect(id)?.end()
    }
}

fn size(data: &[u8]) -> Result<Option<(usize, usize)>> {
    let mut n = 0;
    for (i, &b) in data.iter().take(3).enumerate() {
        n |= usize::from(b & 127) << (7 * i);
        if b < 128 {
            ensure!(n != 0, "empty frame");
            return Ok(Some((i + 1, n)));
        }
    }
    ensure!(data.len() < 3, "frame too large");
    Ok(None)
}

fn decode(data: &[u8], compression: Option<usize>) -> Result<Packet> {
    let mut r = Reader(data);
    let mut inflated;
    if let Some(t) = compression {
        let n = r.count(MAX_PACKET)?;
        if n > 0 {
            ensure!(n >= t, "compressed packet below threshold");
            inflated = vec![0; n + 1];
            let mut z = flate2::Decompress::new(true);
            let status = z.decompress(r.0, &mut inflated, flate2::FlushDecompress::Finish)?;
            ensure!(
                status == flate2::Status::StreamEnd
                    && z.total_out() == n as u64
                    && z.total_in() == r.0.len() as u64,
                "invalid compressed packet"
            );
            r = Reader(&inflated[..n]);
        } else {
            ensure!(r.0.len() < t, "missing compression");
        }
    }
    let id = r.var()?;
    ensure!(id >= 0, "invalid packet id");
    Ok(Packet::new(id, r.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries() -> Result<()> {
        for i in [i32::MIN, -1, 0, 1, 127, 128, 255, i32::MAX] {
            let mut data = vec![];
            data.var(i);
            assert_eq!(Reader(&data).var()?, i);
        }
        assert!(Reader(&[255; 5]).var().is_err());
        assert!(size(&[128; 3]).is_err());
        assert!(size(&[128; 2])?.is_none());
        assert!(decode(&[255, 255, 255, 127], Some(1)).is_err());
        assert!(decode(&[1, 2], Some(10)).is_err());
        assert!(decode(&[3, 0, 1], Some(1)).is_err());
        Ok(())
    }
}
