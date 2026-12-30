use std::io::{BufRead, BufReader};
use std::net::TcpListener;

use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;

use super::*;
use crate::extension_management::UserExtensions;

fn sign(key: &SigningKey, payload: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(payload).unwrap();
    serde_json::to_vec(&json!({"keyId":digest(key.verifying_key().as_bytes()),"payload":STANDARD.encode(&bytes),"signature":STANDARD.encode(key.sign(&bytes).to_bytes())})).unwrap()
}

fn catalog(revision: u64) -> Value {
    json!({"schemaVersion":1,"registryId":"local","revision":revision,"expiresAt":"2099-01-01T00:00:00Z","extensions":[]})
}

#[test]
fn rejects_unsigned_changes_expiry_conflicts_and_replay() {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let key = signer.verifying_key();
    let mut payload = catalog(2);
    let bytes = sign(&signer, &payload);
    let snapshot = verify(&bytes, &key).unwrap();
    let root = std::env::temp_dir().join(format!("registry-replay-{}", getrandom::u64().unwrap()));
    accept(&root, "fixture", &snapshot).unwrap();
    accept(&root, "fixture", &snapshot).unwrap();
    assert!(accept(&root, "fixture", &verify(&sign(&signer, &catalog(1)), &key).unwrap()).is_err());
    payload["expiresAt"] = json!("2098-01-01T00:00:00Z");
    assert!(accept(&root, "fixture", &verify(&sign(&signer, &payload), &key).unwrap()).is_err());
    fs::remove_dir_all(root).unwrap();
    payload["expiresAt"] = json!("2000-01-01T00:00:00Z");
    assert!(verify(&sign(&signer, &payload), &key).is_err());
    assert!(verify(&bytes, &SigningKey::from_bytes(&[8; 32]).verifying_key()).is_err());
    let mut tampered: Value = serde_json::from_slice(&bytes).unwrap();
    tampered["payload"] = json!(STANDARD.encode(catalog(3).to_string()));
    assert!(verify(&serde_json::to_vec(&tampered).unwrap(), &key).is_err());
    assert!(verify(&vec![0; INDEX_LIMIT as usize + 1], &key).is_err());
    assert!(version("1.151.0.10") > version("1.151.0.9"));
    assert_eq!(product_version("1.151.0.9-insider"), Some([1, 151, 0, 9]));
}

