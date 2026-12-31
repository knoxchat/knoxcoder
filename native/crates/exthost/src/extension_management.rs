//! The user extensions folder: `extensions.json` as extensionsProfileScannerService.ts keeps it, the `.obsolete`
//! list and `.vsctmp` folders of extensionManagementService.ts `ExtensionsScanner`, and the install and uninstall
//! tasks of a VSIX (`InstallExtensionInProfileTask`, `UninstallExtensionInProfileTask`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};

use config::registry::Registry;

use crate::extension_validator::{is_engine_valid, semver_version, validate_extension_manifest};
use crate::stores::{GalleryExtension, STORE_KEY, StoreKind, extension_key, is_folder_name};
use crate::main_thread_configuration::changed_args;
use crate::scan::{ScannedExtension, file_uri, scan_extension};
use crate::session::Session;
use crate::settings_file_system::{schema_changes, schema_contents};
use crate::targz::Package;
use crate::zed_manifest;
use crate::zip::Archive;

/// `DELETED_FOLDER_POSTFIX`.
const DELETED_FOLDER_POSTFIX: &str = ".vsctmp";

pub struct UserExtensions {
    pub folder: PathBuf,
    /// The current profile's `extensions.json`: `<folder>/extensions.json` in the default profile.
    pub extensions_file: PathBuf,
    /// `User/profiles`, whose profiles' `extensions.json` keep an uninstalled extension's folder in use.
    pub profiles_home: Option<PathBuf>,
    pub product_version: String,
    /// `User/globalStorage`, whose `zed.<id>` folder is a Zed extension's work directory.
    pub global_storage: Option<PathBuf>,
}

impl UserExtensions {
    /// The default profile's extensions in `folder`, with no other profiles.
    pub fn new(folder: PathBuf, product_version: &str) -> UserExtensions {
        UserExtensions { extensions_file: folder.join("extensions.json"), folder, global_storage: None, profiles_home: None, product_version: product_version.into() }
    }

    pub fn clone_for_profile(&self) -> UserExtensions {
        UserExtensions {
            extensions_file: self.extensions_file.clone(),
            folder: self.folder.clone(),
            global_storage: self.global_storage.clone(),
            profiles_home: self.profiles_home.clone(),
            product_version: self.product_version.clone(),
        }
    }

    /// `scanUserExtensions` without invalid extensions: the profile's entries, with the default profile's application
    /// scoped ones in another profile (`scanExtensionsFromProfile`), one per id as `dedupExtensions` picks it.
    /// An extension that fails validation is left out with its reason on stderr, as the scanner logs it.
    pub fn scan(&self) -> anyhow::Result<Vec<ScannedExtension>> {
        let mut entries = self.profile()?;
        let default_file = self.default_profile_file();
        if self.extensions_file != default_file {
            entries.retain(|entry| !is_application_scoped(entry));
            entries.extend(self.read_profile(&default_file)?.into_iter().filter(|entry| entry["metadata"]["isBuiltin"] == true || is_application_scoped(entry)));
        }
        let mut extensions: Vec<ScannedExtension> = Vec::new();
        for entry in entries {
            let location = self.entry_location(&entry);
            let extension = match self.scan_valid(&location, &entry["metadata"]) {
                Ok(extension) => extension,
                Err(error) => {
                    eprintln!("[extensions] skipping {}: {error:#}", location.display());
                    continue;
                }
            };
            match extensions.iter().position(|other| other.id.eq_ignore_ascii_case(&extension.id)) {
                Some(index) if replaces(&extensions[index], &extension) => extensions[index] = extension,
                Some(_) => {}
                None => extensions.push(extension),
            }
        }
        Ok(extensions)
    }

    /// `install(vsix)`: checks the engine, extracts into `<publisher>.<name>-<version>` and adds it to the profile,
    /// replacing other versions. Returns the installed extension as the host gets it.
    pub fn install_vsix(&self, vsix: &Path) -> anyhow::Result<ScannedExtension> {
        let (archive, manifest) = read_vsix(vsix)?;
        self.install(&manifest, None, |temp| archive.extract("extension", temp))
    }

