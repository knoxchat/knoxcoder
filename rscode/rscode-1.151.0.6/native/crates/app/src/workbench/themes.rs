//! The color and file icon theme pickers (workbench/contrib/themes/browser/themes.contribution.ts
//! `SelectColorThemeCommandId`, `SelectFileIconThemeCommandId` and `InstalledThemesPicker`) and `setColorTheme` and
//! `setFileIconTheme` of workbenchThemeService.ts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Bounds, Context, Pixels, Task, WeakEntity, Window};
use config::service::Settings;
use serde_json::{Value, json};
use storage::Storage;

use super::Workbench;
use super::quick_access::show_failure;
use crate::command_palette::locale_compare;
use crate::commands::Outcome;
use crate::main_thread_quick_open::Owner;
use crate::menus::MenuAction;
use crate::nls::{localize_args, localize_key};
use crate::quick_input::{Button, Entry, Event, Item, Kind, QuickInput};
use crate::theme::{ColorThemeEntry, ThemeKind};

const COLOR_THEME_SETTING: &str = "workbench.colorTheme";
const ICON_THEME_SETTING: &str = "workbench.iconTheme";
const PRODUCT_ICON_THEME_SETTING: &str = "workbench.productIconTheme";
/// The title bar's Liquid Glass menu (`show_glass_menu`): the steps of the port's `window.glass.opacity` and
/// `window.glass.blur` (port/notes.md "Glass window"), and the command its title bar button (`glass_button`) runs.
const GLASS_MORE_TRANSPARENT: &str = "glass.moreTransparent";
const GLASS_LESS_TRANSPARENT: &str = "glass.lessTransparent";
const GLASS_MORE_BLUR: &str = "glass.moreBlur";
const GLASS_LESS_BLUR: &str = "glass.lessBlur";
pub(super) const GLASS_SHOW_MENU: &str = "glass.showMenu";
/// `window.glass.opacity`'s step, in percent.
const GLASS_OPACITY_STEP: i64 = 5;
/// KWin's `Effect-blur/BlurStrength`: `blur.kcfg` (KWin 6.8) defaults it to 15, and the Blur settings slider runs 1..15.
const KWIN_BLUR_DEFAULT: i64 = 15;
const KWIN_BLUR_MIN: i64 = 1;
const KWIN_BLUR_MAX: i64 = 15;
/// The profile storage key that holds the desktop's own `Effect-blur/BlurStrength` and the strengths an override
/// wrote: `<original>:<target>`, or `<original>:<previous>:<target>` while a retarget's write has not landed. The
/// original is the number or `unset` when the kwinrc key was absent (KWin's default applied). Recovery writes the
/// original back only while KWin still holds one of the recorded targets (or already holds the original), so a
/// record that outlived its restore does not overwrite a strength chosen in Plasma afterwards.
pub(super) const KWIN_BLUR_ORIGINAL_KEY: &str = "glass.kwinBlurOriginal";
/// A KWin tool that has not exited by then is killed: every sync runs on the background executor, this bounds one call.
#[cfg(target_os = "linux")]
const KWIN_TOOL_TIMEOUT: Duration = Duration::from_secs(2);
/// Attempts at one KWin request before the workbench leaves it to the next settings change: a request KWin did not
/// confirm stays pending and is retried this many times.
const KWIN_BLUR_ATTEMPTS: u32 = 3;
/// How long a failed KWin reconciliation waits before it tries the same request again.
const KWIN_BLUR_RETRY: Duration = Duration::from_millis(750);
/// How long a sync waits before it asks KWin again while a recovery record is held and the blur effect did not
/// answer: the effect being switched off in Plasma does not spend `KWIN_BLUR_ATTEMPTS`, so the restore runs once
/// the effect answers again.
const KWIN_BLUR_RECHECK: Duration = Duration::from_secs(30);
/// `ThemeSettingDefaults.COLOR_THEME_DARK` and `COLOR_THEME_LIGHT`: pinned first in their group.
const DEFAULT_DARK: &str = "Dark 2026";
const DEFAULT_LIGHT: &str = "Light 2026";
/// `selectTheme`: a theme is previewed once the focus rested on it this long.
const PREVIEW_DELAY: Duration = Duration::from_millis(200);

/// `IHostColorSchemeService`: the system's dark appearance and its Increase Contrast accessibility setting.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct HostColorScheme {
    pub dark: bool,
    pub high_contrast: bool,
}

/// Electron's `nativeTheme.shouldUseDarkColors` and `shouldUseHighContrastColors` on macOS.
#[cfg(target_os = "macos")]
pub fn host_color_scheme(_cx: &gpui::App) -> HostColorScheme {
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    let style = defaults.stringForKey(&objc2_foundation::NSString::from_str("AppleInterfaceStyle"));
    let high_contrast = objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldIncreaseContrast();
    HostColorScheme { dark: style.is_some_and(|style| style.to_string() == "Dark"), high_contrast }
}

/// Electron on Linux: dark from the xdg-desktop-portal `color-scheme`, which GPUI reads and watches;
/// `shouldUseHighContrastColors` is macOS and Windows only, so never high contrast.
#[cfg(target_os = "linux")]
pub fn host_color_scheme(cx: &gpui::App) -> HostColorScheme {
    let dark = matches!(cx.window_appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark);
    HostColorScheme { dark, high_contrast: false }
}

/// Electron on Windows: dark from the system's app theme, which GPUI reads and watches; high contrast from
/// `SPI_GETHIGHCONTRAST`.
#[cfg(target_os = "windows")]
pub fn host_color_scheme(cx: &gpui::App) -> HostColorScheme {
    let dark = matches!(cx.window_appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark);
    HostColorScheme { dark, high_contrast: crate::power::high_contrast() }
}

pub fn logo_image(look: &str, dark: bool) -> std::sync::Arc<gpui::Image> {
    std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, crate::app_icon::logo(look, dark).to_vec()))
}

/// themeConfiguration.ts `getColorThemeSettingId`: the setting that names the color theme for this host scheme.
pub fn color_theme_setting_id(settings: &Settings, host: HostColorScheme) -> &'static str {
    let enabled = |key| settings.get_value(Some(key), &Default::default()) == Some(json!(true));
    if enabled("window.autoDetectHighContrast") && host.high_contrast {
        return if host.dark { "workbench.preferredHighContrastColorTheme" } else { "workbench.preferredHighContrastLightColorTheme" };
    }
    if enabled("window.autoDetectColorScheme") {
        return if host.dark { "workbench.preferredDarkColorTheme" } else { "workbench.preferredLightColorTheme" };
    }
    COLOR_THEME_SETTING
}

/// `ThemeSettingTarget`: `Preview` shows the theme without writing `workbench.colorTheme`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SettingTarget {
    Preview,
    Auto,
}

/// Which theme service the picker sets.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ThemeType {
    Color,
    FileIcon,
    ProductIcon,
}

/// What the open picker remembers: the theme to restore, the settings id of each item by handle (`""` for the
/// None file icon theme), and the preview waiting for its delay.
pub struct ColorThemePicker {
    theme_type: ThemeType,
    current: String,
    picks: Vec<String>,
    completed: bool,
    preview: Option<Task<()>>,
}

