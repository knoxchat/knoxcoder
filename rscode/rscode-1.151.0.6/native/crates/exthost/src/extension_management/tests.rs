use super::*;
use crate::zip::write_stored;

struct Fixture {
    root: PathBuf,
    extensions: UserExtensions,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("extension-management-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let extensions = UserExtensions::new(root.join("extensions"), "1.147.0");
        Fixture { root, extensions }
    }

    fn vsix(&self, version: &str, engine: &str) -> PathBuf {
        let manifest = json!({ "name": "Sample", "publisher": "Port", "version": version, "engines": { "vscode": engine }, "main": "./main.js" }).to_string();
        let file = self.root.join(format!("sample-{version}.vsix"));
        let archive = write_stored(&[("extension.vsixmanifest", b"<xml/>"), ("extension/package.json", manifest.as_bytes()), ("extension/main.js", b"exports.activate = () => {};")]);
        std::fs::write(&file, archive).unwrap();
        file
    }

    fn profile_ids(&self) -> Vec<(String, String)> {
        let entries: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(self.extensions.folder.join("extensions.json")).unwrap()).unwrap();
        entries.iter().map(|entry| (entry_id(entry).to_owned(), entry["relativeLocation"].as_str().unwrap().to_owned())).collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn installs_a_vsix_into_the_profile() {
    let fixture = Fixture::new("install");
    let installed = fixture.extensions.install_vsix(&fixture.vsix("1.0.0", "^1.80.0")).unwrap();
    assert_eq!(installed.id, "Port.Sample");
    assert_eq!(installed.location, fixture.extensions.folder.join("port.sample-1.0.0"));
    assert!(installed.location.join("main.js").is_file());
    assert_eq!(installed.description["isBuiltin"], json!(false));
    assert_eq!(fixture.profile_ids(), [("port.sample".to_owned(), "port.sample-1.0.0".to_owned())]);
    let metadata = &fixture.extensions.profile().unwrap()[0]["metadata"];
    assert_eq!(metadata["source"], json!("vsix"));
    let scanned = fixture.extensions.scan().unwrap();
    assert_eq!(scanned.iter().map(|extension| extension.id.as_str()).collect::<Vec<_>>(), ["Port.Sample"]);
}

#[test]
fn installs_another_editors_extension_folder_without_its_metadata() {
    let fixture = Fixture::new("folder");
    let folder = fixture.root.join("vscode/port.sample-1.0.0-darwin-arm64");
    std::fs::create_dir_all(folder.join("out")).unwrap();
    let manifest = json!({ "name": "Sample", "publisher": "Port", "version": "1.0.0", "engines": { "vscode": "^1.80.0" }, "__metadata": { "id": "marketplace-uuid", "source": "gallery" } });
    std::fs::write(folder.join("package.json"), manifest.to_string()).unwrap();
    std::fs::write(folder.join("out/main.js"), "exports.activate = () => {};").unwrap();
    let installed = fixture.extensions.install_folder(&folder).unwrap();
    assert_eq!(installed.location, fixture.extensions.folder.join("port.sample-1.0.0"));
    assert!(installed.location.join("out/main.js").is_file());
    assert_eq!(installed.description["uuid"], Value::Null);
    assert_eq!(fixture.profile_ids(), [("port.sample".to_owned(), "port.sample-1.0.0".to_owned())]);
    assert!(folder.join("package.json").is_file(), "the source folder stays");
}

#[test]
fn keeps_double_spaces_in_manifest_strings() {
    let fixture = Fixture::new("spaces");
    let manifest = json!({ "name": "sample", "publisher": "port", "version": "1.0.0", "engines": { "vscode": "^1.80.0" }, "description": "a  b" }).to_string();
    let vsix = fixture.root.join("spaces.vsix");
    std::fs::write(&vsix, write_stored(&[("extension/package.json", manifest.as_bytes())])).unwrap();
    let installed = fixture.extensions.install_vsix(&vsix).unwrap();
    let written = std::fs::read_to_string(installed.location.join("package.json")).unwrap();
    assert!(written.starts_with("{\n\t\""));
    assert_eq!(serde_json::from_str::<Value>(&written).unwrap()["description"], json!("a  b"));
}

#[test]
fn refuses_an_incompatible_engine() {
    let fixture = Fixture::new("engine");
    let Err(error) = fixture.extensions.install_vsix(&fixture.vsix("1.0.0", "^1.200.0")) else { panic!("installed") };
    assert_eq!(error.to_string(), "Unable to install extension 'port.sample' as it is not compatible with KnoxCoder '1.147.0'.");
    assert!(!fixture.extensions.folder.join("port.sample-1.0.0").exists());
}

#[test]
fn refuses_a_folder_name_outside_the_folder() {
    let fixture = Fixture::new("escape");
    let victim = fixture.root.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::create_dir_all(fixture.extensions.folder.join("port.sample-1")).unwrap();
    let manifest = json!({ "name": "sample", "publisher": "port", "version": "1/../../victim", "engines": { "vscode": "^1.80.0" } }).to_string();
    let vsix = fixture.root.join("escape.vsix");
    std::fs::write(&vsix, write_stored(&[("extension/package.json", manifest.as_bytes())])).unwrap();
    let Err(error) = fixture.extensions.install_vsix(&vsix) else { panic!("installed") };
    assert_eq!(error.to_string(), "VSIX invalid: 'port.sample-1/../../victim' is not a valid extension folder name.");
    assert!(victim.exists());
}

#[test]
fn an_update_marks_the_old_version_for_removal() {
    let fixture = Fixture::new("update");
    fixture.extensions.install_vsix(&fixture.vsix("1.0.0", "^1.80.0")).unwrap();
    fixture.extensions.install_vsix(&fixture.vsix("1.1.0", "^1.80.0")).unwrap();
    assert_eq!(fixture.profile_ids(), [("port.sample".to_owned(), "port.sample-1.1.0".to_owned())]);
    assert_eq!(fixture.extensions.removed().unwrap(), json!({ "port.sample-1.0.0": true }).as_object().unwrap().clone());
    fixture.extensions.clean_up().unwrap();
    assert!(!fixture.extensions.folder.join("port.sample-1.0.0").exists());
    assert!(fixture.extensions.removed().unwrap().is_empty());
}

#[test]
fn gallery_uninstall_marks_and_deletes_the_platform_folder() {
    let fixture = Fixture::new("gallery-platform");
    let gallery = GalleryExtension { id: "port.sample".into(), version: "1.0.0".into(), target_platform: "universal", ..GalleryExtension::default() };
    let vsix = fixture.vsix("1.0.0", "^1.80.0");
    let installed = fixture.extensions.install_gallery(&vsix, &gallery).unwrap();
    let folder_name = installed.location.file_name().unwrap().to_string_lossy().into_owned();
    fixture.extensions.uninstall("port.sample").unwrap();
    assert!(fixture.extensions.removed().unwrap().contains_key(&folder_name));
    fixture.extensions.clean_up().unwrap();
    assert!(!installed.location.exists());
    assert!(fixture.extensions.removed().unwrap().is_empty());
}

#[test]
fn cleanup_removes_folders_from_legacy_platformless_obsolete_keys() {
    let fixture = Fixture::new("legacy-obsolete");
    let gallery = GalleryExtension { id: "port.sample".into(), version: "1.0.0".into(), target_platform: "universal", ..GalleryExtension::default() };
    let vsix = fixture.vsix("1.0.0", "^1.80.0");
    let installed = fixture.extensions.install_gallery(&vsix, &gallery).unwrap();
    fixture.extensions.uninstall("port.sample").unwrap();
    fixture.extensions.write_removed(&[("port.sample-1.0.0".to_owned(), json!(true))].into_iter().collect()).unwrap();
    fixture.extensions.clean_up().unwrap();
    assert!(!installed.location.exists());
    assert!(fixture.extensions.removed().unwrap().is_empty());
}

#[test]
fn uninstall_and_reinstall() {
    let fixture = Fixture::new("uninstall");
    let vsix = fixture.vsix("1.0.0", "^1.80.0");
    fixture.extensions.install_vsix(&vsix).unwrap();
    fixture.extensions.uninstall("port.sample").unwrap();
    assert!(fixture.extensions.scan().unwrap().is_empty());
    assert!(fixture.extensions.uninstall("port.sample").is_err());
    // Reinstalling before a restart unmarks and replaces the folder.
    fixture.extensions.install_vsix(&vsix).unwrap();
    assert!(fixture.extensions.removed().unwrap().is_empty());
    assert_eq!(fixture.extensions.scan().unwrap().len(), 1);
    let leftovers: Vec<_> = std::fs::read_dir(&fixture.extensions.folder).unwrap().flatten().map(|child| child.file_name()).collect();
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
}

#[test]
fn initializes_the_profile_from_the_folder() {
    let fixture = Fixture::new("initialize");
    let folder = fixture.extensions.folder.join("port.other-2.0.0");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("package.json"), r#"{"name":"other","publisher":"port","version":"2.0.0","engines":{"vscode":"^1.0.0"}}"#).unwrap();
    assert_eq!(fixture.extensions.scan().unwrap()[0].id, "port.other");
    assert_eq!(fixture.profile_ids(), [("port.other".to_owned(), "port.other-2.0.0".to_owned())]);
}

#[test]
fn another_profile_starts_empty_and_keeps_a_folder_in_use() {
    let fixture = Fixture::new("profiles");
    fixture.extensions.install_vsix(&fixture.vsix("1.0.0", "^1.80.0")).unwrap();
    let profiles_home = fixture.root.join("User/profiles");
    let other = UserExtensions { extensions_file: profiles_home.join("p1/extensions.json"), profiles_home: Some(profiles_home.clone()), ..UserExtensions::new(fixture.extensions.folder.clone(), "1.147.0") };
    assert!(other.scan().unwrap().is_empty());
    other.install_vsix(&fixture.vsix("1.0.0", "^1.80.0")).unwrap();
    assert_eq!(other.scan().unwrap().len(), 1);
    let default = UserExtensions { profiles_home: Some(profiles_home), ..UserExtensions::new(fixture.extensions.folder.clone(), "1.147.0") };
    default.uninstall("port.sample").unwrap();
    assert!(default.removed().unwrap().is_empty(), "the other profile still lists the folder");
    other.uninstall("port.sample").unwrap();
    assert_eq!(other.removed().unwrap().len(), 1);
}

/// extensionsScannerService.ts `scanExtensionsFromProfile` and abstractExtensionManagementService.ts
/// `toggleApplicationScope`: an application scoped extension of the default profile is in every profile.
#[test]
fn an_application_scoped_extension_is_in_every_profile() {
    let fixture = Fixture::new("application-scope");
    let profiles_home = fixture.root.join("User/profiles");
    let other = UserExtensions { extensions_file: profiles_home.join("p1/extensions.json"), profiles_home: Some(profiles_home.clone()), ..UserExtensions::new(fixture.extensions.folder.clone(), "1.147.0") };
    std::fs::create_dir_all(&fixture.extensions.folder).unwrap();
    assert!(fixture.extensions.scan().unwrap().is_empty());
    other.install_vsix(&fixture.vsix("1.0.0", "^1.80.0")).unwrap();
    assert!(fixture.extensions.scan().unwrap().is_empty());

    other.toggle_application_scope("port.sample").unwrap();
    let scoped = fixture.extensions.scan().unwrap();
    assert_eq!(scoped.iter().map(|extension| (extension.id.as_str(), &extension.description["isApplicationScoped"])).collect::<Vec<_>>(), [("Port.Sample", &json!(true))]);
    assert_eq!(other.scan().unwrap()[0].description["isApplicationScoped"], json!(true), "the default profile's copy wins");
    let third = UserExtensions { extensions_file: profiles_home.join("p2/extensions.json"), ..other.clone_for_profile() };
    assert_eq!(third.scan().unwrap().len(), 1);

    other.toggle_application_scope("port.sample").unwrap();
    assert!(third.scan().unwrap().is_empty());
    assert_eq!(other.scan().unwrap()[0].description["isApplicationScoped"], json!(false));
    assert_eq!(fixture.extensions.scan().unwrap()[0].description["isApplicationScoped"], json!(false), "the default profile keeps it, unscoped");

    fixture.extensions.toggle_application_scope("port.sample").unwrap();
    assert_eq!(third.scan().unwrap().len(), 1);
    third.uninstall("port.sample").unwrap();
    assert!(fixture.extensions.scan().unwrap().is_empty());
    assert!(third.scan().unwrap().is_empty());
}

/// abstractExtensionManagementService.ts `installExtensions`: a language pack installs into the default profile.
#[test]
fn a_language_pack_installs_for_every_profile() {
    let fixture = Fixture::new("language-pack");
    let manifest = json!({ "name": "pack", "publisher": "Port", "version": "1.0.0", "engines": { "vscode": "^1.80.0" }, "contributes": { "localizations": [{ "languageId": "de" }] } }).to_string();
    let vsix = fixture.root.join("pack.vsix");
    std::fs::write(&vsix, write_stored(&[("extension/package.json", manifest.as_bytes())])).unwrap();
    let profiles_home = fixture.root.join("User/profiles");
    let other = UserExtensions { extensions_file: profiles_home.join("p1/extensions.json"), profiles_home: Some(profiles_home), ..UserExtensions::new(fixture.extensions.folder.clone(), "1.147.0") };
    other.install_vsix(&vsix).unwrap();
    assert_eq!(fixture.profile_ids(), [("port.pack".to_owned(), "port.pack-1.0.0".to_owned())]);
    assert_eq!(fixture.extensions.scan().unwrap()[0].description["isApplicationScoped"], json!(true));
    assert!(other.profile().unwrap().is_empty());
}

#[test]
fn skips_an_invalid_extension() {
    let fixture = Fixture::new("invalid");
    let folder = fixture.extensions.folder.join("port.bad-1.0.0");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("package.json"), r#"{"name":"bad","publisher":"port","version":"1.0.0","engines":{"vscode":"^9.0.0"},"main":"x"}"#).unwrap();
    assert!(fixture.extensions.scan().unwrap().is_empty());
}
