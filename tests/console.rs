use anyhow::{Result, ensure};
use std::{
    io::Write,
    net::TcpListener,
    process::{Command, Stdio},
};

#[test]
fn executable_uses_allocation_and_keeps_secret_out_of_logs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    std::fs::write(
        dir.path().join("vanarelay.toml"),
        "bind = '127.0.0.1:25565'\n",
    )?;
    let secret = hex::encode(vanarelay::auth::random::<32>()?);
    let mut child = Command::new(env!("CARGO_BIN_EXE_vanarelay"))
        .current_dir(dir.path())
        .env("SERVER_PORT", port.to_string())
        .env("VANARELAY_SECRET", &secret)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"version\ninfo\nreload\nstop\n")?;
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = String::from_utf8(output.stdout)?;
    assert!(log.contains(&format!("127.0.0.1:{port}")));
    assert!(log.contains("0 player(s)") && log.contains("Configuration reloaded."));
    assert!(!log.contains(&secret));
    assert!(!std::fs::read_to_string(dir.path().join("vanarelay.toml"))?.contains(&secret));
    Ok(())
}
