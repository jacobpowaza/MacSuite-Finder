//! Minimal standard Base64 (RFC 4648, with padding) and PEM wrapping. Used for the public key
//! constants, `SHA256SUMS.sig` and the signing tool; strict on input so that two spellings of the
//! same bytes cannot both be accepted.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decode padded standard Base64. Whitespace is not allowed; non-canonical trailing bits are
/// rejected.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let blocks = bytes.len() / 4;
    for (bi, block) in bytes.chunks(4).enumerate() {
        let pad = block.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && bi + 1 != blocks) {
            return None;
        }
        let mut n = 0u32;
        for (i, &c) in block.iter().enumerate() {
            let v = if i >= 4 - pad {
                0
            } else {
                ALPHABET.iter().position(|&a| a == c)? as u32
            };
            n = (n << 6) | v;
        }
        let triple = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        let keep = 3 - pad;
        // The unused low bits must be zero.
        if triple[keep..].iter().any(|&b| b != 0) {
            return None;
        }
        out.extend_from_slice(&triple[..keep]);
    }
    Some(out)
}

pub fn hex(data: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(data.len() * 2);
    for b in data {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

pub fn unhex32(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        let hi = (b[2 * i] as char).to_digit(16)?;
        let lo = (b[2 * i + 1] as char).to_digit(16)?;
        *o = (hi * 16 + lo) as u8;
    }
    Some(out)
}

/// Wrap DER bytes as a PEM block with the given label.
pub fn pem_encode(label: &str, der: &[u8]) -> String {
    let b = encode(der);
    let mut s = format!("-----BEGIN {label}-----\n");
    for line in b.as_bytes().chunks(64) {
        s.push_str(std::str::from_utf8(line).unwrap_or_default());
        s.push('\n');
    }
    s.push_str(&format!("-----END {label}-----\n"));
    s
}

/// The DER bytes of the single PEM block `label` in `text`.
pub fn pem_decode(label: &str, text: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = text.find(&begin)? + begin.len();
    let stop = text[start..].find(&end)? + start;
    let body: String = text[start..stop].split_whitespace().collect();
    decode(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_lengths() {
        for n in 0..40usize {
            let data: Vec<u8> = (0..n as u8).map(|i| i.wrapping_mul(37).wrapping_add(11)).collect();
            if n == 0 {
                assert_eq!(decode(&encode(&data)), None);
                continue;
            }
            assert_eq!(decode(&encode(&data)).as_deref(), Some(&data[..]), "{n}");
        }
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode(b"foob"), "Zm9vYg==");
    }

    #[test]
    fn strict_decoding() {
        assert!(decode("Zm9vYg=").is_none());
        assert!(decode("Zm9vYh==").is_none(), "non-canonical trailing bits");
        assert!(decode("Zm9v YmFy").is_none());
        assert!(decode("Zg==Zg==").is_none(), "padding in the middle");
        assert!(decode("Zm9vYmFy\n").is_none());
    }

    #[test]
    fn pem_roundtrip() {
        let der: Vec<u8> = (0..120u8).collect();
        let pem = pem_encode("PRIVATE KEY", &der);
        assert_eq!(pem_decode("PRIVATE KEY", &pem), Some(der));
        assert_eq!(pem_decode("PUBLIC KEY", &pem), None);
    }

    #[test]
    fn hex_roundtrip() {
        let h = [7u8; 32];
        assert_eq!(unhex32(&hex(&h)), Some(h));
        assert_eq!(unhex32("zz"), None);
    }
}
