//! Password-based encryption of the local state: Argon2id derives the keys, XChaCha20-Poly1305
//! seals every value and HMAC-SHA-256 hides the lookup keys (info-hashes, setting names).
//!
//! The salt, the Argon2 parameters and a sealed check value live in `state.key` next to the
//! database, so a wrong password is detected before anything is read. The password itself is
//! never stored.

use std::path::Path;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

use crate::state::{Sealer, StateError};

const CHECK: &[u8] = b"torrente state v1";
const NONCE: usize = 24;
/// Argon2id: 64 MiB, 3 passes, 1 lane (about half a second on a laptop).
const M_KIB: u32 = 64 * 1024;
const T_COST: u32 = 3;
const P_COST: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("wrong password")]
    WrongPassword,
    #[error("invalid key file: {0}")]
    KeyFile(String),
    #[error("key file I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("the password must not be empty")]
    EmptyPassword,
}

/// Contents of `state.key` (no secret in it).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyFile {
    v: u32,
    kdf: String,
    m_kib: u32,
    t: u32,
    p: u32,
    /// Base64 salt.
    salt: String,
    /// Base64 sealed [`CHECK`].
    check: String,
}

/// The two derived keys. Wiped from memory when dropped.
pub struct Encrypted {
    enc: Zeroizing<[u8; 32]>,
    mac: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for Encrypted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Encrypted(..)")
    }
}

fn b64() -> data_encoding::Encoding {
    data_encoding::BASE64
}

fn derive(password: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Result<Encrypted, CryptoError> {
    let params = Params::new(m, t, p, Some(64)).map_err(|e| CryptoError::KeyFile(e.to_string()))?;
    let mut out = Zeroizing::new([0u8; 64]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, out.as_mut())
        .map_err(|e| CryptoError::KeyFile(e.to_string()))?;
    let mut enc = Zeroizing::new([0u8; 32]);
    let mut mac = Zeroizing::new([0u8; 32]);
    enc.copy_from_slice(&out[..32]);
    mac.copy_from_slice(&out[32..]);
    Ok(Encrypted { enc, mac })
}

impl Encrypted {
    /// Creates a new key file for `password` (fresh salt) and returns the keys.
    pub fn create(key_file: &Path, password: &str) -> Result<Encrypted, CryptoError> {
        if password.is_empty() {
            return Err(CryptoError::EmptyPassword);
        }
        let salt: [u8; 16] = rand::random();
        let keys = derive(password, &salt, M_KIB, T_COST, P_COST)?;
        let kf = KeyFile {
            v: 1,
            kdf: "argon2id".into(),
            m_kib: M_KIB,
            t: T_COST,
            p: P_COST,
            salt: b64().encode(&salt),
            check: b64().encode(&keys.seal(CHECK)),
        };
        let json =
            serde_json::to_vec_pretty(&kf).map_err(|e| CryptoError::KeyFile(e.to_string()))?;
        crate::fsutil::write_private(key_file, &json)?;
        Ok(keys)
    }

    /// Derives the keys from `password` and checks them against the key file.
    pub fn unlock(key_file: &Path, password: &str) -> Result<Encrypted, CryptoError> {
        let raw = std::fs::read(key_file)?;
        let kf: KeyFile =
            serde_json::from_slice(&raw).map_err(|e| CryptoError::KeyFile(e.to_string()))?;
        if kf.v != 1 || kf.kdf != "argon2id" {
            return Err(CryptoError::KeyFile("unsupported version".into()));
        }
        // Bounds so a tampered key file cannot make us allocate gigabytes or spin for hours.
        if !(8 * 1024..=1024 * 1024).contains(&kf.m_kib)
            || !(1..=16).contains(&kf.t)
            || !(1..=8).contains(&kf.p)
        {
            return Err(CryptoError::KeyFile("parameters out of range".into()));
        }
        let salt = b64()
            .decode(kf.salt.as_bytes())
            .map_err(|e| CryptoError::KeyFile(e.to_string()))?;
        let check = b64()
            .decode(kf.check.as_bytes())
            .map_err(|e| CryptoError::KeyFile(e.to_string()))?;
        let keys = derive(password, &salt, kf.m_kib, kf.t, kf.p)?;
        match keys.open(&check) {
            Ok(v) if v == CHECK => Ok(keys),
            _ => Err(CryptoError::WrongPassword),
        }
    }
}

impl Sealer for Encrypted {
    fn key(&self, raw: &[u8]) -> Vec<u8> {
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(self.mac.as_ref()).expect("hmac key");
        m.update(raw);
        m.finalize().into_bytes().to_vec()
    }

    fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let cipher = XChaCha20Poly1305::new(self.enc.as_ref().into());
        let nonce: [u8; NONCE] = rand::random();
        let mut out = nonce.to_vec();
        out.extend(
            cipher
                .encrypt(XNonce::from_slice(&nonce), plain)
                .expect("encryption cannot fail"),
        );
        out
    }

    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, StateError> {
        if sealed.len() < NONCE + 16 {
            return Err(StateError::Unseal);
        }
        let cipher = XChaCha20Poly1305::new(self.enc.as_ref().into());
        cipher
            .decrypt(XNonce::from_slice(&sealed[..NONCE]), &sealed[NONCE..])
            .map_err(|_| StateError::Unseal)
    }
}

