//! Ed25519 signing primitives. The release pipeline signs the exact DMG
//! bytes; installed apps verify those bytes against a public key compiled
//! into the binary. Whoever lacks the private key cannot ship an update,
//! even if they control the download server.

use ed25519_dalek::{Signer, Verifier};

pub type SecretKey = [u8; 32];
pub type PublicKey = [u8; 32];
pub type Signature = [u8; 64];

pub fn generate_keypair() -> (SecretKey, PublicKey) {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).expect("system randomness unavailable");
    let signing = ed25519_dalek::SigningKey::from_bytes(&secret);
    (signing.to_bytes(), signing.verifying_key().to_bytes())
}

pub fn sign(secret: &SecretKey, data: &[u8]) -> Signature {
    ed25519_dalek::SigningKey::from_bytes(secret)
        .sign(data)
        .to_bytes()
}

pub fn verify(public: &PublicKey, signature: &Signature, data: &[u8]) -> bool {
    let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(public) else {
        return false;
    };
    key.verify(data, &ed25519_dalek::Signature::from_bytes(signature))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_verifies_against_its_own_keypair() {
        let (secret, public) = generate_keypair();
        let signature = sign(&secret, b"the dmg bytes");
        assert!(verify(&public, &signature, b"the dmg bytes"));
    }

    #[test]
    fn tampered_bytes_and_wrong_keys_fail() {
        let (secret, public) = generate_keypair();
        let (_, other_public) = generate_keypair();
        let signature = sign(&secret, b"the dmg bytes");
        assert!(!verify(&public, &signature, b"the dmg bytes!"));
        assert!(!verify(&other_public, &signature, b"the dmg bytes"));
        let mut broken = signature;
        broken[0] ^= 1;
        assert!(!verify(&public, &broken, b"the dmg bytes"));
        assert!(!verify(&[0; 32], &signature, b"the dmg bytes"));
    }
}
