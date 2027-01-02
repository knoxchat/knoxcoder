//! Display language (contrib/localization/common/localizationsActions.ts, services/localization/electron-browser/
//! localeService.ts, platform/languagePacks): Configure Display Language picks an installed or Open VSX language pack and
//! writes argv.json `locale`; Clear Display Language Preference removes it. The globe of the title bar goes from one language
//! of KnoxCoder to the next. The windows change at once, without a restart.

use std::path::PathBuf;

use exthost::scan::ScannedExtension;
use exthost::stores::{GalleryExtension, QueryOptions, Stores};
use exthost::language_packs;
use gpui::{Context, Global, Window};
use serde_json::Value;

use super::Workbench;
use crate::commands::Outcome;
use crate::main_thread_quick_open::Owner;
use crate::nls::{self, localize_key};
use crate::notifications::{Notification, Progress, Severity};
use crate::quick_input::{Button, Entry, Event, Item, Kind, QuickInput};

/// The command of the globe in the title bar.
pub(super) const SWITCH_LANGUAGE: &str = "workbench.action.switchDisplayLanguage";
/// The languages the globe goes through, by their own name. Another one needs its pack (`extensions/builtin/language-pack-*`) and
/// its texts in nls/own-texts.json; Knox has its own texts (knox_util/src/i18n.rs).
const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("zh-cn", "中文(简体)")];

/// The language the globe goes to from `current`, and its name. A region counts as its language.
pub(super) fn next_language(current: &str) -> (&'static str, &'static str) {
    let language = |locale: &str| locale.split('-').next().unwrap_or_default().to_owned();
    let at = LANGUAGES.iter().position(|(locale, _)| language(locale) == language(current));
    LANGUAGES[at.map_or(0, |at| (at + 1) % LANGUAGES.len())]
}

/// Another display language is being read.
struct Switching;

impl Global for Switching {}

/// An `ILanguagePackItem`: the locale, its label and the pack providing it.
#[derive(Clone, Debug)]
pub struct LanguageItem {
    pub locale: String,
    pub label: String,
    pub extension_id: Option<String>,
    pub gallery: Option<GalleryExtension>,
}

