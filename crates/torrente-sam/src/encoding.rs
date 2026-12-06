//! I2P-specific encodings: modified base64, base32 addresses and destinations.

use std::fmt;
use std::sync::OnceLock;

use data_encoding::{Encoding, Specification, BASE32_NOPAD};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

fn i2p_b64() -> &'static Encoding {
    static ENC: OnceLock<Encoding> = OnceLock::new();
    ENC.get_or_init(|| {
        let mut spec = Specification::new();
        spec.symbols
            .push_str("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-~");
        spec.padding = Some('=');
        // Accept unpadded input too; some peers strip padding.
        spec.check_trailing_bits = false;
        spec.encoding().expect("valid I2P base64 specification")
    })
}

/// Encodes bytes with the I2P base64 alphabet (`-` and `~` instead of `+` and `/`).
pub fn i2p_b64_encode(data: &[u8]) -> String {
    i2p_b64().encode(data)
}

/// Decodes I2P base64. Accepts input with or without `=` padding.
pub fn i2p_b64_decode(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    let mut owned;
    let input = if !s.len().is_multiple_of(4) {
        owned = s.to_owned();
        while owned.len() % 4 != 0 {
            owned.push('=');
        }
        owned.as_str()
    } else {
        s
    };
    i2p_b64()
        .decode(input.as_bytes())
        .map_err(|_| Error::InvalidKey)
}

/// Returns the `.b32.i2p` address for a 32-byte destination hash.
pub fn b32_address(hash: &[u8; 32]) -> String {
    let mut s = BASE32_NOPAD.encode(hash).to_ascii_lowercase();
    s.push_str(".b32.i2p");
    s
}

/// Parses a `xxxx.b32.i2p` address back into its 32-byte hash.
pub fn b32_to_hash(addr: &str) -> Option<[u8; 32]> {
    let lower = addr.trim().to_ascii_lowercase();
    let body = lower.strip_suffix(".b32.i2p")?;
    if body.len() != 52 {
        return None;
    }
    let bytes = BASE32_NOPAD
        .decode(body.to_ascii_uppercase().as_bytes())
        .ok()?;
    bytes.try_into().ok()
}

/// True if `host` is an I2P host name (`*.i2p`, including `*.b32.i2p`).
///
/// Anything else (internet names, IPv4, IPv6) is rejected: Torrente never resolves
/// or contacts non-I2P hosts for BitTorrent traffic.
pub fn is_i2p_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.len() <= 4 || !h.ends_with(".i2p") {
        return false;
    }
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    h.split('.').all(label_ok)
}

/// Length in bytes of the signing private key for a given signature type.
fn signing_private_key_len(sig_type: u16) -> Option<usize> {
    Some(match sig_type {
        0 => 20,   // DSA_SHA1
        1 => 32,   // ECDSA_SHA256_P256
        2 => 48,   // ECDSA_SHA384_P384
        3 => 66,   // ECDSA_SHA512_P521
        4 => 512,  // RSA_SHA256_2048
        5 => 768,  // RSA_SHA384_3072
        6 => 1024, // RSA_SHA512_4096
        7 => 32,   // EdDSA_SHA512_Ed25519
        8 => 32,   // EdDSA_SHA512_Ed25519ph
        11 => 32,  // RedDSA_SHA512_Ed25519
        _ => return None,
    })
}

/// A public I2P destination in binary form.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Destination {
    bytes: Vec<u8>,
}

impl Destination {
    /// Minimum length of a binary destination (NULL certificate).
    pub const MIN_LEN: usize = 387;
    /// Upper bound we accept, to keep parsing of untrusted data bounded.
    pub const MAX_LEN: usize = 1024;

    /// Parses a binary destination and returns it together with the number of bytes used.
    pub fn parse_prefix(data: &[u8]) -> Result<(Self, usize)> {
        if data.len() < Self::MIN_LEN {
            return Err(Error::InvalidKey);
        }
        let cert_len = u16::from_be_bytes([data[385], data[386]]) as usize;
        let total = Self::MIN_LEN + cert_len;
        if total > data.len() || total > Self::MAX_LEN {
            return Err(Error::InvalidKey);
        }
        Ok((
            Destination {
                bytes: data[..total].to_vec(),
            },
            total,
        ))
    }

    /// Parses an exact binary destination.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let (d, used) = Self::parse_prefix(data)?;
        if used != data.len() {
            return Err(Error::InvalidKey);
        }
        Ok(d)
    }

    /// Parses an I2P base64 destination (an optional `.i2p` suffix is accepted).
    pub fn from_b64(s: &str) -> Result<Self> {
        let s = s.trim();
        let s = s.strip_suffix(".i2p").unwrap_or(s);
        Self::from_bytes(&i2p_b64_decode(s)?)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn to_b64(&self) -> String {
        i2p_b64_encode(&self.bytes)
    }

    /// SHA-256 of the binary destination (the "destination hash").
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(&self.bytes).into()
    }

    /// The `.b32.i2p` address of this destination.
    pub fn b32(&self) -> String {
        b32_address(&self.hash())
    }

    /// Signature type from the key certificate (0 = DSA when there is no key cert).
    pub fn signature_type(&self) -> u16 {
        let cert_type = self.bytes[384];
        if cert_type == 5 && self.bytes.len() >= Self::MIN_LEN + 4 {
            u16::from_be_bytes([self.bytes[387], self.bytes[388]])
        } else {
            0
        }
    }
}

