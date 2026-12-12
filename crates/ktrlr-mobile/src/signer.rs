//! Public-key auth with a key that never leaves Swift: the Secure Enclave on a phone, a software key on the simulator.
//!
//! Swift signs and returns the raw 64 bytes r||s that CryptoKit gives. This module builds the ssh signature around them, so the
//! wire encoding lives in one place and is tested in Rust.

use russh::Signer;
use russh::keys::HashAlg;
use russh::keys::agent::AgentIdentity;
use russh::keys::ssh_key::{Algorithm, EcdsaCurve, PublicKey};
use std::future::Future;
use std::sync::Arc;

pub const ALGORITHM: &str = "ecdsa-sha2-nistp256";
const CURVE: &str = "nistp256";

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum SignError {
    /// The person declined the Face ID or passcode prompt.
    #[error("signing was cancelled")]
    Cancelled,
    #[error("{message}")]
    Failed { message: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for SignError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> SignError {
        SignError::Failed { message: error.reason }
    }
}

/// Swift implements this over SecureEnclave.P256 (or a software P-256 key on the simulator).
#[uniffi::export(with_foreign)]
pub trait KeySigner: Send + Sync {
    /// The public key in ssh wire format (ecdsa-sha2-nistp256).
    fn public_key_blob(&self) -> Vec<u8>;
    /// Raw r||s (64 bytes) over `data`, as CryptoKit's rawRepresentation gives it. The key hashes `data` with SHA-256 itself.
    /// May block while the person confirms with Face ID.
    fn sign(&self, data: Vec<u8>) -> Result<Vec<u8>, SignError>;
}

/// The key as an ssh `PublicKey`, checked to be ECDSA P-256, with `comment` in the authorized_keys line.
pub fn public_key(signer: &dyn KeySigner, comment: &str) -> Result<PublicKey, SignError> {
    let mut key = PublicKey::from_bytes(&signer.public_key_blob()).map_err(|e| SignError::Failed { message: format!("the device key is not an ssh public key: {e}") })?;
    if key.algorithm() != (Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 }) {
        return Err(SignError::Failed { message: format!("the device key is {}, not {ALGORITHM}", key.algorithm()) });
    }
    key.set_comment(comment);
    Ok(key)
}

/// The key as the line a person pastes into authorized_keys.
pub fn authorized_keys_line(signer: &dyn KeySigner, comment: &str) -> Result<String, SignError> {
    public_key(signer, comment)?.to_openssh().map_err(|e| SignError::Failed { message: e.to_string() })
}

fn put_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// An ssh mpint: big-endian, no leading zeros, a zero byte in front when the top bit is set.
fn put_mpint(out: &mut Vec<u8>, value: &[u8]) {
    let trimmed = &value[value.iter().take_while(|b| **b == 0).count()..];
    let pad = trimmed.first().is_some_and(|b| b & 0x80 != 0);
    out.extend_from_slice(&(trimmed.len() as u32 + u32::from(pad)).to_be_bytes());
    if pad {
        out.push(0);
    }
    out.extend_from_slice(trimmed);
}

