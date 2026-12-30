//! Text encodings: BOM and binary detection, decoding and encoding of services/textfile/common/encoding.ts, and the
//! `EncodingOracle` of textFileService.ts. encoding_rs stands in for iconv-lite; the DOS code pages and cp950 it lacks
//! are iconv-lite's own tables.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use config::configuration::Overrides;
use config::service::Settings;
use encoding_rs::{EncoderResult, Encoding};

pub const UTF8: &str = "utf8";
pub const UTF8_WITH_BOM: &str = "utf8bom";
pub const UTF16BE: &str = "utf16be";
pub const UTF16LE: &str = "utf16le";

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
const UTF16BE_BOM: [u8; 2] = [0xFE, 0xFF];
const UTF16LE_BOM: [u8; 2] = [0xFF, 0xFE];

/// Bytes looked at to tell binary from UTF-16 (`ZERO_BYTE_DETECTION_BUFFER_MAX_LEN`).
const ZERO_BYTE_DETECTION_BUFFER_MAX_LEN: usize = 512;

/// An entry of `SUPPORTED_ENCODINGS`; the table is in upstream's `order`.
pub struct SupportedEncoding {
    pub id: &'static str,
    pub label_long: &'static str,
    pub label_short: &'static str,
    pub encode_only: bool,
    pub alias: Option<&'static str>,
}

