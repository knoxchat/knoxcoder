//! System-wide keybindings: `"systemWide": true` in keybindings.json registers the key as an OS global shortcut that
//! runs its command while another application is active. systemWideKeybindings.ts selects the bindings,
//! globalKeybindingsMainService.ts keeps the OS registrations in step with them, and `HotKeys` registers with
//! Carbon's RegisterEventHotKey on macOS and X11 key grabs or the GlobalShortcuts portal on Linux, as Electron's
//! globalShortcut does.

use std::collections::HashSet;

use serde_json::Value;

use crate::keybindings::{self, Chord, Item};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub use linux::HotKeys;
#[cfg(target_os = "macos")]
pub use macos::HotKeys;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::HotKeys;

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub accelerator: String,
    pub chord: Chord,
    pub command: String,
    pub args: Option<Value>,
    pub user_settings_label: String,
    pub has_when: bool,
}

#[derive(Debug, PartialEq)]
pub struct Rejection {
    pub command: String,
    pub user_settings_label: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Selection {
    pub candidates: Vec<Candidate>,
    pub unsupported: Vec<Rejection>,
    pub duplicates: Vec<Rejection>,
}

/// `selectSystemWideKeybindings` without a window context: the user's system-wide keybindings with an Electron
/// accelerator, the first one winning an accelerator. Only chat's screenshot action marks a default rule
/// system-wide, so the defaults branch selects nothing in the port.
pub fn select(items: &[Item]) -> Selection {
    let mut selection = Selection::default();
    let mut seen = HashSet::new();
    for item in items {
        if !item.system_wide || item.is_default || item.command.is_empty() || item.keybinding.is_empty() {
            continue;
        }
        let user_settings_label = keybindings::user_settings_label(&item.keybinding);
        let Some(accelerator) = keybindings::electron_accelerator(&item.keybinding) else {
            selection.unsupported.push(Rejection { command: item.command.clone(), user_settings_label });
            continue;
        };
        if !seen.insert(accelerator.clone()) {
            selection.duplicates.push(Rejection { command: item.command.clone(), user_settings_label });
            continue;
        }
        let chord = item.keybinding[0];
        selection.candidates.push(Candidate { accelerator, chord, command: item.command.clone(), args: item.args.clone(), user_settings_label, has_when: item.when.is_some() });
    }
    selection
}

/// Electron's `globalShortcut`: `register` is false when the OS or another application holds the accelerator.
pub trait ShortcutRegistry {
    fn register(&mut self, binding: &Candidate) -> bool;
    fn unregister(&mut self, accelerator: &str);
}

/// `GlobalKeybindingsMainService`: one per app, shared by its workbench windows.
pub struct GlobalShortcuts<R> {
    pub registry: R,
    window_bindings: Vec<(u64, Vec<Candidate>)>,
    active_order: Vec<u64>,
    bindings: Vec<Candidate>,
    registered: HashSet<String>,
    failed: HashSet<String>,
}

impl<R: ShortcutRegistry> GlobalShortcuts<R> {
    pub fn new(registry: R) -> Self {
        GlobalShortcuts { registry, window_bindings: Vec::new(), active_order: Vec::new(), bindings: Vec::new(), registered: HashSet::new(), failed: HashSet::new() }
    }

    /// Single-owner shorthand for `update_window(0, candidates)`.
    #[cfg(test)]
    pub fn update(&mut self, candidates: Vec<Candidate>) -> Vec<String> {
        self.update_window(0, candidates)
    }

    /// `updateKeybindings` and `reconcile`: stores `owner`'s bindings, registers the union across all open
    /// windows, unregisters what no window wants, and returns the labels that failed.
    pub fn update_window(&mut self, owner: u64, candidates: Vec<Candidate>) -> Vec<String> {
        let mut bindings: Vec<Candidate> = Vec::new();
        for candidate in candidates {
            if bindings.iter().any(|binding| binding.accelerator == candidate.accelerator) {
                eprintln!("[GlobalKeybindings] duplicate accelerator '{}', keeping first", candidate.accelerator);
                continue;
            }
            bindings.push(candidate);
        }
        if let Some((_, existing)) = self.window_bindings.iter_mut().find(|(id, _)| *id == owner) {
            *existing = bindings;
        } else {
            self.window_bindings.push((owner, bindings));
        }
        self.reconcile()
    }