#[test]
fn signed_registry_search_install_restart_and_update() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let signer = SigningKey::from_bytes(&[9; 32]);
    let pin: String = signer.verifying_key().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let package = |version: &str| {
        let manifest =
            json!({"name":"theme","publisher":"p","version":version,"engines":{"vscode":"*","rscode":">=1.151.0.1"},"extensionDependencies":["p.dep"],"extensionPack":["p.pack"]});
        crate::zip::write_stored(&[("extension/package.json", manifest.to_string().as_bytes())])
    };
    let v1 = package("1.0.0");
    let v2 = package("2.0.0");
    let release = |version: &str, bytes: &[u8]| json!({"version":version,"packageType":"vsix","engines":{"rscode":">=1.151.0.1"},"targetPlatform":"universal","preRelease":false,"url":format!("{url}/{version}"),"sha256":digest(bytes),"signature":STANDARD.encode(signer.sign(bytes).to_bytes()),"dependencies":["p.dep"],"extensionPack":["p.pack"]});
    let entry =
        |id: &str| json!({"id":id,"displayName":id,"categories":["Themes"],"description":"theme","readme":"README","changelog":"changes","versions":[release("1.0.0",&v1)]});
    let mut payload = catalog(1);
    payload["extensions"] = json!([entry("p.theme"), entry("p.dep"), entry("p.pack")]);
    let index = Arc::new(Mutex::new(sign(&signer, &payload)));
    let server = index.clone();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let first = v1.clone();
    let second = v2.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let mut reader = BufReader::new(socket);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                if reader.read_line(&mut request).unwrap() == 0 {
                    return;
                }
            }
            let mut status = "200 OK";
            let body = match request.split_whitespace().nth(1).unwrap() {
                "/1.0.0" => first.clone(),
                "/2.0.0" => second.clone(),
                _ => server.lock().unwrap().clone(),
            };
            let etag = digest(&body);
            let body = if request.to_lowercase().contains(&format!("if-none-match: \"{etag}\"")) {
                status = "304 Not Modified";
                Vec::new()
            } else {
                body
            };
            log.lock().unwrap().push(status);
            let mut stream = reader.into_inner();
            write!(stream, "HTTP/1.1 {status}\r\nETag: \"{etag}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    let config = json!([{"id":"local","type":"static","url":url,"publicKey":pin}]);
    let stores = Stores::from_settings(&StoreSettings { user: Some(&config), ..Default::default() }, "1.151.0.1").0;
    assert_eq!(Stores::probe_static(&url, "1.151.0.1", &pin).as_deref(), Some("local"));
    let mut options = QueryOptions { text: "category:themes theme".into(), sort_by: Some(SortBy::Title), page_size: Some(1), ..Default::default() };
    let (page, total) = stores.search(&options).pop().unwrap().result.unwrap();
    assert_eq!((page[0].id.as_str(), total), ("p.dep", 3));
    options.page_number = 2;
    assert_eq!(stores.search(&options).pop().unwrap().result.unwrap().0[0].id, "p.pack");
    assert_eq!(requests.lock().unwrap().len(), 2);
    let row = stores.installable_extension("p.theme", None, false, None).unwrap();
    assert!(requests.lock().unwrap().contains(&"304 Not Modified"));
    assert_eq!(stores.get_readme(&row).unwrap(), "README");
    assert_eq!(stores.get_changelog(&row).unwrap(), "changes");
    assert_eq!(stores.dependencies_and_packs(Some("local"), &row.id, &row.dependencies, &row.extension_pack, &[], false).unwrap().len(), 2);
    assert!(stores.dependencies_and_packs(Some("local"), &row.id, &["p.missing".into()], &[], &[], false).is_err());
    let root = std::env::temp_dir().join(format!("static-install-{}", getrandom::u64().unwrap()));
    let user = UserExtensions::new(root.join("extensions"), "1.151.0");
    let path = stores.download(&row, Operation::Install, &root, false).unwrap();
    user.install_gallery(&path, &row).unwrap();
    fs::write(&path, b"tampered").unwrap();
    assert!(user.install_gallery(&path, &row).is_err());
    let installed = user.scan().unwrap().remove(0);
    assert_eq!(installed.description[STORE_KEY], "local");
    let query = update_query(&installed);
    let mut changed = stores.clone();
    changed.stores[0].url.push_str("/other");
    assert!(changed.install_store(&row.id, Some(&installed), None).is_err());
    assert!(changed.updates(std::slice::from_ref(&query)).unwrap().is_empty());
    assert!(changed.download(&row, Operation::Install, &root, false).is_err());
    payload["revision"] = json!(2);
    payload["extensions"][0]["versions"].as_array_mut().unwrap().push(release("2.0.0", &v2));
    *index.lock().unwrap() = sign(&signer, &payload);
    let latest = stores.updates(&[query]).unwrap().remove(0);
    assert_eq!(latest.version, "2.0.0");
    assert_eq!(stores.get_all_compatible_versions("p.theme", None, false, None).unwrap().len(), 2);
    assert_eq!(stores.installable_extension("p.theme", Some("1.0.0"), false, None).unwrap().version, row.version);
    fs::write(&path, &v1).unwrap();
    assert!(user.install_gallery(&path, &row).is_err(), "queued work from a superseded catalog is stale");
    let path = stores.download(&latest, Operation::Update, &root, false).unwrap();
    assert_eq!(user.install_gallery(&path, &latest).unwrap().description["version"], "2.0.0");
    *index.lock().unwrap() = sign(&signer, &catalog(1));
    assert!(stores.download(&latest, Operation::Update, &root, false).is_err());
    assert_eq!(user.scan().unwrap()[0].description["version"], "2.0.0");
    fs::remove_dir_all(root).unwrap();
    let state = state_dir().unwrap().join(identity(&stores.stores[0]).trim_start_matches("static:"));
    fs::remove_file(state.with_extension("lock")).unwrap();
    fs::remove_file(state).unwrap();
}

