//! cliProcessMain.ts `doRun` with extensionManagementCLI.ts: the extension commands on the profile's user extensions,
//! in the CLI process, without a window. `out` is the CLI's `ConsoleLogger` info output; errors go to stderr.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::bail;
use exthost::extension_management::{UserExtensions, gallery_extension_id};
use exthost::extension_validator::semver_version;
use exthost::stores::{Operation, Stores};
use exthost::scan::ScannedExtension;

use crate::argv::{ParsedArgs, Value};
use crate::extensions_model::CATEGORIES;
use crate::user_data_profile::UserDataProfilesService;

const USE_ID: &str = "Make sure you use the full extension ID, including the publisher, e.g.: ms-dotnettools.csharp";

/// cli.ts `shouldSpawnCliProcess`, without `--add-mcp` and `--telemetry` (AI and telemetry are removed).
pub fn handles(args: &ParsedArgs) -> bool {
    ["install-source", "list-extensions", "install-extension", "uninstall-extension", "update-extensions", "locate-extension"].iter().any(|id| args.flag(id))
}

/// `system` is what `getInstalled` adds to the user extensions: the built-ins.
pub fn run(args: &ParsedArgs, user_data: &Path, working_dir: &Path, system: &[ScannedExtension], out: &mut dyn Write) -> anyhow::Result<()> {
    let extensions_folder = args.non_empty_string("extensions-dir").map_or_else(|| crate::portable::extensions_folder(user_data), PathBuf::from);
    let profiles = UserDataProfilesService::load(user_data, &extensions_folder).profiles;
    let profile = match args.string("profile") {
        Some(name) => match profiles.profiles().into_iter().find(|profile| profile.name == name) {
            Some(profile) => profile,
            None => bail!("Profile '{name}' not found."),
        },
        None => profiles.default_profile().clone(),
    };
    let user = UserExtensions { global_storage: Some(user_data.join("User/globalStorage")), extensions_file: profile.extensions_resource, profiles_home: Some(profiles.profiles_home.clone()), ..UserExtensions::new(extensions_folder, &crate::VERSION) };
    let list = |id: &str| match args.values.get(id) {
        Some(Value::List(values)) => values.clone(),
        _ => Vec::new(),
    };
    // cliProcessMain.ts reads the default profile's settings whatever `--profile` is.
    let default_settings = default_profile_settings(&profiles.default_profile().settings_resource);
    let installer = Installer {
        user: &user,
        system,
        stores: stores(&default_settings),
        downloads: user_data.join("CachedExtensionVSIXs"),
        verify_signature: verify_signature(&default_settings),
    };
    if args.flag("list-extensions") {
        return list_extensions(&user, args.flag("show-versions"), args.string("category"), out);
    }
    if args.flag("install-extension") {
        return installer.install_extensions(&list("install-extension"), working_dir, args.flag("pre-release"), args.flag("force"), out);
    }
    if args.flag("uninstall-extension") {
        return uninstall_extensions(&user, system, &list("uninstall-extension"), working_dir, args.flag("force"), out);
    }
    if args.flag("update-extensions") {
        return installer.update_extensions(out);
    }
    if args.flag("locate-extension") {
        return locate_extensions(&user, system, &list("locate-extension"), out);
    }
    // `--install-source` alone: the CLI process starts and does nothing.
    Ok(())
}

fn default_profile_settings(settings_file: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(settings_file).unwrap_or_default();
    config::json::parse(&text, &mut Vec::new(), Default::default()).unwrap_or_default()
}

/// extensionManagementService.ts `downloadExtension`: `extensions.verifySignature` unless it is not a boolean.
fn verify_signature(settings: &serde_json::Value) -> bool {
    settings.get("extensions.verifySignature").and_then(serde_json::Value::as_bool).unwrap_or(true)
}

/// The stores of the default profile's settings, the setting's default and the policies, as cliProcessMain.ts reads
/// them through its policy service.
fn stores(settings: &serde_json::Value) -> Stores {
    let registry = config::registry::Registry::core();
    let policy = config::policy::policy_model(&registry, &crate::policy::read_native_policies(&registry, &crate::policy::BUNDLE_IDENTIFIERS));
    stores_of(settings, &registry, &policy)
}