    pub fn remove_window(&mut self, owner: u64) {
        self.window_bindings.retain(|(id, _)| *id != owner);
        self.active_order.retain(|id| *id != owner);
        self.reconcile();
    }

    pub fn note_window_activated(&mut self, owner: u64) {
        self.active_order.retain(|id| *id != owner);
        self.active_order.insert(0, owner);
    }

    fn reconcile(&mut self) -> Vec<String> {
        let mut merged: Vec<Candidate> = Vec::new();
        let mut seen = HashSet::new();
        for &owner in &self.active_order {
            if let Some((_, list)) = self.window_bindings.iter().find(|(id, _)| *id == owner) {
                for candidate in list {
                    if seen.insert(candidate.accelerator.clone()) {
                        merged.push(candidate.clone());
                    }
                }
            }
        }
        for (_, list) in &self.window_bindings {
            for candidate in list {
                if seen.insert(candidate.accelerator.clone()) {
                    merged.push(candidate.clone());
                }
            }
        }
        self.bindings = merged;

        let unwanted: Vec<String> = self.registered.iter().filter(|accelerator| self.binding(accelerator).is_none()).cloned().collect();
        for accelerator in unwanted {
            self.registry.unregister(&accelerator);
            self.registered.remove(&accelerator);
            self.failed.remove(&accelerator);
        }
        for binding in &self.bindings {
            if self.registered.contains(&binding.accelerator) {
                continue;
            }
            if self.registry.register(binding) {
                self.registered.insert(binding.accelerator.clone());
                self.failed.remove(&binding.accelerator);
            } else {
                self.failed.insert(binding.accelerator.clone());
                eprintln!("[GlobalKeybindings] failed to register accelerator '{}' (already taken by the OS or another application)", binding.accelerator);
            }
        }
        self.bindings.iter().filter(|binding| self.failed.contains(&binding.accelerator)).map(|binding| binding.user_settings_label.clone()).collect()
    }

    /// The binding a registered accelerator runs when it fires (`onTrigger` reads the current one).
    pub fn binding(&self, accelerator: &str) -> Option<&Candidate> {
        self.bindings.iter().find(|binding| binding.accelerator == accelerator)
    }

