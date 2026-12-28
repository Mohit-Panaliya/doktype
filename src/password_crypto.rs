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

/// Backup encryption (Frappe `FRAPPE_BACKUP_ENCRYPTION_KEY`): whole-file
/// AES-256-GCM under a key derived from `DOKTYPE_BACKUP_ENCRYPTION_KEY`
/// (or the Frappe env name). Format: a `doktype-backup-enc:v1:` header
/// line plus base64(nonce(12) || ciphertext+tag) - deliberately not
/// GPG-compatible
/// (single binary, no shelling out); restore detects the header.
pub const BACKUP_PREFIX: &str = "doktype-backup-enc:v1:\n";

fn backup_key() -> Option<[u8; 32]> {
    let raw = std::env::var("DOKTYPE_BACKUP_ENCRYPTION_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("FRAPPE_BACKUP_ENCRYPTION_KEY").ok())?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.len() == 64 {
        if let Some(bytes) = (0..32)
            .map(|i| u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()
        {
            let mut k = [0u8; 32];
            k.copy_from_slice(&bytes);
            return Some(k);
        }
    }
    let digest = Sha256::digest(raw.as_bytes());
    let mut k = [0u8; 32];
    k.copy_from_slice(&digest);
    Some(k)
}

/// Whether backup encryption is configured.
pub fn backup_encryption_enabled() -> bool {
    backup_key().is_some()
}

fn backup_nonce(plain_len: usize) -> [u8; 12] {
    let counter = NONCE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let digest = Sha256::digest(
        format!(
            "backup:{}:{nanos}:{counter}:{plain_len}",
            std::process::id()
        )
        .as_bytes(),
    );
    digest[..12].try_into().expect("sha256 prefix")
}

/// Encrypt a whole backup file. `None` when unconfigured.
pub fn encrypt_backup(plain: &[u8]) -> Option<Vec<u8>> {
    let k = backup_key()?;
    let cipher = Aes256Gcm::new_from_slice(&k).ok()?;
    let nonce = backup_nonce(plain.len());
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), plain).ok()?;
    let mut blob = Vec::with_capacity(12 + ct.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ct);
    let mut out = BACKUP_PREFIX.as_bytes().to_vec();
    out.extend_from_slice(STANDARD.encode(blob).as_bytes());
    Some(out)
}

/// Decrypt a backup produced by `encrypt_backup`. Plain files (no header)
/// pass through unchanged so old snapshots restore as before.
pub fn decrypt_backup(data: &[u8]) -> Result<Vec<u8>, String> {
    let Some(b64) = data.strip_prefix(BACKUP_PREFIX.as_bytes()) else {
        return Ok(data.to_vec());
    };
    let k = backup_key().ok_or_else(|| {
        "backup is encrypted but no DOKTYPE_BACKUP_ENCRYPTION_KEY is set".to_string()
    })?;
    let blob = STANDARD
        .decode(b64)
        .map_err(|err| format!("backup is not valid base64: {err}"))?;
    if blob.len() < 12 {
        return Err("backup ciphertext too short".to_string());
    }
    let (nonce, ct) = blob.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(&k).map_err(|_| "invalid backup key".to_string())?;
    cipher
        .decrypt(Nonce::from_slice(nonce), ct)
        .map_err(|_| "backup decryption failed (wrong key?)".to_string())
}

/// True when a snapshot file carries the encryption header.
pub fn is_encrypted_backup(data: &[u8]) -> bool {
    data.starts_with(BACKUP_PREFIX.as_bytes())
}
