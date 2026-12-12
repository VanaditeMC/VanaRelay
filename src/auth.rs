//! The client-supplied UUID is never an identity source.
use crate::{
    PROTOCOL,
    ids::login::{clientbound as cb, serverbound as sb},
    wire::{Encode, KeyIv, Link, Reader},
};
use anyhow::{Context, Result, anyhow, ensure};
use aws_lc_rs::{
    agreement::{self, PrivateKey, X25519},
    hkdf, hmac,
};
use md5::{Digest, Md5};
use serde::Deserialize;
use std::time::Duration;
use uuid::Uuid;

const SPKI: &[u8] = b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x6e\x03\x21\x00";
const SESSION: &str = "https://sessionserver.mojang.com/session/minecraft/hasJoined";

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut data = [0; N];
    aws_lc_rs::rand::fill(&mut data).map_err(|_| anyhow!("system entropy unavailable"))?;
    Ok(data)
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub properties: Vec<Property>,
}
impl Profile {
    pub fn offline(name: &str) -> Self {
        let hash = Md5::digest(format!("OfflinePlayer:{name}"));
        Self {
            id: uuid::Builder::from_md5_bytes(hash.into()).into_uuid(),
            name: name.into(),
            properties: vec![],
        }
    }
    pub fn encode(&self, b: &mut Vec<u8>) {
        b.raw(self.id.as_bytes())
            .string(&self.name)
            .var(self.properties.len() as i32);
        for prop in &self.properties {
            b.string(&prop.name)
                .string(&prop.value)
                .push(prop.signature.is_some() as u8);
            if let Some(sig) = &prop.signature {
                b.string(sig);
            }
        }
    }
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let id = r.uuid()?;
        let name = r.string(16)?.into();
        let mut properties = vec![];
        for _ in 0..r.count(64)? {
            let name = r.string(32767)?.into();
            let value = r.string(32767)?.into();
            let signature = if r.byte()? != 0 {
                Some(r.string(32767)?.into())
            } else {
                None
            };
            properties.push(Property {
                name,
                value,
                signature,
            });
        }
        Ok(Self {
            id,
            name,
            properties,
        })
    }
}

fn joined(name: &str, digest: &str) -> Result<Profile> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .build()
        .new_agent();
    let mut response = agent
        .get(SESSION)
        .query("username", name)
        .query("serverId", digest)
        .call()?;
    ensure!(response.status() == 200, "session not authenticated");
    let json = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()?;
    let profile: Profile = serde_json::from_str(&json)?;
    validate(&profile, name)?;
    Ok(profile)
}
fn validate(p: &Profile, name: &str) -> Result<()> {
    ensure!(
        !p.id.is_nil() && p.name.eq_ignore_ascii_case(name) && p.name.is_ascii(),
        "session identity mismatch"
    );
    ensure!(p.properties.len() <= 64, "too many properties");
    Ok(())
}

pub async fn authenticate(link: &mut Link, online: bool) -> Result<Profile> {
    let packet = link.recv().await?;
    let mut hello = packet.expect(sb::HELLO)?;
    let name = hello.string(16)?.to_owned();
    let _claimed = hello.uuid()?;
    hello.end()?;
    ensure!(
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "invalid player name"
    );
    if !online {
        return Ok(Profile::offline(&name));
    }
    online_login(link, name, joined).await
}

async fn online_login(
    link: &mut Link,
    name: String,
    verify: impl FnOnce(&str, &str) -> Result<Profile> + Send + 'static,
) -> Result<Profile> {
    let key = PrivateKey::generate(&X25519).map_err(|_| anyhow!("X25519 unavailable"))?;
    let salt = random()?;
    let mut request = salt.to_vec();
    request.string("server").blob(&spki(&key)?).push(1);
    link.send(cb::KEY, &request).await?;
    let packet = link.recv().await?;
    let mut response = packet.expect(sb::KEY)?;
    let public = response.blob(44)?;
    let proof = response.array::<32>()?;
    response.end()?;
    let keys = derive(&key, salt, &name, public, &proof)?;
    let profile = tokio::task::spawn_blocking(move || verify(&name, &keys.digest)).await??;
    link.send(cb::APPLY_OPTIONS, &[1]).await?;
    link.ack(sb::OPTIONS_APPLIED).await?;
    link.secure(keys.down, keys.up);
    Ok(profile)
}

fn spki(key: &PrivateKey) -> Result<Vec<u8>> {
    let public = key
        .compute_public_key()
        .map_err(|_| anyhow!("X25519 public key"))?;
    Ok([SPKI, public.as_ref()].concat())
}
struct Keys {
    down: KeyIv,
    up: KeyIv,
    digest: String,
}

