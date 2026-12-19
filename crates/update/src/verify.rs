//! Integrity and authenticity: SHA-256 of files, the `SHA256SUMS` format, and the Ed25519
//! signature over `SHA256SUMS` made with the release key. A download is trusted only when
//!
//! 1. `SHA256SUMS.sig` is a valid signature of the exact bytes of `SHA256SUMS` by one of the
//!    embedded public keys, and
//! 2. the file's SHA-256 equals the entry for its (exact) name in that signed list.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use ring::digest::{Context, SHA256};
use ring::signature::{ED25519, UnparsedPublicKey};

use crate::b64;
use crate::error::{Error, ErrorKind, Result};

pub type Digest = [u8; 32];

pub fn sha256(data: &[u8]) -> Digest {
    let mut c = Context::new(&SHA256);
    c.update(data);
    finish(c)
}

fn finish(c: Context) -> Digest {
    let d = c.finish();
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// SHA-256 of a file, streamed. `cancel` is polled between blocks.
pub fn sha256_file(path: &Path, cancel: &std::sync::atomic::AtomicBool) -> Result<Digest> {
    let mut f = std::fs::File::open(path).map_err(|e| Error::io("The downloaded file couldn’t be read", &e))?;
    let mut c = Context::new(&SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Error::cancelled());
        }
        let n = f.read(&mut buf).map_err(|e| Error::io("The downloaded file couldn’t be read", &e))?;
        if n == 0 {
            break;
        }
        c.update(&buf[..n]);
    }
    Ok(finish(c))
}

/// An incremental hasher for data that is written to disk as it arrives.
pub struct Hasher(Context);

impl Default for Hasher {
    fn default() -> Self {
        Hasher(Context::new(&SHA256))
    }
}

impl Hasher {
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }
    pub fn finish(self) -> Digest {
        finish(self.0)
    }
}

/// A file name allowed in `SHA256SUMS` and as a release asset: no path separators, no control
/// characters, not hidden, not `..`.
pub fn safe_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 200 && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '~'))
}

/// Parse `sha256sum` output (`<64 hex>  <name>` or `<64 hex> *<name>`). Strict: duplicate names,
/// bad hashes, unsafe names and an empty list are errors.
pub fn parse_sums(text: &str) -> Result<BTreeMap<String, Digest>> {
    let bad = |why: &str| Error::new(ErrorKind::Checksum, "The list of checksums that came with the update is damaged.", why.to_string());
    let mut map = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let (hash, rest) = line.split_at_checked(64).ok_or_else(|| bad(&format!("line {}: too short", i + 1)))?;
        let name = rest.strip_prefix("  ").or_else(|| rest.strip_prefix(" *")).ok_or_else(|| bad(&format!("line {}: expected two spaces after the hash", i + 1)))?;
        let digest = b64::unhex32(&hash.to_ascii_lowercase()).ok_or_else(|| bad(&format!("line {}: not a SHA-256 hash", i + 1)))?;
        if !safe_name(name) {
            return Err(bad(&format!("line {}: unsafe file name", i + 1)));
        }
        if map.insert(name.to_string(), digest).is_some() {
            return Err(bad(&format!("line {}: {name} is listed twice", i + 1)));
        }
    }
    if map.is_empty() {
        return Err(bad("no entries"));
    }
    Ok(map)
}

/// Verify the detached signature file `sig` (base64 of the 64-byte signature) over `sums`.
/// Returns the index of the key that matched.
pub fn verify_signature(sums: &[u8], sig: &[u8], keys: &[[u8; 32]]) -> Result<usize> {
    let fail = |why: &str| Error::new(ErrorKind::Signature, "The update’s signature can’t be verified, so it was not installed.", why.to_string());
    if keys.is_empty() {
        return Err(fail("this build trusts no release key"));
    }
    let text = std::str::from_utf8(sig).map_err(|_| fail("the signature file is not text"))?;
    let raw = b64::decode(text.trim_end_matches('\n')).ok_or_else(|| fail("the signature file is not base64"))?;
    if raw.len() != 64 {
        return Err(fail("the signature has the wrong length"));
    }
    for (i, k) in keys.iter().enumerate() {
        if UnparsedPublicKey::new(&ED25519, k).verify(sums, &raw).is_ok() {
            return Ok(i);
        }
    }
    Err(fail("no trusted key made this signature"))
}

/// The signed checksum of `name`, after checking the signature.
pub fn signed_digest(sums: &[u8], sig: &[u8], keys: &[[u8; 32]], name: &str) -> Result<Digest> {
    verify_signature(sums, sig, keys)?;
    let text = std::str::from_utf8(sums).map_err(|_| Error::new(ErrorKind::Checksum, "The list of checksums that came with the update is damaged.", "not UTF-8"))?;
    let map = parse_sums(text)?;
    map.get(name).copied().ok_or_else(|| Error::new(ErrorKind::Checksum, "The update isn’t listed in the signed checksums, so it was not installed.", format!("{name} is not in SHA256SUMS")))
}