pub const SUPPORTED_ENCODINGS: [SupportedEncoding; 49] = [
    SupportedEncoding { id: "utf8", label_long: "UTF-8", label_short: "UTF-8", encode_only: false, alias: Some("utf8bom") },
    SupportedEncoding { id: "utf8bom", label_long: "UTF-8 with BOM", label_short: "UTF-8 with BOM", encode_only: true, alias: Some("utf8") },
    SupportedEncoding { id: "utf16le", label_long: "UTF-16 LE", label_short: "UTF-16 LE", encode_only: false, alias: None },
    SupportedEncoding { id: "utf16be", label_long: "UTF-16 BE", label_short: "UTF-16 BE", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1252", label_long: "Western (Windows 1252)", label_short: "Windows 1252", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88591", label_long: "Western (ISO 8859-1)", label_short: "ISO 8859-1", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88593", label_long: "Western (ISO 8859-3)", label_short: "ISO 8859-3", encode_only: false, alias: None },
    SupportedEncoding { id: "iso885915", label_long: "Western (ISO 8859-15)", label_short: "ISO 8859-15", encode_only: false, alias: None },
    SupportedEncoding { id: "macroman", label_long: "Western (Mac Roman)", label_short: "Mac Roman", encode_only: false, alias: None },
    SupportedEncoding { id: "cp437", label_long: "DOS (CP 437)", label_short: "CP437", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1256", label_long: "Arabic (Windows 1256)", label_short: "Windows 1256", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88596", label_long: "Arabic (ISO 8859-6)", label_short: "ISO 8859-6", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1257", label_long: "Baltic (Windows 1257)", label_short: "Windows 1257", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88594", label_long: "Baltic (ISO 8859-4)", label_short: "ISO 8859-4", encode_only: false, alias: None },
    SupportedEncoding { id: "iso885914", label_long: "Celtic (ISO 8859-14)", label_short: "ISO 8859-14", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1250", label_long: "Central European (Windows 1250)", label_short: "Windows 1250", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88592", label_long: "Central European (ISO 8859-2)", label_short: "ISO 8859-2", encode_only: false, alias: None },
    SupportedEncoding { id: "cp852", label_long: "Central European (CP 852)", label_short: "CP 852", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1251", label_long: "Cyrillic (Windows 1251)", label_short: "Windows 1251", encode_only: false, alias: None },
    SupportedEncoding { id: "cp866", label_long: "Cyrillic (CP 866)", label_short: "CP 866", encode_only: false, alias: None },
    SupportedEncoding { id: "cp1125", label_long: "Cyrillic (CP 1125)", label_short: "CP 1125", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88595", label_long: "Cyrillic (ISO 8859-5)", label_short: "ISO 8859-5", encode_only: false, alias: None },
    SupportedEncoding { id: "koi8r", label_long: "Cyrillic (KOI8-R)", label_short: "KOI8-R", encode_only: false, alias: None },
    SupportedEncoding { id: "koi8u", label_long: "Cyrillic (KOI8-U)", label_short: "KOI8-U", encode_only: false, alias: None },
    SupportedEncoding { id: "iso885913", label_long: "Estonian (ISO 8859-13)", label_short: "ISO 8859-13", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1253", label_long: "Greek (Windows 1253)", label_short: "Windows 1253", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88597", label_long: "Greek (ISO 8859-7)", label_short: "ISO 8859-7", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1255", label_long: "Hebrew (Windows 1255)", label_short: "Windows 1255", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88598", label_long: "Hebrew (ISO 8859-8)", label_short: "ISO 8859-8", encode_only: false, alias: None },
    SupportedEncoding { id: "iso885910", label_long: "Nordic (ISO 8859-10)", label_short: "ISO 8859-10", encode_only: false, alias: None },
    SupportedEncoding { id: "iso885916", label_long: "Romanian (ISO 8859-16)", label_short: "ISO 8859-16", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1254", label_long: "Turkish (Windows 1254)", label_short: "Windows 1254", encode_only: false, alias: None },
    SupportedEncoding { id: "iso88599", label_long: "Turkish (ISO 8859-9)", label_short: "ISO 8859-9", encode_only: false, alias: None },
    SupportedEncoding { id: "cp857", label_long: "Turkish (CP 857)", label_short: "CP 857", encode_only: false, alias: None },
    SupportedEncoding { id: "windows1258", label_long: "Vietnamese (Windows 1258)", label_short: "Windows 1258", encode_only: false, alias: None },
    SupportedEncoding { id: "gbk", label_long: "Simplified Chinese (GBK)", label_short: "GBK", encode_only: false, alias: None },
    SupportedEncoding { id: "gb18030", label_long: "Simplified Chinese (GB18030)", label_short: "GB18030", encode_only: false, alias: None },
    SupportedEncoding { id: "cp950", label_long: "Traditional Chinese (Big5)", label_short: "Big5", encode_only: false, alias: None },
    SupportedEncoding { id: "big5hkscs", label_long: "Traditional Chinese (Big5-HKSCS)", label_short: "Big5-HKSCS", encode_only: false, alias: None },
    SupportedEncoding { id: "shiftjis", label_long: "Japanese (Shift JIS)", label_short: "Shift JIS", encode_only: false, alias: None },
    SupportedEncoding { id: "eucjp", label_long: "Japanese (EUC-JP)", label_short: "EUC-JP", encode_only: false, alias: None },
    SupportedEncoding { id: "euckr", label_long: "Korean (EUC-KR)", label_short: "EUC-KR", encode_only: false, alias: None },
    SupportedEncoding { id: "windows874", label_long: "Thai (Windows 874)", label_short: "Windows 874", encode_only: false, alias: None },
    SupportedEncoding { id: "iso885911", label_long: "Latin/Thai (ISO 8859-11)", label_short: "ISO 8859-11", encode_only: false, alias: None },
    SupportedEncoding { id: "koi8ru", label_long: "Cyrillic (KOI8-RU)", label_short: "KOI8-RU", encode_only: false, alias: None },
    SupportedEncoding { id: "koi8t", label_long: "Tajik (KOI8-T)", label_short: "KOI8-T", encode_only: false, alias: None },
    SupportedEncoding { id: "gb2312", label_long: "Simplified Chinese (GB 2312)", label_short: "GB 2312", encode_only: false, alias: None },
    SupportedEncoding { id: "cp865", label_long: "Nordic DOS (CP 865)", label_short: "CP 865", encode_only: false, alias: None },
    SupportedEncoding { id: "cp850", label_long: "Western European DOS (CP 850)", label_short: "CP 850", encode_only: false, alias: None },
];

/// The upper halves (bytes 0x80 to 0xFF) of the single-byte encodings of `SUPPORTED_ENCODINGS` WHATWG does not define,
/// from iconv-lite 0.7.2 `sbcs-data-generated.js`.
const DOS_TABLES: [(&str, &str); 8] = [
    ("cp437", "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{00A0}"),
    ("cp850", "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{00AD}±‗¾¶§÷¸°¨·¹³²■\u{00A0}"),
    ("cp852", "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×čáíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐└┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{00AD}˝˛ˇ˘§÷¸°¨˙űŘř■\u{00A0}"),
    ("cp857", "ÇüéâäàåçêëèïîıÄÅÉæÆôöòûùİÖÜø£ØŞşáíóúñÑĞğ¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ºªÊËÈ\u{FFFD}ÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµ\u{FFFD}×ÚÛÙìÿ¯´\u{00AD}±\u{FFFD}¾¶§÷¸°¨·¹³²■\u{00A0}"),
    ("cp865", "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø₧ƒáíóúñÑªº¿⌐¬½¼¡«¤░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{00A0}"),
    ("cp1125", "АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмноп░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀рстуфхцчшщъыьэюяЁёҐґЄєІіЇї·√№¤■\u{00A0}"),
    ("koi8ru", "─│┌┐└┘├┤┬┴┼▀▄█▌▐░▒▓⌠■∙√≈≤≥\u{00A0}⌡°²·÷═║╒ёє╔ії╗╘╙╚╛ґў╞╟╠╡ЁЄ╣ІЇ╦╧╨╩╪ҐЎ©юабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ"),
    ("koi8t", "қғ‚Ғ„…†‡\u{FFFD}‰ҳ‹ҲҷҶ\u{FFFD}Қ‘’“”•–—\u{FFFD}™\u{FFFD}›\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}ӯӮё¤ӣ¦§\u{FFFD}\u{FFFD}\u{FFFD}«¬\u{00AD}®\u{FFFD}°±²Ё\u{FFFD}Ӣ¶·\u{FFFD}№\u{FFFD}»\u{FFFD}\u{FFFD}\u{FFFD}©юабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ"),
];

#[derive(Debug, PartialEq)]
pub struct Detected {
    pub encoding: Option<&'static str>,
    pub seems_binary: bool,
}

/// `detectEncodingByBOMFromBuffer`.
pub fn detect_by_bom(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&UTF16BE_BOM) {
        return Some(UTF16BE);
    }
    if bytes.starts_with(&UTF16LE_BOM) {
        return Some(UTF16LE);
    }
    bytes.starts_with(&UTF8_BOM).then_some(UTF8_WITH_BOM)
}

/// `detectEncodingFromBuffer` without auto guessing: the BOM, else UTF-16 when zero bytes sit only at odd (LE) or
/// even (BE) positions of the first 512 bytes; any other zero byte makes the bytes binary.
pub fn detect(bytes: &[u8]) -> Detected {
    let encoding = detect_by_bom(bytes);
    if encoding == Some(UTF16BE) || encoding == Some(UTF16LE) {
        return Detected { encoding, seems_binary: false };
    }
    let (mut could_be_le, mut could_be_be, mut contains_zero) = (true, true, false);
    for (index, &byte) in bytes.iter().take(ZERO_BYTE_DETECTION_BUFFER_MAX_LEN).enumerate() {
        let odd = index % 2 == 1;
        let zero = byte == 0;
        contains_zero |= zero;
        // UTF-16 LE is 0xAA 0x00, BE is 0x00 0xAA.
        could_be_le &= odd == zero;
        could_be_be &= odd != zero;
        if zero && !could_be_le && !could_be_be {
            break;
        }
    }
    match (contains_zero, could_be_le, could_be_be) {
        (false, _, _) => Detected { encoding, seems_binary: false },
        (true, true, _) => Detected { encoding: Some(UTF16LE), seems_binary: false },
        (true, false, true) => Detected { encoding: Some(UTF16BE), seems_binary: false },
        (true, false, false) => Detected { encoding, seems_binary: true },
    }
}

/// `encodingExists`: whether iconv-lite knows the encoding.
pub fn exists(encoding: &str) -> bool {
    codec(encoding).is_some()
}

/// The text of `bytes` as iconv-lite (and TextDecoder for UTF-8) decode it: the encoding's own BOM is dropped and
/// bytes it cannot map become U+FFFD. An unknown encoding decodes as UTF-8.
pub fn decode(bytes: &[u8], encoding: &str) -> String {
    StreamDecoder::new(encoding).decode(bytes, true)
}

/// iconv-lite `getDecoder`: decodes input chunk by chunk, as `decode` does the whole; a character split between two
/// chunks is held until the next one.
pub enum StreamDecoder {
    Whatwg(encoding_rs::Decoder),
    Table(Vec<char>),
    /// A lead byte waiting for its trail byte.
    Dbcs(&'static Dbcs, Option<u8>),
}

impl StreamDecoder {
    pub fn new(encoding: &str) -> StreamDecoder {
        match codec(encoding).unwrap_or(Codec::Whatwg(encoding_rs::UTF_8)) {
            Codec::Whatwg(encoding) => StreamDecoder::Whatwg(encoding.new_decoder_with_bom_removal()),
            Codec::Table(upper) => StreamDecoder::Table(upper.chars().collect()),
            Codec::Dbcs(table) => StreamDecoder::Dbcs(table, None),
        }
    }

    /// The text of `bytes`; `last` ends the input, so a held partial character becomes U+FFFD.
    pub fn decode(&mut self, bytes: &[u8], last: bool) -> String {
        match self {
            StreamDecoder::Whatwg(decoder) => {
                let mut text = String::with_capacity(decoder.max_utf8_buffer_length(bytes.len()).expect("chunk fits in memory"));
                let _ = decoder.decode_to_string(bytes, &mut text, last);
                text
            }
            StreamDecoder::Table(upper) => bytes.iter().map(|&byte| if byte < 0x80 { byte as char } else { upper[byte as usize - 0x80] }).collect(),
            StreamDecoder::Dbcs(table, pending_lead) => table.decode(bytes, pending_lead, last),
        }
    }
}

/// `toEncodeReadable`: `text` in the encoding, the BOM first when `add_bom` and the encoding has one. A character the
/// encoding cannot map becomes `?`, as in iconv-lite. An unknown encoding encodes as UTF-8.
pub fn encode(text: &str, encoding: &str, add_bom: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    match codec(encoding).unwrap_or(Codec::Whatwg(encoding_rs::UTF_8)) {
        Codec::Whatwg(encoding) if encoding == encoding_rs::UTF_8 => {
            if add_bom {
                bytes.extend(UTF8_BOM);
            }
            bytes.extend(text.as_bytes());
        }
        // encoding_rs encodes UTF-16 as UTF-8, as the WHATWG encoders do.
        Codec::Whatwg(encoding) if encoding == encoding_rs::UTF_16LE => {
            if add_bom {
                bytes.extend(UTF16LE_BOM);
            }
            bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        }
        Codec::Whatwg(encoding) if encoding == encoding_rs::UTF_16BE => {
            if add_bom {
                bytes.extend(UTF16BE_BOM);
            }
            bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        }
        Codec::Whatwg(encoding) => {
            let mut encoder = encoding.new_encoder();
            let mut rest = text;
            loop {
                let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(rest, &mut bytes, true);
                rest = &rest[read..];
                match result {
                    EncoderResult::InputEmpty => break,
                    EncoderResult::OutputFull => bytes.reserve(encoder.max_buffer_length_from_utf8_without_replacement(rest.len()).expect("text fits in memory")),
                    EncoderResult::Unmappable(_) => bytes.push(b'?'),
                }
            }
        }
        Codec::Table(upper) => {
            for char in text.chars() {
                let position = upper.chars().position(|mapped| mapped == char && mapped != '\u{FFFD}');
                bytes.push(match position {
                    _ if char.is_ascii() => char as u8,
                    Some(position) => 0x80 + position as u8,
                    None => b'?',
                });
            }
        }
        Codec::Dbcs(table) => table.encode(text, &mut bytes),
    }
    bytes
}

/// iconv-lite's DBCS codec (dbcs-codec.js) over one of its tables: single bytes, and lead bytes whose trail byte
/// picks the character.
pub struct Dbcs {
    single: [Option<char>; 256],
    lead: [bool; 256],
    /// By `lead << 8 | trail`.
    double: Vec<Option<char>>,
    /// `_fillEncodeTable`: the lowest code of each character wins.
    encode: HashMap<char, u16>,
}

/// iconv-lite 0.7 encodings/tables/cp950.json (MIT): Big5 with Microsoft's extensions.
static CP950: LazyLock<Dbcs> = LazyLock::new(|| Dbcs::new(include_str!("cp950.json")));

impl Dbcs {
    /// `_addDecodeChunk` over each `[hex address, ...parts]` chunk: a string maps its characters to consecutive
    /// codes, a number continues the previous character's code points for that many codes.
    fn new(table: &str) -> Dbcs {
        let chunks: Vec<Vec<serde_json::Value>> = serde_json::from_str(table).expect("the table is iconv-lite's JSON");
        let mut dbcs = Dbcs { single: [None; 256], lead: [false; 256], double: vec![None; 0x10000], encode: HashMap::new() };
        for chunk in chunks {
            let start = u16::from_str_radix(chunk[0].as_str().expect("a hex address"), 16).expect("a hex address");
            let mut code = start;
            let mut previous = '\0';
            for part in &chunk[1..] {
                let chars: Vec<char> = match part {
                    serde_json::Value::String(text) => text.chars().collect(),
                    count => (1..=count.as_u64().expect("a string or a count") as u32).map(|step| char::from_u32(previous as u32 + step).expect("a code point")).collect(),
                };
                for char in chars {
                    match code >> 8 {
                        0 => dbcs.single[code as usize] = Some(char),
                        lead => {
                            dbcs.lead[lead as usize] = true;
                            dbcs.double[code as usize] = Some(char);
                        }
                    }
                    previous = char;
                    code += 1;
                }
            }
        }
        let singles = dbcs.single.iter().enumerate().filter_map(|(code, char)| char.map(|char| (char, code as u16)));
        let doubles = dbcs.double.iter().enumerate().filter_map(|(code, char)| char.map(|char| (char, code as u16)));
        for (char, code) in singles.chain(doubles).collect::<Vec<_>>() {
            dbcs.encode.entry(char).or_insert(code);
        }
        dbcs
    }

    /// `DBCSDecoder.write` and `end`: an unmapped byte becomes U+FFFD; after an unmapped trail byte the lead alone
    /// does, and the trail byte is read again on its own.
    fn decode(&self, bytes: &[u8], pending_lead: &mut Option<u8>, last: bool) -> String {
        let mut text = String::with_capacity(bytes.len());
        for &byte in bytes {
            if let Some(lead) = pending_lead.take() {
                if let Some(char) = self.double[(lead as usize) << 8 | byte as usize] {
                    text.push(char);
                    continue;
                }
                text.push('\u{FFFD}');
            }
            match self.lead[byte as usize] {
                true => *pending_lead = Some(byte),
                false => text.push(self.single[byte as usize].unwrap_or('\u{FFFD}')),
            }
        }
        if last && pending_lead.take().is_some() {
            text.push('\u{FFFD}');
        }
        text
    }

    /// `DBCSEncoder.write`: a character without a code becomes `?`.
    fn encode(&self, text: &str, bytes: &mut Vec<u8>) {
        for char in text.chars() {
            match self.encode.get(&char) {
                Some(&code) if code > 0xFF => bytes.extend(code.to_be_bytes()),
                Some(&code) => bytes.push(code as u8),
                None => bytes.push(b'?'),
            }
        }
    }
}

/// `EncodingOracle.getPreferredReadEncoding`: the encoding a resource is read with, from the requested encoding,
/// the detected one and `files.encoding` of the resource's file and language.
pub fn read_encoding(settings: &Settings, resource: &Overrides, requested: Option<&str>, detected: Option<&str>) -> String {
    let preferred = match (requested, detected) {
        // A file read as UTF-8 keeps its BOM.
        (Some(UTF8), Some(UTF8_WITH_BOM)) => Some(UTF8_WITH_BOM),
        (Some(requested), _) => Some(requested),
        (None, Some(detected)) => Some(detected),
        // Without a detected BOM a `utf8bom` file can only be UTF-8.
        (None, None) if configured(settings, resource) == UTF8_WITH_BOM => Some(UTF8),
        (None, None) => None,
    };
    validated(settings, resource, preferred)
}

/// `EncodingOracle.getWriteEncoding`: the encoding a resource is written with, and whether a BOM goes first.
pub fn write_encoding(settings: &Settings, resource: &Overrides, requested: Option<&str>) -> (String, bool) {
    let encoding = validated(settings, resource, requested);
    let add_bom = has_bom(&encoding);
    (encoding, add_bom)
}

/// The encodings a BOM is enforced for when writing (`getPreferredWriteEncoding`).
pub fn has_bom(encoding: &str) -> bool {
    [UTF16BE, UTF16LE, UTF8_WITH_BOM].contains(&encoding)
}

/// `getValidatedEncodingForResource`: the override, else the preferred encoding, else `files.encoding`; UTF-8 when
/// iconv-lite does not know it.
fn validated(settings: &Settings, resource: &Overrides, preferred: Option<&str>) -> String {
    let encoding = match (is_utf8_override(settings, resource.resource), preferred) {
        (true, _) => UTF8.to_string(),
        (false, Some(preferred)) => preferred.to_string(),
        (false, None) => configured(settings, resource),
    };
    match encoding.as_str() {
        "" => UTF8.to_string(),
        other if other != UTF8 && !exists(other) => UTF8.to_string(),
        _ => encoding,
    }
}

/// textResourceConfigurationService `getValue(resource, 'files.encoding')`: `resource` names the file and its language.
pub fn configured(settings: &Settings, resource: &Overrides) -> String {
    let value = settings.get_value(Some("files.encoding"), resource);
    value.as_ref().and_then(|value| value.as_str()).unwrap_or_default().to_string()
}

/// `getDefaultEncodingOverrides`: user settings, workspace files and each folder's `.vscode` (and `.rscode`) are always UTF-8.
fn is_utf8_override(settings: &Settings, path: Option<&Path>) -> bool {
    let Some(path) = path else { return false };
    let user_home = settings.user_home();
    if path.starts_with(user_home) || path.extension().is_some_and(|extension| extension == "code-workspace") {
        return true;
    }
    if user_home.parent().is_some_and(|user_data| path.starts_with(user_data.join("Workspaces"))) {
        return true;
    }
    let mut folders = settings.workspace.iter().flat_map(|workspace| &workspace.folders);
    folders.any(|folder| config::service::FOLDER_CONFIG_DIRS.iter().any(|dir| path.starts_with(folder.fs_path().join(dir))))
}

enum Codec {
    Whatwg(&'static Encoding),
    /// The upper half of a single-byte encoding; the lower half is ASCII.
    Table(&'static str),
    Dbcs(&'static Dbcs),
}

/// The codec of a VS Code encoding id or an iconv-lite name; iconv-lite compares names lowercased with only their
/// letters and digits (`_canonicalizeEncoding`).
fn codec(encoding: &str) -> Option<Codec> {
    let name: String = encoding.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    if let Some((_, upper)) = DOS_TABLES.iter().find(|(id, _)| *id == name) {
        return Some(Codec::Table(upper));
    }
    let label = match name.as_str() {
        "cp950" | "windows950" | "ms950" | "950" => return Some(Codec::Dbcs(&CP950)),
        _ => to_canonical_name(&name),
    };
    Encoding::for_label(label.as_bytes()).filter(|found| *found != encoding_rs::REPLACEMENT).map(Codec::Whatwg)
}

/// `toCanonicalName`: the WHATWG label of a VS Code encoding id.
pub fn to_canonical_name(name: &str) -> String {
    let label = match name {
        UTF8_WITH_BOM => UTF8,
        // Search can also receive a label that already has its separators.
        _ if name.contains('-') => name,
        "shiftjis" => "shift-jis",
        "utf16le" => "utf-16le",
        "utf16be" => "utf-16be",
        "big5hkscs" => "big5-hkscs",
        "eucjp" => "euc-jp",
        "euckr" => "euc-kr",
        "koi8r" => "koi8-r",
        "koi8u" => "koi8-u",
        "macroman" => "x-mac-roman",
        // WHATWG knows `iso-8859-16` but not `iso885916`.
        _ if name.starts_with("iso8859") => return format!("iso-8859-{}", &name["iso8859".len()..]),
        _ => return name.strip_prefix("windows").map_or(name.to_string(), |number| format!("windows-{number}")),
    };
    label.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("VSCODE_SRC")).join("src/vs/workbench/services/textfile/test/node/encoding/fixtures").join(name);
        let bytes = std::fs::read(path).unwrap();
        bytes[..bytes.len().min(512)].to_vec()
    }

    #[test]
    fn a_stream_decoder_holds_a_character_split_between_chunks() {
        let mut decoder = StreamDecoder::new("utf8");
        assert_eq!(decoder.decode(&[0xEF, 0xBB, 0xBF, b'a', 0xC3], false), "a");
        assert_eq!(decoder.decode(&[0xBC, 0xE2, 0x82], false), "ü");
        assert_eq!(decoder.decode(&[], true), "\u{FFFD}");
        let mut cp866 = StreamDecoder::new("cp866");
        assert_eq!(cp866.decode(&[0x80, b'x'], false), "Аx");
    }
    #[test]
    fn detect_bom() {
        // The some_utf8.css fixture of this checkout has no BOM, though the upstream test expects one.
        assert_eq!(detect_by_bom(&[0xEF, 0xBB, 0xBF, b'a']), Some(UTF8_WITH_BOM));
        assert_eq!(detect_by_bom(&fixture("some_utf16le.css")), Some(UTF16LE));
        assert_eq!(detect_by_bom(&fixture("some_utf16be.css")), Some(UTF16BE));
        assert_eq!(detect_by_bom(&fixture("some_ansi.css")), None);
        assert_eq!(detect_by_bom(&fixture("empty.txt")), None);
    }

    #[test]
    fn detect_encoding_from_buffer() {
        for (name, seems_binary) in [("some.json.png", false), ("some.png.txt", true), ("some.xml.png", false), ("some.qwoff.txt", true), ("some.css.qwoff", false), ("some.pdf", true)] {
            assert_eq!(detect(&fixture(name)).seems_binary, seems_binary, "{name}");
        }
        assert_eq!(detect(&fixture("utf16_le_nobom.txt")), Detected { encoding: Some(UTF16LE), seems_binary: false });
        assert_eq!(detect(&fixture("utf16_be_nobom.txt")), Detected { encoding: Some(UTF16BE), seems_binary: false });
        assert!(detect(&[0, 0, 0, b'H', b'e', 0]).seems_binary);
    }

    #[test]
    fn decode_and_encode() {
        let bytes = std::fs::read(Path::new(env!("VSCODE_SRC")).join("src/vs/workbench/services/textfile/test/node/encoding/fixtures/some_utf16be.css")).unwrap();
        let text = decode(&bytes, UTF16BE);
        assert!(!text.starts_with('\u{FEFF}'));
        assert_eq!(encode(&text, UTF16BE, true), bytes);

        let cp1252 = [72, 101, 108, 108, 0xF6, 32, 87, 0xF6, 114, 108, 100];
        assert_eq!(decode(&cp1252, "windows1252"), "Hellö Wörld");
        assert_eq!(encode("Hellö Wörld", "cp1252", false), cp1252);
        assert_eq!(encode("Hello \u{4E16}", "cp1252", false), b"Hello ?");
        assert_eq!(decode(&[0xEF, 0xBB, 0xBF, b'a'], UTF8_WITH_BOM), "a");
        assert_eq!(decode(&[0xB0, 0xE1], "cp437"), "░ß");
        assert_eq!(encode("░ß", "cp437", false), [0xB0, 0xE1]);
        assert_eq!(encode("Hello", "foobar123", false), b"Hello");
    }

    /// Expected values from iconv-lite 0.7 `decode`/`encode`/`getDecoder` with "cp950".
    #[test]
    fn cp950_decodes_and_encodes_as_iconv_lite() {
        assert_eq!(decode(&[0xF9, 0xFE], "cp950"), "▓", "WHATWG Big5 has U+FFED");
        assert_eq!(decode(&[0x87, 0x40], "cp950"), "\u{FFFD}@", "HKSCS is not cp950");
        assert_eq!(decode(&[0x81, 0x80], "cp950"), "\u{FFFD}\u{FFFD}");
        assert_eq!(decode(&[0xA1, 0x40, 0xA1], "cp950"), "\u{3000}\u{FFFD}");
        let mut decoder = StreamDecoder::new("cp950");
        assert_eq!([decoder.decode(&[0x41, 0xF9], false), decoder.decode(&[0xFE], false), decoder.decode(&[], true)], ["A", "▓", ""]);
        assert_eq!(encode("€\u{2027}\u{1F600}x▓", "cp950", false), [0xA3, 0xE1, 0xA1, 0x45, b'?', b'x', 0xF9, 0xFE]);
        assert_eq!(encode("十╞", "cp950", false), [0xA2, 0xCC, 0xA2, 0xA5], "the lowest code of a character");
    }

    #[test]
    fn files_encoding_of_the_resource_language_wins() {
        let user_home = std::env::temp_dir().join(format!("rscode-encoding-language-{}", std::process::id()));
        std::fs::create_dir_all(&user_home).unwrap();
        std::fs::write(user_home.join("settings.json"), r#"{ "files.encoding": "windows1252", "[markdown]": { "files.encoding": "iso88591" } }"#).unwrap();
        let settings = Settings::load(config::registry::Registry::with_extensions(&[]), user_home.clone(), None);
        let path = Path::new("/tmp/notes.md");
        let markdown = Overrides { resource: Some(path), override_identifier: Some("markdown") };
        assert_eq!(read_encoding(&settings, &markdown, None, None), "iso88591");
        assert_eq!(write_encoding(&settings, &markdown, None).0, "iso88591");
        assert_eq!(read_encoding(&settings, &Overrides { resource: Some(path), override_identifier: None }, None, None), "windows1252");
        std::fs::remove_dir_all(user_home).unwrap();
    }

    /// `getDefaultEncodingOverrides`: a file in a workspace folder's `.vscode` is UTF-8 whatever `files.encoding` says.
    #[test]
    fn a_folder_settings_file_is_utf8() {
        let dir = std::env::temp_dir().join(format!("rscode-encoding-folder-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        std::fs::write(dir.join("User/settings.json"), r#"{ "files.encoding": "windows1252" }"#).unwrap();
        let settings = Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(config::workspace::Workspace::folder(dir.join("folder"))));
        let encoding = |path: &str| read_encoding(&settings, &Overrides { resource: Some(&dir.join(path)), override_identifier: None }, None, None);
        assert_eq!((encoding("folder/.vscode/tasks.json"), encoding("folder/a.txt")), (UTF8.to_string(), "windows1252".to_string()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn encode_empty_text_with_bom() {
        assert_eq!(encode("", UTF8, false), b"");
        for (encoding, bom) in [(UTF8, &UTF8_BOM[..]), (UTF8_WITH_BOM, &UTF8_BOM), (UTF16BE, &UTF16BE_BOM), (UTF16LE, &UTF16LE_BOM)] {
            assert_eq!(encode("", encoding, true), bom, "{encoding}");
        }
    }

    #[test]
    fn every_supported_encoding_exists() {
        for encoding in SUPPORTED_ENCODINGS {
            assert!(exists(encoding.id), "{}", encoding.id);
        }
        assert!(exists("cp1252"));
        assert!(!exists("foobar123"));
    }
}
