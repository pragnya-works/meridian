//! Generates a Meridian update signing keypair.
//!
//! The secret key is written to a file with owner-only permissions — never
//! to stdout, so it cannot end up in a terminal scrollback or a CI log by
//! accident. The public key is printed for embedding in the app.

use meridian_update::manifest;
use meridian_update::sign;

fn main() {
    let path = match std::env::args().nth(1) {
        Some(path) => path,
        None => {
            eprintln!("usage: update-keygen <secret-key-output-file>");
            eprintln!(
                "writes the base64 secret key to the file (mode 600) and prints the public key"
            );
            std::process::exit(2);
        }
    };
    let (secret, public) = sign::generate_keypair();
    let encoded = manifest::encode_key(&secret);
    write_secret(&path, &encoded).unwrap_or_else(|error| {
        eprintln!("update-keygen: {error}");
        std::process::exit(1);
    });
    println!(
        "secret key written to {path} — store its contents as the MERIDIAN_UPDATE_SIGNING_KEY GitHub secret, then keep one offline backup and delete the file"
    );
    println!("public key: {}", manifest::encode_key(&public));
}

#[cfg(unix)]
fn write_secret(path: &str, encoded: &str) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    if std::path::Path::new(path).exists() {
        return Err(format!(
            "{path} already exists; refusing to overwrite a key"
        ));
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| format!("could not create {path}: {error}"))?;
    use std::io::Write;
    writeln!(file, "{encoded}").map_err(|error| format!("could not write {path}: {error}"))
}

#[cfg(not(unix))]
fn write_secret(path: &str, encoded: &str) -> Result<(), String> {
    if std::path::Path::new(path).exists() {
        return Err(format!(
            "{path} already exists; refusing to overwrite a key"
        ));
    }
    std::fs::write(path, format!("{encoded}\n"))
        .map_err(|error| format!("could not write {path}: {error}"))
}
