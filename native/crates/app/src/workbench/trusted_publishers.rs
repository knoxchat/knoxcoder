//! The trusted publishers of extensionManagementService.ts: `checkForTrustedPublishers` asks before a gallery install
//! from a publisher the user has not trusted, `extensions.trustedPublishers` (application storage) keeps the trusted
//! ones by `GalleryExtension::publisher_trust_key`, and `workbench.extensions.action.manageTrustedPublishers`
//! (extensions.contribution.ts) untrusts them.

use crate::nls::localize_key;
use exthost::stores::{ExtensionInfo, GalleryExtension, Stores};
use futures::channel::oneshot;
use gpui::Context;
use serde_json::{Map, Value, json};

use super::Workbench;
use super::dialog_view::{CustomDialog, DialogButton};
use crate::commands::Outcome;
use crate::quick_input::{Item, Kind, QuickInput};

const STORAGE_KEY: &str = "extensions.trustedPublishers";
const LEARN_MORE: &str = "https://aka.ms/vscode-extension-security";
const UNVERIFIED_LINK: &str = "https://aka.ms/vscode-verify-publisher";
/// `CancellationError`'s message: a canceled install shows no error.
pub(super) const CANCELED: &str = "Canceled";

/// `IPublisherInfo` with the parts of `IGalleryExtension` the dialog shows; `key` is the publisher's trust key.
#[derive(Clone)]
pub(super) struct Publisher {
    display_name: String,
    domain: Option<(String, bool)>,
    key: String,
    link: Option<String>,
}

impl Publisher {
    fn of(extension: &GalleryExtension) -> Self {
        Publisher {
            display_name: extension.publisher_display_name.clone(),
            domain: extension.publisher_domain.clone(),
            key: extension.publisher_trust_key(),
            link: extension.publisher_link.clone(),
        }
    }
}

/// A row of Manage Trusted Extension Publishers.
#[derive(Debug, PartialEq)]
struct TrustedRow {
    description: String,
    key: String,
    label: String,
}

/// The rows of the trusted publishers by label: the display name, described by the publisher id, or by the authority
/// of a key that has one (`gallery.example/foo` is `foo`, `gallery.example`).
fn trusted_rows(trusted: &Map<String, Value>) -> Vec<TrustedRow> {
    let mut rows: Vec<TrustedRow> = trusted
        .iter()
        .map(|(key, info)| {
            let (authority, publisher) = exthost::stores::split_trust_key(key);
            let label = info["publisherDisplayName"].as_str().filter(|name| !name.is_empty()).unwrap_or(publisher);
            TrustedRow { description: authority.unwrap_or(publisher).to_owned(), key: key.clone(), label: label.to_owned() }
        })
        .collect();
    rows.sort_by(|a, b| crate::command_palette::locale_compare(&a.label, &b.label));
    rows
}