impl Workbench {
    pub(super) fn register_localization_commands(&mut self) {
        self.commands.register(SWITCH_LANGUAGE, |workbench, _, _, cx| {
            workbench.show_in_language(Some(next_language(nls::language()).0), cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.configureLocale", |workbench, _, window, cx| {
            workbench.configure_display_language(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.clearLocalePreference", |workbench, _, _, cx| {
            workbench.show_in_language(None, cx);
            Outcome::done()
        });
    }

    fn user_data(&self) -> PathBuf {
        self.settings.lock().unwrap().user_home().parent().expect("the user home is <user data>/User").to_path_buf()
    }

    /// `LanguagePacksCache.update` after an install or uninstall changed the installed extensions. Each start finds the packs
    /// of the app itself (`built_in_language_packs`).
    pub(super) fn sync_language_packs(&self) {
        let user_data = self.user_data();
        let of_user: Vec<ScannedExtension> = self.extensions_viewlet.installed.iter().filter(|extension| extension.description["isBuiltin"] != true).cloned().collect();
        if language_packs::language_packs_from(&of_user) != language_packs::read_language_packs(&user_data)
            && let Err(error) = language_packs::update_language_packs(&user_data, &of_user)
        {
            eprintln!("[localization] writing languagepacks.json: {error:#}");
        }
    }

    /// `NativeLanguagePackService.getInstalledLanguages`.
    fn installed_languages(&self) -> Vec<LanguageItem> {
        installed_languages(&language_packs::language_packs_from(&self.extensions_viewlet.installed))
    }

    /// `ConfigureDisplayLanguageAction.run`: the installed languages, then those the vscode stores offer.
    fn configure_display_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let installed = self.installed_languages();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(localize_key(Some("vs/workbench/contrib/localization/common/localizationsActions#chooseLocale"), "Select Display Language").into_owned());
        input.match_on_description = true;
        input.busy = true;
        let installed_label = localize_key(Some("vs/workbench/contrib/localization/common/localizationsActions#installed"), "Installed");
        input.set_items(language_entries(&installed, 0, &installed_label));
        let id = self.quick_inputs.add(input, Owner::DisplayLanguage(installed.clone()));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
        let stores = self.stores.clone();
        let fetch = cx.background_executor().spawn(async move { query_language_packs(&stores) });
        cx.spawn_in(window, async move |workbench, cx| {
            let available = available_languages(&fetch.await);
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let Some(Owner::DisplayLanguage(items)) = workbench.quick_inputs.owner_mut(id) else { return };
                let new: Vec<LanguageItem> = available.into_iter().filter(|language| !items.iter().any(|installed| installed.locale == language.locale)).collect();
                let available_label = localize_key(Some("vs/workbench/contrib/localization/common/localizationsActions#available"), "Available");
                let mut entries = language_entries(items, 0, &installed_label);
                entries.extend(language_entries(&new, items.len(), &available_label));
                items.extend(new);
                let Some(input) = workbench.quick_inputs.get_mut(id) else { return };
                input.set_items(entries);
                input.busy = false;
                workbench.flush_quick_input_events(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn display_language_pick_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Owner::DisplayLanguage(items)) = self.quick_inputs.owner(id) else { return };
        match event {
            Event::Accept(_) => {
                let Some(item) = self.quick_inputs.get(id).and_then(|input| input.active_handles().first().copied()).map(|handle| items[handle as usize].clone()) else { return };
                self.hide_quick_input_by_id(id, window, cx);
                self.set_locale(item, window, cx);
            }
            Event::TriggerItemButton(handle, ..) => {
                let extension_id = items[handle as usize].extension_id.clone();
                self.hide_quick_input_by_id(id, window, cx);
                if let Some(extension_id) = extension_id {
                    self.search_extensions(&format!("@id:{extension_id}"), window, cx);
                }
            }
            Event::Hide => self.quick_inputs.remove(id),
            _ => {}
        }
    }

    /// `NativeLocaleService.setLocale`: a pack not installed yet is installed first (Microsoft's) or shown in the
    /// Extensions view (anyone else's).
    fn set_locale(&mut self, item: LanguageItem, window: &mut Window, cx: &mut Context<Self>) {
        if item.locale == nls::language() {
            return;
        }
        if self.installed_languages().iter().any(|language| language.locale == item.locale) {
            return self.show_in_language(Some(&item.locale), cx);
        }
        let Some(gallery) = item.gallery.clone() else { return };
        if !gallery.publisher.eq_ignore_ascii_case("ms-ceintl") {
            return self.search_extensions(&format!("@id:{}", gallery.id), window, cx);
        }
        let message = nls::localize_args("vs/workbench/services/localization/electron-browser/localeService#installing", "Installing {0} language support...", &[&item.label]);
        let mut progress = Notification::new(Severity::Info, message);
        progress.progress = Some(Progress { infinite: true, ..Progress::default() });
        let key = self.notify(progress);
        let installed = self.install_from_gallery(gallery.id.clone(), None, false, Some(gallery.store.clone()), cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let result = match installed {
                Outcome::Ready(result) => result,
                Outcome::Pending(pending) => pending.await.unwrap_or(Ok(Value::Null)),
            };
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                if let Some(key) = key {
                    workbench.close_notification(key, window, cx);
                }
                if result.is_ok() {
                    workbench.show_in_language(Some(&item.locale), cx);
                }
            });
        })
        .detach();
    }

