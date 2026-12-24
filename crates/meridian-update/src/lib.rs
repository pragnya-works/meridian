pub mod identity;
pub mod install;
pub mod manifest;
pub mod service;
pub mod sign;
pub mod state;

pub use service::{UpdateConfig, Updater, Waker};
pub use state::{Stage, UpdateState, UpdaterCommand};

pub const DOWNLOAD_BASE: &str = "https://getmeridian-app.com/download/macos";

pub const RELEASE_PUBLIC_KEY: sign::PublicKey = [
    57, 79, 226, 60, 173, 207, 173, 166, 185, 152, 61, 138, 123, 229, 246, 53, 74, 236, 58, 28, 48,
    231, 32, 233, 127, 87, 47, 123, 23, 40, 199, 186,
];