    /// `onTrigger`: picks the most recently active open owner that bound `accelerator`, falling back to `open_owners` order.
    pub fn target_for_accelerator(&self, accelerator: &str, open_owners: &[u64]) -> Option<(u64, &Candidate)> {
        let find = |owner: u64| {
            self.window_bindings
                .iter()
                .find(|(id, _)| *id == owner)
                .and_then(|(_, list)| list.iter().find(|binding| binding.accelerator == accelerator))
                .map(|candidate| (owner, candidate))
        };
        self.active_order
            .iter()
            .copied()
            .filter(|owner| open_owners.contains(owner))
            .chain(open_owners.iter().copied())
            .find_map(find)
    }
}

/// SystemWideKeybindingsContribution: the registrations once started, and the warnings each sync returns for
/// the workbench to notify.
#[derive(Default)]
pub struct SystemWide {
    pub shortcuts: Option<GlobalShortcuts<HotKeys>>,
    window_candidates: Vec<(u64, Vec<Candidate>)>,
    active_order: Vec<u64>,
    warned_when_labels: HashSet<String>,
    reported_failures: Vec<String>,
}

impl SystemWide {
    pub fn set_window_keybindings(&mut self, owner: u64, items: &[Item]) -> Vec<String> {
        let selection = select(items);
        for rejection in &selection.unsupported {
            eprintln!("[SystemWideKeybindings] '{}' cannot be registered as a system-wide shortcut (only single key combinations are supported).", rejection.user_settings_label);
        }
        for rejection in &selection.duplicates {
            eprintln!("[SystemWideKeybindings] duplicate system-wide accelerator for '{}', keeping the first binding.", rejection.user_settings_label);
        }
        let mut newly_warned = Vec::new();
        for candidate in &selection.candidates {
            if candidate.has_when && self.warned_when_labels.insert(candidate.user_settings_label.clone()) {
                newly_warned.push(candidate.user_settings_label.clone());
            }
        }
        let mut warnings = Vec::new();
        if !newly_warned.is_empty() {
            warnings.push(crate::nls::localize_args("vs/workbench/contrib/keybindings/electron-browser/systemWideKeybindings.contribution#systemWideKeybindings.whenIgnored", "The \"when\" clause is ignored for system-wide keybindings ({0}); they are always active while {1} is running.", &[&newly_warned.join(", "), crate::product::name_long()]));
        }
        if let Some(shortcuts) = self.shortcuts.as_mut() {
            shortcuts.update_window(owner, selection.candidates);
        } else if let Some((_, existing)) = self.window_candidates.iter_mut().find(|(id, _)| *id == owner) {
            *existing = selection.candidates;
        } else {
            self.window_candidates.push((owner, selection.candidates));
        }
        warnings.extend(self.sync_failures());
        warnings
    }

    pub fn remove_window(&mut self, owner: u64) {
        if let Some(shortcuts) = self.shortcuts.as_mut() {
            shortcuts.remove_window(owner);
        } else {
            self.window_candidates.retain(|(id, _)| *id != owner);
            self.active_order.retain(|id| *id != owner);
        }
        let _ = self.sync_failures();
    }

    pub fn note_window_activated(&mut self, owner: u64) {
        if let Some(shortcuts) = self.shortcuts.as_mut() {
            shortcuts.note_window_activated(owner);
        } else {
            self.active_order.retain(|id| *id != owner);
            self.active_order.insert(0, owner);
        }
    }

    pub fn start(&mut self, hot_keys: HotKeys) -> Option<String> {
        let mut shortcuts = GlobalShortcuts::new(hot_keys);
        for owner in std::mem::take(&mut self.active_order).into_iter().rev() {
            shortcuts.note_window_activated(owner);
        }
        for (owner, candidates) in std::mem::take(&mut self.window_candidates) {
            shortcuts.update_window(owner, candidates);
        }
        self.shortcuts = Some(shortcuts);
        self.sync_failures()
    }

    /// The target window owner and binding for a pressed hot key.
    pub fn pressed_target(&self, id: u32, open_owners: &[u64]) -> Option<(u64, Candidate)> {
        let shortcuts = self.shortcuts.as_ref()?;
        let accelerator = shortcuts.registry.accelerator(id)?;
        let (owner, candidate) = shortcuts.target_for_accelerator(accelerator, open_owners)?;
        Some((owner, candidate.clone()))
    }

    fn sync_failures(&mut self) -> Option<String> {
        let shortcuts = self.shortcuts.as_mut()?;
        let mut failed: Vec<String> = shortcuts.bindings.iter().filter(|binding| shortcuts.failed.contains(&binding.accelerator)).map(|binding| binding.user_settings_label.clone()).collect();
        failed.sort();
        if failed == self.reported_failures {
            return None;
        }
        let warning = (!failed.is_empty()).then(|| {
            crate::nls::localize_args("vs/workbench/contrib/keybindings/electron-browser/systemWideKeybindings.contribution#systemWideKeybindings.registrationFailed", "Some system-wide keybindings could not be registered ({0}); the key combination may already be taken by the operating system or another application.", &[&failed.join(", ")])
        });
        self.reported_failures = failed;
        warning
    }
}

#[cfg(test)]
mod tests;
