//! Opaque file ids (Phase 2 contract).
//!
//! `id = base64url_no_pad(root_id + "\n" + ref)`
//! - path root: `ref` is the relative path inside the root, `""` = the root
//!   itself, segments joined with `/` (never absolute, never `..`).
//! - SAF root: `ref` is the DocumentsContract documentId, `""` = tree root.
//!
//! Clients must treat ids as opaque; only the engine decodes them.
//! Base64url is implemented by hand to avoid a new dependency.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn base64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 4).div_ceil(3));
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

fn val(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some((c - b'A') as u32),
        b'a'..=b'z' => Some((c - b'a' + 26) as u32),
        b'0'..=b'9' => Some((c - b'0' + 52) as u32),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

pub fn base64url_decode(s: &str) -> Option<Vec<u8>> {
    // No padding allowed; length % 4 == 1 can never be valid base64.
    if s.is_empty() || s.len() % 4 == 1 || s.len() > 8192 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4 + 3);
    for chunk in bytes.chunks(4) {
        let mut vals = [0u32; 4];
        for (i, c) in chunk.iter().enumerate() {
            vals[i] = val(*c)?;
        }
        let n = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

pub fn encode_file_id(root_id: &str, reference: &str) -> String {
    base64url_encode(format!("{root_id}\n{reference}").as_bytes())
}

/// Returns `(root_id, ref)`. `ref` may itself contain `\n` in theory
/// (documentIds don't); only the first newline is the separator.
pub fn decode_file_id(id: &str) -> Option<(String, String)> {
    let raw = base64url_decode(id)?;
    let text = String::from_utf8(raw).ok()?;
    let (root, reference) = text.split_once('\n')?;
    if root.is_empty() {
        return None;
    }
    Some((root.to_string(), reference.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_roundtrip() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", b"\xff\xfe\xfd\x00\x01"] {
            if data.is_empty() {
                assert_eq!(base64url_encode(data), "");
                continue;
            }
            let enc = base64url_encode(data);
            assert!(!enc.contains('='), "no padding");
            assert!(!enc.contains('+') && !enc.contains('/'), "url-safe alphabet");
            assert_eq!(base64url_decode(&enc).unwrap(), data);
        }
        // RFC 4648 vectors, padding stripped.
        assert_eq!(base64url_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url_encode(b"f"), "Zg");
    }

    #[test]
    fn file_id_roundtrip() {
        for (root, reference) in [
            ("shared", ""),
            ("shared", "sub/dir/file name (1).txt"),
            ("sd-card", "primary:Download/foto.jpg"),
            ("root1", "dokumen/rapört-ü.pdf"),
        ] {
            let id = encode_file_id(root, reference);
            assert_eq!(decode_file_id(&id), Some((root.to_string(), reference.to_string())));
        }
    }

    #[test]
    fn invalid_ids_rejected() {
        for bad in ["", "!!!", "a", "Zg==", "a b c", "####", "Zm9v*"] {
            assert_eq!(decode_file_id(bad), None, "must reject {bad:?}");
        }
        // Valid base64 but no separator / empty root.
        assert_eq!(decode_file_id(&base64url_encode(b"no-separator")), None);
        assert_eq!(decode_file_id(&base64url_encode(b"\nref")), None);
        // Valid base64, invalid UTF-8.
        assert_eq!(decode_file_id(&base64url_encode(&[0xff, b'\n', 0xfe])), None);
    }
}
