//! Maps to: Node's `Buffer`, for `Buffer.from(text, 'base64url')`, which CC
//! decodes a JWT's payload with (`services/mcp/xaaIdpLogin.ts:257`; also
//! `bridge/jwtUtils.ts:28` and `bridge/workSecret.ts:7`, not ported yet).
//! Node's decoder is lenient where a base64 crate is strict, and a JWT is
//! text from outside.

/// `Buffer.from(text, 'base64url')` as Node 24 decodes it: both alphabets,
/// `=` ending the input, any other character skipped, leftover bits dropped.
/// A string with a character past U+00FF is read as Node reads it (its
/// two-byte representation fails simdutf and falls back to the legacy
/// decoder): each UTF-16 unit cut to its low byte, so `Ł` (U+0141) is an
/// `A` and an astral character's high surrogate (0xD8xx) an `=`.
pub(crate) fn decode_base64url(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for unit in text.encode_utf16() {
        let byte = unit as u8;
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Buffer.from(text, 'base64url')` as Node 24 decodes it (hex from a
    /// probe): `=` ends the input, a non-alphabet character is skipped, the
    /// standard alphabet's `+` and `/` are read too, leftover bits dropped;
    /// a character past U+00FF is its low byte — `Ł` an `A`, `€` (0xAC)
    /// skipped, `İ` a `0`, an emoji's high surrogate an `=`.
    #[test]
    fn base64url_decodes_as_node_does() {
        for (text, hex) in [
            ("eyJleHAiOjF9", "7b22657870223a317d"),
            ("eyJleHAiOjF9==", "7b22657870223a317d"),
            ("eyJ leHAiOjF9", "7b22657870223a317d"),
            ("eyJ$leHAiOjF9", "7b22657870223a317d"),
            ("eyJ+leHAiOjF9", "7b227e95e1c088e8c5"),
            ("eyJ/leHAiOjF9", "7b227f95e1c088e8c5"),
            ("ey=JleHAiOjF9", "7b"),
            ("e", ""),
            ("ÿeyJ", "7b22"),
            ("eyJleHAŁiOjF9", "7b226578700088e8c5"),
            ("Łe", "01"),
            ("eyJ€leHAiOjF9", "7b22657870223a317d"),
            ("eyJİleHAiOjF9", "7b227495e1c088e8c5"),
            ("ĀāAA", "00"),
            ("eyJ😀leHAiOjF9", "7b22"),
            ("eyJleHAiOjF9😀", "7b22657870223a317d"),
        ] {
            let decoded = decode_base64url(text)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(decoded, hex, "{text}");
        }
    }
}
