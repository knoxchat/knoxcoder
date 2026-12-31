// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How the text of a snapshot is shown. Blobs are always the raw bytes.

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::STANDARD};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// Binary files.
    Base64,
}

impl Encoding {
    /// Anything unknown is UTF-8.
    pub fn parse(name: &str) -> Self {
        match name {
            "utf16le" => Self::Utf16Le,
            "utf16be" => Self::Utf16Be,
            "base64" => Self::Base64,
            _ => Self::Utf8,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Utf16Le => "utf16le",
            Self::Utf16Be => "utf16be",
            Self::Base64 => "base64",
        }
    }

    pub fn is_binary(self) -> bool {
        self == Self::Base64
    }

    /// The text of file bytes (`snapshotContentFromBytes`).
    pub fn decode(self, bytes: &[u8]) -> String {
        let units = |order: fn([u8; 2]) -> u16| {
            let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| order([pair[0], pair[1]])).collect();
            String::from_utf16_lossy(&units)
        };
        match self {
            Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Self::Utf16Le => units(u16::from_le_bytes),
            Self::Utf16Be => units(u16::from_be_bytes),
            Self::Base64 => STANDARD.encode(bytes),
        }
    }

    /// The bytes of a text (`bytesFromSnapshotContent`).
    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            Self::Base64 => decode_base64(text),
        }
    }
}

/// `Buffer.from(text, 'base64')`: both alphabets, padding or not, other characters skipped.
pub fn decode_base64(text: &str) -> Vec<u8> {
    const CONFIG: GeneralPurposeConfig =
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true);
    const LENIENT: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, CONFIG);
    LENIENT.decode(text).unwrap_or_else(|_| {
        let mut clean: String = text
            .chars()
            .take_while(|c| *c != '=')
            .filter_map(|c| match c {
                '-' => Some('+'),
                '_' => Some('/'),
                c => (c.is_ascii_alphanumeric() || c == '+' || c == '/').then_some(c),
            })
            .collect();
        if clean.len() % 4 == 1 {
            clean.pop();
        }
        LENIENT.decode(clean).unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_comes_back_as_the_same_bytes() {
        for (encoding, text, bytes) in [
            (Encoding::Utf8, "é", &[0xC3, 0xA9][..]),
            (Encoding::Utf16Le, "\u{feff}Hi", &[0xFF, 0xFE, b'H', 0, b'i', 0]),
            (Encoding::Utf16Be, "\u{feff}Hi", &[0xFE, 0xFF, 0, b'H', 0, b'i']),
            (Encoding::Base64, "AAEC/w==", &[0, 1, 2, 255]),
        ] {
            assert_eq!(encoding.decode(bytes), text);
            assert_eq!(encoding.encode(text), bytes);
            assert_eq!(Encoding::parse(encoding.as_str()), encoding);
        }
        assert_eq!(Encoding::parse("latin1"), Encoding::Utf8);
    }

    #[test]
    fn base64_is_read_as_leniently_as_in_node() {
        for text in ["AAEC/w==", "AAEC/w", "AAEC_w", "AA EC\n/w==", "AAEC/w==AAAA"] {
            assert_eq!(decode_base64(text), [0, 1, 2, 255], "{text}");
        }
        assert_eq!(decode_base64("A"), b"");
    }
}
