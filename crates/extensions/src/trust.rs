//! What a package's signature says, checked with Ed25519 (`ed25519-compact`, verification only, no dependencies).

use crate::ExtError;
use plugin_host::{package::Package, sha256};

/// The signature status of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    Unsigned,
    /// A valid signature by `key` (64 hex). `trusted` when the key is in the user's or the policy's trusted list.
    Signed {
        key: String,
        trusted: bool,
    },
}

impl Trust {
    pub fn key(&self) -> Option<&str> {
        match self {
            Trust::Signed { key, .. } => Some(key),
            Trust::Unsigned => None,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Trust::Unsigned => "UNSIGNED".into(),
            Trust::Signed { key, trusted: true } => format!("Signed by a trusted publisher ({})", fingerprint(key)),
            Trust::Signed { key, trusted: false } => format!("Signed by an unknown key ({})", fingerprint(key)),
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// A valid public key in canonical form: 64 lowercase hex characters.
pub fn normalize_key(text: &str) -> Option<String> {
    let key = text.trim().to_ascii_lowercase();
    (key.len() == 64 && unhex(&key).is_some()).then_some(key)
}

/// Short, readable identity of a key: the first 16 hex digits of its SHA-256, in groups of four.
pub fn fingerprint(key_hex: &str) -> String {
    let digest = sha256::hex(&unhex(key_hex).unwrap_or_default());
    digest.as_bytes()[..16].chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(":")
}

/// Verifies `package`'s signature, if any. A present but invalid signature is an error, never "unsigned".
pub fn verify(package: &Package<'_>, trusted_keys: &[String]) -> Result<Trust, ExtError> {
    let Some(sig) = &package.signature else { return Ok(Trust::Unsigned) };
    let public = ed25519_compact::PublicKey::from_slice(sig.public_key)
        .map_err(|_| ExtError::Signature("malformed public key".into()))?;
    let signature = ed25519_compact::Signature::from_slice(sig.signature)
        .map_err(|_| ExtError::Signature("malformed signature".into()))?;
    public.verify(sig.signed, &signature).map_err(|_| {
        ExtError::Signature("the signature does not match the package (it was changed after signing)".into())
    })?;
    let key = hex(sig.public_key);
    let trusted = trusted_keys.contains(&key);
    Ok(Trust::Signed { key, trusted })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_host::package;

    fn keypair(seed: u8) -> ed25519_compact::KeyPair {
        ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([seed; 32]))
    }

    fn signed_package(kp: &ed25519_compact::KeyPair, tamper: bool) -> Vec<u8> {
        let module = b"\0asm\x01\0\0\0".to_vec();
        let unsigned = package::build(&module, br#"{"a":"b"}"#).unwrap();
        let sig = kp.sk.sign(&unsigned, None);
        let mut bytes = package::append_signature(&unsigned, &kp.pk, &sig);
        if tamper {
            // Flip a byte inside the manifest JSON payload so package::parse succeeds
            // and Ed25519 signature verification actually runs and catches the tampering.
            let pos = bytes.windows(3).position(|w| w == b"\"b\"").unwrap() + 1;
            bytes[pos] ^= 1;
        }
        bytes
    }

    #[test]
    fn valid_signatures_verify_and_report_trust() {
        let kp = keypair(1);
        let bytes = signed_package(&kp, false);
        let pkg = package::parse(&bytes).unwrap();
        let key = hex(kp.pk.as_ref());
        assert_eq!(verify(&pkg, &[]).unwrap(), Trust::Signed { key: key.clone(), trusted: false });
        let trusted = verify(&pkg, std::slice::from_ref(&key)).unwrap();
        assert_eq!(trusted.key(), Some(key.as_str()));
        assert!(trusted.describe().starts_with("Signed by a trusted publisher"));
        let unsigned = package::build(b"\0asm\x01\0\0\0", b"{}").unwrap();
        assert_eq!(verify(&package::parse(&unsigned).unwrap(), &[]).unwrap(), Trust::Unsigned);
        assert_eq!(Trust::Unsigned.describe(), "UNSIGNED");
    }

    #[test]
    fn tampering_or_a_foreign_key_is_an_error_not_unsigned() {
        let bytes = signed_package(&keypair(2), true);
        let pkg = package::parse(&bytes).unwrap();
        assert!(matches!(verify(&pkg, &[]), Err(ExtError::Signature(_))));

        let other = keypair(3);
        let unsigned = package::build(b"\0asm\x01\0\0\0", br#"{"a":"b"}"#).unwrap();
        let sig = keypair(4).sk.sign(&unsigned, None);
        let forged = package::append_signature(&unsigned, &other.pk, &sig);
        assert!(matches!(verify(&package::parse(&forged).unwrap(), &[]), Err(ExtError::Signature(_))));
    }

    #[test]
    fn malformed_all_zero_and_low_order_ed25519_keys_are_rejected() {
        let unsigned = package::build(b"\0asm\x01\0\0\0", br#"{"a":"b"}"#).unwrap();
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let mut order_two = [0xffu8; 32];
        order_two[0] = 0xec;
        order_two[31] = 0x7f;
        let mut identity_sig = [0u8; 64];
        identity_sig[0] = 1;

        for (pk, sig) in [
            ([0u8; 32], [0u8; 64]),
            (identity, [0u8; 64]),
            (identity, identity_sig),
            (order_two, [0u8; 64]),
            ([0xffu8; 32], [0xffu8; 64]),
        ] {
            let bytes = package::append_signature(&unsigned, &pk, &sig);
            let pkg = package::parse(&bytes).unwrap();
            assert!(matches!(verify(&pkg, &[]), Err(ExtError::Signature(_))), "weak/bad key {pk:?} must fail");
        }

        // Wrong slice lengths hit from_slice errors cleanly without panicking.
        let short_pk = package::Package {
            manifest: b"{}",
            locale_font: None,
            signature: Some(package::Signature { public_key: &[0u8; 16], signature: &[0u8; 64], signed: b"x" }),
        };
        assert!(matches!(verify(&short_pk, &[]), Err(ExtError::Signature(ref m)) if m.contains("public key")));

        let kp5 = keypair(5);
        let short_sig = package::Package {
            manifest: b"{}",
            locale_font: None,
            signature: Some(package::Signature { public_key: kp5.pk.as_ref(), signature: &[0u8; 32], signed: b"x" }),
        };
        assert!(matches!(verify(&short_sig, &[]), Err(ExtError::Signature(ref m)) if m.contains("signature")));
    }

    #[test]
    fn hex_keys_and_fingerprints() {
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
        assert_eq!(unhex("00ff10"), Some(vec![0, 255, 16]));
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
        let key = "AB".repeat(32);
        assert_eq!(normalize_key(&format!(" {key} ")), Some("ab".repeat(32)));
        assert_eq!(normalize_key("abc"), None);
        let fp = fingerprint(&"ab".repeat(32));
        assert_eq!((fp.len(), fp.matches(':').count()), (19, 3));
        assert_ne!(fp, fingerprint(&"cd".repeat(32)));
    }
}