fn stores_of(settings: &serde_json::Value, registry: &config::registry::Registry, policy: &config::model::ConfigurationModel) -> Stores {
    let product = registry.property(exthost::stores::SETTING).map(|property| &property.schema["default"]);
    let policy_stores = policy.get_value(Some(exthost::stores::SETTING));
    let policy_url = policy.get_value(Some(exthost::stores::SERVICE_URL_SETTING));
    let non_empty = |url: &str| !url.trim().is_empty();
    let service_url = match policy_url.as_ref().and_then(serde_json::Value::as_str).filter(|url| non_empty(url)) {
        Some(url) => Some((url, true)),
        None => settings.get(exthost::stores::SERVICE_URL_SETTING).and_then(serde_json::Value::as_str).filter(|url| non_empty(url)).map(|url| (url, false)),
    };
    let store_settings = exthost::stores::StoreSettings { product, user: settings.get(exthost::stores::SETTING), policy: policy_stores.as_ref(), service_url };
    Stores::from_settings(&store_settings, &crate::VERSION).0
}

fn list_extensions(user: &UserExtensions, show_versions: bool, category: Option<&str>, out: &mut dyn Write) -> anyhow::Result<()> {
    let mut extensions = user.scan()?;
    match category {
        Some("") => {
            writeln!(out, "Possible Categories: ")?;
            for category in CATEGORIES {
                writeln!(out, "{}", category.to_lowercase())?;
            }
            return Ok(());
        }
        Some(category) if !CATEGORIES.iter().any(|known| known.eq_ignore_ascii_case(category)) => {
            writeln!(out, "Invalid category please enter a valid category. To list valid categories run --category without a category specified")?;
            return Ok(());
        }
        Some(category) => extensions.retain(|extension| extension.description["categories"].as_array().is_some_and(|categories| categories.iter().any(|known| known.as_str().is_some_and(|known| known.eq_ignore_ascii_case(category))))),
        None => {}
    }
    let mut ids: Vec<(String, &str)> = extensions.iter().map(|extension| (extension.id.to_lowercase(), version(extension))).collect();
    ids.sort();
    for (id, version) in ids {
        writeln!(out, "{}", if show_versions { format!("{id}@{version}") } else { id })?;
    }
    Ok(())
}

struct Installer<'a> {
    user: &'a UserExtensions,
    system: &'a [ScannedExtension],
    stores: Stores,
    downloads: PathBuf,
    verify_signature: bool,
}

