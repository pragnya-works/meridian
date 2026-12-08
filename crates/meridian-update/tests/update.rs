//! End-to-end update tests against the real boundaries: a live HTTP server
//! feeding a real signed disk image into a real staged install and swap.
//! Waits are event-driven on the state channel with a bounded deadline —
//! never sleeps.

#![cfg(target_os = "macos")]

use axum::Router;
use axum::extract::Path as AxumPath;
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use meridian_update::identity::Identity;
use meridian_update::service::{UpdateConfig, Updater};
use meridian_update::sign;
use meridian_update::state::{UpdateState, UpdaterCommand};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(60);

struct Fixture {
    _root: tempfile::TempDir,
    install_parent: PathBuf,
    identity: Identity,
    secret: sign::SecretKey,
    public: sign::PublicKey,
}

/// Builds a fake install: `<root>/Applications/Meridian.app` stamped with
/// `build`, plus the keypair updates are signed with.
fn fixture(build: u64) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let install_parent = root.path().join("Applications");
    let bundle = install_parent.join("Meridian.app");
    write_app(&bundle, build, b"old executable");
    let (secret, public) = sign::generate_keypair();
    Fixture {
        _root: root,
        identity: Identity {
            bundle,
            bundle_id: meridian_update::identity::BUNDLE_ID.to_owned(),
            build,
            version: "0.1.0".to_owned(),
        },
        install_parent,
        secret,
        public,
    }
}

fn write_app(bundle: &Path, build: u64, executable: &[u8]) {
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::write(
        bundle.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>io.github.shubho0908.meridian</string>
    <key>CFBundleName</key><string>Meridian</string>
    <key>CFBundleExecutable</key><string>meridian</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>MeridianBuildNumber</key><integer>{build}</integer>
</dict>
</plist>
"#
        ),
    )
    .unwrap();
    // A real Mach-O so the ad-hoc signature verifies exactly like the
    // shipping binary's. The marker doubles as the version fingerprint; it
    // lives in Resources because loose files elsewhere break bundle sealing.
    std::fs::copy("/bin/echo", macos.join("meridian")).unwrap();
    let resources = bundle.join("Contents/Resources");
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(resources.join("release-marker"), executable).unwrap();
    let output = Command::new("codesign")
        .arg("--force")
        .arg("--sign")
        .arg("-")
        .arg(bundle)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fixture signing failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn marker(bundle: &Path) -> Vec<u8> {
    std::fs::read(bundle.join("Contents/Resources/release-marker")).unwrap_or_default()
}

/// A signed DMG of a release fixture, exactly what CI publishes.
fn signed_release(secret: &sign::SecretKey, build: u64) -> (Vec<u8>, String) {
    let scratch = tempfile::tempdir().unwrap();
    let contents = scratch.path().join("contents");
    write_app(
        &contents.join("Meridian.app"),
        build,
        format!("release {build}").as_bytes(),
    );
    let dmg = scratch.path().join("release.dmg");
    let output = Command::new("hdiutil")
        .arg("create")
        .arg("-volname")
        .arg("Meridian")
        .arg("-srcfolder")
        .arg(&contents)
        .arg("-ov")
        .arg("-format")
        .arg("UDZO")
        .arg(&dmg)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fixture dmg failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = std::fs::read(&dmg).unwrap();
    let signature = meridian_update::manifest::encode_signature(&sign::sign(secret, &bytes));
    (bytes, signature)
}

struct Server {
    manifest: Mutex<Option<String>>,
    artifact: Mutex<Vec<u8>>,
}

async fn manifest_handler(State(server): State<Arc<Server>>) -> axum::response::Result<Response> {
    use axum::http::StatusCode;
    let manifest = server.manifest.lock().unwrap().clone();
    match manifest {
        Some(manifest) => Ok(Response::builder()
            .header("content-type", "application/json")
            .body(manifest.into())
            .unwrap()),
        None => Err((StatusCode::NOT_FOUND, "no manifest").into()),
    }
}

async fn artifact_handler(
    State(server): State<Arc<Server>>,
    AxumPath(tag): AxumPath<String>,
) -> axum::response::Result<Response> {
    use axum::http::StatusCode;
    if !tag.starts_with("v0.1.0-preview.") {
        return Err((StatusCode::NOT_FOUND, "no such tag").into());
    }
    Ok(Response::new(
        server.artifact.lock().unwrap().clone().into(),
    ))
}