impl Workbench {
    pub(super) fn register_theme_commands(&mut self) {
        self.commands.register("workbench.action.selectTheme", |workbench, _, window, cx| {
            workbench.show_color_theme_picker(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.selectIconTheme", |workbench, _, window, cx| {
            workbench.show_file_icon_theme_picker(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.selectProductIconTheme", |workbench, _, window, cx| {
            workbench.show_product_icon_theme_picker(window, cx);
            Outcome::done()
        });
        for (command, delta) in [(GLASS_MORE_TRANSPARENT, -GLASS_OPACITY_STEP), (GLASS_LESS_TRANSPARENT, GLASS_OPACITY_STEP)] {
            self.commands.register(command, move |workbench, _, _, cx| {
                workbench.step_glass_opacity(delta, cx);
                Outcome::done()
            });
        }
        for (command, delta) in [(GLASS_MORE_BLUR, 1), (GLASS_LESS_BLUR, -1)] {
            self.commands.register(command, move |workbench, _, _, cx| {
                workbench.step_glass_blur(delta, cx);
                Outcome::done()
            });
        }
        self.commands.register(GLASS_SHOW_MENU, |workbench, _, window, cx| {
            workbench.show_glass_menu(workbench.glass_button_bounds.get(), window, cx);
            Outcome::done()
        });
    }

    /// Steps `window.glass.opacity` by `delta` percent (5..100) and re-applies the glass.
    fn step_glass_opacity(&mut self, delta: i64, cx: &mut Context<Self>) {
        let current = self.setting("window.glass.opacity").as_i64().unwrap_or(100).clamp(5, 100);
        let value = (current + delta).clamp(5, 100);
        if value != current {
            self.update_setting("window.glass.opacity", json!(value));
            self.customize_theme(cx);
            cx.notify();
        }
    }

    /// Steps `window.glass.blur` by `delta` from the KWin strength in force, within `Effect-blur/BlurStrength`'s
    /// range (1..=15), and re-applies the glass. A desktop without KWin's blur effect cannot take the change, and
    /// neither can a window whose own glass does not ask for the blur: the step would only save a value a later
    /// glass window activates.
    fn step_glass_blur(&mut self, delta: i64, cx: &mut Context<Self>) {
        if !self.controls_kwin_blur() {
            return;
        }
        let strength = {
            let desktop = KwinDesktop::shared();
            if !desktop.adjustable() {
                return;
            }
            desktop.strength()
        };
        let value = (strength + delta).clamp(KWIN_BLUR_MIN, KWIN_BLUR_MAX);
        if value != self.setting("window.glass.blur").as_i64().unwrap_or(0) {
            self.update_setting("window.glass.blur", json!(value));
            self.customize_theme(cx);
            cx.notify();
        }
    }

    /// The title bar's glass button menu: the opacity and the blur in force, their steps, and the Settings page.
    /// The blur rows show only on a window whose own glass asks for the blur (a glass theme the user picked, not one
    /// a workspace picked) while KWin's blur effect answers (`window.glass.blur` is a KWin setting): on any other
    /// window the step would only save a choice for a later glass window to activate. The strength shown is the one
    /// KWin confirmed (`KwinDesktop::strength`), never a request still on its way.
    pub(super) fn show_glass_menu(&mut self, anchor: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let opacity = self.setting("window.glass.opacity").as_i64().unwrap_or(100).clamp(5, 100);
        let label = |english: &str| localize_key(None, english).into_owned();
        let row = |id: &str, title: String, enabled: bool| MenuAction::Command { id: id.to_string(), title, enabled, checked: false, alt: None };
        let controls_blur = self.controls_kwin_blur();
        let (adjustable, strength) = {
            let desktop = KwinDesktop::shared();
            (controls_blur && desktop.adjustable(), desktop.strength())
        };
        let mut actions = vec![
            row("glass.opacity", format!("{}: {opacity}%", label("Opacity")), false),
            row(GLASS_LESS_TRANSPARENT, format!("{}  +{GLASS_OPACITY_STEP}%", label("Less Transparent")), opacity < 100),
            row(GLASS_MORE_TRANSPARENT, format!("{}  −{GLASS_OPACITY_STEP}%", label("More Transparent")), opacity > 5),
        ];
        if adjustable {
            actions.push(MenuAction::Separator);
            actions.push(row("glass.blur", format!("{}: {strength}", label("Blur")), false));
            actions.push(row(GLASS_LESS_BLUR, label("Less Blur"), strength > KWIN_BLUR_MIN));
            actions.push(row(GLASS_MORE_BLUR, label("More Blur"), strength < KWIN_BLUR_MAX));
        }
        actions.push(MenuAction::Separator);
        actions.push(row("workbench.action.openSettings", label("Glass Settings..."), true));
        let context = self.key_context(window);
        self.show_context_menu_actions(actions, &context, anchor, vec![json!("glass")], window, cx);
    }

    /// Whether this window's own glass asks for the desktop's blur: a glass theme the user's own settings pick — not
    /// a default an extension contributes, not one a workspace picked (`glass_from_workspace`) — and the shell is
    /// translucent through the theme's own colors or the user's own customizations (`user_color_customizations`), so
    /// `window.glass.blur` reaches KWin now instead of saving a preference a later glass window activates.
    fn controls_kwin_blur(&self) -> bool {
        let settings = self.settings.lock().unwrap();
        self.theme.glass_with_customizations(&user_color_customizations(&settings))
            && user_picked_theme(&settings, self.host_colors).as_deref() == Some(self.theme.settings_id.as_str())
            && !glass_from_workspace(&settings, self.host_colors, &self.theme.settings_id)
    }

    /// Reconciles KWin's blur strength with this window's glass (`window.glass.blur`): a glass theme whose setting is
    /// above 0 requests that strength, anything else drops this window's request. KWin's strength is the desktop's,
    /// shared by every window (`KwinDesktop`): each window's request, the desktop's saved value and what KWin
    /// confirmed live there, not per window. Only glass the user's own settings ask for takes the desktop value: a
    /// theme the user picked (`user_picked_theme`), never a default an extension contributes; a workspace that picks
    /// the theme setting its host scheme uses (`color_theme_setting_id`) or a shell colour (`glass_from_workspace`)
    /// draws glass but does not write KWin's blur; and a theme the picker previews (`theme_preview`) starts no
    /// request of its own — the request follows the settings' authorization, computed from the accepted theme
    /// retained when the preview began (`accepted_theme`) and the current `window.glass.blur`, withdrawing it at once
    /// when a setting stops authorizing the blur (blur back to 0, a workspace asking for the glass, or the accepted
    /// shell turned opaque by a customization — `picked_theme_glass`) and restoring it when the shell turns
    /// translucent again. The saved value lives in the shared application storage so a fresh process on another profile finds it
    /// and restores the desktop. Nothing runs until the workbench has the real profile storage
    /// (`restore_profile_state`, then `start_kwin_blur`): the placeholder storage of `Workbench::new` must not take
    /// the first snapshot. The tools run on the desktop's own background task (`KwinDesktop::schedule`), which
    /// outlives the window that asked.
    pub(super) fn sync_kwin_blur(&mut self, cx: &mut Context<Self>) {
        if !self.kwin_blur_ready {
            return;
        }
        let (strength, workspace_glass, picked, customizations) = {
            let settings = self.settings.lock().unwrap();
            let strength = settings.get_value(Some("window.glass.blur"), &Default::default()).and_then(|value| value.as_i64()).filter(|&strength| strength > 0).map(|strength| strength.clamp(KWIN_BLUR_MIN, KWIN_BLUR_MAX));
            let picked = user_picked_theme(&settings, self.host_colors);
            // While a preview is shown the window's glass is the user's settings theme, not the previewed one.
            let theme_id = match self.theme_preview { true => picked.as_deref(), false => None }.unwrap_or(self.theme.settings_id.as_str());
            let customizations = user_color_customizations(&settings);
            (strength, glass_from_workspace(&settings, self.host_colors, theme_id), picked, customizations)
        };
        let window = cx.entity().downgrade();
        let want = if self.theme_preview {
            if strength.is_none() || workspace_glass || !self.picked_theme_glass(picked.as_deref(), &customizations) {
                None
            } else {
                // The accepted theme asks for the glass again (a customization was removed): the request follows the
                // setting, not a previous withdrawal.
                strength
            }
        } else if self.theme.glass_with_customizations(&customizations) && picked.as_deref() == Some(self.theme.settings_id.as_str()) && !workspace_glass {
            strength
        } else {
            None
        };
        KwinDesktop::shared().request(window, want);
        KwinDesktop::schedule(&cx.background_executor(), Some(self.application_storage.clone()));
    }

    /// Whether the accepted theme (`picked`) asks for glass with `customizations` as the user's own
    /// `workbench.colorCustomizations`: while a preview is shown `self.theme` is the previewed theme, so the accepted
    /// theme is the one retained when the preview began (`accepted_theme`), checked with the current customizations —
    /// never the preview theme's glass state and never reloaded from disk (a reload error cannot read as opaque).
    fn picked_theme_glass(&self, picked: Option<&str>, customizations: &Value) -> bool {
        let accepted = if self.theme_preview { self.accepted_theme.as_ref() } else { Some(&self.theme) };
        accepted
            .filter(|theme| picked == Some(theme.settings_id.as_str()))
            .is_some_and(|theme| theme.glass_with_customizations(customizations))
    }

    /// Drops this window's KWin request and schedules the reconcile of what the remaining windows ask for.
    fn withdraw_kwin_blur(&mut self, window: &WeakEntity<Workbench>, cx: &mut gpui::App) {
        if !self.kwin_blur_ready {
            return;
        }
        let removed = KwinDesktop::shared().withdraw(window);
        if removed {
            KwinDesktop::schedule(&cx.background_executor(), Some(self.application_storage.clone()));
        }
    }

    /// Drops this window's KWin request when the window is released: the desktop's own task then reconciles what the
    /// remaining windows ask for — the desktop's own value when the last request goes — outliving this workbench.
    pub(super) fn release_kwin_blur(&mut self, window: &WeakEntity<Workbench>, cx: &mut gpui::App) {
        self.withdraw_kwin_blur(window, cx);
    }

    /// Drops this window's KWin request when the app quits and answers the wait for the desktop's own value to be
    /// back: `None` when nothing is left to reconcile, else the future resolves when the desktop's task settles —
    /// the quit observer's future, which GPUI polls for up to its shutdown timeout.
    pub(super) fn release_kwin_blur_on_quit(&mut self, window: &WeakEntity<Workbench>, cx: &mut gpui::App) -> Option<futures::channel::oneshot::Receiver<()>> {
        if !self.kwin_blur_ready {
            return None;
        }
        let receiver = KwinDesktop::shared().withdraw_for_quit(window);
        KwinDesktop::schedule(&cx.background_executor(), Some(self.application_storage.clone()));
        receiver
    }

    /// The `selectProductIconTheme` action: Default first, then the installed product icon themes.
    fn show_product_icon_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, picks) = product_icon_theme_entries(&crate::product_icons::product_icon_themes(&self.extensions));
        let current = self.product_icons.as_ref().map_or(crate::product_icons::DEFAULT_PRODUCT_ICON_THEME, |theme| theme.settings_id.as_str()).to_string();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#themes.selectProductIconTheme"), "Select Product Icon Theme (Up/Down Keys to Preview)").into_owned());
        input.match_on_description = true;
        input.set_items(entries);
        if let Some(handle) = picks.iter().position(|id| *id == current) {
            input.set_active_items(&[handle as i64]);
        }
        let picker = ColorThemePicker { theme_type: ThemeType::ProductIcon, current, picks, completed: false, preview: None };
        let id = self.quick_inputs.add(input, Owner::ColorThemes(picker));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// `isThemeFromExtension`: the settings id and label of each theme of the type the extension contributes.
    pub(super) fn extension_themes(&self, theme_type: ThemeType, extension_id: &str) -> Vec<(String, String)> {
        let extensions: Vec<_> = self.extensions.iter().filter(|extension| extension.id.eq_ignore_ascii_case(extension_id)).cloned().collect();
        match theme_type {
            ThemeType::Color => self.color_themes.iter().filter(|theme| theme.extension_id.eq_ignore_ascii_case(extension_id)).map(|theme| (theme.settings_id.clone(), theme.label.clone())).collect(),
            ThemeType::FileIcon => crate::file_icons::file_icon_themes(&extensions).into_iter().map(|theme| (theme.id, theme.label)).collect(),
            ThemeType::ProductIcon => crate::product_icons::product_icon_themes(&extensions).into_iter().map(|theme| (theme.settings_id, theme.label)).collect(),
        }
    }

    /// extensionsActions.ts `SetColorThemeAction`, `SetFileIconThemeAction` and `SetProductIconThemeAction`: a pick of the
    /// extension's themes (`getQuickPickEntries`), previewed as the focus moves, the current theme back on cancel.
    pub(super) fn show_extension_theme_picker(&mut self, theme_type: ThemeType, extension_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let themes = self.extension_themes(theme_type, extension_id);
        if themes.is_empty() {
            return;
        }
        let (current, placeholder) = match theme_type {
            ThemeType::Color => (self.theme.settings_id.clone(), localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#select color theme"), "Select Color Theme")),
            ThemeType::FileIcon => (self.file_icons.as_ref().map_or_else(String::new, |theme| theme.id.clone()), localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#select file icon theme"), "Select File Icon Theme")),
            ThemeType::ProductIcon => (self.product_icons.as_ref().map_or(crate::product_icons::DEFAULT_PRODUCT_ICON_THEME, |theme| theme.settings_id.as_str()).to_string(), localize_key(Some("vs/workbench/contrib/extensions/browser/extensionsActions#select product icon theme"), "Select Product Icon Theme")),
        };
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(placeholder.into_owned());
        input.set_items(themes.iter().enumerate().map(|(handle, (_, label))| Entry::Item(Item { handle: handle as i64, label: label.clone(), ..Item::default() })).collect());
        let picks = themes.into_iter().map(|(id, _)| id).collect();
        let picker = ColorThemePicker { theme_type, current, picks, completed: false, preview: None };
        let id = self.quick_inputs.add(input, Owner::ColorThemes(picker));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// `WorkbenchThemeService.setProductIconTheme`: `Default` is the codicons; a theme that fails to load leaves the
    /// current one.
    fn set_product_icon_theme(&mut self, settings_id: &str, target: SettingTarget, cx: &mut Context<Self>) {
        let current = self.product_icons.as_ref().map_or(crate::product_icons::DEFAULT_PRODUCT_ICON_THEME, |theme| theme.settings_id.as_str());
        if current != settings_id {
            self.product_icons = match settings_id {
                crate::product_icons::DEFAULT_PRODUCT_ICON_THEME => None,
                id => match crate::product_icons::ProductIconTheme::load(&self.extensions, id) {
                    Ok(theme) => Some(theme),
                    Err(error) => {
                        eprintln!("loading product icon theme {id}: {error:#}");
                        return;
                    }
                },
            };
            cx.notify();
        }
        if target == SettingTarget::Preview {
            return;
        }
        let mut settings = self.settings.lock().unwrap();
        match settings.update_value_derived(PRODUCT_ICON_THEME_SETTING, Some(&json!(settings_id))) {
            Ok(change) if !change.is_empty() => self.host.send_configuration_change(&settings, &change),
            Ok(_) => {}
            Err(error) => eprintln!("writing {PRODUCT_ICON_THEME_SETTING}: {error}"),
        }
    }

    /// The `selectIconTheme` action: None first, then the installed file icon themes, the current one focused.
    fn show_file_icon_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, picks) = file_icon_theme_entries(&crate::file_icons::file_icon_themes(&self.extensions));
        let current = self.file_icons.as_ref().map_or_else(String::new, |theme| theme.id.clone());
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#themes.selectIconTheme"), "Select File Icon Theme (Up/Down Keys to Preview)").into_owned());
        input.match_on_description = true;
        input.set_items(entries);
        if let Some(handle) = picks.iter().position(|id| *id == current) {
            input.set_active_items(&[handle as i64]);
        }
        let picker = ColorThemePicker { theme_type: ThemeType::FileIcon, current, picks, completed: false, preview: None };
        let id = self.quick_inputs.add(input, Owner::ColorThemes(picker));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    fn set_theme(&mut self, theme_type: ThemeType, settings_id: &str, target: SettingTarget, cx: &mut Context<Self>) {
        match theme_type {
            ThemeType::Color => self.set_color_theme(settings_id, target, cx),
            ThemeType::FileIcon => self.set_file_icon_theme(settings_id, target, cx),
            ThemeType::ProductIcon => self.set_product_icon_theme(settings_id, target, cx),
        }
    }

    /// `WorkbenchThemeService.setFileIconTheme`: `""` is the None theme, written as `null`; a theme that fails to load
    /// leaves the current one.
    fn set_file_icon_theme(&mut self, id: &str, target: SettingTarget, cx: &mut Context<Self>) {
        let current = self.file_icons.as_ref().map_or("", |theme| theme.id.as_str());
        if current != id {
            self.file_icons = match id {
                "" => None,
                id => match crate::file_icons::FileIconTheme::load(&self.extensions, id) {
                    Ok(theme) => Some(theme),
                    Err(error) => {
                        eprintln!("loading file icon theme {id}: {error:#}");
                        return;
                    }
                },
            };
            cx.notify();
        }
        if target == SettingTarget::Preview {
            return;
        }
        let value = if id.is_empty() { json!(null) } else { json!(id) };
        let mut settings = self.settings.lock().unwrap();
        match settings.update_value_derived(ICON_THEME_SETTING, Some(&value)) {
            Ok(change) if !change.is_empty() => self.host.send_configuration_change(&settings, &change),
            Ok(_) => {}
            Err(error) => eprintln!("writing {ICON_THEME_SETTING}: {error}"),
        }
    }

    /// `InstalledThemesPicker.openQuickPick` with the picks of the `selectTheme` action.
    fn show_color_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, picks) = color_theme_entries(&self.color_themes);
        let current = self.theme.settings_id.clone();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        // getTitle with `getPreferredColorScheme()` undefined: the port does not read window.autoDetectColorScheme.
        input.placeholder = Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#themes.selectTheme.default"), "Select Color Theme (detect system color mode disabled)").into_owned());
        input.match_on_description = true;
        input.buttons = vec![Button {
            handle: 0,
            codicon: Some("color-mode".into()),
            tooltip: Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#themes.configure.switchingDisabled"), "Detect system color mode disabled. Click to configure.").into_owned()),
            location: Some(2),
            ..Button::default()
        }];
        input.set_items(entries);
        if let Some(handle) = picks.iter().position(|id| *id == current) {
            input.set_active_items(&[handle as i64]);
        }
        let picker = ColorThemePicker { theme_type: ThemeType::Color, current, picks, completed: false, preview: None };
        let id = self.quick_inputs.add(input, Owner::ColorThemes(picker));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// The picker's listeners: moving previews, accepting keeps the theme, hiding otherwise restores it.
    pub fn color_theme_picker_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Owner::ColorThemes(picker)) = self.quick_inputs.owner(id) else { return };
        let theme_type = picker.theme_type;
        match event {
            Event::ChangeActive(handles) => {
                let theme = handles.first().map_or_else(|| picker.current.clone(), |handle| picker.picks[*handle as usize].clone());
                let preview = cx.spawn_in(window, async move |workbench, cx| {
                    cx.background_executor().timer(PREVIEW_DELAY).await;
                    let _ = workbench.update(cx, |workbench, cx| workbench.set_theme(theme_type, &theme, SettingTarget::Preview, cx));
                });
                if let Some(Owner::ColorThemes(picker)) = self.quick_inputs.owner_mut(id) {
                    picker.preview = Some(preview);
                }
            }
            Event::Accept(_) => {
                let Some(input) = self.quick_inputs.get(id) else { return };
                let Some(&handle) = input.selected_handles().first() else { return };
                let theme = picker.picks[handle as usize].clone();
                if let Some(Owner::ColorThemes(picker)) = self.quick_inputs.owner_mut(id) {
                    picker.completed = true;
                    picker.preview = None;
                }
                match theme_type {
                    ThemeType::Color => self.set_color_theme(&theme, SettingTarget::Auto, cx),
                    ThemeType::FileIcon | ThemeType::ProductIcon => self.set_theme(theme_type, &theme, SettingTarget::Auto, cx),
                }
                self.hide_quick_input_by_id(id, window, cx);
            }
            Event::TriggerButton(..) => {
                self.hide_quick_input_by_id(id, window, cx);
                // `preferencesService.openSettings({ query })` runs as the command the Settings editor registers.
                let outcome = self.execute_command("workbench.action.openSettings", vec![json!("window.autoDetectColorScheme")], window, cx);
                let category = localize_key(Some("vs/platform/action/common/actionCommonCategories#preferences"), "Preferences");
                let title = localize_key(Some("vs/workbench/contrib/preferences/browser/preferences.contribution#openSettings2"), "Open Settings (UI)");
                let label = localize_args("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#commandWithCategory", "{0}: {1}", &[&category, &title]);
                show_failure(label, outcome, window, cx);
            }
            Event::TriggerItemButton(handle, ..) => {
                let theme = &picker.picks[handle as usize];
                let extension = match theme_type {
                    ThemeType::Color => self.color_themes.iter().find(|entry| entry.settings_id == *theme).map(|entry| entry.extension_id.clone()),
                    ThemeType::FileIcon | ThemeType::ProductIcon => {
                        let point = if theme_type == ThemeType::FileIcon { "iconThemes" } else { "productIconThemes" };
                        self.extensions.iter().find(|extension| extension.description["contributes"][point].as_array().is_some_and(|themes| themes.iter().any(|entry| entry["id"] == *theme))).map(|extension| extension.id.clone())
                    }
                };
                let Some(extension) = extension else { return };
                // `extensionsWorkbenchService.openSearch` runs as the command the Extensions view registers.
                let outcome = self.execute_command("workbench.extensions.search", vec![json!(format!("@id:{extension}"))], window, cx);
                let label = localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#workbench.extensions.search.description"), "Search for a specific extension");
                show_failure(label.into_owned(), outcome, window, cx);
            }
            Event::Hide => {
                let restore = (!picker.completed).then(|| picker.current.clone());
                self.quick_inputs.remove(id);
                if let Some(theme) = restore {
                    self.set_theme(theme_type, &theme, SettingTarget::Auto, cx);
                }
            }
            Event::ChangeValue(_) | Event::ChangeSelection(_) | Event::Custom => {}
        }
    }

