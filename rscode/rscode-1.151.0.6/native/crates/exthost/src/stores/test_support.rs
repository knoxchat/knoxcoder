//! Fake stores for the tests of store installs, here and in the workbench: galleries on localhost.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{Origin, Store, StoreKind, Stores, Verify};

/// Open VSX's answer to `/vscode/redhat/vscode-yaml/latest`: a pre-release 2.1.2026112008 and the release 2.0.0.
pub const VSCODE_YAML: &str = include_str!("vscode/vscode-yaml-latest.json");

/// vscode-yaml republished as `id` with these `extensionDependencies` and `extensionPack` in every version.
pub fn gallery_entry(id: &str, dependencies: &[&str], pack: &[&str]) -> Value {
    let mut raw: Value = serde_json::from_str(VSCODE_YAML).unwrap();
    let (publisher, name) = id.split_once('.').unwrap();
    raw["publisher"]["publisherName"] = publisher.into();
    raw["extensionName"] = name.into();
    raw["extensionId"] = format!("uuid-{id}").into();
    for version in raw["versions"].as_array_mut().unwrap() {
        let properties = version["properties"].as_array_mut().unwrap();
        properties.retain(|property| !property["key"].as_str().unwrap().starts_with("Microsoft.VisualStudio.Code.Extension"));
        properties.push(json!({ "key": "Microsoft.VisualStudio.Code.ExtensionDependencies", "value": dependencies.join(",") }));
        properties.push(json!({ "key": "Microsoft.VisualStudio.Code.ExtensionPack", "value": pack.join(",") }));
    }
    raw
}

/// `entry` without its signature and public key, as a gallery that signs nothing serves it.
pub fn unsigned(mut entry: Value) -> Value {
    for version in entry["versions"].as_array_mut().unwrap() {
        version["files"].as_array_mut().unwrap().retain(|file| !file["assetType"].as_str().unwrap().contains("Signature") && file["assetType"] != "Microsoft.VisualStudio.Services.PublicKey");
    }
    entry
}

/// A gallery on localhost that answers each query with the `entries` whose id the query names, by name or by uuid, or
/// whose name is its search text.
pub fn serve_gallery(entries: Vec<(String, Value)>) -> String {
    serve_logged_gallery(entries).0
}

/// `serve_gallery` with the body of every request it answered.
pub fn serve_logged_gallery(entries: Vec<(String, Value)>) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let query = String::from_utf8_lossy(&body).to_lowercase();
            log.lock().unwrap().push(query.clone());
            let searched = |id: &str| id.split_once('.').is_some_and(|(_, name)| query.contains(&format!("\"{name}\"")));
            let named: Vec<&Value> = entries.iter().filter(|(id, _)| query.contains(id.as_str()) || searched(id)).map(|(_, entry)| entry).collect();
            let body = json!({ "results": [{ "extensions": named, "resultMetadata": [{ "metadataType": "ResultCount", "metadataItems": [{ "name": "TotalCount", "count": named.len() }] }] }] }).to_string();
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            reader.into_inner().write_all(reply.as_bytes()).unwrap();
        }
    });
    (url, requests)
}

/// A URL where nothing answers.
pub fn closed_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

/// The user's vscode store `id` at `url`, enabled, asking for the gallery's signatures.
pub fn vscode_store(id: &str, url: &str) -> Store {
    Store { id: id.into(), name: id.into(), kind: StoreKind::VsCode, url: url.into(), enabled: true, verify: Verify::Gallery, public_key: None, origin: Origin::User }
}

/// The stores of a window whose product Open VSX moved to `url`: one product store `open-vsx`.
pub fn product_gallery(url: &str, product_version: &str) -> Stores {
    Stores::new(vec![Store { origin: Origin::Product, ..vscode_store("open-vsx", url) }], product_version)
}