fn serve() -> (Arc<Server>, String) {
    let server = Arc::new(Server {
        manifest: Mutex::new(None),
        artifact: Mutex::new(vec![]),
    });
    let app = Router::new()
        .route("/download/macos/latest.json", get(manifest_handler))
        .route(
            "/download/macos/{tag}/Meridian-macOS-universal.dmg",
            get(artifact_handler),
        )
        .with_state(server.clone());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            ready_tx
                .send(format!(
                    "http://{}/download/macos",
                    listener.local_addr().unwrap()
                ))
                .unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    let base = ready_rx.recv_timeout(TIMEOUT).unwrap();
    (server, base)
}

fn publish(server: &Server, build: u64, bytes: &[u8], signature: &str) {
    use sha2::Digest;
    let sha256 = hex::encode(sha2::Sha256::digest(bytes));
    *server.manifest.lock().unwrap() = Some(format!(
        r#"{{"tag": "v0.1.0-preview.{build}", "build": {build}, "sha256": "{sha256}", "bytes": {}, "signature": "{signature}"}}"#,
        bytes.len()
    ));
    *server.artifact.lock().unwrap() = bytes.to_vec();
}

fn spawn_updater(fixture: &Fixture, base: &str) -> Updater {
    let cache = fixture._root.path().join("cache");
    let config = UpdateConfig {
        download_base: base.to_owned(),
        public_key: fixture.public,
        check_interval: Duration::from_secs(3600),
        initial_delay: Duration::from_millis(10),
        cache_root: cache,
    };
    Updater::spawn(&fixture.identity, config, Arc::new(|| {})).expect("the fixture has an identity")
}

/// The next state matching `wanted` within the deadline, skipping anything
/// else the worker legitimately emits first.
fn wait_for(updater: &Updater, wanted: &str) -> UpdateState {
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(remaining > Duration::ZERO, "timed out waiting for {wanted}");
        let state = updater
            .states
            .recv_timeout(remaining)
            .expect("state channel closed");
        let matched = match (&state, wanted) {
            (UpdateState::Downloading { .. }, "downloading") => true,
            (UpdateState::Ready { .. }, "ready") => true,
            (UpdateState::Current { .. }, "current") => true,
            (UpdateState::Manual { .. }, "manual") => true,
            (UpdateState::Restarting, "restarting") => true,
            (UpdateState::Failed { stage, .. }, "failed-check") => {
                *stage == meridian_update::Stage::Check
            }
            (UpdateState::Failed { stage, .. }, "failed-verify") => {
                *stage == meridian_update::Stage::Verify
            }
            (UpdateState::Failed { stage, .. }, "failed-download") => {
                *stage == meridian_update::Stage::Download
            }
            _ => false,
        };
        if matched {
            return state;
        }
    }
}

#[test]
fn a_signed_release_downloads_stages_and_swaps_in_on_install() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (bytes, signature) = signed_release(&fixture.secret, 101);
    publish(&server, 101, &bytes, &signature);

    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "downloading");
    let ready = wait_for(&updater, "ready");
    let UpdateState::Ready { release } = &ready else {
        panic!("expected ready, got {ready:?}");
    };
    assert_eq!(release.build, 101);
    // Nothing may change in the install before the user commits to it.
    assert_eq!(
        meridian_update::identity::read_bundle(&fixture.identity.bundle)
            .unwrap()
            .build,
        100
    );

    updater.send(UpdaterCommand::Install);
    wait_for(&updater, "restarting");

    let installed = meridian_update::identity::read_bundle(&fixture.identity.bundle).unwrap();
    assert_eq!(installed.build, 101, "the live bundle is the new release");
    assert_eq!(marker(&fixture.identity.bundle), b"release 101");
    let entries: Vec<_> = std::fs::read_dir(&fixture.install_parent)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries.iter().all(|name| !name.starts_with(".meridian-")),
        "no staging or backup litter survives: {entries:?}"
    );
    // The swapped-in bundle still passes the signature check the gatekeeper
    // of last resort applies.
    let output = Command::new("codesign")
        .arg("--verify")
        .arg("--strict")
        .arg(&fixture.identity.bundle)
        .output()
        .unwrap();
    assert!(output.status.success(), "installed bundle verifies");
}

#[test]
fn nothing_newer_means_nothing_happens() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (bytes, signature) = signed_release(&fixture.secret, 100);
    publish(&server, 100, &bytes, &signature);
    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "current");
    assert!(
        std::fs::read_dir(&fixture.install_parent)
            .unwrap()
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".meridian-")),
        "no staging ever happened"
    );
}