/// Wipes a password string held by the caller.
pub fn forget(mut password: String) {
    password.zeroize();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_unlock_and_seal() {
        let dir = tempfile::tempdir().unwrap();
        let kf = dir.path().join("state.key");
        let a = Encrypted::create(&kf, "correct horse").unwrap();
        let sealed = a.seal(b"secret record");
        assert!(!sealed.windows(6).any(|w| w == b"secret"));
        let b = Encrypted::unlock(&kf, "correct horse").unwrap();
        assert_eq!(b.open(&sealed).unwrap(), b"secret record");
        assert_eq!(a.key(b"abc"), b.key(b"abc"));
        assert_ne!(a.key(b"abc"), b.key(b"abd"));
        assert!(matches!(
            Encrypted::unlock(&kf, "wrong"),
            Err(CryptoError::WrongPassword)
        ));
        // Tampering is detected.
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(b.open(&bad).is_err());
        assert!(matches!(
            Encrypted::create(&kf, ""),
            Err(CryptoError::EmptyPassword)
        ));
        // The key file holds no secret material in clear.
        let text = std::fs::read_to_string(&kf).unwrap();
        assert!(!text.contains("correct"));
    }
}

/// Why a password is being asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordPrompt {
    /// Unlock the existing encrypted state.
    Unlock,
    /// Choose the password for newly encrypted state (ask twice).
    New,
    /// Unlock the state once more to turn encryption off.
    Disable,
}

/// Brings the state file in line with `encrypt`, asking for a password when needed, and
/// returns the sealer to open it with (`None` = plain).
///
/// - encryption on, key file present: unlock;
/// - on, no key file: choose a password, encrypt the existing state (if any);
/// - off, key file present: unlock, decrypt the state and remove the key file.
pub fn prepare_state(
    paths: &crate::paths::Paths,
    encrypt: bool,
    mut password: impl FnMut(PasswordPrompt) -> Option<String>,
) -> Result<Option<std::sync::Arc<Encrypted>>, CryptoError> {
    use std::sync::Arc;
    let key_file = paths.state_key();
    let db = paths.state_db();
    let ask = |p: &mut dyn FnMut(PasswordPrompt) -> Option<String>, why| {
        p(why).map(Zeroizing::new).ok_or(CryptoError::EmptyPassword)
    };
    let migrate = |from: Arc<dyn Sealer>, to: Arc<dyn Sealer>| -> Result<(), CryptoError> {
        if db.exists() {
            crate::state::State::migrate(&db, from, to)
                .map_err(|e| CryptoError::KeyFile(e.to_string()))?;
        }
        Ok(())
    };
    match (encrypt, key_file.exists()) {
        (true, true) => {
            let pw = ask(&mut password, PasswordPrompt::Unlock)?;
            Ok(Some(Arc::new(Encrypted::unlock(&key_file, &pw)?)))
        }
        (true, false) => {
            let pw = ask(&mut password, PasswordPrompt::New)?;
            if let Some(parent) = key_file.parent() {
                crate::fsutil::create_private_dir(parent)?;
            }
            let keys = Arc::new(Encrypted::create(&key_file, &pw)?);
            if let Err(e) = migrate(Arc::new(crate::state::Plain), keys.clone()) {
                let _ = std::fs::remove_file(&key_file);
                return Err(e);
            }
            Ok(Some(keys))
        }
        (false, true) => {
            let pw = ask(&mut password, PasswordPrompt::Disable)?;
            let keys = Arc::new(Encrypted::unlock(&key_file, &pw)?);
            migrate(keys, Arc::new(crate::state::Plain))?;
            std::fs::remove_file(&key_file)?;
            Ok(None)
        }
        (false, false) => Ok(None),
    }
}

#[cfg(test)]
mod prepare_tests {
    use super::*;
    use crate::state::{Plain, State};
    use std::sync::Arc;

    #[test]
    fn turns_encryption_on_and_off() {
        let d = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::under(d.path());
        {
            let s = State::open(&paths.state_db(), Arc::new(Plain)).unwrap();
            s.put("k", b"v").unwrap();
        }
        // Off → nothing asked.
        assert!(prepare_state(&paths, false, |_| panic!("no prompt"))
            .unwrap()
            .is_none());
        // On: choose a password; the state is encrypted.
        let keys = prepare_state(&paths, true, |w| {
            assert_eq!(w, PasswordPrompt::New);
            Some("pw".into())
        })
        .unwrap()
        .unwrap();
        assert!(paths.state_key().exists());
        let s = State::open(&paths.state_db(), keys).unwrap();
        assert_eq!(s.get("k").unwrap(), Some(b"v".to_vec()));
        drop(s);
        // Wrong password is refused and changes nothing.
        assert!(matches!(
            prepare_state(&paths, true, |_| Some("nope".into())),
            Err(CryptoError::WrongPassword)
        ));
        // Off again: decrypted, key file gone.
        assert!(prepare_state(&paths, false, |w| {
            assert_eq!(w, PasswordPrompt::Disable);
            Some("pw".into())
        })
        .unwrap()
        .is_none());
        assert!(!paths.state_key().exists());
        let s = State::open(&paths.state_db(), Arc::new(Plain)).unwrap();
        assert_eq!(s.get("k").unwrap(), Some(b"v".to_vec()));
    }
}
