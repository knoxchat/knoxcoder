// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Kernel oopses, panics, sanitizer reports and guest faults of QEMU (HL-44, `parseOops.ts`): the model sees the RIP
//! and the frames of the call trace instead of a raw dmesg.

use super::{lines, number, strip_ansi};
use knox_util::js;
use regex::Regex;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OopsKind {
    Oops,
    Panic,
    Kasan,
    Ubsan,
    Asan,
    QemuFault,
}

impl OopsKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Oops => "oops",
            Self::Panic => "panic",
            Self::Kasan => "kasan",
            Self::Ubsan => "ubsan",
            Self::Asan => "asan",
            Self::QemuFault => "qemu_fault",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OopsFrame {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Hexadecimal digits, like `size`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The kernel marked it with `?`.
    pub unreliable: bool,
    pub raw: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Oops {
    pub kind: OopsKind,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rip_symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tainted: Option<String>,
    pub frames: Vec<OopsFrame>,
    pub raw_excerpt: String,
}

fn qemu_fault() -> &'static Regex {
    pattern!(r"(?i)(?:qemu(?:-system-[\w-]+)?:\s*(?:fatal:|warning:)?\s*)?(?:Trying to execute code outside RAM|guest fault|Guest crashed|qemu: fatal:)")
}
fn trace_start() -> &'static Regex {
    pattern!(r"(?i)^\s*Call Trace:\s*$")
}
fn trace_end() -> &'static Regex {
    pattern!(r"(?i)^\s*(?:Modules linked in:|Code:|RSP:|RAX:|CR2:|---\[|Kernel Offset:|CPU:|Hardware name:|Kernel panic|Oops:)")
}
fn asan_frame() -> &'static Regex {
    pattern!(r"^\s*#\d+\s+0x[0-9a-fA-F]+\s+in\s+([A-Za-z_?][\w:]*)\s+(\S+):(\d+)")
}
fn kernel_frame() -> &'static Regex {
    pattern!(
        r"^\s*(?:\?\s*)?(?:\[\s*<[0-9a-fA-F]+>\s*\]\s*)?(?:#\d+\s+0x[0-9a-fA-F]+\s+in\s+)?([A-Za-z_?][\w.]*)(?:\+0x([0-9a-fA-F]+)\/0x([0-9a-fA-F]+))?(?:\s+(\S+\.[A-Za-z0-9_+-]+):(\d+))?"
    )
}

fn classify(text: &str) -> Option<(OopsKind, String)> {
    // `$` of JavaScript also matches in front of a carriage return: `(?R)`.
    let rest = |pattern: &Regex| pattern.captures(text).map(|found| js::trim(&found[1]).to_string());
    if let Some(rest) = rest(pattern!(r"(?imR)BUG:\s*KASAN:\s*(.+)$")) {
        return Some((OopsKind::Kasan, format!("BUG: KASAN: {rest}")));
    }
    if let Some(rest) = rest(pattern!(r"(?imR)UBSAN:\s*(.+)$")) {
        return Some((OopsKind::Ubsan, format!("UBSAN: {rest}")));
    }
    if let Some(rest) = rest(pattern!(r"(?imR)ERROR:\s*AddressSanitizer:\s*(.+)$")) {
        return Some((OopsKind::Asan, format!("AddressSanitizer: {rest}")));
    }
    if let Some(rest) = rest(pattern!(r"(?imR)Kernel panic(?:\s*-\s*not syncing)?\s*:?\s*(.*)$")) {
        let title = if rest.is_empty() { "Kernel panic - not syncing".into() } else { format!("Kernel panic - not syncing: {rest}") };
        return Some((OopsKind::Panic, title));
    }
    if qemu_fault().is_match(text) {
        let line = lines(text).find(|line| qemu_fault().is_match(line));
        return Some((OopsKind::QemuFault, line.map_or("QEMU guest fault", js::trim).to_string()));
    }
    if let Some(rest) = rest(pattern!(r"(?imR)^Oops:\s*(.*)$")) {
        return Some((OopsKind::Oops, format!("Oops: {rest}")));
    }
    pattern!(r"(?i)\bOops:\s").is_match(text).then(|| (OopsKind::Oops, "Oops".into()))
}

/// The instruction pointer, and its symbol without the offset.
fn parse_rip(text: &str) -> Option<(String, String)> {
    let found = pattern!(
        r"RIP:\s*(?:[0-9a-fA-F]+:)?(?:\[<\s*[0-9a-fA-F]+\s*>\])?\s*([A-Za-z_?][\w.]*\+0x[0-9a-fA-F]+\/0x[0-9a-fA-F]+|[A-Za-z_?][\w.]*(?:\+0x[0-9a-fA-F]+)?)"
    )
    .captures(text)
    .or_else(|| pattern!(r"RIP:\s*(?:[0-9a-fA-F]+:)?(?:\[<\s*[0-9a-fA-F]+\s*>\])?\s*(\S+)").captures(text))?;
    let rip = found[1].to_string();
    let symbol = rip.strip_prefix('?').map_or(rip.as_str(), |rest| rest.trim_start_matches(js::is_space));
    let symbol = symbol.split('+').next().filter(|symbol| !symbol.is_empty()).unwrap_or(&rip).to_string();
    Some((rip, symbol))
}