fn derive(
    key: &PrivateKey,
    salt: [u8; 8],
    name: &str,
    peer: &[u8],
    proof: &[u8; 32],
) -> Result<Keys> {
    let raw = peer
        .strip_prefix(SPKI)
        .filter(|b| b.len() == 32)
        .context("invalid X25519 key")?;
    let server = spki(key)?;
    let mut material = salt.to_vec();
    for word in [
        3195254534265565831u64,
        8302438179253405948,
        6794457759077931664,
    ] {
        material.raw(&word.to_be_bytes());
    }
    let extract = hkdf::Salt::new(hkdf::HKDF_SHA256, &material);
    let prk = agreement::agree(
        key,
        agreement::UnparsedPublicKey::new(&X25519, raw),
        anyhow!("invalid shared secret"),
        |s| Ok(extract.extract(s)),
    )?;
    let label = format!("a=server;b={name}");
    // Only the first 16 bytes of the HKDF output are needed for AES.
    let expand = |purpose: &str, versioned: bool| -> Result<[u8; 32]> {
        let mut info = format!("{purpose};{label}");
        if versioned {
            info.push_str(&format!(";protocol={PROTOCOL}"));
        }
        let mut bytes = [0; 32];
        prk.expand(&[info.as_bytes()], hkdf::HKDF_SHA256)
            .and_then(|okm| okm.fill(&mut bytes))
            .map_err(|_| anyhow!("HKDF failed"))?;
        Ok(bytes)
    };
    let transcript = [
        PROTOCOL.to_be_bytes().as_slice(),
        b"+",
        &salt,
        b"+\x01+server+",
        &server,
        b"+",
        name.as_bytes(),
        b"+",
        peer,
    ]
    .concat();
    let mac = |key: &[u8]| hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::verify(&mac(&expand("verify", false)?), &transcript, proof)
        .map_err(|_| anyhow!("invalid key proof"))?;
    let tag = hmac::sign(
        &mac(&expand("authenticate", false)?),
        &[server.as_slice(), b"+", peer].concat(),
    );
    let digest = base32(&tag.as_ref()[..25]);
    let [a, b] = vectors(proof);
    Ok(Keys {
        down: (expand("a_to_b", true)?[..16].try_into()?, a),
        up: (expand("b_to_a", true)?[..16].try_into()?, b),
        digest,
    })
}

fn base32(data: &[u8]) -> String {
    let mut result = String::new();
    for group in data.as_chunks::<5>().0 {
        let n = group.iter().fold(0u64, |n, &b| (n << 8) | u64::from(b));
        for i in (0..8).rev() {
            result
                .push(b"0123456789ABCDEFGHIJKLMNOPQRSTUV"[((n >> (5 * i)) & 31) as usize] as char);
        }
    }
    result
}