impl Installer<'_> {
    /// `installExtensions`: VSIX files first, then gallery ids; a failure is logged and the rest still install.
    fn install_extensions(&self, inputs: &[String], working_dir: &Path, pre_release: bool, force: bool, out: &mut dyn Write) -> anyhow::Result<()> {
        writeln!(out, "Installing extensions...")?;
        let installed = self.user.scan()?;
        let mut failed = Vec::new();
        for vsix in inputs.iter().filter(|input| is_vsix(input)) {
            if let Err(error) = self.install_vsix(&working_dir.join(vsix), force, &installed, out) {
                eprintln!("{error:#}");
                failed.push(working_dir.join(vsix).display().to_string());
            }
        }
        for input in inputs.iter().filter(|input| !is_vsix(input)) {
            if let Err(error) = self.install_gallery(input, pre_release, force, &installed, out) {
                eprintln!("{error:#}");
                failed.push(crate::workbench::extension_management::id_and_version(input).0);
            }
        }
        if !failed.is_empty() {
            bail!("Failed Installing Extensions: {}", failed.join(", "));
        }
        Ok(())
    }

    /// `installVSIX` with `validateVSIX`: a newer installed version stays unless `--force`.
    fn install_vsix(&self, vsix: &Path, force: bool, installed: &[ScannedExtension], out: &mut dyn Write) -> anyhow::Result<()> {
        let manifest = exthost::extension_management::vsix_manifest(vsix)?;
        let id = gallery_extension_id(&manifest);
        let new_version = manifest["version"].as_str().unwrap_or_default();
        if let Some(existing) = installed.iter().find(|extension| extension.id.eq_ignore_ascii_case(&id))
            && !force
            && semver_version(version(existing)) > semver_version(new_version)
        {
            writeln!(out, "A newer version of extension '{}' v{} is already installed. Use '--force' option to downgrade to older version.", existing.id.to_lowercase(), version(existing))?;
            return Ok(());
        }
        let dependencies = string_list(&manifest["extensionDependencies"]);
        let pack = string_list(&manifest["extensionPack"]);
        // A VSIX installs without the dependencies and pack members the gallery cannot give.
        if let Err(error) = self.install_dependencies_and_packs(None, &id, &dependencies, &pack, false) {
            eprintln!("Cannot install dependencies and packed extensions of extension: {id} {error:#}");
        }
        self.user.install_vsix(vsix)?;
        writeln!(out, "Extension '{}' was successfully installed.", vsix.file_name().unwrap_or_default().to_string_lossy())?;
        Ok(())
    }

    /// `installGalleryExtensions` for one `id[@version]`.
    fn install_gallery(&self, input: &str, pre_release: bool, force: bool, installed: &[ScannedExtension], out: &mut dyn Write) -> anyhow::Result<()> {
        let (id, version_arg) = crate::workbench::extension_management::id_and_version(input);
        let pre_release = pre_release || version_arg.as_deref() == Some("prerelease");
        let version_arg = version_arg.filter(|version| version != "prerelease");
        let existing = installed.iter().find(|extension| extension.id.eq_ignore_ascii_case(&id));
        if let Some(existing) = existing {
            if !force && version_arg.is_none() {
                writeln!(out, "Extension '{id}' v{} is already installed. Use '--force' option to update to latest version or provide '@<version>' to install a specific version, for example: '{id}@1.2.3'.", version(existing))?;
                return Ok(());
            }
            if let Some(wanted) = version_arg.as_deref().filter(|wanted| *wanted == version(existing)) {
                writeln!(out, "Extension '{id}@{wanted}' is already installed.")?;
                return Ok(());
            }
        }
        let store = self.stores.install_store(&id, existing, None)?;
        let extension = self.stores.installable_extension(&id, version_arg.as_deref(), pre_release, store.as_deref()).map_err(|error| anyhow::anyhow!("{error:#}\n{USE_ID}"))?;
        let named = version_arg.as_deref().map_or_else(|| id.clone(), |version| format!("{id}@{version}"));
        if let Some(existing) = existing {
            if extension.version == version(existing) {
                writeln!(out, "Extension '{named}' is already installed.")?;
                return Ok(());
            }
            writeln!(out, "Updating the extension '{id}' to the version {}", extension.version)?;
        }
        match &version_arg {
            Some(version) => writeln!(out, "Installing extension '{id}' v{version}...")?,
            None => writeln!(out, "Installing extension '{id}'...")?,
        }
        let operation = if existing.is_some() { Operation::Update } else { Operation::Install };
        let vsix = self.stores.download(&extension, operation, &self.downloads, self.verify_signature)?;
        self.install_dependencies_and_packs(Some(&extension.store), &extension.id, &extension.dependencies, &extension.extension_pack, pre_release)?;
        let local = self.user.install_gallery(&vsix, &extension).map_err(|error| anyhow::anyhow!("Error while installing extension {id}: {error:#}"))?;
        writeln!(out, "Extension '{id}' v{} was successfully installed.", version(&local))?;
        Ok(())
    }

    /// `installExtensions` with `getAllDepsAndPackExtensions`: what `id` brings along installs before it.
    fn install_dependencies_and_packs(&self, store: Option<&str>, id: &str, dependencies: &[String], pack: &[String], pre_release: bool) -> anyhow::Result<()> {
        let installed: Vec<ScannedExtension> = self.system.iter().cloned().chain(self.user.scan()?).collect();
        let mut verified = Vec::new();
        for extension in self.stores.dependencies_and_packs(store, id, dependencies, pack, &installed, pre_release)? {
            let vsix = self.stores.download(&extension, Operation::Install, &self.downloads, self.verify_signature)?;
            verified.push((extension, vsix));
        }
        for (extension, vsix) in verified {
            self.user.install_gallery(&vsix, &extension).map_err(|error| anyhow::anyhow!("Error while installing extension {}: {error:#}", extension.id))?;
        }
        Ok(())
    }

    /// `updateExtensions`: the store extensions with a newer compatible version in their store; a failed update is
    /// logged.
    fn update_extensions(&self, out: &mut dyn Write) -> anyhow::Result<()> {
        let installed: Vec<ScannedExtension> = self.user.scan()?.into_iter().filter(|extension| extension.description["uuid"].is_string() || extension.description[exthost::stores::STORE_KEY].is_string()).collect();
        let queries: Vec<_> = installed.iter().map(exthost::stores::update_query).collect();
        let mut updates = Vec::new();
        for latest in self.stores.updates(&queries)? {
            let old = installed.iter().find(|extension| extension.id.eq_ignore_ascii_case(&latest.id));
            if old.is_some_and(|old| semver_version(&latest.version) > semver_version(version(old))) {
                updates.push(latest);
            }
        }
        if updates.is_empty() {
            writeln!(out, "No extension to update")?;
            return Ok(());
        }
        writeln!(out, "Updating extensions: {}", updates.iter().map(|update| update.id.as_str()).collect::<Vec<_>>().join(", "))?;
        for update in updates {
            let updated = self.stores.download(&update, Operation::Update, &self.downloads, self.verify_signature).and_then(|vsix| {
                self.install_dependencies_and_packs(Some(&update.store), &update.id, &update.dependencies, &update.extension_pack, false)?;
                self.user.install_gallery(&vsix, &update)
            });
            match updated {
                Ok(local) => writeln!(out, "Extension '{}' v{} was successfully updated.", update.id, version(&local))?,
                Err(error) => eprintln!("Error while updating extension {}: {error:#}", update.id),
            }
        }
        Ok(())
    }
}