    /// `ThemeConfiguration`'s `workbench.colorCustomizations` and `editor.tokenColorCustomizations` on the current theme.
    /// The window's background appearance follows in `render`: a theme or a customization can turn the glass on or off,
    /// and a handle update from here cannot reach the window that is running this.
    pub(crate) fn customize_theme(&mut self, cx: &mut Context<Self>) {
        self.apply_theme_customizations();
        self.sync_kwin_blur(cx);
    }

    /// The customization half of `customize_theme`. A previewed theme paints the window with the user's settings but
    /// is not the theme their settings name, so it takes no KWin request until it is accepted.
    fn apply_theme_customizations(&mut self) {
        let settings = self.settings.lock().unwrap();
        let value = |key| settings.get_value(Some(key), &Default::default()).unwrap_or_default();
        let (colors, token_colors) = (value("workbench.colorCustomizations"), value("editor.tokenColorCustomizations"));
        let semantic_colors = value("editor.semanticTokenColorCustomizations");
        // `window.glass.opacity`: the percent of a glass theme's own alpha kept, 100 leaves the theme's colors as they are.
        let glass_opacity = value("window.glass.opacity").as_f64().map_or(1., |percent| (percent / 100.).clamp(0.05, 1.) as f32);
        drop(settings);
        self.theme.set_glass_opacity(glass_opacity);
        self.theme.set_customizations(&colors, &token_colors);
        self.theme.set_semantic_customizations(&token_colors, &semantic_colors);
        for editor in self.editors.all_editors() {
            editor.model.borrow_mut().document.tokens.theme_changed();
        }
        self.restyle_webviews();
    }

