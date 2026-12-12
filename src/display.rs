//! Track only persistent UI state. World and registry payloads stay opaque.
use crate::{
    ids::play::clientbound as cb,
    wire::{Encode, Packet, Reader},
};
use anyhow::{Result, bail, ensure};
use std::collections::BTreeSet;
use uuid::Uuid;

// Network NBT string component, encoded as Java modified UTF-8.
pub fn text(s: &str) -> Vec<u8> {
    let mut b = vec![8, 0, 0];
    for ch in s.chars() {
        if b.len() > 65532 {
            break;
        }
        for &u in ch.encode_utf16(&mut [0; 2]).iter() {
            let low = 0x80 | (u as u8 & 63);
            match u {
                1..=127 => b.push(u as u8),
                0..=2047 => b.extend([0xc0 | (u >> 6) as u8, low]),
                _ => b.extend([0xe0 | (u >> 12) as u8, 0x80 | ((u >> 6) as u8 & 63), low]),
            }
        }
    }
    let len = (b.len() - 3) as u16;
    b[1..3].copy_from_slice(&len.to_be_bytes());
    b
}
pub fn chat(s: &str) -> Packet {
    let mut b = text(s);
    b.push(0);
    Packet::new(cb::SYSTEM_CHAT, b)
}

#[derive(Default)]
pub struct Display {
    players: BTreeSet<Uuid>,
    bars: BTreeSet<Uuid>,
    teams: BTreeSet<String>,
    objectives: BTreeSet<String>,
}
impl Display {
    pub fn observe(&mut self, p: &Packet) -> Result<()> {
        let mut r = p.reader();
        match p.id {
            cb::BOSS_EVENT => {
                let id = r.uuid()?;
                update(&mut self.bars, id, r.var()?);
            }
            cb::SET_PLAYER_TEAM | cb::SET_OBJECTIVE => {
                let key = r.string(255)?.to_string();
                let set = if p.id == cb::SET_PLAYER_TEAM {
                    &mut self.teams
                } else {
                    &mut self.objectives
                };
                update(set, key, r.byte()? as i32);
            }
            cb::PLAYER_INFO_REMOVE => {
                for _ in 0..r.count(65536)? {
                    self.players.remove(&r.uuid()?);
                }
            }
            cb::PLAYER_INFO_UPDATE => {
                // Fixed-width EnumSet of eight actions, distinct from a variable BitSet.
                let flags = r.byte()?;
                if flags & 1 != 0 {
                    for _ in 0..r.count(65536)? {
                        self.players.insert(r.uuid()?);
                        r.string(16)?;
                        for _ in 0..r.count(64)? {
                            r.blob(32767)?;
                            r.blob(32767)?;
                            if r.byte()? != 0 {
                                r.blob(32767)?;
                            }
                        }
                        if flags & 2 != 0 && r.byte()? != 0 {
                            r.take(24)?;
                            r.blob(8192)?;
                            r.blob(8192)?;
                        }
                        if flags & 4 != 0 {
                            r.var()?;
                        }
                        if flags & 8 != 0 {
                            r.byte()?;
                        }
                        if flags & 16 != 0 {
                            r.var()?;
                        }
                        if flags & 32 != 0 && r.byte()? != 0 {
                            let kind = r.byte()?;
                            skip(&mut r, kind, 0)?;
                        }
                        if flags & 64 != 0 {
                            r.var()?;
                        }
                        if flags & 128 != 0 {
                            r.byte()?;
                        }
                    }
                    r.end()?;
                }
            }
            _ => {}
        }
        ensure!(
            self.players.len() + self.teams.len() + self.objectives.len() + self.bars.len()
                <= 65536,
            "too many persistent UI entries"
        );
        Ok(())
    }
    pub fn cleanup(self) -> Vec<Packet> {
        let mut out = vec![];
        if !self.players.is_empty() {
            let mut ids = vec![];
            ids.var(self.players.len() as i32);
            for player in self.players {
                ids.raw(player.as_bytes());
            }
            out.push(Packet::new(cb::PLAYER_INFO_REMOVE, ids));
        }
        for bar in self.bars {
            let mut b = bar.as_bytes().to_vec();
            b.var(1);
            out.push(Packet::new(cb::BOSS_EVENT, b));
        }
        for (id, set) in [
            (cb::SET_PLAYER_TEAM, self.teams),
            (cb::SET_OBJECTIVE, self.objectives),
        ] {
            for key in set {
                let mut b = vec![];
                b.string(&key).push(1);
                out.push(Packet::new(id, b));
            }
        }
        out.push(Packet::new(cb::TAB_LIST, [text(""), text("")].concat()));
        out.push(Packet::new(cb::CLEAR_TITLES, [1]));
        out
    }
}
fn update<T: Ord>(set: &mut BTreeSet<T>, key: T, action: i32) {
    match action {
        0 => {
            set.insert(key);
        }
        1 => {
            set.remove(&key);
        }
        _ => {}
    }
}
fn skip_string(r: &mut Reader<'_>) -> Result<()> {
    let len = u16::from_be_bytes(r.array()?) as usize;
    r.take(len)?;
    Ok(())
}
fn skip(r: &mut Reader<'_>, kind: u8, depth: u8) -> Result<()> {
    ensure!(depth < 64, "NBT depth");
    match kind {
        1..=6 => {
            r.take([0, 1, 2, 4, 8, 4, 8][kind as usize])?;
        }
        7 | 11 | 12 => {
            let n = u32::from_be_bytes(r.array()?) as usize;
            r.take(
                n * match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                },
            )?;
        }
        8 => skip_string(r)?,
        9 => {
            let tag = r.byte()?;
            let n = u32::from_be_bytes(r.array()?);
            for _ in 0..n {
                skip(r, tag, depth + 1)?;
            }
        }
        10 => loop {
            let tag = r.byte()?;
            if tag == 0 {
                break;
            }
            skip_string(r)?;
            skip(r, tag, depth + 1)?;
        },
        _ => bail!("invalid NBT type"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_preserves_only_active_entries() -> Result<()> {
        let mut ui = Display::default();
        let mut b = vec![0x3d, 2];
        for id in [1, 2] {
            b.raw(&[id; 16])
                .string("Alex")
                .raw(&[0, 1, 1, 4, 1])
                .raw(&text("Hi"));
        }
        ui.observe(&Packet::new(cb::PLAYER_INFO_UPDATE, b))?;
        ui.observe(&Packet::new(
            cb::PLAYER_INFO_REMOVE,
            [&[1u8][..], &[1; 16]].concat(),
        ))?;
        ui.observe(&Packet::new(cb::BOSS_EVENT, [0; 17]))?;
        for id in [cb::SET_PLAYER_TEAM, cb::SET_OBJECTIVE] {
            ui.observe(&Packet::new(id, [1, b'a', 0]))?;
        }
        let packets = ui.cleanup();
        assert_eq!(packets.len(), 6);
        assert_eq!(packets[0].body[1..], [2; 16]);
        assert_eq!(packets[1].body[16], 1);
        assert_eq!(packets[2].body, [1, b'a', 1]);
        assert_eq!(packets[3].body, [1, b'a', 1]);
        assert_eq!(text("😀")[2], 6);
        Ok(())
    }
}