    /// An extension folder of another editor (port feature, the settings import): copied as a VSIX is extracted,
    /// without that editor's `__metadata`.
    pub fn install_folder(&self, folder: &Path) -> anyhow::Result<ScannedExtension> {
        let manifest_file = folder.join("package.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_file).with_context(|| format!("reading {}", manifest_file.display()))?)?;
        manifest.as_object_mut().context("package.json is not an object")?.remove("__metadata");
        self.install(&manifest, None, |temp| {
            copy_folder(folder, temp)?;
            Ok(std::fs::write(temp.join("package.json"), serde_json::to_vec(&manifest)?)?)
        })
    }

    /// `InstallGalleryExtensionTask`: the downloaded package of `gallery` (a VSIX, or a Zed package), which must be the
    /// extension and version it names. The same version already installed only gets the store's metadata.
    pub fn install_gallery(&self, package: &Path, gallery: &GalleryExtension) -> anyhow::Result<ScannedExtension> {
        match gallery.store_kind {
            StoreKind::Static => {
                let (archive, manifest) = crate::stores::static_registry::checked_archive(
                    std::fs::read(package)?,
                    gallery,
                )?;
                self.install(&manifest, Some(gallery), |temp| {
                    archive.extract("extension", temp)?;
                    let extracted: Value =
                        serde_json::from_slice(&std::fs::read(temp.join("package.json"))?)?;
                    anyhow::ensure!(extracted == manifest, "Conflicting package manifests");
                    Ok(())
                })
            }
            StoreKind::VsCode => {
                let (archive, manifest) = read_vsix(package)?;
                self.install(&manifest, Some(gallery), |temp| archive.extract("extension", temp))
            }
            StoreKind::Zed => {
                let package = Package::open(&std::fs::read(package).with_context(|| format!("reading {}", package.display()))?)?;
                package.check_extension()?;
                let text = package.file(zed_manifest::FILE_NAME).context("extension.toml not found in the package")?;
                let manifest = zed_manifest::description(&zed_manifest::parse(&String::from_utf8_lossy(text))?)?;
                self.install(&manifest, Some(gallery), |temp| {
                    package.extract(temp)?;
                    if !zed_manifest::is_package(temp) || std::fs::read(temp.join(zed_manifest::FILE_NAME))? != text {
                        bail!("The Zed package has conflicting manifests.");
                    }
                    Ok(())
                })
            }
        }
    }

    /// `fill` writes the extension's files into the temporary folder that becomes its location.
    fn install(&self, manifest: &Value, gallery: Option<&GalleryExtension>, fill: impl FnOnce(&Path) -> anyhow::Result<()>) -> anyhow::Result<ScannedExtension> {
        crate::scan::validate_wasm_entry(manifest)?;
        crate::stores::static_registry::check_engine(manifest, &self.product_version)?;
        let id = gallery_extension_id(manifest);
        let version = manifest["version"].as_str().unwrap_or_default();
        if let Some(gallery) = gallery
            && (!gallery.id.eq_ignore_ascii_case(&id) || gallery.version != version)
        {
            bail!("Cannot install '{}' extension because of manifest mismatch with Marketplace", gallery.id);
        }
        if manifest["engines"].get("rscode").is_some() {
            validate_extension_manifest(&self.product_version, None, manifest, false).map_err(anyhow::Error::msg)?;
        }
        if let Some(engine) = manifest["engines"]["vscode"].as_str().filter(|engine| !engine.is_empty())
            && !is_engine_valid(engine, &self.product_version, None)
        {
            bail!("Unable to install extension '{id}' as it is not compatible with {} '{}'.", crate::product_name(), self.product_version);
        }
        let mut key = gallery.map_or_else(|| format!("{id}-{version}"), extension_key);
        // Activate a fresh verified directory only after extraction succeeds. Other profiles may
        // still reference the same id/version from a different source or a local VSIX.
        if gallery.is_some_and(|g| g.store_kind == StoreKind::Static) {
            key.push_str(&format!("-registry-{}", unique_suffix()));
        }
        // The folder name comes from the VSIX: a `/` or `..` in `name` or `version` would reach outside the folder.
        if !is_folder_name(&key) {
            bail!("VSIX invalid: '{key}' is not a valid extension folder name.");
        }
        // `installExtensions`: an application scoped extension installs into the default profile, so the one it
        // replaces is the default profile's application scoped entry before the profile's own.
        let default_file = self.default_profile_file();
        let defaults = self.read_profile(&default_file)?;
        let profile = self.profile()?;
        let same_id = |entry: &&Value| entry_id(entry).eq_ignore_ascii_case(&id);
        let existing = defaults.iter().filter(|entry| is_application_scoped(entry)).find(same_id).or_else(|| profile.iter().find(same_id));
        let application_scoped = is_language_pack(manifest) || existing.is_some_and(|existing| is_application_scoped(existing) || existing["metadata"]["isBuiltin"] == true);

        let mut metadata = Map::new();
        if let Some(existing) = existing {
            for key in ["isApplicationScoped", "isMachineScoped", "isBuiltin", "pinned"] {
                metadata.insert(key.into(), json!(existing["metadata"][key] == true));
            }
        }
        if application_scoped {
            metadata.insert("isApplicationScoped".into(), json!(true));
        }
        metadata.insert("installedTimestamp".into(), json!(now_millis()));
        metadata.insert("source".into(), json!(if gallery.is_some() { "gallery" } else { "vsix" }));
        let location = self.folder.join(&key);
        match gallery {
            None => {
                // Installing a VSIX always replaces the folder of the same version, installed or marked as removed.
                self.unset_for_removal(&key)?;
                if location.exists() {
                    delete_folder(&location).with_context(|| format!("Please restart {} before reinstalling {}.", crate::product_name(), display_name(manifest)))?;
                }
                self.extract(fill, &location)?;
            }
            Some(gallery) => {
                let has_pre_release = existing.is_some_and(|existing| existing["metadata"]["hasPreReleaseVersion"] == true);
                let pre_release = existing.is_some_and(|existing| existing["metadata"]["preRelease"] == true);
                for (key, value) in [("id", &gallery.uuid), ("publisherId", &gallery.publisher_id)] {
                    if !value.is_empty() {
                        metadata.insert(key.into(), json!(value));
                    }
                }
                metadata.insert("publisherDisplayName".into(), json!(gallery.publisher_display_name));
                if !gallery.store.is_empty() {
                    metadata.insert(STORE_KEY.into(), json!(gallery.store));
                }
                if gallery.store_kind == StoreKind::Static {
                    metadata.insert("registrySource".into(), json!(gallery.publisher_authority.as_ref().context("Missing registry identity")?));
                }
                metadata.insert("targetPlatform".into(), json!(gallery.target_platform));
                metadata.insert("updated".into(), json!(existing.is_some()));
                metadata.insert("private".into(), json!(gallery.private));
                metadata.insert("isPreReleaseVersion".into(), json!(gallery.is_pre_release_version));
                metadata.insert("hasPreReleaseVersion".into(), json!(has_pre_release || gallery.is_pre_release_version));
                metadata.insert("preRelease".into(), json!(gallery.is_pre_release_version || pre_release));
                // A version marked as removed comes back as it is (`unsetIfRemoved`); else it is extracted.
                let was_removed = self.removed()?.contains_key(&key);
                let installed = existing.is_some_and(|existing| existing["version"] == version);
                // An obsolete folder no longer has a profile recording its source. Re-extract unsigned packages.
                let zed = gallery.store_kind == StoreKind::Zed || zed_manifest::is_package(&location);
                let registry = gallery.store_kind == StoreKind::Static;
                if location.exists() && self.entries_in_profiles().iter().any(|entry| {
                    self.entry_location(entry) == location && ((zed && entry["metadata"][STORE_KEY] != gallery.store)
                        || entry["metadata"].get("registrySource") != metadata.get("registrySource"))
                }) {
                    bail!("Cannot replace '{id}' while another store supplies this version in a profile.");
                }
                self.unset_for_removal(&key)?;
                if !(was_removed && !zed && !registry || installed)
                    || !is_extension_folder(&location)
                {
                    if location.exists() {
                        delete_folder(&location)?;
                    }
                    self.extract(fill, &location)?;
                }
            }
        }
        let file = if application_scoped { &default_file } else { &self.extensions_file };
        let metadata = Value::Object(metadata);
        self.add_to_profile(file, &id, version, &location, metadata.clone())?;
        self.scan_valid(&location, &metadata)
    }

    /// `UninstallExtensionInProfileTask`, then the folder is marked for removal as no profile has it
    /// (ExtensionsWatcher `deleteExtensions`); the next start deletes it.
    /// An application scoped extension leaves the default profile, so every profile.
    pub fn uninstall(&self, id: &str) -> anyhow::Result<()> {
        let default_file = self.default_profile_file();
        let application_scoped = self.read_profile(&default_file)?.iter().any(|entry| is_application_scoped(entry) && entry_id(entry).eq_ignore_ascii_case(id));
        let file = if application_scoped { &default_file } else { &self.extensions_file };
        let mut profile = self.read_profile(file)?;
        let removed: Vec<Value> = profile.extract_if(.., |entry| entry_id(entry).eq_ignore_ascii_case(id)).collect();
        if removed.is_empty() {
            bail!("Extension '{id}' is not installed.");
        }
        self.write_profile(file, &profile)?;
        self.set_for_removal(&removed)?;
        let zed_package = removed.iter().any(|entry| zed_manifest::is_package(&self.entry_location(entry)));
        if zed_package && is_folder_name(id) && let Some(global_storage) = &self.global_storage {
            let listed = self.entries_in_profiles().iter().any(|entry| entry_id(entry).eq_ignore_ascii_case(id));
            if !listed {
                let _ = std::fs::remove_dir_all(global_storage.join(id.to_lowercase()));
            }
        }
        Ok(())
    }

    /// `toggleApplicationScope` from this profile: an application scoped extension stays in the default profile and
    /// this one only; another one joins the default profile as application scoped (`copyExtension`).
    pub fn toggle_application_scope(&self, id: &str) -> anyhow::Result<()> {
        let default_file = self.default_profile_file();
        let mut defaults = self.read_profile(&default_file)?;
        if let Some(entry) = defaults.iter_mut().find(|entry| is_application_scoped(entry) && entry_id(entry).eq_ignore_ascii_case(id)) {
            entry["metadata"]["isApplicationScoped"] = json!(false);
            let entry = entry.clone();
            self.write_profile(&default_file, &defaults)?;
            if self.extensions_file != default_file {
                self.copy_to_profile(&self.extensions_file, &entry, false)?;
            }
            return Ok(());
        }
        let profile = self.profile()?;
        let entry = profile.iter().find(|entry| entry_id(entry).eq_ignore_ascii_case(id)).with_context(|| format!("Extension '{id}' is not installed."))?;
        self.copy_to_profile(&default_file, entry, true)
    }

    /// `copyExtension`: the entry joins the profile `file` with the metadata of the entry it replaces, its own and
    /// `isApplicationScoped`.
    fn copy_to_profile(&self, file: &Path, entry: &Value, application_scoped: bool) -> anyhow::Result<()> {
        let id = entry_id(entry);
        let target = self.read_profile(file)?.into_iter().find(|target| entry_id(target).eq_ignore_ascii_case(id));
        let mut metadata = target.and_then(|target| target["metadata"].as_object().cloned()).unwrap_or_default();
        metadata.extend(entry["metadata"].as_object().cloned().unwrap_or_default());
        metadata.insert("isApplicationScoped".into(), json!(application_scoped));
        self.add_to_profile(file, id, entry["version"].as_str().unwrap_or_default(), &self.entry_location(entry), Value::Object(metadata))
    }

    /// `ExtensionsScanner.cleanUp` at startup: deletes `.vsctmp` folders and the folders marked as removed.
    pub fn clean_up(&self) -> anyhow::Result<()> {
        let Ok(children) = std::fs::read_dir(&self.folder) else { return Ok(()) };
        for child in children.flatten() {
            if child.file_name().to_string_lossy().ends_with(DELETED_FOLDER_POSTFIX) && child.path().is_dir() {
                let _ = std::fs::remove_dir_all(child.path());
            }
        }
        let removed = self.removed()?;
        let in_use = self.locations_in_profiles();
        for key in removed.keys() {
            let location = self.folder.join(key);
            // Only folders the installer wrote (with `installedTimestamp`) are deleted.
            let installed = scan_extension(&location, false).is_ok_and(|extension| extension.description["__metadata"]["installedTimestamp"].is_number());
            if installed && delete_folder(&location).is_ok() {
                self.unset_for_removal(key)?;
                continue;
            }
            // Older versions wrote `<id>-<version>` even when the gallery folder had a platform suffix.
            // Match the manifest as well as the prefix, and leave anything another profile still uses alone.
            let Some((id, version)) = key.rsplit_once('-') else { continue };
            if version.is_empty() || !version.as_bytes()[0].is_ascii_digit() { continue }
            let candidates: Vec<PathBuf> = std::fs::read_dir(&self.folder).into_iter().flatten().flatten()
                .map(|child| child.path())
                .filter(|path| path.is_dir() && path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&format!("{key}-"))))
                .filter(|path| scan_extension(path, false).is_ok_and(|extension| {
                    extension.id.eq_ignore_ascii_case(id)
                        && extension.description["version"].as_str() == Some(version)
                        && extension.description["__metadata"]["installedTimestamp"].is_number()
                }))
                .collect();
            if candidates.iter().any(|path| in_use.contains(path)) { continue }
            let mut deleted = true;
            for candidate in candidates {
                if delete_folder(&candidate).is_err() { deleted = false; }
            }
            if deleted { self.unset_for_removal(key)?; }
        }
        Ok(())
    }

    /// The profile's entries; without `extensions.json` the default profile adds the folder's extensions first
    /// (`doInitializeDefaultProfileExtensions`), another profile starts empty.
    fn profile(&self) -> anyhow::Result<Vec<Value>> {
        self.read_profile(&self.extensions_file)
    }

    fn read_profile(&self, file: &Path) -> anyhow::Result<Vec<Value>> {
        match std::fs::read_to_string(file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && file != self.default_profile_file() => Ok(Vec::new()),
            Ok(text) if text.trim().is_empty() => Ok(Vec::new()),
            Ok(text) => match serde_json::from_str(&text)? {
                Value::Array(entries) => Ok(entries),
                _ => bail!("Invalid extensions content in {}", file.display()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => self.initialize_profile(),
            Err(error) => Err(error.into()),
        }
    }

    fn initialize_profile(&self) -> anyhow::Result<Vec<Value>> {
        let removed = self.removed()?;
        let mut entries = Vec::new();
        for child in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = child.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || removed.contains_key(&name) || !is_extension_folder(&child.path()) {
                continue;
            }
            let Ok(extension) = scan_extension(&child.path(), false) else { continue };
            let version = extension.description["version"].as_str().unwrap_or_default().to_owned();
            let metadata = extension.description.get("__metadata").cloned().unwrap_or(Value::Null);
            entries.push(profile_entry(&extension.id.to_lowercase(), &version, &child.path(), metadata));
        }
        if self.folder.is_dir() {
            self.write_profile(&self.default_profile_file(), &entries)?;
        }
        Ok(entries)
    }

    /// `addExtensionsToProfile`: other versions of the id leave the profile and are marked for removal.
    fn add_to_profile(&self, file: &Path, id: &str, version: &str, location: &Path, metadata: Value) -> anyhow::Result<()> {
        let mut profile = self.read_profile(file)?;
        let replaced: Vec<Value> = profile.extract_if(.., |entry| entry_id(entry).eq_ignore_ascii_case(id)).collect();
        profile.push(profile_entry(id, version, location, metadata));
        self.write_profile(file, &profile)?;
        let other_versions: Vec<Value> = replaced.into_iter().filter(|entry| self.entry_location(entry) != location).collect();
        self.set_for_removal(&other_versions)
    }

    fn write_profile(&self, file: &Path, entries: &[Value]) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.folder)?;
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(std::fs::write(file, serde_json::to_string(entries)?)?)
    }

    /// The default profile's `extensions.json`, which also lists the application scoped extensions of every profile.
    fn default_profile_file(&self) -> PathBuf {
        self.folder.join("extensions.json")
    }

    fn entry_location(&self, entry: &Value) -> PathBuf {
        match entry["relativeLocation"].as_str() {
            Some(relative) if !relative.is_empty() => self.folder.join(relative),
            _ => PathBuf::from(config::uri::json_fs_path(&entry["location"])),
        }
    }

    /// A user extension as `toExtensionDescription` makes it, after `validateExtensionManifest`.
    fn scan_valid(&self, location: &Path, profile_metadata: &Value) -> anyhow::Result<ScannedExtension> {
        let mut extension = scan_extension(location, false)?;
        crate::stores::static_registry::check_engine(&extension.description, &self.product_version)?;
        let description = Arc::make_mut(&mut extension.description).as_object_mut().expect("package.json is an object");
        description.remove("registrySource");
        let mut metadata = description.remove("__metadata").unwrap_or(json!({}));
        if let (Some(metadata), Some(profile)) = (metadata.as_object_mut(), profile_metadata.as_object()) {
            metadata.extend(profile.clone());
        }
        if let Err(error) = validate_extension_manifest(&self.product_version, None, &extension.description, false) {
            bail!("{error}");
        }
        let description = Arc::make_mut(&mut extension.description);
        if let Some(uuid) = metadata["id"].as_str() {
            description["uuid"] = json!(uuid);
            description["identifier"]["uuid"] = json!(uuid);
        }
        if let Some(name) = metadata["publisherDisplayName"].as_str() {
            description["publisherDisplayName"] = json!(name);
        }
        if let Some(platform) = metadata["targetPlatform"].as_str() {
            description["targetPlatform"] = json!(platform);
        }
        if let Some(source) = profile_metadata["registrySource"].as_str() {
            description["registrySource"] = json!(source);
        }
        if let Some(store) = metadata[STORE_KEY].as_str() {
            description[STORE_KEY] = json!(store);
        }
        description["isBuiltin"] = json!(metadata["isBuiltin"] == true);
        description["isUserBuiltin"] = json!(metadata["isBuiltin"] == true);
        description["isApplicationScoped"] = json!(metadata["isApplicationScoped"] == true);
        description["preRelease"] = json!(metadata["preRelease"] == true);
        Ok(extension)
    }

    /// `extractUserExtension`: into a `.<id>` folder first, `__metadata` written, then renamed into place. A Zed
    /// package keeps `__metadata` in `__metadata.json`, as it has no package.json.
    fn extract(&self, fill: impl FnOnce(&Path) -> anyhow::Result<()>, location: &Path) -> anyhow::Result<()> {
        let temp = self.folder.join(format!(".{}", unique_suffix()));
        std::fs::create_dir_all(&temp)?;
        let extracted = fill(&temp).and_then(|()| {
            let size = folder_size(&temp);
            let installed = |metadata: &mut Value| {
                metadata["installedTimestamp"] = json!(now_millis());
                metadata["size"] = json!(size);
            };
            if zed_manifest::is_package(&temp) {
                let mut metadata = json!({});
                installed(&mut metadata);
                std::fs::write(temp.join(zed_manifest::METADATA_FILE), serde_json::to_vec_pretty(&metadata)?)?;
                zed_manifest::scan(&temp)?;
                return Ok(std::fs::rename(&temp, location)?);
            }
            let manifest_file = temp.join("package.json");
            let mut manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_file)?)?;
            installed(manifest.as_object_mut().context("package.json is not an object")?.entry("__metadata").or_insert(json!({})));
            let mut text = Vec::new();
            manifest.serialize(&mut serde_json::Serializer::with_formatter(&mut text, serde_json::ser::PrettyFormatter::with_indent(b"\t")))?;
            std::fs::write(&manifest_file, text)?;
            Ok(std::fs::rename(&temp, location)?)
        });
        if extracted.is_err() {
            let _ = std::fs::remove_dir_all(&temp);
        }
        extracted
    }

    /// `.obsolete`: extension keys mapped to `true`.
    fn removed(&self) -> anyhow::Result<Map<String, Value>> {
        match std::fs::read_to_string(self.folder.join(".obsolete")) {
            Ok(text) => Ok(serde_json::from_str(&text).unwrap_or_default()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn write_removed(&self, removed: &Map<String, Value>) -> anyhow::Result<()> {
        let file = self.folder.join(".obsolete");
        if removed.is_empty() {
            return match std::fs::remove_file(file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            };
        }
        Ok(std::fs::write(file, serde_json::to_string(removed)?)?)
    }

    /// ExtensionsWatcher `deleteExtensions`: only a folder no profile lists any more is marked.
    fn set_for_removal(&self, entries: &[Value]) -> anyhow::Result<()> {
        let mut removed = self.removed()?;
        let in_use = self.locations_in_profiles();
        for entry in entries {
            let location = self.entry_location(entry);
            if location.exists() && !in_use.contains(&location) {
                let key = location.file_name().map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("{}-{}", entry_id(entry).to_lowercase(), entry["version"].as_str().unwrap_or_default()));
                removed.insert(key, json!(true));
            }
        }
        self.write_removed(&removed)
    }

    fn locations_in_profiles(&self) -> Vec<PathBuf> {
        self.entries_in_profiles().iter().map(|entry| self.entry_location(entry)).collect()
    }

    /// The entries of every profile's `extensions.json`.
    fn entries_in_profiles(&self) -> Vec<Value> {
        let profiles = self.profiles_home.as_ref().and_then(|home| std::fs::read_dir(home).ok());
        let profile_files = profiles.into_iter().flatten().flatten().map(|profile| profile.path().join("extensions.json"));
        let mut entries = Vec::new();
        for file in std::iter::once(self.folder.join("extensions.json")).chain(profile_files) {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            entries.extend(serde_json::from_str::<Vec<Value>>(&text).unwrap_or_default());
        }
        entries
    }

    fn unset_for_removal(&self, key: &str) -> anyhow::Result<()> {
        let mut removed = self.removed()?;
        if removed.remove(key).is_some() {
            self.write_removed(&removed)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Job {
    InstallVsix(PathBuf),
    InstallGallery(PathBuf, Box<GalleryExtension>),
    InstallFolder(PathBuf),
    Uninstall(String),
    /// An enablement change: the extensions to start and the ids to stop, nothing on disk.
    Delta(Vec<ScannedExtension>, Vec<String>),
}

/// The window's extensions: the built-ins, the user folder and what the host runs.
pub struct WindowExtensions {
    pub builtins: Vec<ScannedExtension>,
    pub user: UserExtensions,
    pub running: Vec<ScannedExtension>,
    pub proposed_api: crate::proposed_api::ProposedApi,
}

impl WindowExtensions {
    /// Runs `job` on disk, then `_deltaExtensions`: the configuration extension point, then the host.
    /// Answers the running extensions afterwards; an extension that already activated stays until a restart.
    pub fn run(&mut self, session: &mut Session, job: Job) -> anyhow::Result<Vec<ScannedExtension>> {
        let (mut to_add, to_remove) = match job {
            Job::InstallVsix(vsix) => {
                let installed = self.user.install_vsix(&vsix)?;
                let id = installed.id.clone();
                (vec![installed], vec![id])
            }
            Job::InstallGallery(vsix, gallery) => {
                let installed = self.user.install_gallery(&vsix, &gallery)?;
                let id = installed.id.clone();
                (vec![installed], vec![id])
            }
            Job::InstallFolder(folder) => {
                let installed = self.user.install_folder(&folder)?;
                let id = installed.id.clone();
                (vec![installed], vec![id])
            }
            Job::Uninstall(id) => {
                self.user.uninstall(&id)?;
                let builtin = self.builtins.iter().find(|builtin| builtin.id.eq_ignore_ascii_case(&id)).cloned();
                (builtin.into_iter().collect(), vec![id])
            }
            Job::Delta(to_add, to_remove) => (to_add, to_remove),
        };
        self.proposed_api.update_enabled_api_proposals(&mut to_add);
        let (to_add, mut to_remove) = session.applicable_delta(&to_add, &to_remove);
        let to_add: Vec<ScannedExtension> = to_add.into_iter().cloned().collect();
        self.running.retain(|extension| !to_remove.contains(&extension.id.to_lowercase()));
        let kept = self.running.len();
        self.running.extend(to_add);
        let remapped: Vec<usize> = zed_manifest::resolve_language_ids(&mut self.running, &[]).into_iter().filter(|index| *index < kept).collect();
        to_remove.extend(remapped.iter().map(|index| self.running[*index].id.to_lowercase()));
        let to_add: Vec<&ScannedExtension> = remapped.iter().map(|index| &self.running[*index]).chain(&self.running[kept..]).collect();
        let mut schema_event = None;
        if let Some(configuration) = &session.configuration {
            let described: Vec<(&str, &Value)> = self.running.iter().map(|extension| (extension.id.as_str(), &*extension.description)).collect();
            let mut settings = configuration.settings.lock().unwrap();
            let schemas_before = schema_contents(&settings);
            let change = settings.set_registry(Registry::with_extensions(&described));
            let args = changed_args(&settings, configuration.send_scopes, &change);
            schema_event = schema_changes(&schemas_before, &schema_contents(&settings));
            drop(settings);
            if !change.is_empty() {
                session.notify("ExtHostConfiguration", "$acceptConfigurationChanged", args);
            }
        }
        session.delta_extensions(&to_add, &to_remove)?;
        if let Some(event) = schema_event {
            session.notify("ExtHostFileSystemEventService", "$onFileEvent", vec![event]);
        }
        Ok(self.running.clone())
    }
}

/// `dedupExtensions`: a user extension replaces the built-in with its id unless the built-in is newer.
pub fn add_user_extensions(extensions: &mut Vec<ScannedExtension>, user: Vec<ScannedExtension>) {
    for extension in user {
        match extensions.iter().position(|other| other.id.eq_ignore_ascii_case(&extension.id)) {
            Some(index) if version_of(&extensions[index]) > version_of(&extension) => {}
            Some(index) => extensions[index] = extension,
            None => extensions.push(extension),
        }
    }
}

/// `getManifest(vsix)`: the VSIX's `extension/package.json`.
pub fn vsix_manifest(vsix: &Path) -> anyhow::Result<Value> {
    Ok(read_vsix(vsix)?.1)
}

fn read_vsix(vsix: &Path) -> anyhow::Result<(Archive, Value)> {
    let archive = Archive::open(std::fs::read(vsix).with_context(|| format!("reading {}", vsix.display()))?)?;
    let manifest_entry = archive.entry("extension/package.json").context("extension/package.json not found in zip")?;
    let manifest = serde_json::from_slice(&archive.read(manifest_entry)?).map_err(|_| anyhow::anyhow!("VSIX invalid: package.json is not a JSON file."))?;
    Ok((archive, manifest))
}

/// A folder an extension was extracted into: a VS Code extension's package.json or a Zed package's extension.toml.
fn is_extension_folder(folder: &Path) -> bool {
    folder.join("package.json").is_file() || folder.join(zed_manifest::FILE_NAME).is_file()
}

/// `getGalleryExtensionId`: lowercase `<publisher>.<name>`.
pub fn gallery_extension_id(manifest: &Value) -> String {
    let publisher = manifest["publisher"].as_str().unwrap_or("undefined_publisher");
    format!("{}.{}", publisher.to_lowercase(), manifest["name"].as_str().unwrap_or_default().to_lowercase())
}

/// `IStoredProfileExtension`: the old `location` is kept beside `relativeLocation` so old clients can read it.
fn profile_entry(id: &str, version: &str, location: &Path, metadata: Value) -> Value {
    let relative = location.file_name().map(|name| name.to_string_lossy().into_owned());
    let mut entry = json!({ "identifier": { "id": id }, "version": version, "location": file_uri(location), "relativeLocation": relative });
    if let Some(uuid) = metadata["id"].as_str() {
        entry["identifier"]["uuid"] = json!(uuid);
    }
    if !metadata.is_null() {
        entry["metadata"] = metadata;
    }
    entry
}

fn entry_id(entry: &Value) -> &str {
    entry["identifier"]["id"].as_str().unwrap_or_default()
}

/// `dedupExtensions` `pick` between two user copies of one id: the application scoped one, else the later version.
fn replaces(existing: &ScannedExtension, extension: &ScannedExtension) -> bool {
    let scoped = |extension: &ScannedExtension| extension.description["isApplicationScoped"] == true;
    match (scoped(existing), scoped(extension)) {
        (true, false) => false,
        (false, true) => true,
        _ => version_of(existing) < version_of(extension),
    }
}

fn is_application_scoped(entry: &Value) -> bool {
    entry["metadata"]["isApplicationScoped"] == true
}

/// extensions.ts `isApplicationScopedExtension`: a language pack applies to every profile.
fn is_language_pack(manifest: &Value) -> bool {
    manifest["contributes"]["localizations"].as_array().is_some_and(|localizations| !localizations.is_empty())
}

fn version_of(extension: &ScannedExtension) -> Option<semver::Version> {
    semver_version(extension.description["version"].as_str().unwrap_or_default())
}

fn display_name(manifest: &Value) -> &str {
    manifest["displayName"].as_str().or(manifest["name"].as_str()).unwrap_or_default()
}

/// `deleteExtensionFromLocation`: renamed to `<name>.<suffix>.vsctmp` first, so a half-deleted folder is never scanned.
fn delete_folder(location: &Path) -> anyhow::Result<()> {
    let name = location.file_name().context("extension folder has no name")?.to_string_lossy();
    let renamed = location.with_file_name(format!("{name}.{}{DELETED_FOLDER_POSTFIX}", unique_suffix()));
    std::fs::rename(location, &renamed)?;
    Ok(std::fs::remove_dir_all(renamed)?)
}

/// Symbolic links are copied as links.
fn copy_folder(from: &Path, to: &Path) -> anyhow::Result<()> {
    for child in std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let child = child?;
        let target = to.join(child.file_name());
        let kind = child.file_type()?;
        if kind.is_symlink() {
            let link = std::fs::read_link(child.path())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, &target)?;
            // Node's `fs.symlink` without a type on Windows: a directory link when the target is a directory.
            #[cfg(windows)]
            match child.path().is_dir() {
                true => std::os::windows::fs::symlink_dir(link, &target)?,
                false => std::os::windows::fs::symlink_file(link, &target)?,
            }
        } else if kind.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_folder(&child.path(), &target)?;
        } else {
            std::fs::copy(child.path(), &target)?;
        }
    }
    Ok(())
}

fn folder_size(folder: &Path) -> u64 {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|child| match child.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&child.path()),
            _ => child.metadata().map_or(0, |metadata| metadata.len()),
        })
        .sum()
}

fn now_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after 1970").as_millis() as u64
}

fn unique_suffix() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after 1970").as_nanos();
    format!("{:x}{:x}", std::process::id(), nanos)
}

#[cfg(test)]
mod tests;
