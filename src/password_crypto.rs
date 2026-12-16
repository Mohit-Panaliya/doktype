//! Password-field encryption at rest (Frappe `_save_passwords` parity).
//!
//! When `DOKTYPE_PASSWORD_KEY` is set (64-char hex for a raw 32-byte key,
//! or any passphrase hashed with SHA-256), `Password` field values are
//! stored as `enc:v1:<base64(nonce || ciphertext+tag)>` (AES-256-GCM).
//! Without the key, values are stored as before (plaintext) — set the
//! key in production. Decryption happens on read; values that cannot be
//! decrypted (key removed/rotated) are returned as stored so unrelated
//! updates never silently overwrite ciphertext with a placeholder.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PREFIX: &str = "enc:v1:";

static KEY: OnceLock<Option<[u8; 32]>> = OnceLock::new();
static NONCE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn key() -> Option<[u8; 32]> {
    *KEY.get_or_init(|| {
        let raw = std::env::var("DOKTYPE_PASSWORD_KEY").ok()?;
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.len() == 64 {
            let bytes: Option<Vec<u8>> = (0..32)
                .map(|i| u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16).ok())
                .collect();
            if let Some(bytes) = bytes {
                let mut k = [0u8; 32];
                k.copy_from_slice(&bytes);
                return Some(k);
            }
        }
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        let digest = hasher.finalize();
        let mut k = [0u8; 32];
        k.copy_from_slice(&digest);
        Some(k)
    })
}

/// Encrypt a plaintext password for storage. Returns `None` when no key
/// is configured (store as-is), the value is empty, or it is already
/// encrypted.
pub fn encrypt(plain: &str) -> Option<String> {
    let k = key()?;
    if plain.is_empty() || plain.starts_with(PREFIX) {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(&k).ok()?;
    let counter = NONCE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(
        format!(
            "{}:{}:{}:{}",
            std::process::id(),
            nanos,
            counter,
            plain.len()
        )
        .as_bytes(),
    );
    let digest = hasher.finalize();
    let nonce_bytes: [u8; 12] = digest[..12].try_into().ok()?;
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plain.as_bytes())
        .ok()?;
    let mut blob = Vec::with_capacity(12 + ct.len());
    blob.extend_from_slice(&nonce_bytes);
    blob.extend_from_slice(&ct);
    Some(format!("{PREFIX}{}", STANDARD.encode(blob)))
}

/// Decrypt a stored value. `None` when unconfigured, not encrypted, or
/// undecryptable (callers fall back to the stored string).
pub fn decrypt(stored: &str) -> Option<String> {
    let k = key()?;
    let b64 = stored.strip_prefix(PREFIX)?;
    let blob = STANDARD.decode(b64).ok()?;
    if blob.len() < 12 {
        return None;
    }
    let (nonce, ct) = blob.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(&k).ok()?;
    let pt = cipher.decrypt(Nonce::from_slice(nonce), ct).ok()?;
    String::from_utf8(pt).ok()
}
