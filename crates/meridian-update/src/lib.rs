//! macOS self-update for the Meridian desktop app.
//!
//! The release pipeline signs every published DMG with an Ed25519 key whose
//! secret half lives only in CI. Installed copies poll the public manifest,
//! authenticate the download against `RELEASE_PUBLIC_KEY` before touching
//! it, stage the new bundle beside the old, and swap atomically on restart.
//! The modules are split so the decision logic stays pure: `manifest`,
//! `identity`, `state` and `sign` have no I/O of their own; `service` and
//! `install` own the boundaries.

pub mod identity;
pub mod install;
pub mod manifest;
pub mod service;
pub mod sign;
pub mod state;

pub use service::{UpdateConfig, Updater, Waker};
pub use state::{Stage, UpdateState, UpdaterCommand};

/// The production feed the landing page's worker serves.
pub const DOWNLOAD_BASE: &str = "https://meridian.shubhojeet.me/download/macos";

/// The Ed25519 public key every release signature is verified against. Its
/// secret half is the `MERIDIAN_UPDATE_SIGNING_KEY` GitHub Actions secret;
/// it is never present in this repository. `MERIDIAN_UPDATE_KEY` overrides
/// this for end-to-end testing against a local feed.
pub const RELEASE_PUBLIC_KEY: sign::PublicKey = [
    57, 79, 226, 60, 173, 207, 173, 166, 185, 152, 61, 138, 123, 229, 246, 53, 74, 236, 58, 28, 48,
    231, 32, 233, 127, 87, 47, 123, 23, 40, 199, 186,
];