impl Workbench {
    pub(super) fn register_trusted_publisher_commands(&mut self) {
        self.commands.register("workbench.extensions.action.manageTrustedPublishers", |workbench, _, window, cx| {
            let rows = trusted_rows(&workbench.trusted_publishers());
            let mut input = QuickInput::new(0, Kind::QuickPick);
            input.can_select_many = true;
            input.title = Some(localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#trustedPublishers"), "Manage Trusted Extension Publishers").into());
            input.placeholder = Some(localize_key(Some("vs/workbench/contrib/extensions/browser/extensions.contribution#trustedPublishersPlaceholder"), "Choose which publishers to trust").into());
            input.set_items(rows.iter().enumerate().map(|(handle, row)| crate::quick_input::Entry::Item(Item { handle: handle as i64, label: row.label.clone(), description: Some(row.description.clone()), picked: true, ..Item::default() })).collect());
            let picked = workbench.choose(input, window, cx);
            cx.spawn(async move |workbench, cx| {
                let Ok(Ok(Value::Array(picked))) = picked.await else { return };
                let untrusted: Vec<String> = rows.iter().enumerate().filter(|(handle, _)| !picked.contains(&json!(handle))).map(|(_, row)| row.key.clone()).collect();
                let _ = workbench.update(cx, |workbench, _| workbench.untrust_publishers(&untrusted));
            })
            .detach();
            Outcome::done()
        });
    }

    /// `getTrustedPublishersFromStorage`: lower-case trust key to its `IPublisherInfo`; an array reads as none.
    fn trusted_publishers(&self) -> Map<String, Value> {
        match self.application_storage.lock().unwrap().get(STORAGE_KEY).and_then(|raw| serde_json::from_str::<Value>(raw).ok()) {
            Some(Value::Object(trusted)) => trusted.into_iter().map(|(publisher, info)| (publisher.to_lowercase(), info)).collect(),
            _ => Map::new(),
        }
    }

    /// `isPublisherUserTrusted` for each lower-case trust key.
    pub(super) fn user_trusted_publishers(&self) -> Vec<String> {
        self.trusted_publishers().keys().cloned().collect()
    }

    /// `trustPublishers` of (trust key, display name) pairs.
    pub(super) fn trust_publishers(&self, publishers: &[(String, String)]) {
        let mut trusted = self.trusted_publishers();
        for (key, display_name) in publishers {
            trusted.insert(key.to_lowercase(), json!({ "publisher": key, "publisherDisplayName": display_name }));
        }
        self.application_storage.lock().unwrap().set(STORAGE_KEY, Value::Object(trusted).to_string());
    }

    fn untrust_publishers(&self, publishers: &[String]) {
        let mut trusted = self.trusted_publishers();
        for publisher in publishers {
            trusted.remove(&publisher.to_lowercase());
        }
        self.application_storage.lock().unwrap().set(STORAGE_KEY, Value::Object(trusted).to_string());
    }

    /// `checkForTrustedPublishers` of the extensions, `others` the publishers of one extension's pack and dependencies:
    /// `None` when every publisher is trusted, else the one dialog's answer, true once "Trust Publisher & Install"
    /// trusted every publisher it names. While extension tests run, DialogService.prompt refuses the dialog.
    pub(super) fn check_trusted_publishers(&mut self, extensions: &[GalleryExtension], others: Vec<Publisher>, cx: &mut Context<Self>) -> anyhow::Result<Option<oneshot::Receiver<bool>>> {
        let user_trusted = self.user_trusted_publishers();
        let product_trusted = crate::product::get("trustedExtensionPublishers");
        let untrusted: Vec<&GalleryExtension> = extensions.iter().filter(|extension| !extension.private && !is_publisher_trusted(extension, product_trusted, &user_trusted)).collect();
        if untrusted.is_empty() {
            return Ok(None);
        }
        let mut publishers: Vec<Publisher> = Vec::new();
        for extension in &untrusted {
            if !publishers.iter().any(|publisher| publisher.key == extension.publisher_trust_key()) {
                publishers.push(Publisher::of(extension));
            }
        }
        publishers.extend(others.iter().cloned());
        if self.skip_dialogs {
            anyhow::bail!("DialogService: refused to show dialog in tests. Contents: {}", title(&publishers));
        }
        let install = if publishers.len() > 1 { localize_key(Some("vs/workbench/services/extensionManagement/common/extensionManagementService#trust publishers and install"), "Trust Publishers & &&Install") } else { localize_key(Some("vs/workbench/services/extensionManagement/common/extensionManagementService#trust and install"), "Trust Publisher & &&Install") };
        let dialog = CustomDialog {
            icon: "warning",
            message: title(&publishers),
            detail: extensions.iter().find(|extension| extension.store_kind == exthost::stores::StoreKind::Static).map(|extension| {
                format!("Registry '{}' signed the catalog. Review the publishers separately.", extension.store)
            }),
            details: details(&untrusted, &others, &publishers),
            inputs: Vec::new(),
            checkbox: None,
            checkbox_checked: false,
            buttons: [install, localize_key(Some("vs/workbench/services/extensionManagement/common/extensionManagementService#learnMore"), "&&Learn More"), localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")].map(|label| DialogButton { label: label.into(), detail: None }).into(),
            cancel: Some(2),
        };
        let answer = self.show_custom_dialog(dialog, cx);
        let (sender, receiver) = oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let button = answer.await.map_or(2, |result| result.button);
            let trusted = button == 0;
            let _ = workbench.update(cx, |workbench, cx| match button {
                0 => workbench.trust_publishers(&publishers.iter().map(|publisher| (publisher.key.clone(), publisher.display_name.clone())).collect::<Vec<_>>()),
                1 => cx.open_url(LEARN_MORE),
                _ => {}
            });
            let _ = sender.send(trusted);
        })
        .detach();
        Ok(Some(receiver))
    }
}