    /// `restoreColorTheme`: applies the theme the settings name for the host scheme, without writing it back.
    pub(crate) fn restore_color_theme(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.lock().unwrap();
        let configured = settings.get_value(Some(color_theme_setting_id(&settings, self.host_colors)), &Default::default());
        drop(settings);
        if let Some(id) = configured.as_ref().and_then(|id| id.as_str()) {
            self.set_color_theme(id, SettingTarget::Preview, cx);
        }
        // Reading the theme the settings name is no picker preview: the preview guard lifts before the sync.
        self.theme_preview = false;
        self.accepted_theme = None;
        // The rendered theme can be the same one while the setting that selects it changed (`window.autoDetectColorScheme`),
        // in which case `set_color_theme` skips `customize_theme`: the blur reconciliation runs here regardless.
        self.sync_kwin_blur(cx);
    }

    /// `hostColorService.onDidChangeColorScheme` with `isPreferredColorSchemeChange`.
    pub fn host_color_scheme_changed(&mut self, cx: &mut Context<Self>) {
        let (previous, current) = (self.host_colors, host_color_scheme(cx));
        self.host_colors = current;
        let settings = self.settings.lock().unwrap();
        let enabled = |key| settings.get_value(Some(key), &Default::default()) == Some(json!(true));
        let dark_changed = previous.dark != current.dark;
        let restore = (enabled("window.autoDetectColorScheme") && dark_changed)
            || (enabled("window.autoDetectHighContrast") && (previous.high_contrast != current.high_contrast || (current.high_contrast && dark_changed)));
        drop(settings);
        if restore {
            self.restore_color_theme(cx);
        }
        self.sync_app_icon();
    }

    /// The Dock icon for `window.appIcon` and the system appearance, set when it differs from the last one.
    pub fn sync_app_icon(&mut self) {
        let look = self.setting("window.appIcon");
        let bundled = crate::product::is_bundled(&self.app_root);
        let look = look.as_str().unwrap_or("default");
        let image = crate::app_icon::image(look, self.host_colors.dark, bundled);
        if image != self.app_icon {
            self.app_icon = image;
            crate::app_icon::set(image);
        }
        if self.app_logo.bytes() != crate::app_icon::logo(look, self.host_colors.dark) {
            self.app_logo = logo_image(look, self.host_colors.dark);
        }
    }

    /// `WorkbenchThemeService.setColorTheme`: applies the theme, tells the extension host its kind, and writes
    /// `workbench.colorTheme` unless previewing (`ThemeConfiguration.writeConfiguration`). A theme that fails to
    /// load leaves the current one, as the picker's error path does. A previewed theme is not one the user picked:
    /// it paints the window without asking KWin for the blur until the theme is accepted.
    pub fn set_color_theme(&mut self, settings_id: &str, target: SettingTarget, cx: &mut Context<Self>) {
        let preview = target == SettingTarget::Preview;
        let was_preview = self.theme_preview;
        let changed = self.theme.settings_id != settings_id;
        // A preview paints another theme over the accepted one: keep the accepted theme for the KWin checks
        // (`picked_theme_glass`) while the preview is shown, and drop it once the preview ends.
        let accepted = (preview && !was_preview).then(|| self.theme.clone());
        if changed {
            let Some(entry) = self.color_themes.iter().find(|entry| entry.settings_id == settings_id) else { return };
            let theme = match entry.load() {
                Ok(theme) => theme,
                Err(error) => {
                    eprintln!("loading color theme {settings_id}: {error:#}");
                    return;
                }
            };
            self.theme = theme;
        }
        // Committed only after the load (if any) succeeded: a theme that fails to load leaves the preview state as it
        // was, so the accepted snapshot is not dropped while the preview stays rendered.
        if accepted.is_some() {
            self.accepted_theme = accepted;
        } else if !preview {
            self.accepted_theme = None;
        }
        self.theme_preview = preview;
        if changed {
            if preview {
                self.apply_theme_customizations();
            } else {
                self.customize_theme(cx);
            }
            self.semantic_tokens_settings_changed(true, cx);
            self.host.send_color_theme(self.theme.kind);
            self.host.send_syntax_highlighting_theme_changed();
            cx.notify();
        }
        if preview {
            return;
        }
        let mut settings = self.settings.lock().unwrap();
        let key = color_theme_setting_id(&settings, self.host_colors);
        match settings.update_value_derived(key, Some(&json!(settings_id))) {
            Ok(change) if !change.is_empty() => self.host.send_configuration_change(&settings, &change),
            Ok(_) => {}
            Err(error) => eprintln!("writing {key}: {error}"),
        }
        drop(settings);
        // Reconcile after the setting write: a changed theme was synced by `customize_theme` while the settings still
        // named the previous one, and an accepted preview writes it without a theme change.
        self.sync_kwin_blur(cx);
    }
}

/// themes.contribution.ts `configureButton` uses the gear glyph.
fn manage_extension_button() -> Button {
    let tooltip = localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#manage extension"), "Manage Extension");
    Button { handle: 0, codicon: Some("gear".into()), tooltip: Some(tooltip.into_owned()), ..Button::default() }
}

