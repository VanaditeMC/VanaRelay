use anyhow::Result;
use std::{io::BufRead, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
use tracing_subscriber::prelude::*;
use vanarelay::{config::Config, runtime::Proxy};

#[tokio::main]
async fn main() -> Result<()> {
    let path = PathBuf::from("vanarelay.toml");
    let config = Config::load(&path)?;
    let (filter, handle) = tracing_subscriber::reload::Layer::new(config.level()?);
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_target(false))
        .init();
    let bind = config.bind;
    let proxy = Arc::new(
        Proxy::new(config, path)?.with_level(Box::new(move |level| Ok(handle.reload(level)?))),
    );
    let listener = TcpListener::bind(bind).await?;
    tracing::info!(
        "VanaRelay {} listening on {bind}",
        env!("CARGO_PKG_VERSION")
    );
    let console = proxy.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match line.trim() {
                "stop" | "shutdown" => {
                    console.shutdown();
                    break;
                }
                "reload" => match console.reload() {
                    Ok(()) => println!("Configuration reloaded."),
                    Err(e) => eprintln!("Reload failed: {e}"),
                },
                "info" => println!("{} player(s) connected.", console.count()),
                "version" => println!("VanaRelay {}", env!("CARGO_PKG_VERSION")),
                _ => println!("Commands: info, version, reload, stop"),
            }
        }
    });
    let signal = proxy.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal as subscribe};
            let mut term = subscribe(SignalKind::terminate()).expect("SIGTERM handler");
            tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        signal.shutdown();
    });
    proxy.serve(listener).await
}