/// `getOtherUntrustedPublishers`: the publishers of the extension's pack and dependencies, recursively, that are
/// neither its own nor trusted, one per display name. Runs in the background: it queries the extension's store, which
/// the pack and dependencies install from.
pub(super) fn other_untrusted_publishers(stores: &Stores, extension: &GalleryExtension, trusted: &[String]) -> Vec<Publisher> {
    let stores = stores.only(&extension.store);
    let mut ids: Vec<String> = Vec::new();
    for id in extension.extension_pack.iter().chain(&extension.dependencies) {
        let publisher = id.split('.').next().unwrap_or_default().to_lowercase();
        let key = GalleryExtension { publisher: publisher.clone(), publisher_authority: extension.publisher_authority.clone(), ..GalleryExtension::default() }.publisher_trust_key();
        if publisher != extension.publisher.to_lowercase() && !trusted.contains(&key) && !ids.contains(&id.to_lowercase()) {
            ids.push(id.to_lowercase());
        }
    }
    let mut found: Vec<GalleryExtension> = Vec::new();
    // `getDependenciesAndPackedExtensionsRecursively`
    while !ids.is_empty() {
        let infos: Vec<ExtensionInfo> = ids.iter().map(|id| ExtensionInfo { id: id.clone(), ..ExtensionInfo::default() }).collect();
        let extensions = stores.get_extensions(&infos, false).unwrap_or_default();
        ids.clear();
        for extension in extensions {
            for id in extension.extension_pack.iter().chain(&extension.dependencies) {
                let id = id.to_lowercase();
                if !found.iter().any(|found| found.id == id) && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if !found.iter().any(|found| found.id == extension.id) {
                found.push(extension);
            }
        }
        ids.retain(|id| !found.iter().any(|found| found.id == *id));
    }
    let mut publishers: Vec<Publisher> = Vec::new();
    for extension in found {
        if extension.private || is_publisher_trusted(&extension, crate::product::get("trustedExtensionPublishers"), trusted) {
            continue;
        }
        match publishers.iter_mut().find(|publisher| publisher.display_name == extension.publisher_display_name) {
            Some(publisher) => *publisher = Publisher::of(&extension),
            None => publishers.push(Publisher::of(&extension)),
        }
    }
    publishers
}

/// `isPublisherTrusted` without allowed extensions, by the publisher's trust key: product.json
/// `trustedExtensionPublishers` names the key, or the display name of a publisher without an authority, lower-case;
/// or the user trusted the key.
fn is_publisher_trusted(extension: &GalleryExtension, product_trusted: &Value, user_trusted: &[String]) -> bool {
    let product_trusted = product_trusted.as_array().map(Vec::as_slice).unwrap_or_default();
    let key = extension.publisher_trust_key();
    let display_name = extension.publisher_authority.is_none().then(|| extension.publisher_display_name.to_lowercase());
    product_trusted.iter().any(|trusted| *trusted == key || display_name.as_ref().is_some_and(|name| trusted == name)) || user_trusted.contains(&key)
}

fn title(publishers: &[Publisher]) -> String {
    match publishers {
        [one] => crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#checkTrustedPublisherTitle", "Do you trust the publisher \"{0}\"?", &[&one.display_name]),
        [first, second] => crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#checkTwoTrustedPublishersTitle", "Do you trust publishers \"{0}\" and \"{1}\"?", &[&first.display_name, &second.display_name]),
        [first, rest @ ..] => crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#checkAllTrustedPublishersTitle", "Do you trust the publisher \"{0}\" and {1} others?", &[&first.display_name, &rest.len().to_string()]),
        [] => unreachable!("the dialog names at least the extension's publisher"),
    }
}

/// The dialog's markdown, one paragraph per `appendText('\n')`.
fn details(untrusted: &[&GalleryExtension], others: &[Publisher], publishers: &[Publisher]) -> Vec<String> {
    let [extension] = untrusted else {
        let (first, last) = (&publishers[0], &publishers[publishers.len() - 1]);
        let first = crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#multiInstallMessage", "This is the first time you're installing extensions from publishers {0} and {1}.", &[&registered_publisher(first), &registered_publisher(last)]);
        return publisher_paragraphs(first, publishers);
    };
    let extension_name = extension_link(extension);
    let publisher = registered_publisher(&Publisher::of(extension));
    let first = if others.is_empty() {
        crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#message1", "The extension {0} is published by {1}. This is the first extension you're installing from this publisher.", &[&extension_name, &publisher])
    } else {
        let first = crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#extension published by message", "The extension {0} is published by {1}.", &[&extension_name, &publisher]);
        let kind = if extension.extension_pack.is_empty() { "dependencies" } else { "extensionPack" };
        let command = format!("command:extension.open?{}", urlencoding(&json!([extension.id, kind]).to_string()));
        let links: Vec<String> = others.iter().map(registered_publisher).collect();
        let additional = match links.as_slice() {
            [one] => crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#singleUntrustedPublisher", "Installing this extension will also install [extensions]({0}) published by {1}.", &[&command, one]),
            [rest @ .., last] => crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#message3", "Installing this extension will also install [extensions]({0}) published by {1} and {2}.", &[&command, &rest.join(", "), last]),
            [] => unreachable!(),
        };
        let notice = localize_key(Some("vs/workbench/services/extensionManagement/common/extensionManagementService#firstTimeInstallingMessage"), "This is the first time you're installing extensions from these publishers.");
        format!("{first}&nbsp;{additional}&nbsp;{notice}")
    };
    publisher_paragraphs(first, publishers)
}

/// The first paragraph, then the publishers' verification and the closing warning.
fn publisher_paragraphs(first: String, publishers: &[Publisher]) -> Vec<String> {
    let mut paragraphs = vec![first];
    let verified: Vec<&Publisher> = publishers.iter().filter(|publisher| publisher.domain.as_ref().is_some_and(|(_, verified)| *verified)).collect();
    let unverified: Vec<&Publisher> = publishers.iter().filter(|publisher| !publisher.domain.as_ref().is_some_and(|(_, verified)| *verified)).collect();
    if !verified.is_empty() || unverified.len() == 1 {
        for publisher in &verified {
            let (link, _) = publisher.domain.as_ref().expect("a verified publisher has a domain");
            let authority = link.split("://").nth(1).unwrap_or(link).split('/').next().unwrap_or_default();
            let domain = format!("$(link-external) {}", escape_label(authority));
            let domain = gallery_href(link).map_or(domain.clone(), |link| format!("[{domain}]({link})"));
            paragraphs.push(format!("$(verified-filled)&nbsp;{}", crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#verifiedPublisherWithName", "{0} has verified ownership of {1}.", &[&publisher_link(publisher), &domain])));
        }
        match unverified.as_slice() {
            [] => {}
            [one] => paragraphs.push(format!("$(unverified)&nbsp;{}", crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#unverifiedPublisherWithName", "{0} is [**not** verified]({1}).", &[&publisher_link(one), UNVERIFIED_LINK]))),
            [rest @ .., last] => paragraphs.push(format!("$(unverified)&nbsp;{}", crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#unverifiedPublishers", "{0} and {1} are [**not** verified]({2}).", &[&rest.iter().map(|publisher| publisher_link(publisher)).collect::<Vec<_>>().join(", "), &publisher_link(last), UNVERIFIED_LINK]))),
        }
    } else {
        paragraphs.push(format!("$(unverified)&nbsp;{}", crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#allUnverifed", "All publishers are [**not** verified]({0}).", &[UNVERIFIED_LINK])));
    }
    paragraphs.push(if publishers.len() > 1 {
        crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#message4", "{0} has no control over the behavior of third-party extensions, including how they manage your personal data. Proceed only if you trust the publishers.", &[crate::product::name_long()])
    } else {
        crate::nls::localize_args("vs/workbench/services/extensionManagement/common/extensionManagementService#message2", "{0} has no control over the behavior of third-party extensions, including how they manage your personal data. Proceed only if you trust the publisher.", &[crate::product::name_long()])
    });
    paragraphs
}

/// `getPublisherLink`: a link when the gallery has a publisher page.
fn publisher_link(publisher: &Publisher) -> String {
    let label = escape_label(&publisher.display_name);
    match publisher.link.as_deref().and_then(gallery_href) {
        Some(link) => format!("[{label}]({link})"),
        None => label,
    }
}

/// The publisher's link, followed by where its name is registered when its trust key has an authority.
fn registered_publisher(publisher: &Publisher) -> String {
    match exthost::stores::split_trust_key(&publisher.key).0 {
        Some(authority) => format!("{} on {}", publisher_link(publisher), escape_label(authority)),
        None => publisher_link(publisher),
    }
}

fn extension_link(extension: &GalleryExtension) -> String {
    let name = if extension.display_name.is_empty() { &extension.name } else { &extension.display_name };
    match gallery_href(&extension.detail_link) {
        Some(link) => format!("[{}]({link})", escape_label(name)),
        None => escape_label(name),
    }
}

/// A gallery link as a markdown href: only http(s), with the parentheses and spaces that would end it encoded, so
/// gallery data cannot add a `command:` link to the dialog.
fn gallery_href(link: &str) -> Option<String> {
    if !(link.starts_with("https://") || link.starts_with("http://")) {
        return None;
    }
    let mut href = String::new();
    for char in link.chars() {
        match char {
            '(' | ')' | '[' | ']' => href.push_str(&format!("%{:02X}", char as u32)),
            char if char.is_whitespace() => href.push_str(&urlencoding(&char.to_string())),
            char => href.push(char),
        }
    }
    Some(href)
}

/// `escapeLabel`: whitespace runs to one space, then markdown syntax, `$(`, `<`, `:`, `.` and `@` escaped.
fn escape_label(label: &str) -> String {
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut escaped = String::new();
    let mut chars = label.chars().peekable();
    while let Some(char) = chars.next() {
        if "\\`*_{}[]()#+-!~<:.@".contains(char) || (char == '$' && chars.peek() == Some(&'(')) {
            escaped.push('\\');
        }
        escaped.push(char);
    }
    escaped
}

fn urlencoding(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => encoded.push(byte as char),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::parse_linked_text;

    fn extension(publisher: &str, display_name: &str, verified: Option<bool>) -> GalleryExtension {
        GalleryExtension {
            id: format!("{publisher}.pack"),
            name: "pack".into(),
            display_name: "Deutsch Language Pack".into(),
            publisher: publisher.into(),
            publisher_display_name: display_name.into(),
            detail_link: format!("https://open-vsx.org/extension/{publisher}/pack"),
            publisher_link: (publisher != "MS-CEINTL").then(|| format!("https://open-vsx.org/namespace/{publisher}")),
            publisher_domain: verified.map(|verified| ("https://example.com".to_owned(), verified)),
            ..GalleryExtension::default()
        }
    }

    #[test]
    fn publisher_trust_reorders_names_and_keeps_links() {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/services/extensionManagement/common/extensionManagementService": {
                "checkTwoTrustedPublishersTitle": "Czy ufasz {1} i {0}?",
                "message1": "Wydawca {1} udostępnia {0}."
            }
        }));
        let first = extension("alpha", "Alpha", None);
        let second = extension("beta", "Beta {0}", None);
        let publishers = [Publisher::of(&first), Publisher::of(&second)];
        assert_eq!(title(&publishers), "Czy ufasz Beta {0} i Alpha?");
        assert_eq!(details(&[&first], &[], &publishers[..1])[0], "Wydawca [Alpha](https://open-vsx.org/namespace/alpha) udostępnia [Deutsch Language Pack](https://open-vsx.org/extension/alpha/pack).");
    }

    #[test]
    fn one_unverified_publisher_names_the_extension_and_the_publisher() {
        let extension = extension("MS-CEINTL", "MS-CEINTL", None);
        let publishers = [Publisher::of(&extension)];
        assert_eq!(title(&publishers), "Do you trust the publisher \"MS-CEINTL\"?");
        assert_eq!(
            details(&[&extension], &[], &publishers),
            [
                "The extension [Deutsch Language Pack](https://open-vsx.org/extension/MS-CEINTL/pack) is published by MS\\-CEINTL. This is the first extension you're installing from this publisher.",
                "$(unverified)&nbsp;MS\\-CEINTL is [**not** verified](https://aka.ms/vscode-verify-publisher).",
                "KnoxCoder has no control over the behavior of third-party extensions, including how they manage your personal data. Proceed only if you trust the publisher.",
            ]
        );
    }

    /// extensionManagementService.ts `multiInstallMessage`: several extensions name the first and the last publisher.
    #[test]
    fn several_extensions_name_their_first_and_last_publisher() {
        let extensions = [extension("alpha", "Alpha", None), extension("beta", "Beta", None), extension("gamma", "Gamma", None)];
        let publishers: Vec<Publisher> = extensions.iter().map(Publisher::of).collect();
        assert_eq!(title(&publishers), "Do you trust the publisher \"Alpha\" and 2 others?");
        let details = details(&extensions.iter().collect::<Vec<_>>(), &[], &publishers);
        assert_eq!(details[0], "This is the first time you're installing extensions from publishers [Alpha](https://open-vsx.org/namespace/alpha) and [Gamma](https://open-vsx.org/namespace/gamma).");
        assert_eq!(details[1], "$(unverified)&nbsp;All publishers are [**not** verified](https://aka.ms/vscode-verify-publisher).");
    }

    #[test]
    fn gallery_links_cannot_add_command_links() {
        assert_eq!(gallery_href("command:workbench.action.quit"), None);
        let href = gallery_href("https://a.example/x)\t[y](command:workbench.action.quit").unwrap();
        assert_eq!(parse_linked_text(&format!("[label]({href})")).len(), 1);
        assert_eq!(href, "https://a.example/x%29%09%5By%5D%28command:workbench.action.quit");
    }

    #[test]
    fn a_pack_with_other_publishers_lists_them_and_their_verification() {
        let mut pack = extension("alpha", "Alpha", Some(true));
        pack.extension_pack = vec!["beta.one".into(), "gamma.two".into()];
        let others = [Publisher::of(&extension("beta", "Beta", Some(false))), Publisher::of(&extension("gamma", "Gamma Inc.", None))];
        let mut publishers = vec![Publisher::of(&pack)];
        publishers.extend(others.iter().cloned());
        assert_eq!(title(&publishers), "Do you trust the publisher \"Alpha\" and 2 others?");
        let details = details(&[&pack], &others, &publishers);
        assert!(details[0].contains("Installing this extension will also install [extensions](command:extension.open?%5B%22alpha.pack%22%2C%22extensionPack%22%5D) published by [Beta](https://open-vsx.org/namespace/beta) and [Gamma Inc\\.](https://open-vsx.org/namespace/gamma)."));
        assert_eq!(details[1], "$(verified-filled)&nbsp;[Alpha](https://open-vsx.org/namespace/alpha) has verified ownership of [$(link-external) example\\.com](https://example.com).");
        assert_eq!(details[2], "$(unverified)&nbsp;[Beta](https://open-vsx.org/namespace/beta) and [Gamma Inc\\.](https://open-vsx.org/namespace/gamma) are [**not** verified](https://aka.ms/vscode-verify-publisher).");
        assert!(details[3].ends_with("Proceed only if you trust the publishers."));
    }

    #[test]
    fn product_trusted_publishers_name_the_publisher_or_its_display_name() {
        let product_trusted = json!(["redhat", "github inc."]);
        assert!(is_publisher_trusted(&extension("RedHat", "Red Hat", None), &product_trusted, &[]));
        assert!(is_publisher_trusted(&extension("github", "GitHub Inc.", None), &product_trusted, &[]));
        assert!(!is_publisher_trusted(&extension("alpha", "Alpha", None), &product_trusted, &[]));
        assert!(!is_publisher_trusted(&extension("alpha", "Alpha", None), &Value::Null, &[]));
        assert!(is_publisher_trusted(&extension("Alpha", "Alpha", None), &Value::Null, &["alpha".into()]));
    }

    /// `extension` from a store the user added on `authority`.
    fn added_store_extension(publisher: &str, authority: &str) -> GalleryExtension {
        GalleryExtension { publisher_authority: Some(authority.into()), ..extension(publisher, publisher, None) }
    }

    #[test]
    fn a_publisher_is_trusted_only_under_its_own_authority() {
        let open_vsx = extension("Foo", "Foo", None);
        let added = added_store_extension("Foo", "gallery.example");
        assert!(is_publisher_trusted(&open_vsx, &Value::Null, &["foo".into()]), "a bare key trusts the product store's publisher");
        assert!(!is_publisher_trusted(&added, &Value::Null, &["foo".into()]), "the product store's publisher is not the added store's of the same name");
        assert!(is_publisher_trusted(&added, &Value::Null, &["gallery.example/foo".into()]));
        assert!(!is_publisher_trusted(&open_vsx, &Value::Null, &["gallery.example/foo".into()]), "the added store's publisher is not the product store's of the same name");
        assert!(!is_publisher_trusted(&added, &json!(["foo"]), &[]), "product.json names the product store's publishers");
        assert!(is_publisher_trusted(&added, &json!(["gallery.example/foo"]), &[]));
    }

    #[test]
    fn a_publisher_of_an_added_store_is_named_with_where_it_is_registered() {
        let extension = added_store_extension("foo", "gallery.example");
        let publishers = [Publisher::of(&extension)];
        assert_eq!(title(&publishers), "Do you trust the publisher \"foo\"?");
        assert_eq!(details(&[&extension], &[], &publishers)[0], "The extension [Deutsch Language Pack](https://open-vsx.org/extension/foo/pack) is published by [foo](https://open-vsx.org/namespace/foo) on gallery\\.example. This is the first extension you're installing from this publisher.");
    }

    #[test]
    fn trusted_publishers_list_by_display_name_with_the_authority_or_the_id() {
        let trusted = json!({
            "gallery.example/foo": { "publisher": "gallery.example/foo", "publisherDisplayName": "foo" },
            "redhat": { "publisher": "redhat", "publisherDisplayName": "Red Hat" },
            "gallery.example/bar": { "publisher": "gallery.example/bar" },
        });
        let row = |key: &str, label: &str, description: &str| TrustedRow { description: description.into(), key: key.into(), label: label.into() };
        assert_eq!(
            trusted_rows(trusted.as_object().unwrap()),
            [row("gallery.example/bar", "bar", "gallery.example"), row("gallery.example/foo", "foo", "gallery.example"), row("redhat", "Red Hat", "redhat")]
        );
    }

    #[gpui::test]
    fn extension_tests_refuse_the_dialog_and_fail_the_install(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let user = std::env::temp_dir().join(format!("code-gpui-trusted-publishers-{}", std::process::id()));
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user, None)));
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            let mut workbench = Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
            workbench.skip_dialogs = true;
            workbench
        });
        let refused = workbench.update(cx, |workbench, cx| workbench.check_trusted_publishers(&[extension("ms-vscode", "ms-vscode", None)], Vec::new(), cx)).unwrap_err();
        assert_eq!(refused.to_string(), "DialogService: refused to show dialog in tests. Contents: Do you trust the publisher \"ms-vscode\"?");
        workbench.read_with(cx, |workbench, _| assert!(workbench.dialogs.is_empty()));
    }
}
