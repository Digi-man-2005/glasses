//! Minimal standard-alphabet base64 decoder (for card images in the API). Tolerates
//! whitespace and optional padding; rejects everything else.

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum B64Error {
    #[error("invalid base64 character {0:?}")]
    BadChar(char),
    #[error("invalid base64 length")]
    BadLength,
}

pub fn decode(s: &str) -> Result<Vec<u8>, B64Error> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits, mut pad, mut n) = (0u32, 0u32, 0usize, 0usize);
    for c in s.chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' => {
                pad += 1;
                continue;
            }
            c if c.is_ascii_whitespace() => continue,
            c => return Err(B64Error::BadChar(c)),
        };
        if pad > 0 {
            return Err(B64Error::BadChar('='));
        }
        acc = (acc << 6) | v;
        bits += 6;
        n += 1;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if n % 4 == 1 {
        return Err(B64Error::BadLength);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors() {
        for (enc, dec) in [("", ""), ("Zg==", "f"), ("Zm8=", "fo"), ("Zm9v", "foo"), ("Zm9vYg==", "foob"), ("Zm9vYmE=", "fooba"), ("Zm9vYmFy", "foobar")] {
            assert_eq!(decode(enc).unwrap(), dec.as_bytes(), "{enc}");
        }
    }

    #[test]
    fn unpadded_whitespace_and_url_alphabet() {
        assert_eq!(decode("Zm9vYg").unwrap(), b"foob");
        assert_eq!(decode("Zm9v\nYmFy\r\n").unwrap(), b"foobar");
        assert_eq!(decode("-_-_").unwrap(), decode("+/+/").unwrap());
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(decode("Zm9v!"), Err(B64Error::BadChar('!')));
        assert_eq!(decode("Z"), Err(B64Error::BadLength));
        assert!(decode("Zg==Zg").is_err(), "data after padding");
    }

    #[test]
    fn binary_roundtrip() {
        let enc = "AAECAwQFBgcICQoLDA0ODw==";
        assert_eq!(decode(enc).unwrap(), (0u8..16).collect::<Vec<_>>());
    }
}