#[test]
fn unsigned_manifests_are_not_actionable() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (bytes, _) = signed_release(&fixture.secret, 101);
    use sha2::Digest;
    let sha256 = hex::encode(sha2::Sha256::digest(&bytes));
    // Exactly what a server would produce before the signing step runs:
    // a manifest with no signature field at all.
    *server.manifest.lock().unwrap() = Some(format!(
        r#"{{"tag": "v0.1.0-preview.101", "build": 101, "sha256": "{sha256}", "bytes": {}}}"#,
        bytes.len()
    ));
    *server.artifact.lock().unwrap() = bytes;
    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "current");
}

#[test]
fn corrupted_downloads_fail_at_verify_and_never_stage() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (mut bytes, signature) = signed_release(&fixture.secret, 101);
    // Flip a byte mid-image: the checksum no longer matches the manifest.
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    publish(&server, 101, &bytes, &signature);

    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "downloading");
    wait_for(&updater, "failed-verify");
    assert!(
        std::fs::read_dir(&fixture.install_parent)
            .unwrap()
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".meridian-")),
        "nothing was staged"
    );
}

#[test]
fn a_signature_from_the_wrong_key_is_rejected() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (stranger_secret, _) = sign::generate_keypair();
    let (bytes, signature) = signed_release(&stranger_secret, 101);
    publish(&server, 101, &bytes, &signature);

    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "failed-verify");
    assert!(
        std::fs::read_dir(&fixture.install_parent)
            .unwrap()
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".meridian-")),
        "nothing was staged"
    );
}

#[test]
fn truncated_downloads_fail_before_verify() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (bytes, signature) = signed_release(&fixture.secret, 101);
    // The manifest describes the full image but the server hands back less.
    publish(&server, 101, &bytes, &signature);
    *server.artifact.lock().unwrap() = bytes[..bytes.len() - 128].to_vec();

    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "failed-download");
}

#[test]
fn read_only_install_locations_get_the_manual_path() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (bytes, signature) = signed_release(&fixture.secret, 101);
    publish(&server, 101, &bytes, &signature);

    // Read-only parents answer the probe the way a translocated or
    // administrator-owned install does.
    let mut permissions = std::fs::metadata(&fixture.install_parent)
        .unwrap()
        .permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o555);
    std::fs::set_permissions(&fixture.install_parent, permissions).unwrap();

    let updater = spawn_updater(&fixture, &base);
    let manual = wait_for(&updater, "manual");
    let UpdateState::Manual { release } = &manual else {
        panic!("expected manual, got {manual:?}");
    };
    assert_eq!(release.build, 101);
    assert!(
        std::fs::read_dir(&fixture.install_parent)
            .unwrap()
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".meridian-")),
        "nothing downloaded for a location that cannot take it"
    );
}

#[test]
fn a_second_check_does_not_redownload_a_ready_release() {
    let fixture = fixture(100);
    let (server, base) = serve();
    let (bytes, signature) = signed_release(&fixture.secret, 101);
    publish(&server, 101, &bytes, &signature);

    let updater = spawn_updater(&fixture, &base);
    wait_for(&updater, "ready");
    updater.send(UpdaterCommand::CheckNow);
    // The repeat check has nothing to say: no state at all may arrive. The
    // channel staying quiet for a bounded moment is the assertion.
    assert!(
        updater
            .states
            .recv_timeout(Duration::from_millis(1500))
            .is_err(),
        "a repeat check of a ready release must be a no-op"
    );
}

/// Cryptographic proof that a secret key (passed via the environment, never
/// committed) belongs to the release public key compiled into the app. Run
/// locally with the real key once before it goes into the CI secret store:
///
///   MERIDIAN_UPDATE_SIGNING_KEY=$(cat ~/.meridian-update-signing-key) \
///       cargo test -p meridian-update --test update release_keypair
#[test]
fn release_keypair_signs_for_the_embedded_public_key() {
    let Ok(encoded) = std::env::var("MERIDIAN_UPDATE_SIGNING_KEY") else {
        eprintln!("skipping: MERIDIAN_UPDATE_SIGNING_KEY is not set");
        return;
    };
    let secret =
        meridian_update::manifest::decode_key(encoded.trim()).expect("the key is valid base64");
    let message = b"meridian release keypair proof";
    let signature = sign::sign(&secret, message);
    assert!(
        sign::verify(&meridian_update::RELEASE_PUBLIC_KEY, &signature, message),
        "the secret key does not match the public key embedded in the app"
    );
}