/// The ssh signature field of `ecdsa-sha2-nistp256` (RFC 5656 section 3.1.2): the algorithm name, then r and s as mpints in a string.
pub fn ecdsa_signature_field(raw: &[u8]) -> Result<Vec<u8>, SignError> {
    if raw.len() != 64 {
        return Err(SignError::Failed { message: format!("expected 64 signature bytes (r||s), got {}", raw.len()) });
    }
    let mut blob = Vec::new();
    put_mpint(&mut blob, &raw[..32]);
    put_mpint(&mut blob, &raw[32..]);
    let mut field = Vec::new();
    put_string(&mut field, ALGORITHM.as_bytes());
    put_string(&mut field, &blob);
    Ok(field)
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error(transparent)]
    Send(#[from] russh::SendError),
    #[error(transparent)]
    Sign(#[from] SignError),
}

/// Lets russh sign the userauth request with a [`KeySigner`].
pub struct KeySignerAuth(pub Arc<dyn KeySigner>);

impl Signer for KeySignerAuth {
    type Error = AuthError;

    fn auth_sign(&mut self, _key: &AgentIdentity, _hash_alg: Option<HashAlg>, mut to_sign: Vec<u8>) -> impl Future<Output = Result<Vec<u8>, AuthError>> + Send {
        let signer = self.0.clone();
        async move {
            // The signer may wait on Face ID, so it does not run on the reactor.
            let message = to_sign.clone();
            let raw = tokio::task::spawn_blocking(move || signer.sign(message)).await.map_err(|e| SignError::Failed { message: e.to_string() })??;
            let field = ecdsa_signature_field(&raw)?;
            // russh takes the signed buffer back with the signature field appended, as an ssh agent's reply is.
            put_string(&mut to_sign, &field);
            Ok(to_sign)
        }
    }
}

/// A P-256 key held in memory, for tests, the examples and the simulator. It is not a device key.
pub struct SoftwareSigner {
    pair: ring::signature::EcdsaKeyPair,
    rng: ring::rand::SystemRandom,
}

impl SoftwareSigner {
    /// A new key and its PKCS#8 document, so a caller can keep it.
    pub fn generate() -> (SoftwareSigner, Vec<u8>) {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng).expect("the system rng works");
        let signer = SoftwareSigner::from_pkcs8(pkcs8.as_ref()).expect("a generated key loads");
        (signer, pkcs8.as_ref().to_vec())
    }

    pub fn from_pkcs8(pkcs8: &[u8]) -> Result<SoftwareSigner, SignError> {
        let rng = ring::rand::SystemRandom::new();
        let pair = ring::signature::EcdsaKeyPair::from_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &rng)
            .map_err(|e| SignError::Failed { message: format!("not a P-256 PKCS#8 key: {e}") })?;
        Ok(SoftwareSigner { pair, rng })
    }

    /// From a 32-byte private scalar and the 65-byte uncompressed point, as an OpenSSH key file holds them.
    pub fn from_scalar_and_point(private: &[u8], point: &[u8]) -> Result<SoftwareSigner, SignError> {
        let rng = ring::rand::SystemRandom::new();
        let pair = ring::signature::EcdsaKeyPair::from_private_key_and_public_key(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, private, point, &rng)
            .map_err(|e| SignError::Failed { message: format!("not a P-256 key: {e}") })?;
        Ok(SoftwareSigner { pair, rng })
    }
}

impl KeySigner for SoftwareSigner {
    fn public_key_blob(&self) -> Vec<u8> {
        use ring::signature::KeyPair;
        let mut blob = Vec::new();
        put_string(&mut blob, ALGORITHM.as_bytes());
        put_string(&mut blob, CURVE.as_bytes());
        put_string(&mut blob, self.pair.public_key().as_ref());
        blob
    }

    fn sign(&self, data: Vec<u8>) -> Result<Vec<u8>, SignError> {
        let signature = self.pair.sign(&self.rng, &data).map_err(|e| SignError::Failed { message: e.to_string() })?;
        Ok(signature.as_ref().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_software_key_is_a_p256_ssh_key() {
        let (signer, _) = SoftwareSigner::generate();
        let key = public_key(&signer, "phone").unwrap();
        assert_eq!(key.algorithm().as_str(), ALGORITHM);
        assert!(authorized_keys_line(&signer, "phone").unwrap().starts_with("ecdsa-sha2-nistp256 AAAA"));
    }

    #[test]
    fn a_key_that_is_not_p256_is_refused() {
        struct Bad;
        impl KeySigner for Bad {
            fn public_key_blob(&self) -> Vec<u8> {
                b"garbage".to_vec()
            }
            fn sign(&self, _: Vec<u8>) -> Result<Vec<u8>, SignError> {
                unreachable!()
            }
        }
        assert!(matches!(public_key(&Bad, ""), Err(SignError::Failed { .. })));
    }

    #[test]
    fn mpints_drop_leading_zeros_and_pad_a_high_bit() {
        let mut out = Vec::new();
        put_mpint(&mut out, &[0, 0, 0x7f, 1]);
        put_mpint(&mut out, &[0x80, 1]);
        put_mpint(&mut out, &[0, 0]);
        assert_eq!(out, [0, 0, 0, 2, 0x7f, 1, 0, 0, 0, 3, 0, 0x80, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn the_signature_field_names_the_algorithm_and_wraps_both_mpints() {
        let mut raw = [0u8; 64];
        raw[31] = 5;
        raw[32] = 0xff;
        raw[63] = 9;
        let field = ecdsa_signature_field(&raw).unwrap();
        let mut expected = Vec::new();
        put_string(&mut expected, ALGORITHM.as_bytes());
        let mut blob = vec![0, 0, 0, 1, 5, 0, 0, 0, 33, 0, 0xff];
        blob.extend([0u8; 30]);
        blob.push(9);
        put_string(&mut expected, &blob);
        assert_eq!(field, expected);
        assert!(ecdsa_signature_field(&raw[..63]).is_err());
    }
}
