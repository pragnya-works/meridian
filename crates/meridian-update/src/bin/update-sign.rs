//! Signs a release artifact with the Meridian update key and prints the
//! base64 Ed25519 signature on stdout — the only line, so pipelines can
//! capture it directly.
//!
//! The key comes from `MERIDIAN_UPDATE_SIGNING_KEY` (base64, the CI secret)
//! or from a key file passed as the second argument.

use meridian_update::manifest;
use meridian_update::sign;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(file), key_file) = (args.next(), args.next()) else {
        eprintln!("usage: update-sign <file-to-sign> [secret-key-file]");
        eprintln!("the key is read from MERIDIAN_UPDATE_SIGNING_KEY or the key file");
        std::process::exit(2);
    };
    let encoded = match std::env::var("MERIDIAN_UPDATE_SIGNING_KEY") {
        Ok(value) if !value.trim().is_empty() => value.trim().to_owned(),
        _ => match key_file {
            Some(path) => std::fs::read_to_string(&path)
                .unwrap_or_else(|error| {
                    eprintln!("update-sign: could not read {path}: {error}");
                    std::process::exit(1);
                })
                .trim()
                .to_owned(),
            None => {
                eprintln!("update-sign: set MERIDIAN_UPDATE_SIGNING_KEY or pass a key file");
                std::process::exit(2);
            }
        },
    };
    let Some(secret) = manifest::decode_key(&encoded) else {
        eprintln!("update-sign: the secret key is not valid base64");
        std::process::exit(1);
    };
    let bytes = std::fs::read(&file).unwrap_or_else(|error| {
        eprintln!("update-sign: could not read {file}: {error}");
        std::process::exit(1);
    });
    let signature = sign::sign(&secret, &bytes);
    println!("{}", manifest::encode_signature(&signature));
}