    /// Shows `locale`, or the language of the system for `None`, in every window, and again at the next start. Upstream restarts the
    /// app for it; here nothing does but the extension host (port/notes.md).
    fn show_in_language(&mut self, locale: Option<&str>, cx: &mut Context<Self>) {
        // The one before is not done yet.
        if cx.has_global::<Switching>() {
            return;
        }
        if let Err(error) = self.write_locale(locale) {
            self.notify_error(error.to_string());
            return cx.notify();
        }
        cx.set_global(Switching);
        let (app_root, user_data, argv_file, locale) = (self.app_root.clone(), self.user_data(), self.output.argv_file.clone(), locale.map(str::to_owned));
        let read = cx.background_executor().spawn(async move {
            let locale = nls::user_locale(locale.as_deref(), &argv_file);
            let language = crate::resolve_display_language(&app_root, &user_data, &locale);
            let texts = nls::load(&language);
            // The tests of the workbench run side by side in one process.
            if !cfg!(test) {
                language_packs::set_nls(language);
            }
            // The names of their commands, views and settings are in the manifests.
            let builtins = crate::scan_system_extensions(&app_root);
            (locale, texts, builtins)
        });
        cx.spawn(async move |_, cx| {
            let (locale, texts, builtins) = read.await;
            cx.update(|cx| {
                cx.remove_global::<Switching>();
                let builtins = builtins.inspect_err(|error| eprintln!("[localization] reading the built-in extensions: {error:#}")).ok();
                nls::show(texts);
                #[cfg(target_os = "macos")]
                cx.set_dock_menu(super::menubar::dock_menu());
                if let Some(builtins) = builtins.clone().filter(|_| cx.has_global::<crate::AppState>()) {
                    cx.global_mut::<crate::AppState>().builtins = builtins;
                }
                for window in cx.windows().into_iter().filter_map(|window| window.downcast::<Workbench>()) {
                    // A window that closes meanwhile needs no texts.
                    let _ = window.update(cx, |workbench, window, cx| workbench.display_language_changed(&locale, builtins.clone(), window, cx));
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }

    /// What is drawn asks for its text each time. This renews the texts that the window keeps.
    fn display_language_changed(&mut self, locale: &str, builtins: Option<Vec<ScannedExtension>>, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_display_language(locale);
        if let Some(builtins) = builtins {
            self.extensions_viewlet.builtins = builtins;
        }
        self.rescan_installed_extensions();
        self.renew_extensions_for_language(window, cx);
        self.settings_editor_configuration_changed(cx);
        self.rename_output_channels();
        self.rename_local_history_timeline();
        self.renew_walkthroughs(window);
        self.refresh_scm_status_entries();
        self.update_debug_status();
        self.refresh_language_status(cx);
        self.screen_reader_mode_changed(cx);
    }

    /// `writeLocaleValue` into argv.json.
    fn write_locale(&self, locale: Option<&str>) -> std::io::Result<()> {
        let argv_file = &self.output.argv_file;
        let configuration = self.settings.lock().unwrap().configuration.clone();
        nls::write_argv_locale(argv_file, locale, |content| config::service::formatting_options(content, &configuration, argv_file))
    }
}

/// Each pack and English, by label.
fn installed_languages(packs: &serde_json::Map<String, Value>) -> Vec<LanguageItem> {
    let mut languages: Vec<LanguageItem> = packs
        .iter()
        .map(|(locale, pack)| LanguageItem {
            locale: locale.clone(),
            label: pack["label"].as_str().unwrap_or(locale).to_owned(),
            extension_id: pack["extensions"][0]["extensionIdentifier"]["id"].as_str().map(str::to_owned),
            gallery: None,
        })
        .collect();
    languages.push(english());
    languages.sort_by(|a, b| crate::command_palette::locale_compare(&a.label, &b.label));
    languages
}

fn english() -> LanguageItem {
    LanguageItem { locale: "en".into(), label: "English".into(), extension_id: None, gallery: None }
}

/// The page the picker asks a store for at a time; the most packs any store lists run to a few pages of these.
const LANGUAGE_PACKS_PAGE_SIZE: usize = 20;

/// Every `category:"language packs"` result of every enabled store, page by page until each store's total is
/// covered: a pack past the first page (the Arabic pack on Open VSX sits far down) would otherwise never be offered.
fn query_language_packs(stores: &Stores) -> Vec<GalleryExtension> {
    let options = QueryOptions { text: "category:\"language packs\"".into(), page_size: Some(LANGUAGE_PACKS_PAGE_SIZE), page_number: 1, sort_by: None, sort_order: None, include_pre_release: false };
    let mut pages: Vec<(String, usize)> = stores.enabled().map(|store| (store.id.clone(), 1)).collect();
    let mut found = Vec::new();
    let mut loaded: Vec<(String, usize, usize)> = Vec::new();
    while !pages.is_empty() {
        for page in stores.search_pages(&pages, &options) {
            match page.result {
                Ok((extensions, total)) => {
                    match loaded.iter().position(|(store, _, _)| *store == page.store) {
                        Some(at) => {
                            loaded[at].1 += extensions.len();
                            loaded[at].2 = total;
                        }
                        None => loaded.push((page.store.clone(), extensions.len(), total)),
                    }
                    found.extend(extensions);
                }
                Err(error) => eprintln!("[localization] language packs query failed: {}: {error}", page.store),
            }
        }
        pages = next_language_pages(&loaded, &pages);
    }
    found
}

/// The next page of each store whose loaded results do not yet cover its total, in store order; a store that
/// answered no page, or whose total a later answer no longer reaches, stops.
fn next_language_pages(loaded: &[(String, usize, usize)], asked: &[(String, usize)]) -> Vec<(String, usize)> {
    loaded
        .iter()
        .filter_map(|(store, count, total)| {
            let page = asked.iter().find(|(asked, _)| asked == store).map(|(_, page)| *page)?;
            (count < total).then_some((store.clone(), page + 1))
        })
        .collect()
}

/// `getAvailableLanguages`: the gallery's packs with a localized language and an `lp-` tag, then English.
fn available_languages(found: &[GalleryExtension]) -> Vec<LanguageItem> {
    let mut languages: Vec<LanguageItem> = Vec::new();
    for pack in found.iter().filter(|pack| !pack.localized_languages.is_empty()) {
        let Some(locale) = pack.tags.iter().find_map(|tag| tag.strip_prefix("lp-")) else { continue };
        // Two stores can serve one language: the first store's pack is offered.
        if languages.iter().any(|language| language.locale == locale) {
            continue;
        }
        languages.push(LanguageItem { locale: locale.to_owned(), label: pack.localized_languages[0].clone(), extension_id: Some(pack.id.clone()), gallery: Some(pack.clone()) });
    }
    languages.push(english());
    languages
}

/// `createQuickPickItem` and `withMoreInfoButton` under a separator; handles index the owner's item list.
fn language_entries(items: &[LanguageItem], first_handle: usize, separator: &str) -> Vec<Entry> {
    if items.is_empty() {
        return Vec::new();
    }
    let current = nls::language();
    let current_marker = localize_key(Some("vs/platform/languagePacks/common/languagePacks#currentDisplayLanguage"), " (Current)");
    let more_info = localize_key(Some("vs/workbench/contrib/localization/common/localizationsActions#moreInfo"), "More Info");
    let mut entries = vec![Entry::Separator(Some(separator.into()))];
    for (index, item) in items.iter().enumerate() {
        let mut description = (item.label != item.locale).then(|| format!("({})", item.locale));
        if item.locale.eq_ignore_ascii_case(current) {
            description.get_or_insert_default().push_str(&current_marker);
        }
        if let Some(count) = item.gallery.as_ref().map(|gallery| gallery.install_count).filter(|count| *count > 0.) {
            *description.get_or_insert_default() += &format!(" $(cloud-download) {}", install_count_label(count));
        }
        let buttons = match &item.extension_id {
            Some(_) => vec![Button { handle: 0, codicon: Some("info".into()), tooltip: Some(more_info.to_string()), ..Button::default() }],
            None => Vec::new(),
        };
        entries.push(Entry::Item(Item { handle: (first_handle + index) as i64, label: item.label.clone(), description, buttons, ..Item::default() }));
    }
    entries
}

/// languagePacks.ts: `1.2M`, `34K` or the count.
fn install_count_label(count: f64) -> String {
    if count > 1_000_000. {
        format!("{}M", (count / 100_000.).floor() / 10.)
    } else if count > 1000. {
        format!("{}K", (count / 1000.).floor())
    } else {
        format!("{count}")
    }
}

#[cfg(test)]
mod tests;