/// The `selectTheme` picks without a preferred color scheme: light, dark, then high contrast themes, each
/// group headed by a separator (`toEntries`), with the settings id of each item by handle.
fn color_theme_entries(themes: &[ColorThemeEntry]) -> (Vec<Entry>, Vec<String>) {
    type ThemeGroup = (&'static str, &'static str, fn(ThemeKind) -> bool);
    let groups: [ThemeGroup; 3] = [
        ("vs/workbench/contrib/themes/browser/themes.contribution#themes.category.light", "light themes", |kind| kind == ThemeKind::Light),
        ("vs/workbench/contrib/themes/browser/themes.contribution#themes.category.dark", "dark themes", |kind| kind == ThemeKind::Dark),
        ("vs/workbench/contrib/themes/browser/themes.contribution#themes.category.hc", "high contrast themes", ThemeKind::is_high_contrast),
    ];
    let (mut entries, mut picks) = (Vec::new(), Vec::new());
    for (key, label, in_group) in groups {
        let mut group: Vec<&ColorThemeEntry> = themes.iter().filter(|theme| in_group(theme.kind)).collect();
        group.sort_by(|a, b| is_pinned(b).cmp(&is_pinned(a)).then_with(|| locale_compare(&a.label, &b.label)));
        if !group.is_empty() {
            entries.push(Entry::Separator(Some(localize_key(Some(key), label).into_owned())));
        }
        for theme in group {
            entries.push(Entry::Item(Item {
                handle: picks.len() as i64,
                label: theme.label.clone(),
                description: theme_description(theme),
                buttons: vec![manage_extension_button()],
                ..Item::default()
            }));
            picks.push(theme.settings_id.clone());
        }
    }
    (entries, picks)
}

