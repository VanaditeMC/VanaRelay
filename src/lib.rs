pub mod ids {
    include!("../generated/ids.rs");
}
pub const PROTOCOL: i32 = 778;
pub const VERSION: &str = "26.4";
mod admission;
pub mod auth;
mod backend;
mod commands;
pub mod config;
mod display;
pub mod runtime;
mod session;
pub mod wire;