/// Compare a computed digest with the signed one.
pub fn check_digest(name: &str, got: &Digest, want: &Digest) -> Result<()> {
    if got == want {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::Checksum, "The downloaded update doesn’t match its checksum, so it was discarded.", format!("{name}: got {}, signed {}", b64::hex(got), b64::hex(want))))
    }
}

#[cfg(test)]
pub(crate) mod testkeys {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    pub struct Key(pub Ed25519KeyPair);

    pub fn new() -> Key {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Key(Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap())
    }

    impl Key {
        pub fn public(&self) -> [u8; 32] {
            self.0.public_key().as_ref().try_into().unwrap()
        }
        pub fn sign_b64(&self, data: &[u8]) -> String {
            format!("{}\n", crate::b64::encode(self.0.sign(data).as_ref()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkeys::new as new_key;
    use super::*;

    fn sums_for(files: &[(&str, &[u8])]) -> String {
        files.iter().map(|(n, d)| format!("{}  {n}\n", b64::hex(&sha256(d)))).collect()
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(b64::hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let mut h = Hasher::default();
        h.update(b"a");
        h.update(b"bc");
        assert_eq!(h.finish(), sha256(b"abc"));
    }

    #[test]
    fn good_signature_and_checksum() {
        let k = new_key();
        let sums = sums_for(&[("macsuite-finder-0.2.0-x86_64.AppImage", b"payload")]);
        let sig = k.sign_b64(sums.as_bytes());
        let d = signed_digest(sums.as_bytes(), sig.as_bytes(), &[k.public()], "macsuite-finder-0.2.0-x86_64.AppImage").unwrap();
        check_digest("x", &sha256(b"payload"), &d).unwrap();
    }

    #[test]
    fn bad_signature_is_refused() {
        let k = new_key();
        let other = new_key();
        let sums = sums_for(&[("a.bin", b"x")]);
        // Signed by a key we do not trust.
        let sig = other.sign_b64(sums.as_bytes());
        assert_eq!(verify_signature(sums.as_bytes(), sig.as_bytes(), &[k.public()]).unwrap_err().kind, ErrorKind::Signature);
        // Signature over different content (tampered list).
        let sig = k.sign_b64(sums.as_bytes());
        let tampered = sums.replace("a.bin", "b.bin");
        assert_eq!(verify_signature(tampered.as_bytes(), sig.as_bytes(), &[k.public()]).unwrap_err().kind, ErrorKind::Signature);
        // Garbage, truncated, empty, wrong length, no keys.
        for s in ["", "not base64!", &sig[..40], &sig[..sig.len() - 5]] {
            assert_eq!(verify_signature(sums.as_bytes(), s.as_bytes(), &[k.public()]).unwrap_err().kind, ErrorKind::Signature, "{s:?}");
        }
        assert_eq!(verify_signature(sums.as_bytes(), sig.as_bytes(), &[]).unwrap_err().kind, ErrorKind::Signature);
    }

    #[test]
    fn key_rotation_accepts_either_key() {
        let old = new_key();
        let new = new_key();
        let sums = sums_for(&[("a.bin", b"x")]);
        let keys = [old.public(), new.public()];
        assert_eq!(verify_signature(sums.as_bytes(), old.sign_b64(sums.as_bytes()).as_bytes(), &keys).unwrap(), 0);
        assert_eq!(verify_signature(sums.as_bytes(), new.sign_b64(sums.as_bytes()).as_bytes(), &keys).unwrap(), 1);
    }

    #[test]
    fn bad_hash_is_refused() {
        let k = new_key();
        let sums = sums_for(&[("a.bin", b"real")]);
        let sig = k.sign_b64(sums.as_bytes());
        let d = signed_digest(sums.as_bytes(), sig.as_bytes(), &[k.public()], "a.bin").unwrap();
        assert_eq!(check_digest("a.bin", &sha256(b"evil"), &d).unwrap_err().kind, ErrorKind::Checksum);
        // Truncated payload.
        assert_eq!(check_digest("a.bin", &sha256(b"rea"), &d).unwrap_err().kind, ErrorKind::Checksum);
        // A name that is not in the signed list.
        assert_eq!(signed_digest(sums.as_bytes(), sig.as_bytes(), &[k.public()], "other.bin").unwrap_err().kind, ErrorKind::Checksum);
    }

    #[test]
    fn sums_parser_is_strict() {
        let h = b64::hex(&sha256(b"x"));
        assert!(parse_sums(&format!("{h}  a.bin\n{h} *b.bin\n")).is_ok());
        for bad in ["", "\n", &format!("{h}  a.bin\n{h}  a.bin\n"), &format!("{h}  ../a.bin\n"), &format!("{h}  dir/a.bin\n"), &format!("{h} a.bin\n"), &format!("{}  a.bin\n", &h[..60]), &format!("{h}  .hidden\n"), &format!("{}  a.bin\n", h.replace('a', "g")), &format!("{h}  a b.bin\n")] {
            assert!(parse_sums(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn file_hash_matches_and_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"hello").unwrap();
        let no = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(sha256_file(&p, &no).unwrap(), sha256(b"hello"));
        let yes = std::sync::atomic::AtomicBool::new(true);
        assert!(sha256_file(&p, &yes).unwrap_err().is_cancelled());
    }
}