// The wire protocol specifies Arrays.hashCode followed by Random.nextBytes.
fn vectors(proof: &[u8]) -> [[u8; 16]; 2] {
    let hash = proof.iter().fold(1i32, |h, &v| {
        h.wrapping_mul(31).wrapping_add(v as i8 as i32)
    });
    let mut state = hash as u64 ^ 0x5deece66d;
    let mut iv = [[0; 16]; 2];
    for block in &mut iv {
        for word in block.as_chunks_mut::<4>().0 {
            state = state.wrapping_mul(0x5deece66d).wrapping_add(11) & 0xffff_ffff_ffff;
            word.copy_from_slice(&((state >> 16) as u32).to_le_bytes());
        }
    }
    iv
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_transcript() -> Result<()> {
        // 26.4 interoperability fixture recorded by the Vanadite project.
        let key = PrivateKey::from_private_key(
            &X25519,
            &hex::decode("860fad527757964709b43227bf45b4cc47bc3586ae4464fc432996d2b4a7dfd4")?,
        )
        .unwrap();
        let peer = hex::decode(
            "302a300506032b656e0321007ab97f0739b81a5b24e118ea1efcf3a5446795b4c4381613c9496d221246537b",
        )?;
        let proof =
            hex::decode("26e63c4ed82098b16c28e71477dd5df475a36a4eb77ddf26e43147fcbd8a5ae4")?
                .try_into()
                .unwrap();
        let salt = (-6917529027641069511i64).to_be_bytes();
        let keys = derive(&key, salt, "Steve", &peer, &proof)?;
        assert_eq!(keys.digest, "27BFKP8AF56O95J4EVJ30JC17NJ4BEK9KLJJC8IF");
        assert_eq!(hex::encode(keys.down.0), "d24def0276d53f47c54887a504a24e71");
        assert_eq!(hex::encode(keys.up.0), "b81db7e0a18c258bc4dfd06900a4630b");
        assert_eq!(hex::encode(keys.down.1), "e54470bcfc4efa1505d4c6aa247beafb");
        assert_eq!(hex::encode(keys.up.1), "46e45986752f199d899a0bb6c9b8283d");
        assert!(derive(&key, salt, "Alex", &peer, &proof).is_err());
        assert!(derive(&key, salt, "Steve", &peer, &[0; 32]).is_err());
        Ok(())
    }
    #[test]
    fn identity() {
        let p = Profile::offline("Steve");
        assert_eq!(p.id.to_string(), "5627dd98-e6be-3c21-b8a8-e92344183641");
        assert!(validate(&p, "Alex").is_err());
    }
    #[tokio::test]
    async fn encrypted_login_with_local_verifier() -> Result<()> {
        use tokio::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut client = Link::new(TcpStream::connect(listener.local_addr()?).await?);
        let mut server = Link::new(listener.accept().await?.0);
        let (sender, receiver) = std::sync::mpsc::channel();
        let server_side = async {
            let profile = online_login(&mut server, "Steve".into(), move |name, hash| {
                assert_eq!(name, "Steve");
                assert_eq!(hash, receiver.recv_timeout(Duration::from_secs(2))?);
                Ok(Profile::offline(name))
            })
            .await?;
            assert_eq!(profile.name, "Steve");
            server.compression = Some(4);
            let payload = server.recv().await?;
            assert_eq!(payload.body, [45; 1024]);
            server.relay(&payload).await?;
            server.send(cb::LOGIN_FINISHED, b"test").await
        };
        let client_side = async {
            let p = client.recv().await?;
            let mut r = p.expect(cb::KEY)?;
            let salt = r.take(8)?;
            assert_eq!(r.string(16)?, "server");
            let server = r.blob(44)?;
            assert_eq!(r.byte()?, 1);
            r.end()?;
            let private = PrivateKey::generate(&X25519).unwrap();
            let public = spki(&private)?;
            let mut bytes = salt.to_vec();
            for v in [
                3195254534265565831i64,
                8302438179253405948,
                6794457759077931664,
            ] {
                bytes.extend(v.to_be_bytes());
            }
            let peer = agreement::UnparsedPublicKey::new(&X25519, &server[12..]);
            let prk = agreement::agree(&private, peer, anyhow!("agreement"), |s| {
                Ok(hkdf::Salt::new(hkdf::HKDF_SHA256, &bytes).extract(s))
            })?;
            let expand = |label: &[u8]| {
                let mut out = [0; 32];
                prk.expand(&[label], hkdf::HKDF_SHA256)
                    .unwrap()
                    .fill(&mut out)
                    .unwrap();
                out
            };
            let sign = |label: &[u8], data: &[u8]| {
                hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &expand(label)), data)
            };
            let mut transcript = PROTOCOL.to_be_bytes().to_vec();
            transcript
                .raw(b"+")
                .raw(salt)
                .raw(b"+\x01+server+")
                .raw(server)
                .raw(b"+Steve+")
                .raw(&public);
            let proof = sign(b"verify;a=server;b=Steve", &transcript);
            let digest = sign(
                b"authenticate;a=server;b=Steve",
                &[server, b"+", &public].concat(),
            );
            sender.send(base32(&digest.as_ref()[..25]))?;
            client
                .send(sb::KEY, Vec::new().blob(&public).raw(proof.as_ref()))
                .await?;
            assert_eq!(client.recv().await?.expect(cb::APPLY_OPTIONS)?.byte()?, 1);
            client.send(sb::OPTIONS_APPLIED, &[]).await?;
            let [down, up] = vectors(proof.as_ref());
            let tx = expand(b"b_to_a;a=server;b=Steve;protocol=778");
            let rx = expand(b"a_to_b;a=server;b=Steve;protocol=778");
            client.secure((tx[..16].try_into()?, up), (rx[..16].try_into()?, down));
            client.compression = Some(4);
            client.send(sb::HELLO, &[45; 1024]).await?;
            assert_eq!(client.recv().await?.body, [45; 1024]);
            assert_eq!(client.recv().await?.body, b"test");
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(server_side, client_side)
        })
        .await??;
        Ok(())
    }
}