impl fmt::Debug for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print full destinations in debug output: only a short b32 prefix.
        let b32 = self.b32();
        write!(f, "Destination({}…)", &b32[..8])
    }
}

/// A SAM private key blob (destination + private keys), kept as base64 text.
#[derive(Clone)]
pub struct PrivateKey {
    b64: String,
    destination: Destination,
}

impl PrivateKey {
    /// Parses the `DESTINATION=` value returned by `SESSION CREATE` or `DEST GENERATE`.
    pub fn from_b64(s: &str) -> Result<Self> {
        let bytes = i2p_b64_decode(s)?;
        let (destination, used) = Destination::parse_prefix(&bytes)?;
        let sig_len =
            signing_private_key_len(destination.signature_type()).ok_or(Error::InvalidKey)?;
        // 256-byte (legacy, unused) encryption private key + signing private key.
        if bytes.len() < used + 256 + sig_len {
            return Err(Error::InvalidKey);
        }
        Ok(PrivateKey {
            b64: s.trim().to_owned(),
            destination,
        })
    }

    pub fn as_b64(&self) -> &str {
        &self.b64
    }

    pub fn destination(&self) -> &Destination {
        &self.destination
    }
}

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PrivateKey({:?}, <redacted>)", self.destination)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_dest(sig_type: u16) -> Vec<u8> {
        let mut d = vec![7u8; 384];
        d.push(5); // KEY certificate
        d.extend_from_slice(&4u16.to_be_bytes());
        d.extend_from_slice(&sig_type.to_be_bytes());
        d.extend_from_slice(&4u16.to_be_bytes()); // crypto type ECIES
        d
    }

    #[test]
    fn b64_roundtrip_uses_i2p_alphabet() {
        let data: Vec<u8> = (0..=255u8).collect();
        let enc = i2p_b64_encode(&data);
        assert!(!enc.contains('+') && !enc.contains('/'));
        assert!(enc.contains('-') || enc.contains('~'));
        assert_eq!(i2p_b64_decode(&enc).unwrap(), data);
        assert_eq!(
            i2p_b64_decode(enc.trim_end_matches('=')).unwrap(),
            data,
            "unpadded input must decode"
        );
    }

    #[test]
    fn b32_roundtrip() {
        let hash = [0xABu8; 32];
        let addr = b32_address(&hash);
        assert!(addr.ends_with(".b32.i2p"));
        assert_eq!(addr.len(), 52 + 8);
        assert_eq!(b32_to_hash(&addr), Some(hash));
        assert_eq!(b32_to_hash("nothing.i2p"), None);
    }

    #[test]
    fn i2p_host_filter() {
        assert!(is_i2p_host("tracker2.postman.i2p"));
        assert!(is_i2p_host(
            "w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p"
        ));
        assert!(!is_i2p_host("tracker.openbittorrent.com"));
        assert!(!is_i2p_host("125.227.35.196"));
        assert!(!is_i2p_host("[::1]"));
        assert!(!is_i2p_host("i2p"));
        assert!(!is_i2p_host(".i2p"));
        assert!(!is_i2p_host("evil.i2p.example.com"));
        assert!(!is_i2p_host("bad host.i2p"));
    }

    #[test]
    fn destination_parse_and_sig_type() {
        let raw = fake_dest(7);
        let d = Destination::from_bytes(&raw).unwrap();
        assert_eq!(d.signature_type(), 7);
        assert_eq!(Destination::from_b64(&d.to_b64()).unwrap(), d);
        assert_eq!(
            Destination::from_b64(&format!("{}.i2p", d.to_b64())).unwrap(),
            d
        );
        assert!(Destination::from_bytes(&raw[..300]).is_err());
        let mut longer = raw.clone();
        longer.push(0);
        assert!(Destination::from_bytes(&longer).is_err());
    }

    #[test]
    fn private_key_extracts_destination() {
        let mut blob = fake_dest(7);
        blob.extend_from_slice(&[0u8; 256]);
        blob.extend_from_slice(&[1u8; 32]);
        let pk = PrivateKey::from_b64(&i2p_b64_encode(&blob)).unwrap();
        assert_eq!(pk.destination().signature_type(), 7);
        assert_eq!(pk.destination().as_bytes(), &blob[..391]);
        // Truncated signing key must fail.
        assert!(PrivateKey::from_b64(&i2p_b64_encode(&blob[..blob.len() - 1])).is_err());
        assert!(!format!("{pk:?}").contains(pk.as_b64()));
    }
}