/// The `selectIconTheme` picks: the "file icon themes" separator, None, then the themes by label (`toEntries`).
fn file_icon_theme_entries(themes: &[crate::file_icons::FileIconThemeEntry]) -> (Vec<Entry>, Vec<String>) {
    let none = Item { handle: 0, label: localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#noIconThemeLabel"), "None").into_owned(), description: Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#noIconThemeDesc"), "Disable File Icons").into_owned()), ..Item::default() };
    let mut entries = vec![Entry::Separator(Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#fileIconThemeCategory"), "file icon themes").into_owned())), Entry::Item(none)];
    let mut picks = vec![String::new()];
    let mut sorted: Vec<_> = themes.iter().collect();
    sorted.sort_by(|a, b| locale_compare(&a.label, &b.label));
    for theme in sorted {
        entries.push(Entry::Item(Item {
            handle: picks.len() as i64,
            label: theme.label.clone(),
            description: theme.description.clone().or_else(|| (theme.label != theme.id).then(|| theme.id.clone())),
            buttons: vec![manage_extension_button()],
            ..Item::default()
        }));
        picks.push(theme.id.clone());
    }
    (entries, picks)
}

/// The `selectProductIconTheme` picks: the "product icon themes" separator, Default, then the themes by label.
fn product_icon_theme_entries(themes: &[crate::product_icons::ProductIconThemeEntry]) -> (Vec<Entry>, Vec<String>) {
    let default = Item { handle: 0, label: localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#defaultProductIconThemeLabel"), "Default").into_owned(), ..Item::default() };
    let mut entries = vec![Entry::Separator(Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#productIconThemeCategory"), "product icon themes").into_owned())), Entry::Item(default)];
    let mut picks = vec![crate::product_icons::DEFAULT_PRODUCT_ICON_THEME.to_string()];
    let mut sorted: Vec<_> = themes.iter().collect();
    sorted.sort_by(|a, b| locale_compare(&a.label, &b.label));
    for theme in sorted {
        entries.push(Entry::Item(Item {
            handle: picks.len() as i64,
            label: theme.label.clone(),
            description: theme.description.clone().or_else(|| (theme.label != theme.settings_id).then(|| theme.settings_id.clone())),
            buttons: vec![manage_extension_button()],
            ..Item::default()
        }));
        picks.push(theme.settings_id.clone());
    }
    (entries, picks)
}

fn is_pinned(theme: &ColorThemeEntry) -> bool {
    theme.settings_id == DEFAULT_DARK || theme.settings_id == DEFAULT_LIGHT
}

/// `toEntry`: the default themes' names, else the theme's description, else its settings id when the label differs.
fn theme_description(theme: &ColorThemeEntry) -> Option<String> {
    match theme.settings_id.as_str() {
        DEFAULT_LIGHT => Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#defaultLight"), "Default Light").into_owned()),
        DEFAULT_DARK => Some(localize_key(Some("vs/workbench/contrib/themes/browser/themes.contribution#defaultDark"), "Default Dark").into_owned()),
        _ => theme.description.clone().or_else(|| (theme.label != theme.settings_id).then(|| theme.settings_id.clone())),
    }
}

/// KWin blurs every window at one strength, `Effect-blur/BlurStrength` (System Settings → Desktop Effects → Blur):
/// `window.glass.blur` writes it and asks the running effect to reconfigure. Desktops without KWin, and the other
/// platforms, have no such switch.
///
/// KWin's setting is the desktop's, shared by every window the compositor blurs, so the state that reconciles it is
/// shared too (`KwinDesktop`): each window's request, the desktop's own strength saved with the first override, the
/// storage that holds that record, and what KWin confirmed. One background task at a time drives the KWin tools off
/// the GPUI thread (`KwinDesktop::schedule`); the task is the desktop's own, so it outlives the window that asked.
#[derive(Default)]
struct KwinDesktop {
    /// The desktop's own strength saved with the first override: `Some(None)` when the kwinrc key was unset.
    original: Option<Option<i64>>,
    /// The storage that holds the saved strength (`save_original`), kept next to it so clearing the record deletes it
    /// where it is, even after a profile switch.
    record_storage: Option<Arc<Mutex<Storage>>>,
    /// The shared application storage last handed in: where a new record goes and where `load` looks for one. Every
    /// profile of a user data folder shares it, so a fresh process on another profile finds a stranded override's
    /// record.
    application_storage: Option<Arc<Mutex<Storage>>>,
    /// Whether KWin's blur effect answered the last sync; `None` until the backend was first probed.
    available: Option<bool>,
    /// The strength KWin confirmed, read back after the last write; `None` until one was confirmed, and cleared when
    /// a sync leaves KWin unconfirmed.
    in_force: Option<i64>,
    /// Each syncing window's request: `Some(strength)` asks for that override, `None` asks for none.
    windows: Vec<(WeakEntity<Workbench>, Option<i64>)>,
    /// The request KWin is being reconciled to: the strongest `Some` any window asks for, else `None` (the desktop's
    /// own value). `None` before the first sync.
    requested: Option<Option<i64>>,
    /// Changes with `requested`: a finished sync confirms the request of its own generation only.
    generation: u64,
    /// Whether KWin confirmed `requested`. A request that failed stays pending, and retried.
    reconciled: bool,
    /// Attempts spent on `requested` since it last changed, for the bounded retry (`KWIN_BLUR_ATTEMPTS`).
    attempts: u32,
    /// A sync is in flight; a request that arrives meanwhile sets `rerun`, and the task starts one more when it lands.
    busy: bool,
    rerun: bool,
    /// Quitting windows' waits, resolved when the desktop settles (every request confirmed or given up on).
    settle_waiters: Vec<futures::channel::oneshot::Sender<()>>,
}

impl KwinDesktop {
    /// Each test's App hands out the same entity ids, so tests running side by side need a desktop each.
    #[cfg(test)]
    fn shared() -> std::sync::MutexGuard<'static, KwinDesktop> {
        thread_local!(static DESKTOP: &'static Mutex<KwinDesktop> = Box::leak(Box::default()));
        DESKTOP.with(|desktop| *desktop).lock().unwrap()
    }

    /// The one desktop every window reconciles against.
    #[cfg(not(test))]
    fn shared() -> std::sync::MutexGuard<'static, KwinDesktop> {
        static DESKTOP: std::sync::LazyLock<Mutex<KwinDesktop>> = std::sync::LazyLock::new(Default::default);
        DESKTOP.lock().unwrap()
    }

    /// Records what this window asks for (`Some(strength)` holds that override, `None` for none) and settles the
    /// desktop's request from every open window's.
    fn request(&mut self, window: WeakEntity<Workbench>, want: Option<i64>) {
        self.windows.retain(|(requesting, _)| requesting.is_upgradable());
        match self.windows.iter_mut().find(|(requesting, _)| requesting.entity_id() == window.entity_id()) {
            Some((_, request)) => *request = want,
            None => self.windows.push((window, want)),
        }
        self.settle_request();
        self.rearm_exhausted();
    }

    /// A request arriving after the retries for the current request were spent rearms them: KWin may have recovered
    /// since, and an explicit reconciliation (a settings edit, a glass command) is a fresh chance to restore the
    /// desktop. Each rearm is still bounded by `KWIN_BLUR_ATTEMPTS`.
    fn rearm_exhausted(&mut self) {
        if self.attempts >= KWIN_BLUR_ATTEMPTS {
            self.attempts = 0;
            self.reconciled = false;
            self.generation += 1;
        }
    }

    /// Drops the window's request (it closed) and settles the desktop's request from the windows that remain. Answers
    /// whether this window held a request.
    fn withdraw(&mut self, window: &WeakEntity<Workbench>) -> bool {
        let before = self.windows.len();
        self.windows.retain(|(requesting, _)| requesting.entity_id() != window.entity_id());
        self.settle_request();
        self.windows.len() != before
    }

    /// Drops the window's request on quit and answers the wait for the desktop to settle: `None` when every request
    /// is already confirmed.
    fn withdraw_for_quit(&mut self, window: &WeakEntity<Workbench>) -> Option<futures::channel::oneshot::Receiver<()>> {
        self.withdraw(window);
        self.wait_for_settled()
    }

    /// The receiver of a quit wait: `None` when the desktop has settled already, else it resolves once the pending
    /// reconciliation does (or runs out of attempts).
    fn wait_for_settled(&mut self) -> Option<futures::channel::oneshot::Receiver<()>> {
        if self.settled() {
            return None;
        }
        let (sender, receiver) = futures::channel::oneshot::channel();
        self.settle_waiters.push(sender);
        Some(receiver)
    }

    /// Whether nothing is left to reconcile: no sync in flight, no rerun or retry pending, and the current request
    /// either confirmed or out of attempts.
    fn settled(&self) -> bool {
        !self.busy && !self.rerun && (self.reconciled || self.attempts >= KWIN_BLUR_ATTEMPTS)
    }

    /// Resolves the quit waits once the desktop has settled.
    fn notify_settled(&mut self) {
        if self.settled() {
            for waiter in self.settle_waiters.drain(..) {
                let _ = waiter.send(());
            }
        }
    }

    /// The desktop's request: the strongest `Some` any window asks for, else `None`. A request that changes starts
    /// its retries over and takes a new generation, so a sync already in flight for the old one cannot confirm it.
    fn settle_request(&mut self) {
        let requested = self.windows.iter().filter_map(|(_, want)| *want).max();
        if self.requested != Some(requested) {
            self.requested = Some(requested);
            self.reconciled = false;
            self.attempts = 0;
            self.generation += 1;
        }
    }

    /// Whether the blur strength can be adjusted here: `window.glass.blur` is a KWin setting, so only a desktop
    /// whose KWin blur effect answered with a confirmed strength has the menu's controls — a strength KWin never
    /// confirmed is no base to step from.
    fn adjustable(&self) -> bool {
        self.available == Some(true) && self.in_force.is_some()
    }

    /// KWin's strength in force: the strength KWin confirmed, read back from kwinrc after the last write.
    fn strength(&self) -> i64 {
        self.in_force.unwrap_or(KWIN_BLUR_DEFAULT)
    }

    /// What the next sync works on: the desktop's saved value, the request and its generation, and the storage that
    /// holds (or takes) the record. `None` when there is nothing to do: KWin confirmed the request, or the retries
    /// it has left (`KWIN_BLUR_ATTEMPTS`) are spent. The record is cleared only where it was recorded, so a committed
    /// record keeps its storage; with no record in hand the latest application storage is used, so a healthy handle
    /// handed in later replaces an unavailable starter. The recovery record is read on the background thread
    /// (`read_record` inside `run`), never here: `snapshot` runs on the GPUI thread.
    fn snapshot(&mut self) -> Option<(Option<Option<i64>>, Option<i64>, Arc<Mutex<Storage>>, u64)> {
        if self.reconciled || self.attempts >= KWIN_BLUR_ATTEMPTS {
            return None;
        }
        let storage = match (self.record_storage.clone(), self.application_storage.clone()) {
            (Some(record), _) if self.original.is_some() => record,
            (_, Some(application)) => {
                self.record_storage = Some(application.clone());
                application
            }
            (Some(record), None) => record,
            (None, None) => return None,
        };
        Some((self.original, self.requested.flatten(), storage, self.generation))
    }

    /// Applies a finished sync's outcome. Only an outcome of the current generation confirms the request; a request
    /// that changed while the sync ran stays pending and is run again. The saved original, the confirmed strength
    /// and KWin's availability are the desktop's, so they are taken from every outcome (an unconfirmed sync clears
    /// the strength and the menu controls). `None` is a sync that could not read its recovery record: nothing was
    /// written, and the request stays pending for the next attempt. An outcome where KWin's blur effect did not
    /// answer while a recovery record is held waits `KWIN_BLUR_RECHECK` without spending the bounded attempts: the
    /// restore cannot run until the effect is back, and the record must outlive the effect being switched off.
    fn complete(&mut self, generation: u64, outcome: Option<KwinOutcome>, storage: Arc<Mutex<Storage>>) -> (Option<Duration>, bool) {
        self.busy = false;
        let current = self.generation == generation;
        let reconciled = outcome.as_ref().is_some_and(|outcome| outcome.reconciled);
        let waiting = outcome.as_ref().is_some_and(|outcome| !outcome.available && outcome.original.is_some());
        if let Some(outcome) = outcome {
            self.available = Some(outcome.available);
            self.original = outcome.original;
            if outcome.original.is_some() {
                if self.record_storage.is_none() {
                    self.record_storage = Some(storage);
                }
            } else {
                self.record_storage = None;
            }
            self.in_force = outcome.in_force;
        }
        if reconciled && current {
            self.reconciled = true;
        } else if current && !waiting {
            self.attempts += 1;
        }
        let retry = (!reconciled && current && (waiting || self.attempts < KWIN_BLUR_ATTEMPTS)).then_some(if waiting { KWIN_BLUR_RECHECK } else { KWIN_BLUR_RETRY });
        let rerun = std::mem::take(&mut self.rerun) || !current;
        if retry.is_none() && !rerun {
            self.notify_settled();
        }
        (retry, rerun)
    }

    /// Starts a reconciliation on the background executor unless one is in flight; the task is the desktop's own, so
    /// it outlives the window that asked. A request that arrives while one runs sets `rerun`, and the task starts
    /// one more when the sync in flight lands. gpui's test executor is no desktop: tests run no KWin tools.
    fn schedule(executor: &gpui::BackgroundExecutor, application_storage: Option<Arc<Mutex<Storage>>>) {
        if cfg!(test) {
            return;
        }
        let snapshot = {
            let mut desktop = Self::shared();
            if let Some(storage) = application_storage {
                desktop.application_storage = Some(storage);
            }
            if desktop.busy {
                desktop.rerun = true;
                return;
            }
            match desktop.snapshot() {
                Some(snapshot) => {
                    desktop.busy = true;
                    Some(snapshot)
                }
                None => {
                    desktop.notify_settled();
                    None
                }
            }
        };
        if let Some((original, want, storage, generation)) = snapshot {
            Self::run(executor.clone(), original, want, storage, generation);
        }
    }

    /// The sync, off the GPUI thread: `kwin_sync` drives the KWin tools, the outcome settles here, a failed request
    /// waits `KWIN_BLUR_RETRY` and a request that arrived meanwhile (`rerun`) starts the next sync at once.
    fn run(executor: gpui::BackgroundExecutor, original: Option<Option<i64>>, want: Option<i64>, storage: Arc<Mutex<Storage>>, generation: u64) {
        let task_executor = executor.clone();
        executor
            .spawn(async move {
                let backend_storage = storage.clone();
                let outcome = task_executor.spawn(async move { sync_on_worker(original, want, backend_storage) }).await;
                let (retry, rerun) = Self::shared().complete(generation, outcome, storage);
                if let Some(delay) = retry {
                    task_executor.timer(delay).await;
                }
                if retry.is_some() || rerun {
                    Self::schedule(&task_executor, None);
                }
            })
            .detach();
    }
}

/// One sync on the desktop's worker, with the snapshot's values: the saved baseline the desktop already holds, else
/// the recovery record read here — off the GPUI thread, the only reader before KWin is written (serialization). A
/// record that cannot be read is not an absent one: nothing is synced on an unknown baseline. `KwinBackend` drives
/// the real KWin tools and keeps the record in the snapshot's storage.
fn sync_on_worker(original: Option<Option<i64>>, want: Option<i64>, storage: Arc<Mutex<Storage>>) -> Option<KwinOutcome> {
    let original = match original {
        Some(saved) => Some(saved),
        None => match read_record(&storage) {
            Ok(saved) => saved,
            Err(()) => return None,
        },
    };
    Some(kwin_sync(original, want, &KwinBackend { storage }))
}

/// The record `save_original` writes: the desktop's own strength (`None` for an absent kwinrc key) and the strengths
/// the override wrote — the previous one while a retarget may not have landed, then the pending target — as
/// `<original>:<target>` or `<original>:<previous>:<target>`.
fn encode_record(original: Option<i64>, targets: &[i64]) -> String {
    let mut record = match original {
        Some(strength) => strength.to_string(),
        None => "unset".to_string(),
    };
    for target in targets {
        record.push(':');
        record.push_str(&target.to_string());
    }
    record
}

/// One stored record: the desktop's own strength and the strengths the override wrote (the previous one, then the
/// pending target). `None` when the value is no record (a word instead of a number, a missing part, more targets
/// than a retarget keeps).
fn decode_record(stored: &str) -> Option<(Option<i64>, Vec<i64>)> {
    let mut parts = stored.split(':');
    let original = match parts.next()? {
        "unset" => None,
        original => Some(original.parse().ok()?),
    };
    let targets: Option<Vec<i64>> = parts.map(|part| part.parse().ok()).collect();
    let targets = targets?;
    (1..=2).contains(&targets.len()).then_some((original, targets))
}

/// The desktop's saved strength as the storage file holds it: `Ok(None)` when there is no record, `Ok(Some(saved))`
/// when there is one, `Err(())` when the storage is unavailable on disk, could not be read or holds a value that is
/// no record — an unreadable record is not an absent one. The record's targets are read by `saved_record`.
/// Runs on the desktop worker (`sync_on_worker`, the task `KwinDesktop::run` spawns), not on the GPUI thread.
fn read_record(storage: &Mutex<Storage>) -> Result<Option<Option<i64>>, ()> {
    let stored = {
        let mut storage = storage.lock().unwrap();
        match storage.get_durable(KWIN_BLUR_ORIGINAL_KEY) {
            Ok(stored) => stored,
            Err(()) => return Err(()),
        }
    };
    match stored {
        None => Ok(None),
        Some(stored) => decode_record(&stored).map(|(original, _)| Some(original)).ok_or(()),
    }
}

/// The theme the user's own settings pick for the host scheme (`color_theme_setting_id`). Only such a theme takes over
/// KWin's blur: a default an extension contributes and a workspace's value change how the window looks, no more.
fn user_picked_theme(settings: &Settings, host: HostColorScheme) -> Option<String> {
    user_value(settings, color_theme_setting_id(settings, host)).and_then(|value| value.as_str().map(str::to_owned))
}

/// The user's own `workbench.colorCustomizations` for the KWin checks, never an extension's `configurationDefaults`.
fn user_color_customizations(settings: &Settings) -> Value {
    user_value(settings, "workbench.colorCustomizations").unwrap_or_default()
}

/// A theme setting as the user wrote it. One layer at most has it: `load_user` leaves out what
/// `workbench.settings.applyToAllProfiles` puts in the application layer, and a named layout takes no theme setting.
fn user_value(settings: &Settings, key: &str) -> Option<Value> {
    let inspected = settings.configuration.inspect(key, &Default::default());
    inspected.user_local.value.or(inspected.application.value)
}

/// Whether the window's glass comes from a workspace: a workspace's value for the theme setting the host scheme
/// uses (`color_theme_setting_id`: `workbench.colorTheme`, or the preferred dark/light/high-contrast setting when
/// the host scheme is auto-detected; an inactive preferred setting does not count), a workspace value for the
/// auto-detection toggle that chooses that setting (`window.autoDetectColorScheme`; `window.autoDetectHighContrast`
/// is application-scoped so a workspace cannot set it), or a workspace `workbench.colorCustomizations` entry for
/// `modernUI.shellBackground` (the key that makes a theme glass) at its top level or in a `[theme id]` block
/// matching the rendered theme (`theme::theme_scope_matches`), picks the glass — so it draws glass but does not
/// take over the desktop's KWin blur. Only glass the user's own settings ask for writes `Effect-blur/BlurStrength`;
/// a workspace customization of any other colour leaves the user's glass (and its request) alone.
fn glass_from_workspace(settings: &Settings, host: HostColorScheme, theme_id: &str) -> bool {
    let inspected = |key: &str| settings.configuration.inspect(key, &Default::default());
    let workspace_sets = |key: &str| {
        let layer = inspected(key);
        layer.workspace.value.is_some() || layer.workspace_folder.value.is_some()
    };
    if workspace_sets("window.autoDetectColorScheme") {
        return true;
    }
    let selected = inspected(color_theme_setting_id(settings, host));
    if selected.workspace.value.is_some() || selected.workspace_folder.value.is_some() {
        return true;
    }
    let customizations = inspected("workbench.colorCustomizations");
    [customizations.workspace.value, customizations.workspace_folder.value].into_iter().flatten().any(|value| customization_sets_shell(&value, theme_id))
}

/// Whether a `workbench.colorCustomizations` value sets `modernUI.shellBackground` at its top level or in a
/// `[theme id]` block matching `theme_id` (multi-id and `*` wildcard scopes, as `Theme::theme_specific`). An entry
/// counts whatever its value: a non-string value the theme merger ignores (a `null`, a number) still replaces the
/// user's shell colour in the merged settings, so the theme's own translucent shell is what the window paints.
fn customization_sets_shell(colors: &Value, theme_id: &str) -> bool {
    const SHELL: &str = "modernUI.shellBackground";
    let Some(colors) = colors.as_object() else {
        // A non-object workspace value replaces the user's whole customizations in the merged settings, so a
        // user's shell colour is gone too while the theme's own shell is what paints.
        return true;
    };
    let sets_shell = |colors: &serde_json::Map<String, Value>| colors.contains_key(SHELL);
    if sets_shell(colors) {
        return true;
    }
    colors.iter().any(|(key, scoped)| {
        key.starts_with('[')
            && key.ends_with(']')
            && key[1..key.len() - 1].split("][").filter(|id| !id.is_empty()).any(|id| crate::theme::theme_scope_matches(id, theme_id))
            && match scoped.as_object() {
                Some(scoped) => sets_shell(scoped),
                None => true,
            }
    })
}

/// What one sync found: whether KWin's blur effect answered, the strength KWin confirmed, the desktop's own value
/// that goes back once the override ends, and whether KWin confirmed the request.
#[derive(Debug, PartialEq)]
struct KwinOutcome {
    available: bool,
    in_force: Option<i64>,
    original: Option<Option<i64>>,
    reconciled: bool,
}

/// What `kwin_sync` drives: the real backend runs `kreadconfig6`, `kwriteconfig6` and `qdbus6` and keeps the
/// recovery record in the storage it was given; tests pass a table.
trait KwinBlurIo {
    /// Whether KWin's blur effect is running and answers.
    fn available(&self) -> bool;
    /// `Effect-blur/BlurStrength` as kwinrc holds it: `Ok(None)` while the key is unset, `Err` when KWin could not
    /// be read (that is not the same as an absent key).
    fn read(&self) -> Result<Option<i64>, ()>;
    /// Sets the key (`None` deletes it) and asks KWin to reconfigure its blur; whether both went through.
    fn write(&self, strength: Option<i64>) -> bool;
    /// Durably records the desktop's own strength and the strengths the override wrote before the key changes
    /// (`targets`: the strength KWin held while it was one the override wrote, then the pending target), so an
    /// override cut short by a crash or a relaunch can still be undone and a record that outlived its restore does
    /// not overwrite a later choice in Plasma. Answers whether the storage file holds the record: a value in an
    /// in-memory fallback or a failed write only queued is no record, and a refused save leaves the record that was
    /// on file (none for a first capture, the previous target for a retarget) so no queued write can replay.
    fn save_original(&self, original: Option<i64>, targets: &[i64]) -> bool;
    /// The record on file as it was stored, with every target it holds — the previous override's while a retarget
    /// may not have landed, then the current one — so recovery accepts either application-written strength and the
    /// clear names the exact row the sync read. `Err(())` when the storage fails or holds no record.
    fn saved_record(&self) -> Result<Option<(String, Vec<i64>)>, ()>;
    /// Clears `record`, the row this sync read, once KWin has the desktop's value back (or the record is stale), so
    /// a record a successor saved meanwhile stays; whether that row is gone from the file. `None` when the sync read
    /// no record: whether the file holds none.
    fn clear_original(&self, record: Option<&str>) -> bool;
}

/// One reconciliation of KWin's strength with `want`: `Some(strength)` holds an override, `None` ends it. Every
/// override puts what KWin had durably on record (`original`; `None` takes what KWin holds now) together with the
/// strengths the override wrote — the one KWin holds while the record wrote it, then the pending target — before the
/// key changes, again on each write so a record a failed restore left half-deleted is re-recorded — a record the
/// storage did not keep means no override; a target KWin confirmed is recorded alone, since the previous one can no
/// longer be in force; and a record whose saved strength KWin no longer holds while it holds none of the recorded
/// targets was changed in Plasma after the record was made, so it is stale: what KWin holds now is captured as the
/// desktop's own value instead. Ending the override writes that value back while KWin still holds a recorded target
/// or already holds the original, deletes the key when KWin had none, and clears the record once KWin confirms the
/// value and the reconfiguration and the storage dropped the record — only while the file still holds the record
/// this sync read, so a successor's newer record stays. A KWin at another strength was changed in Plasma after the
/// record's restore: the stale record is cleared and nothing is written. The withdrawal reads KWin again after the
/// storage read and right before the write, since KConfig has no compare-and-swap: a strength chosen in System
/// Settings before that read is seen (the record is treated as stale) instead of overwritten. `reconciled` is true
/// only then: a read failure, a write KWin refused, a reconfiguration that did not answer or a record the storage
/// refused leave the request pending.
fn kwin_sync(original: Option<Option<i64>>, want: Option<i64>, io: &dyn KwinBlurIo) -> KwinOutcome {
    let pending = |original: Option<Option<i64>>| KwinOutcome { available: true, in_force: None, original, reconciled: false };
    if !io.available() {
        return KwinOutcome { available: false, in_force: None, original, reconciled: false };
    }
    if let Some(target) = want {
        let Ok(before) = io.read() else {
            // The strength KWin holds is unknown: writing now could overwrite it; the record stays as it was.
            return pending(original);
        };
        let recorded = match io.saved_record() {
            Ok(record) => record.map(|(_, targets)| targets).unwrap_or_default(),
            Err(()) => return pending(original),
        };
        // A record whose saved strength KWin no longer holds, and that is no strength the override wrote either, was
        // changed in Plasma after the record was made (a crash left it behind): the record is stale, so what KWin
        // holds now is the desktop's own value, as the restore branch takes a stale record instead of writing over it.
        let saved = match original {
            Some(saved) if before == saved || recorded.iter().any(|recorded| before == Some(*recorded)) => Some(saved),
            _ => Some(before),
        };
        // The strength KWin holds now, when the record wrote it, stays recoverable next to the target being written:
        // a retarget whose write never lands leaves KWin on the previous override, and the restoration must still
        // write the desktop's own value back instead of taking that strength for a later Plasma choice. Distinct
        // targets only: a repeated failed reconciliation must not grow the record past the two `decode_record` reads.
        let mut targets: Vec<i64> = recorded.into_iter().filter(|target| before == Some(*target)).collect();
        targets.dedup();
        if !targets.contains(&target) {
            targets.push(target);
        }
        // On record before the key changes: a crash between the two can still be undone. The record is written again
        // with every override — the storage may have lost it or still queue a delete from a restore that failed,
        // and a later replay of that delete would leave the override with no baseline. A record the storage did not
        // keep is no record: KWin is not overwritten without one, and the capture stays uncommitted so a withdrawal
        // cancels it instead of writing it back over a value the user changed meanwhile. The record carries the
        // targets too, so recovery never writes the original back over a strength the user chose in Plasma after a
        // restore whose record outlived it.
        if !io.save_original(saved.flatten(), &targets) {
            return pending(original);
        }
        let configured = io.write(Some(target));
        match io.read() {
            Ok(after) => {
                let reconciled = configured && after == Some(target);
                if reconciled && targets.len() > 1 && !io.save_original(saved.flatten(), &[target]) {
                    // KWin confirmed the new target: the previous one can no longer be in force, so the record drops
                    // it and a later Plasma strength equal to it is not taken for the override. A save the storage
                    // refuses keeps both targets recorded (recovery still restores from either) and leaves the
                    // reconciliation pending, so the next sync saves the pruned record again.
                    return KwinOutcome { available: true, in_force: configured.then(|| after.unwrap_or(KWIN_BLUR_DEFAULT)), original: saved, reconciled: false };
                }
                KwinOutcome { available: true, in_force: configured.then(|| after.unwrap_or(KWIN_BLUR_DEFAULT)), original: saved, reconciled }
            }
            Err(()) => pending(saved),
        }
    } else if let Some(saved) = original {
        let (record, targets) = match io.saved_record() {
            Ok(Some((record, targets))) => (Some(record), targets),
            Ok(None) => (None, Vec::new()),
            Err(()) => return pending(Some(saved)),
        };
        // KConfig has no compare-and-swap: read KWin again after the storage access and right before any write, so a
        // strength chosen in System Settings meanwhile is treated as the later choice instead of overwritten.
        let Ok(before) = io.read() else {
            return pending(Some(saved));
        };
        // Write the original back only while KWin holds a strength this record wrote, or already holds the original
        // (a retry after a restore whose reconfiguration did not answer). Any other strength was chosen in Plasma
        // after the restore: the record is stale, so it is cleared and nothing is written back.
        if targets.into_iter().any(|target| before == Some(target)) || before == saved {
            let configured = io.write(saved);
            match io.read() {
                Ok(after) if configured && after == saved => {
                    if io.clear_original(record.as_deref()) {
                        KwinOutcome { available: true, in_force: Some(after.unwrap_or(KWIN_BLUR_DEFAULT)), original: None, reconciled: true }
                    } else {
                        // KWin has the desktop's value back but the storage still holds the record: pending.
                        KwinOutcome { available: true, in_force: Some(after.unwrap_or(KWIN_BLUR_DEFAULT)), original: Some(saved), reconciled: false }
                    }
                }
                Ok(after) => KwinOutcome { available: true, in_force: configured.then(|| after.unwrap_or(KWIN_BLUR_DEFAULT)), original: Some(saved), reconciled: false },
                Err(()) => pending(Some(saved)),
            }
        } else if io.clear_original(record.as_deref()) {
            KwinOutcome { available: true, in_force: Some(before.unwrap_or(KWIN_BLUR_DEFAULT)), original: None, reconciled: true }
        } else {
            KwinOutcome { available: true, in_force: Some(before.unwrap_or(KWIN_BLUR_DEFAULT)), original: Some(saved), reconciled: false }
        }
    } else {
        let Ok(before) = io.read() else {
            return pending(original);
        };
        KwinOutcome { available: true, in_force: Some(before.unwrap_or(KWIN_BLUR_DEFAULT)), original: None, reconciled: true }
    }
}

/// The desktop's KWin: `kreadconfig6` reads the kwinrc key, `kwriteconfig6` writes or deletes it, and `qdbus6` asks
/// the running blur effect to reconfigure; the recovery record lives in the storage it was given. Off Linux, or on
/// a desktop without KWin, the blur effect does not answer.
struct KwinBackend {
    storage: Arc<Mutex<Storage>>,
}

impl KwinBlurIo for KwinBackend {
    fn available(&self) -> bool {
        if cfg!(test) {
            // Tests run no KWin tools: the worker path stops after its recovery read.
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            kwin_run("qdbus6", &["org.kde.KWin", "/Effects", "org.kde.kwin.Effects.isEffectLoaded", "blur"]).is_some_and(|reply| reply.trim() == "true")
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    fn read(&self) -> Result<Option<i64>, ()> {
        #[cfg(target_os = "linux")]
        {
            let reply = kwin_run("kreadconfig6", &["--file", "kwinrc", "--group", "Effect-blur", "--key", "BlurStrength"]).ok_or(())?;
            // An unset key prints an empty line; a value that is not a number is no answer either.
            let reply = reply.trim();
            if reply.is_empty() { Ok(None) } else { reply.parse().map(Some).map_err(|_| ()) }
        }
        #[cfg(not(target_os = "linux"))]
        Err(())
    }

    fn write(&self, strength: Option<i64>) -> bool {
        #[cfg(target_os = "linux")]
        {
            let number;
            let mut args = vec!["--file", "kwinrc", "--group", "Effect-blur", "--key", "BlurStrength"];
            match strength {
                Some(strength) => {
                    number = strength.to_string();
                    args.push(&number);
                }
                None => args.push("--delete"),
            }
            kwin_run("kwriteconfig6", &args).is_some() && kwin_run("qdbus6", &["org.kde.KWin", "/Effects", "org.kde.kwin.Effects.reconfigureEffect", "blur"]).is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = strength;
            false
        }
    }

    fn save_original(&self, original: Option<i64>, targets: &[i64]) -> bool {
        let record = encode_record(original, targets);
        let mut storage = self.storage.lock().unwrap();
        // What the record was, so a refused write leaves it as it was: a first capture leaves none, a retarget keeps
        // the override it was made for. The storage may still hold the refused write queued; writing (or deleting)
        // the previous record replaces it in the queue before any later flush can replay an override that never
        // reached KWin.
        let previous = match storage.get_durable(KWIN_BLUR_ORIGINAL_KEY) {
            Ok(previous) => previous,
            Err(()) => return false,
        };
        if storage.set_durable(KWIN_BLUR_ORIGINAL_KEY, record) {
            return true;
        }
        match previous {
            Some(previous) => {
                storage.set_durable(KWIN_BLUR_ORIGINAL_KEY, previous);
            }
            None => {
                storage.delete_durable(KWIN_BLUR_ORIGINAL_KEY);
            }
        }
        false
    }

    fn saved_record(&self) -> Result<Option<(String, Vec<i64>)>, ()> {
        let mut storage = self.storage.lock().unwrap();
        match storage.get_durable(KWIN_BLUR_ORIGINAL_KEY) {
            Ok(None) => Ok(None),
            Ok(Some(stored)) => match decode_record(&stored) {
                Some((_, targets)) => Ok(Some((stored, targets))),
                None => Err(()),
            },
            Err(()) => Err(()),
        }
    }

    fn clear_original(&self, record: Option<&str>) -> bool {
        let mut storage = self.storage.lock().unwrap();
        match record {
            Some(record) => storage.delete_durable_while(KWIN_BLUR_ORIGINAL_KEY, record),
            None => matches!(storage.get_durable(KWIN_BLUR_ORIGINAL_KEY), Ok(None)),
        }
    }
}

/// Runs one KWin tool with its arguments and answers its standard output when it succeeded: a tool that fails, or has
/// not exited when `KWIN_TOOL_TIMEOUT` runs out, is killed, so no KWin call holds a thread for long.
#[cfg(target_os = "linux")]
fn kwin_run(tool: &str, args: &[&str]) -> Option<String> {
    use std::io::Read;
    let mut child = std::process::Command::new(kwin_tool(tool)).args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().ok()?;
    let deadline = std::time::Instant::now() + KWIN_TOOL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    // A descendant that inherited the stdout pipe can keep it open after the tool exits: read on a thread and bound
    // the wait, so such a KWin tool cannot hold the desktop's sync queue.
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut output = String::new();
        let _ = stdout.read_to_string(&mut output);
        let _ = sender.send(output);
    });
    receiver.recv_timeout(KWIN_TOOL_TIMEOUT).ok()
}

/// A KConfig or KWin tool: KDE keeps them in /usr/sbin, which a desktop session's PATH often leaves out.
#[cfg(target_os = "linux")]
fn kwin_tool(name: &str) -> std::path::PathBuf {
    ["/usr/sbin", "/usr/bin"].iter().map(|directory| std::path::Path::new(directory).join(name)).find(|path| path.is_file()).unwrap_or_else(|| std::path::PathBuf::from(name))
}

#[cfg(test)]
mod tests;