#[test]
fn filters_by_engine_target_type_and_channel_and_prefers_native() {
    let signer = SigningKey::from_bytes(&[10; 32]);
    let mut payload = catalog(1);
    let release = |v: &str, kind: &str, target: &str, min: &str, preview: bool| {
        json!({
            "version":v,"packageType":kind,"targetPlatform":target,"engines":{"rscode":min},"preRelease":preview,
            "url":"https://example.org/theme.vsix","signature":STANDARD.encode(signer.sign(b"test").to_bytes()),"sha256":digest(b"test")
        })
    };
    let min = ">=1.151.0.2";
    payload["extensions"] = json!([{"id":"p.theme","categories":[],"displayName":"Theme","description":"","versions":[
        release("2.0.0","vsix",UNIVERSAL,min,false),
        release("2.0.0","vsix",CURRENT_TARGET_PLATFORM,min,false),
        release("3.0.0","vsix",UNIVERSAL,min,true),
        release("4.0.0","vsix",UNIVERSAL,">=1.151.0.10",false),
        release("5.0.0","vsix","web",min,false),
        json!({"version":"6.0.0","packageType":"future"})
    ]}]);
    let parse = |payload: &Value| verify(&sign(&signer, payload), &signer.verifying_key());
    let snapshot = parse(&payload).unwrap();
    let entry = &snapshot.catalog.extensions[0];
    let mut store = test_support::vscode_store("local", "https://example.org");
    store.kind = StoreKind::Static;
    let registry = Registry::new(&store, "1.151.0.9-insider", &Cache::default());
    assert_eq!(registry.select(entry, None, false).unwrap().target_platform, CURRENT_TARGET_PLATFORM);
    assert_eq!(registry.select(entry, None, true).unwrap().version, "3.0.0");
    assert!(registry.select(entry, Some("4.0.0"), false).is_none());
    assert!(Registry::new(&store, "1.151.0.1", &Cache::default()).select(entry, None, true).is_none());
    let mut bad = payload.clone();
    bad["extensions"][0]["versions"][0]["version"] = json!("1.0");
    assert!(parse(&bad).is_err());
    let mut duplicate = payload["extensions"][0].clone();
    duplicate["id"] = json!("P.Theme");
    payload["extensions"].as_array_mut().unwrap().push(duplicate);
    assert!(parse(&payload).is_err());
    payload["extensions"].as_array_mut().unwrap().pop();
    payload["extensions"][0]["versions"][1]["targetPlatform"] = json!("universal");
    assert!(parse(&payload).is_err());
}

#[test]
fn checks_runtime_and_packed_manifest_before_installation() {
    let archive = Archive::open(crate::zip::write_stored(&[("extension/main.js", b"main"), ("extension/main.wasm", b"wasm")])).unwrap();
    let row = GalleryExtension::default();
    let validate = |manifest: &Value, runtime| validate_manifest(manifest, &row, runtime, &archive);
    assert!(validate(&json!({}), None).is_ok());
    assert!(validate(&json!({"main":"./main.js"}), Some("javascript")).is_ok());
    let mut manifest = json!({"rscodeWasm":{"main":"main.wasm","apiVersion":"1.0.0","capabilities":["commands"]}});
    assert!(validate(&manifest, Some("wasm")).is_ok());
    assert!(validate(&manifest, None).is_err());
    manifest["rscodeWasm"]["apiVersion"] = json!("2.0.0");
    assert!(validate(&manifest, Some("wasm")).is_err());
    assert!(validate(&json!({"main":"main.js","rscodeWasm":{}}), Some("javascript")).is_err());
    assert!(validate(&json!({"main":"../main.js"}), Some("javascript")).is_err());
    assert!(validate(&json!({"extensionPack":["p.unlisted"]}), None).is_err());
}

#[test]
fn sideload_and_rescan_check_the_four_part_engine() {
    let root = std::env::temp_dir().join(format!("static-engine-{}", getrandom::u64().unwrap()));
    fs::create_dir_all(&root).unwrap();
    let user = UserExtensions::new(root.join("extensions"), "1.151.0");
    let vsix = root.join("theme.vsix");
    let mut manifest = json!({"publisher":"p","name":"theme","version":"1.0.0","engines":{"vscode":"*","rscode":">=1.151.0.1"}});
    let write = |manifest: &Value| fs::write(&vsix, crate::zip::write_stored(&[("extension/package.json", manifest.to_string().as_bytes())])).unwrap();
    write(&manifest);
    let installed = user.install_vsix(&vsix).unwrap();
    manifest["engines"]["rscode"] = json!(">=99.0.0.1");
    write(&manifest);
    assert!(user.install_vsix(&vsix).is_err());
    assert_eq!(user.scan().unwrap().len(), 1);
    fs::write(installed.location.join("package.json"), manifest.to_string()).unwrap();
    assert!(user.scan().unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn vsix_target_must_match_every_declaration() {
    let xml = format!(r#"<PackageManifest><Metadata><Identity TargetPlatform="{CURRENT_TARGET_PLATFORM}"/></Metadata></PackageManifest>"#);
    let archive = Archive::open(crate::zip::write_stored(&[("extension.vsixmanifest", xml.as_bytes())])).unwrap();
    let mut row = GalleryExtension { target_platform: CURRENT_TARGET_PLATFORM, ..Default::default() };
    assert!(check_target(&archive, &json!({}), &row).is_ok());
    assert!(check_target(&archive, &json!({"targetPlatform":"web"}), &row).is_err());
    row.target_platform = UNIVERSAL;
    assert!(check_target(&archive, &json!({}), &row).is_err());
}
