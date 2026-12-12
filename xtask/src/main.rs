use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{env, fs, io::Read, path::Path, process::Command};

const HASH: &str = "61082a6d523bb729ae1e775a0c3c74bdee576c27";

fn main() -> Result<()> {
    ensure!(
        env::args().nth(1).as_deref() == Some("extract-data"),
        "usage: cargo xtask extract-data"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("workspace root")?;
    let work = root.join(".mcdata/26.4");
    fs::create_dir_all(&work)?;
    let jar = work.join("server.jar");
    if !jar.exists() {
        let mut bytes = Vec::new();
        if let Some(path) = env::var_os("VANARELAY_SERVER_JAR") {
            bytes = fs::read(path)?;
        } else {
            ureq::get(format!(
                "https://piston-data.mojang.com/v1/objects/{HASH}/server.jar"
            ))
            .call()?
            .body_mut()
            .as_reader()
            .take(80_000_000)
            .read_to_end(&mut bytes)?;
        }
        check(&bytes)?;
        fs::write(&jar, bytes)?;
    }
    check(&fs::read(&jar)?)?;
    let status = Command::new("java")
        .current_dir(&work)
        .args([
            "-DbundlerMainClass=net.minecraft.data.Main",
            "-jar",
            "server.jar",
            "--reports",
            "--output",
            "generated",
        ])
        .status()
        .context("Install JDK 25 for extraction")?;
    ensure!(status.success(), "Minecraft data generator failed");
    let reports = work.join("generated/reports");
    let packets: Value = serde_json::from_slice(&fs::read(reports.join("packets.json"))?)?;
    let registries: Value = serde_json::from_slice(&fs::read(reports.join("registries.json"))?)?;
    let mut out = String::new();
    for (state, directions) in packets.as_object().context("packet states")? {
        out += &format!("pub mod {state} {{\n");
        for (direction, entries) in directions.as_object().context("directions")? {
            constants(&mut out, direction, entries)?;
        }
        out += "}\n";
    }
    for kind in ["command_argument_type", "command_suggestion_type"] {
        constants(
            &mut out,
            kind,
            &registries[format!("minecraft:{kind}")]["entries"],
        )?;
    }
    let dir = root.join("generated");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("ids.rs"), out)?;
    println!("Extracted packet and command registry IDs for Minecraft 26.4");
    Ok(())
}

fn check(bytes: &[u8]) -> Result<()> {
    ensure!(
        hex::encode(Sha1::digest(bytes)) == HASH,
        "server.jar does not match Mojang's pinned 26.4 SHA-1"
    );
    Ok(())
}

fn constants(out: &mut String, module: &str, entries: &Value) -> Result<()> {
    *out += &format!("pub mod {module} {{\n");
    for (key, value) in entries.as_object().context("entries")? {
        let ident = key
            .strip_prefix("minecraft:")
            .context("namespace")?
            .to_ascii_uppercase()
            .replace('/', "_");
        let id = value["protocol_id"].as_u64().context("protocol_id")?;
        *out += &format!("pub const {ident}: i32 = {id};\n");
    }
    *out += "}\n";
    Ok(())
}