fn parse_asan_frame(line: &str) -> Option<OopsFrame> {
    let frame = asan_frame().captures(line)?;
    Some(OopsFrame {
        symbol: Some(frame[1].to_string()),
        file: Some(frame[2].to_string()),
        line: Some(number(&frame[3])),
        raw: js::trim(line).to_string(),
        ..OopsFrame::default()
    })
}

fn parse_frame(line: &str) -> Option<OopsFrame> {
    const NOT_SYMBOLS: [&str; 11] = ["Kernel", "CPU", "RIP", "Oops", "Modules", "Hardware", "Code", "Call", "BUG", "UBSAN", "ERROR"];
    let line = pattern!(r"^\s*\[<.*>\]\s*").replace(line, "");
    let line = js::trim(&line);
    if line.is_empty() || trace_start().is_match(line) || trace_end().is_match(line) || pattern!(r"^<.*>$").is_match(line) {
        return None;
    }
    if let Some(frame) = parse_asan_frame(line) {
        return Some(frame);
    }
    let frame = kernel_frame().captures(line)?;
    if NOT_SYMBOLS.contains(&&frame[1]) {
        return None;
    }
    let group = |index| frame.get(index).map(|part| part.as_str().to_string());
    Some(OopsFrame {
        symbol: group(1),
        offset: group(2),
        size: group(3),
        file: group(4),
        line: frame.get(5).map(|line| number(line.as_str())),
        unreliable: line.starts_with('?'),
        raw: line.to_string(),
    })
}

fn parse_call_trace(lines: &[&str]) -> Vec<OopsFrame> {
    let mut frames = Vec::new();
    let mut in_trace = false;
    for line in lines {
        if trace_start().is_match(line) {
            in_trace = true;
            continue;
        }
        if !in_trace {
            continue;
        }
        let text = js::trim(line);
        if trace_end().is_match(line) && !kernel_frame().is_match(text) {
            break;
        }
        if let Some(frame) = parse_frame(line) {
            frames.push(frame);
        } else if !frames.is_empty() && !text.starts_with(['<', '[']) {
            break;
        }
    }
    if frames.is_empty() {
        frames.extend(lines.iter().filter_map(|line| parse_asan_frame(line)));
    }
    frames.truncate(24);
    frames
}

fn excerpt(lines: &[&str]) -> String {
    let telling = pattern!(r"(?i)RIP:|Call Trace:|Kernel panic|Oops:|KASAN|UBSAN|AddressSanitizer|guest fault|qemu: fatal");
    let start = lines.iter().position(|line| telling.is_match(line)).unwrap_or(0);
    lines[start..].iter().take(40).copied().collect::<Vec<_>>().join("\n")
}

pub fn looks_like_oops(text: &str) -> bool {
    classify(&strip_ansi(text)).is_some()
}

pub fn parse_oops(text: &str) -> Option<Oops> {
    let text = strip_ansi(text);
    let (kind, title) = classify(&text)?;
    let lines: Vec<&str> = lines(&text).collect();
    let (rip, rip_symbol) = parse_rip(&text).unzip();
    let mut frames = parse_call_trace(&lines);
    if let Some(rip) = &rip
        && !frames.iter().any(|frame| frame.symbol == rip_symbol)
    {
        let frame = parse_frame(rip).unwrap_or_else(|| OopsFrame { symbol: rip_symbol.clone(), raw: rip.clone(), ..OopsFrame::default() });
        frames.insert(0, frame);
    }
    Some(Oops {
        kind,
        title: js::truncate(&title, 240).to_string(),
        rip,
        rip_symbol,
        tainted: pattern!(r"(?i)\b(?:Not tainted|Tainted:\s*[A-Z ]+)").find(&text).map(|found| js::trim(found.as_str()).to_string()),
        frames,
        raw_excerpt: excerpt(&lines),
    })
}

pub fn format_oops_frame(frame: &OopsFrame) -> String {
    let mark = if frame.unreliable { "? " } else { "  " };
    let symbol = match (&frame.symbol, &frame.offset, &frame.size) {
        (Some(symbol), Some(offset), Some(size)) => format!("{symbol}+0x{offset}/0x{size}"),
        (Some(symbol), ..) => symbol.clone(),
        (None, ..) => frame.raw.clone(),
    };
    let place = match (&frame.file, frame.line.filter(|line| *line > 0)) {
        (Some(file), Some(line)) => format!(" {file}:{line}"),
        (Some(file), None) => format!(" {file}"),
        (None, _) => String::new(),
    };
    format!("{mark}{symbol}{place}").trim_end_matches(js::is_space).to_string()
}