/// `uninstallExtensions`: a VSIX names the extension its manifest has. A built-in, or a missing id, ends the command.
fn uninstall_extensions(user: &UserExtensions, system: &[ScannedExtension], inputs: &[String], working_dir: &Path, force: bool, out: &mut dyn Write) -> anyhow::Result<()> {
    for input in inputs {
        let id = match is_vsix(input) {
            true => gallery_extension_id(&exthost::extension_management::vsix_manifest(&working_dir.join(input))?),
            false => input.clone(),
        };
        let user_matches: Vec<ScannedExtension> = user.scan()?.into_iter().filter(|extension| extension.id.eq_ignore_ascii_case(&id)).collect();
        let is_system = system.iter().any(|extension| extension.id.eq_ignore_ascii_case(&id));
        if user_matches.is_empty() && !is_system {
            bail!("Extension '{id}' is not installed.\n{USE_ID}");
        }
        if is_system {
            writeln!(out, "Extension '{id}' is a Built-in extension and cannot be uninstalled")?;
            return Ok(());
        }
        if !force && user_matches.iter().any(|extension| extension.description["isBuiltin"] == true) {
            writeln!(out, "Extension '{id}' is marked as a Built-in extension by user. Please use '--force' option to uninstall it.")?;
            return Ok(());
        }
        writeln!(out, "Uninstalling {id}...")?;
        user.uninstall(&id)?;
        writeln!(out, "Extension '{id}' was successfully uninstalled!")?;
    }
    Ok(())
}

/// `locateExtension`: the folder of each installed extension, built-in or not, whose id is one of `ids`.
fn locate_extensions(user: &UserExtensions, system: &[ScannedExtension], ids: &[String], out: &mut dyn Write) -> anyhow::Result<()> {
    let installed: Vec<ScannedExtension> = system.iter().cloned().chain(user.scan()?).collect();
    for id in ids {
        for extension in installed.iter().filter(|extension| extension.id.to_lowercase() == *id) {
            writeln!(out, "{}", extension.location.display())?;
        }
    }
    Ok(())
}

/// cliProcessMain.ts `asExtensionIdOrVSIX`.
fn is_vsix(input: &str) -> bool {
    input.to_lowercase().ends_with(".vsix")
}

pub(crate) fn string_list(value: &serde_json::Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|item| item.as_str().map(Into::into)).collect()
}

fn version(extension: &ScannedExtension) -> &str {
    extension.description["version"].as_str().unwrap_or_default()
}

#[cfg(test)]
mod tests;
