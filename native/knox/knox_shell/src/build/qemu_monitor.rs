// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the human monitor of QEMU answers to `info status` and `info registers` (HL-32, `parseQemuMonitor.ts`). Not its
//! whole protocol: the state of the machine, RIP or PC, and a few registers.

use super::{lines, strip_ansi};
use knox_util::js;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QemuMonitor {
    /// The `(qemu)` prompt is there.
    pub prompt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vm_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rip: Option<String>,
    /// `RAX=0x…`, sixteen at most.
    pub registers: Vec<String>,
    pub excerpt: String,
}

/// None when the text does not come from the monitor.
pub fn parse_qemu_monitor(text: &str) -> Option<QemuMonitor> {
    let text = strip_ansi(text);
    let prompt = text.contains("(qemu)");
    let vm_status = pattern!(r"(?i)VM status:\s*([A-Za-z][\w-]*)").captures(&text).map(|status| status[1].to_string());
    let rip = pattern!(r"\b(?:RIP|PC)\s*=\s*(?:0x)?([0-9a-fA-F]+)").captures(&text).map(|rip| format!("0x{}", &rip[1]));
    let register = pattern!(r"(?i)^\s*([A-Z]{2,3}X|[A-Z]{2,3}P|R[0-9]{1,2}|RIP|RSP|RBP|RAX|RBX|RCX|RDX|RSI|RDI|PC)\s*=\s*(?:0x)?([0-9a-fA-F]+)");
    let mut registers: Vec<String> = Vec::new();
    for found in lines(&text).filter_map(|line| register.captures(line)) {
        let item = format!("{}=0x{}", found[1].to_uppercase(), &found[2]);
        if registers.len() < 16 && !registers.contains(&item) {
            registers.push(item);
        }
    }
    if !prompt && vm_status.is_none() && rip.is_none() && registers.is_empty() {
        return None;
    }
    let shown: Vec<&str> = lines(&text).map(|line| line.trim_end_matches(js::is_space)).filter(|line| !line.is_empty()).collect();
    let excerpt = shown[shown.len().saturating_sub(12)..].join("\n");
    Some(QemuMonitor { prompt, vm_status, rip, registers, excerpt })
}

/// What the model reads of it.
pub fn format_qemu_monitor(monitor: &QemuMonitor) -> String {
    let mut lines = vec!["QEMU monitor".to_string()];
    lines.extend(monitor.vm_status.iter().map(|status| format!("VM status: {status}")));
    lines.extend(monitor.rip.iter().map(|rip| format!("RIP: {rip}")));
    if !monitor.registers.is_empty() {
        lines.push(format!("Registers: {}", monitor.registers[..monitor.registers.len().min(8)].join(" ")));
    }
    if monitor.prompt {
        lines.push("prompt: (qemu)".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_status_has_the_state_of_the_machine() {
        let log = "\nQEMU 9.0.0 monitor - type 'help' for more information\n(qemu) info status\nVM status: running\n(qemu)\n";
        let monitor = parse_qemu_monitor(log).unwrap();
        assert_eq!((monitor.prompt, monitor.vm_status.as_deref()), (true, Some("running")));
        assert!(format_qemu_monitor(&monitor).contains("VM status: running"));
    }

    #[test]
    fn info_registers_has_the_rip() {
        let log = "\n(qemu) info registers\nRAX=0000000000000001 RBX=0000000000000000 RCX=ffffffff81001234\nRIP=ffffffff8100abcd RSP=ffffc90000007e80 RBP=ffffc90000007ea0\n(qemu)\n";
        let monitor = parse_qemu_monitor(log).unwrap();
        assert_eq!(monitor.rip.as_deref(), Some("0xffffffff8100abcd"));
        assert_eq!(monitor.registers, ["RAX=0x0000000000000001", "RIP=0xffffffff8100abcd"]);
        assert!(format_qemu_monitor(&monitor).contains("RIP:"));
    }

    #[test]
    fn a_guest_console_is_not_the_monitor() {
        assert_eq!(parse_qemu_monitor("Booting Linux\n[    0.000000] CPU: 0"), None);
        assert_eq!(parse_qemu_monitor("hello"), None);
    }
}