/// An entry of a test tar: a directory, a file with its mode, a symbolic link or a hard link to a target.
pub enum TarEntry<'a> {
    Directory(&'a str),
    File(&'a str, &'a [u8], u32),
    HardLink(&'a str, &'a str),
    Symlink(&'a str, &'a str),
}

/// A gzip tar of `entries` with their paths as given, `..` and absolute ones included.
pub fn tar_gz(entries: &[TarEntry]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    for entry in entries {
        let (path, kind, data, mode, link): (&str, tar::EntryType, &[u8], u32, &str) = match entry {
            TarEntry::Directory(path) => (path, tar::EntryType::Directory, b"", 0o755, ""),
            TarEntry::File(path, data, mode) => (path, tar::EntryType::Regular, data, *mode, ""),
            TarEntry::HardLink(path, target) => (path, tar::EntryType::Link, b"", 0o644, target),
            TarEntry::Symlink(path, target) => (path, tar::EntryType::Symlink, b"", 0o777, target),
        };
        let mut header = tar::Header::new_old();
        let old = header.as_old_mut();
        old.name[..path.len()].copy_from_slice(path.as_bytes());
        old.linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

/// A Zed package as the registry serves it: `./`-prefixed entries with `extension.toml`, a grammar and a script.
pub fn zed_package(id: &str, version: &str) -> Vec<u8> {
    let manifest = format!("id = \"{id}\"\nname = \"{}\"\nversion = \"{version}\"\nschema_version = 1\ndescription = \"Support for {id}.\"\nrepository = \"https://github.com/zed-extensions/{id}\"\n\n[grammars.{id}]\nrepository = \"https://github.com/tree-sitter/tree-sitter-{id}\"\ncommit = \"0\"\n", id.to_uppercase());
    tar_gz(&[
        TarEntry::Directory("./"),
        TarEntry::File("./extension.toml", manifest.as_bytes(), 0o644),
        TarEntry::Directory("./grammars/"),
        TarEntry::File("./grammars/grammar.wasm", b"\0asm", 0o644),
        TarEntry::File("./bin/run.sh", b"#!/bin/sh\n", 0o755),
    ])
}

/// A row of Zed's registry API.
pub fn zed_row(id: &str, version: &str, provides: &[&str], wasm_api_version: Option<&str>) -> Value {
    json!({
        "authors": ["Jane Doe <jane@example.com>"],
        "description": format!("Support for {id}."),
        "download_count": 10,
        "id": id,
        "name": id.to_uppercase(),
        "provides": provides,
        "published_at": format!("2026-01-0{}T00:00:00Z", version.len() % 9 + 1),
        "repository": format!("https://github.com/zed-extensions/{id}"),
        "schema_version": 1,
        "version": version,
        "wasm_api_version": wasm_api_version,
    })
}

/// A Zed registry on localhost over `rows` (every version of every extension, oldest first) and `packages` by
/// `(id, version)`. Returns its URL and the request paths it answered.
pub fn serve_zed(rows: Vec<Value>, packages: Vec<((String, String), Vec<u8>)>) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    std::thread::spawn(move || {
        let latest = |id: &str| rows.iter().rfind(|row| row["id"] == id).cloned();
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
            }
            let target = request_line.split(' ').nth(1).unwrap_or_default().to_owned();
            log.lock().unwrap().push(target.clone());
            let (path, query) = target.split_once('?').unwrap_or((&target, ""));
            let parameter = |name: &str| query.split('&').find_map(|pair| pair.strip_prefix(&format!("{name}="))).map(percent_decode);
            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            let json_body = |data: Vec<Value>| (200, "application/json", json!({ "data": data }).to_string().into_bytes());
            let (status, content_type, body) = match segments.as_slice() {
                ["extensions"] => {
                    let filter = parameter("filter").unwrap_or_default().to_lowercase();
                    let provides = parameter("provides");
                    let mut ids: Vec<&str> = Vec::new();
                    for row in &rows {
                        let id = row["id"].as_str().unwrap();
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    let found = ids.into_iter().filter_map(latest).filter(|row| row["id"].as_str().unwrap().contains(&filter) || row["name"].as_str().unwrap().to_lowercase().contains(&filter));
                    json_body(found.filter(|row| provides.as_ref().is_none_or(|kind| row["provides"].as_array().unwrap().iter().any(|provided| provided == kind.as_str()))).collect())
                }
                ["extensions", "updates"] => json_body(parameter("ids").unwrap_or_default().split(',').filter_map(latest).collect()),
                ["extensions", id] => json_body(rows.iter().filter(|row| row["id"] == *id).cloned().collect()),
                ["extensions", id, version, "download"] => match packages.iter().find(|((package_id, package_version), _)| package_id == id && package_version == version) {
                    Some((_, package)) => (200, "application/gzip", package.clone()),
                    None => (404, "text/plain", b"Not Found".to_vec()),
                },
                _ => (404, "text/plain", b"Not Found".to_vec()),
            };
            let mut stream = reader.into_inner();
            let head = format!("HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    (url, requests)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() && u8::from_str_radix(&text[index + 1..index + 3], 16).is_ok() => {
                decoded.push(u8::from_str_radix(&text[index + 1..index + 3], 16).unwrap());
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// An independently pinned loopback registry serving the first-party theme.
pub fn serve_theme_registry(id: &str) -> (String, String) {
    let (url, pin, _) = counted_theme_registry(id, "1.0.0");
    (url, pin)
}

/// Count index and package requests even when their responses are discarded.
pub fn counted_theme_registry(id: &str, version: &str) -> (String, String, Arc<std::sync::atomic::AtomicUsize>) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).unwrap();
    let key = SigningKey::from_bytes(&seed);
    let public = key.verifying_key();
    let pin = public.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/rscode-theme");
    let mut files: Vec<_> = ["package.json", "README.md", "LICENSE", "CHANGELOG.md", "icon.png"]
        .into_iter()
        .map(|name| (format!("extension/{name}"), std::fs::read(root.join(name)).unwrap()))
        .collect();
    let mut manifest: Value = serde_json::from_slice(&files[0].1).unwrap();
    manifest["version"] = json!(version);
    files[0].1 = serde_json::to_vec(&manifest).unwrap();
    for entry in std::fs::read_dir(root.join("themes")).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            files.push((format!("extension/themes/{}", entry.file_name().to_string_lossy()), std::fs::read(path).unwrap()));
        }
    }
    let vsix = crate::zip::write_stored(&files.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect::<Vec<_>>());
    let signature = |data: &[u8]| STANDARD.encode(key.sign(data).to_bytes());
    let hash = |data: &[u8]| Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>();
    let payload = json!({
        "schemaVersion": 1, "registryId": id, "revision": 1, "expiresAt": "2099-01-01T00:00:00Z",
        "extensions": [{"id":"rscode.theme", "displayName":"RSCode Themes", "categories":["Themes"], "description":"Graphite",
            "versions":[{"version":version,"packageType":"vsix","engines":{"rscode":">=1.151.0.1"},
                "targetPlatform":"universal","preRelease":false,"url":format!("{base}/theme.vsix"),
                "signature":signature(&vsix),"sha256":hash(&vsix),"readme":"Graphite","changelog":"First release"}]}]
    }).to_string();
    let index = json!({"payload":STANDARD.encode(&payload),"keyId":hash(public.as_bytes()),"signature":signature(payload.as_bytes())}).to_string();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = requests.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut reader = BufReader::new(socket);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                if reader.read_line(&mut request).unwrap_or_default() == 0 {
                    return;
                }
            }
            let body = if request.starts_with("GET /theme.vsix ") { &vsix[..] } else { index.as_bytes() };
            let mut stream = reader.into_inner();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
        }
    });
    (format!("{base}/index.json"), pin, requests)
}
