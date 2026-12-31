// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files are captured by their type, and how their content is shown (CP-30, `fileClassification.ts`).

use crate::store::encoding::Encoding;
use std::collections::HashSet;
use std::path::Path;

const BINARY: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "avif", "pdf", "woff", "woff2", "ttf", "otf", "eot", "wasm", "db", "sqlite", "sqlite3", "bin", "dat",
    "mp3", "wav", "ogg",
];

/// Logs, build output, archives and videos.
const NEVER: &[&str] = &[
    "log", "tmp", "swp", "bak", "exe", "dll", "so", "dylib", "node", "o", "a", "obj", "class", "pyc", "pyo", "zip", "tar", "gz", "tgz", "bz2", "xz", "7z",
    "rar", "jar", "war", "iso", "dmg", "pkg", "deb", "rpm", "mp4", "mov", "avi", "mkv", "webm",
];

fn extension(path: &str) -> String {
    Path::new(path).extension().map(|extension| extension.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub fn is_binary_name(path: &str) -> bool {
    BINARY.contains(&extension(path).as_str())
}

/// The settings about file types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracking {
    pub binaries: bool,
    /// `trackedExtensions`: captured although [`NEVER`] has them.
    pub extensions: HashSet<String>,
}

impl Tracking {
    /// Whether the name of a file lets it into a checkpoint; anything not known is text until it is read.
    pub fn tracks(&self, path: &str) -> bool {
        let extension = extension(path);
        let extension = extension.as_str();
        (self.binaries || !BINARY.contains(&extension)) && (!NEVER.contains(&extension) || self.extensions.contains(extension))
    }

    /// The encoding of a file, or `None` for a binary file while those are off.
    pub fn classify(&self, path: &str, bytes: &[u8]) -> Option<Encoding> {
        Some(detect(path, bytes)).filter(|encoding| self.binaries || !encoding.is_binary())
    }
}

/// How to show a file. Restoring always writes its raw bytes (CP-07), so this is only a hint.
pub fn detect(path: &str, bytes: &[u8]) -> Encoding {
    if is_binary_name(path) {
        return Encoding::Base64;
    }
    match bytes {
        [] => return Encoding::Utf8,
        // UTF-32.
        [0, 0, 0xFE, 0xFF, ..] | [0xFF, 0xFE, 0, 0, ..] => return Encoding::Base64,
        [0xFF, 0xFE, ..] => return Encoding::Utf16Le,
        [0xFE, 0xFF, ..] => return Encoding::Utf16Be,
        [0xEF, 0xBB, 0xBF, ..] => return Encoding::Utf8,
        _ => {}
    }
    // Western text in UTF-16 has a zero in most of the high bytes.
    if bytes.len() >= 8 && bytes.len().is_multiple_of(2) {
        let sample = &bytes[..bytes.len().min(256)];
        let zeros = |lane: usize| sample.iter().skip(lane).step_by(2).filter(|byte| **byte == 0).count() as f64 / (sample.len() / 2) as f64;
        let (even, odd) = (zeros(0), zeros(1));
        if odd >= 0.6 && even <= 0.4 {
            return Encoding::Utf16Le;
        }
        if even >= 0.6 && odd <= 0.4 {
            return Encoding::Utf16Be;
        }
    }
    if bytes[..bytes.len().min(8192)].contains(&0) || std::str::from_utf8(bytes).is_err() { Encoding::Base64 } else { Encoding::Utf8 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracking(binaries: bool, extensions: &[&str]) -> Tracking {
        Tracking { binaries, extensions: extensions.iter().map(|extension| (*extension).into()).collect() }
    }

    #[test]
    fn encodings_are_found_from_the_name_and_the_bytes() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89".as_slice();
        let utf16 = |text: &str, encoding: Encoding| encoding.encode(text);
        let (le, be) = (utf16("\u{feff}Hello, 世界", Encoding::Utf16Le), utf16("\u{feff}Hello, 世界", Encoding::Utf16Be));
        let (plain_le, plain_be) = (utf16("Hello world", Encoding::Utf16Le), utf16("Hello world", Encoding::Utf16Be));
        for (path, bytes, encoding) in [
            ("icon.png", png, Encoding::Base64),
            ("doc.pdf", b"%PDF-1.1\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n", Encoding::Base64),
            ("notes.txt", b"hello\0world", Encoding::Base64),
            ("latin1.txt", b"caf\xe9", Encoding::Base64),
            ("utf32.txt", b"\xff\xfe\0\0a\0\0\0", Encoding::Base64),
            ("hello.txt", &le, Encoding::Utf16Le),
            ("hello.txt", &be, Encoding::Utf16Be),
            ("hello.txt", &plain_le, Encoding::Utf16Le),
            ("hello.txt", &plain_be, Encoding::Utf16Be),
            ("a.ts", b"export const n = 1;\n", Encoding::Utf8),
            ("bom.ts", b"\xef\xbb\xbfa", Encoding::Utf8),
            ("empty", b"", Encoding::Utf8),
        ] {
            assert_eq!(detect(path, bytes), encoding, "{path}");
            assert_eq!(encoding.encode(&encoding.decode(bytes)), bytes, "{path}");
            assert_eq!(tracking(true, &[]).classify(path, bytes), Some(encoding));
            assert_eq!(tracking(false, &[]).classify(path, bytes).is_none(), encoding == Encoding::Base64, "{path}");
        }
    }

    #[test]
    fn archives_and_videos_need_an_opt_in() {
        for (path, binaries, extensions, tracked) in [
            ("pack.zip", true, &[][..], false),
            ("clip.MP4", true, &[], false),
            ("pack.zip", true, &["zip"], true),
            ("icon.png", true, &[], true),
            ("icon.png", false, &[], false),
            ("Makefile", false, &[], true),
            (".gitignore", false, &[], true),
            ("data.unknown", false, &[], true),
        ] {
            assert_eq!(tracking(binaries, extensions).tracks(path), tracked, "{path}");
        }
    }
}