/// What the model reads of it.
pub fn format_oops(oops: &Oops) -> String {
    let mut lines = vec![format!("Oops: {}", oops.kind.name()), format!("Title: {}", oops.title)];
    lines.extend(oops.rip.iter().map(|rip| format!("RIP: {rip}")));
    lines.extend(oops.tainted.iter().map(|tainted| format!("Tainted: {tainted}")));
    if !oops.frames.is_empty() {
        lines.push("Call trace:".into());
        lines.extend(oops.frames.iter().take(16).map(format_oops_frame));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const KERNEL_OOPS: &str = "BUG: kernel NULL pointer dereference, address: 0000000000000000\n\
        Oops: 0000 [#1] SMP PTI\n\
        CPU: 0 PID: 1 Comm: swapper Not tainted 6.8.0\n\
        RIP: 0010:copy_to_user+0x10/0x20\n\
        Code: 48 89 c7 48 89 f6\n\
        RSP: 0018:ffffc90000003e80\n\
        Call Trace:\n \
        <TASK>\n \
        do_fault+0x1c/0x40 mm/filemap.c:42\n \
        handle_mm_fault+0x8/0x10\n \
        ? some_unreliable+0x4/0x8\n \
        </TASK>\n\
        Kernel panic - not syncing: Fatal exception";

    #[test]
    fn a_kernel_oops_has_a_rip_and_frames() {
        for log in [KERNEL_OOPS.to_string(), KERNEL_OOPS.replace('\n', "\r\n")] {
            let oops = parse_oops(&log).unwrap();
            assert_eq!((oops.kind, oops.title.as_str()), (OopsKind::Panic, "Kernel panic - not syncing: Fatal exception"));
            assert_eq!((oops.rip.as_deref(), oops.rip_symbol.as_deref()), (Some("copy_to_user+0x10/0x20"), Some("copy_to_user")));
            assert!(oops.tainted.as_deref().unwrap().starts_with("Not tainted"));
            let fault = oops.frames.iter().find(|frame| frame.symbol.as_deref() == Some("do_fault")).unwrap();
            assert_eq!((fault.file.as_deref(), fault.line, fault.offset.as_deref()), (Some("mm/filemap.c"), Some(42), Some("1c")));
            assert!(oops.frames.last().unwrap().unreliable);

            let shown = format_oops(&oops);
            for part in ["Oops: panic", "RIP: copy_to_user+0x10/0x20", "Call trace:", "do_fault+0x1c/0x40 mm/filemap.c:42", "\n? some_unreliable"] {
                assert!(shown.contains(part), "{part}: {shown}");
            }
        }
    }

    #[test]
    fn sanitizers_have_titles_and_frames() {
        let kasan = parse_oops("BUG: KASAN: slab-out-of-bounds in foo+0x10/0x20\nCall Trace:\n foo+0x10/0x20 mm/slub.c:9\n").unwrap();
        assert!(kasan.kind == OopsKind::Kasan && kasan.title.contains("slab-out-of-bounds"));
        assert_eq!(kasan.frames[0].symbol.as_deref(), Some("foo"));
        let ubsan = parse_oops("UBSAN: array-index-out-of-bounds in mm/filemap.c:42:5\n").unwrap();
        assert!(ubsan.kind == OopsKind::Ubsan && ubsan.title.contains("array-index-out-of-bounds"));
        let asan = "==123==ERROR: AddressSanitizer: heap-use-after-free on address 0x1\n    #0 0x7f in foo /src/foo.c:10\n    #1 0x7e in main /src/main.c:4";
        let asan = parse_oops(asan).unwrap();
        let frame = &asan.frames[0];
        assert_eq!((asan.kind, frame.symbol.as_deref(), frame.file.as_deref(), frame.line), (OopsKind::Asan, Some("foo"), Some("/src/foo.c"), Some(10)));
    }

    #[test]
    fn a_guest_fault_of_qemu_is_one() {
        let oops = parse_oops("qemu-system-x86_64: Trying to execute code outside RAM or ROM at 0xdead\nGuest crashed\n").unwrap();
        assert_eq!(oops.kind, OopsKind::QemuFault);
        assert!(looks_like_oops(&oops.raw_excerpt));
    }

    #[test]
    fn compiler_logs_are_none() {
        assert_eq!(parse_oops("mm/filemap.c:42:5: error: implicit declaration of function 'bar'"), None);
        assert!(!looks_like_oops("  CC mm/filemap.o") && !looks_like_oops(""));
    }
}
