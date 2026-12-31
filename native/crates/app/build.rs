//! The NLS index: every `localize`/`localize2` call of src/vs with literal key and message, as
//! `module\tkey\tmessage` lines (the message's escapes kept), for the display language (src/nls.rs).
//! The binary's own Info.plist, for a run outside KnoxCoder.app (`cargo run`); on Windows the
//! executable's icon and version resource.

use std::path::Path;

include!("../../vscode_src.rs");

fn main() {
    let vscode = emit_vscode_src();
    let src = vscode.join("src");
    println!("cargo::rerun-if-changed={}", src.join("vs").display());
    let call = regex::Regex::new(r#"\blocalize2?\(\s*(?:'([^']+)'|"([^"]+)"|\{(?:[^{}]|\{[^{}]*\})*?\bkey\s*:\s*['"]([^'"]+)['"](?:[^{}]|\{[^{}]*\})*\})\s*,\s*(?:"((?:[^"\\\n]|\\.)*)"|'((?:[^'\\\n]|\\.)*)'|`((?:[^`\\]|\\.)*)`)"#).unwrap();
    let mut index = String::new();
    let mut files = Vec::new();
    collect_ts(&src.join("vs"), &mut files);
    files.sort();
    for file in files {
        let module = file.strip_prefix(&src).unwrap().with_extension("").to_string_lossy().replace('\\', "/");
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        for captures in call.captures_iter(&text) {
            let key = captures.get(1).or(captures.get(2)).or(captures.get(3)).unwrap().as_str();
            let message = captures.get(4).or(captures.get(5)).or(captures.get(6)).unwrap().as_str();
            if message.contains('\t') || message.contains('\n') {
                continue;
            }
            index.push_str(&format!("{module}\t{key}\t{message}\n"));
        }
    }
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("nls_index.tsv"), index).unwrap();
    match std::env::var("CARGO_CFG_TARGET_OS").unwrap().as_str() {
        "macos" => embed_info_plist(),
        "windows" => embed_windows_resources(&vscode),
        _ => {}
    }
}

/// The executable's icon and version resource (resources/win32/code.ico and the VERSIONINFO electron.rc fills):
/// Explorer, the taskbar and GPUI's window class (gpui_platform_windows `load_icon`, icon id 1) show port/AppIcon.ico.
fn embed_windows_resources(vscode: &Path) {
    let port = manifest_dir().join("../../../port");
    let upstream_package = vscode.join("package.json");
    for file in [port.join("AppIcon.ico"), port.join("product.json"), upstream_package.clone()] {
        println!("cargo::rerun-if-changed={}", file.display());
    }
    let product: serde_json::Value = serde_json::from_slice(&std::fs::read(port.join("product.json")).unwrap()).unwrap();
    let package: serde_json::Value = serde_json::from_slice(&std::fs::read(&upstream_package).unwrap()).unwrap();
    let version = format!("{}.{}", package["version"].as_str().unwrap(), product["release"]);
    let name = product["nameLong"].as_str().unwrap();
    let executable = product["applicationName"].as_str().unwrap();
    let icon = port.join("AppIcon.ico").display().to_string().replace('\\', "/");
    let numbers = version.replace('.', ",");
    let rc = format!(
        "1 ICON \"{icon}\"\n1 VERSIONINFO\nFILEVERSION {numbers}\nPRODUCTVERSION {numbers}\nBEGIN\n  BLOCK \"StringFileInfo\"\n  BEGIN\n    BLOCK \"040904B0\"\n    BEGIN\n      VALUE \"CompanyName\", \"{name}\"\n      VALUE \"FileDescription\", \"{name}\"\n      VALUE \"FileVersion\", \"{version}\"\n      VALUE \"InternalName\", \"{executable}\"\n      VALUE \"OriginalFilename\", \"{executable}.exe\"\n      VALUE \"ProductName\", \"{name}\"\n      VALUE \"ProductVersion\", \"{version}\"\n    END\n  END\n  BLOCK \"VarFileInfo\"\n  BEGIN\n    VALUE \"Translation\", 0x409, 1200\n  END\nEND\n"
    );
    let path = Path::new(&std::env::var("OUT_DIR").unwrap()).join("knoxcoder.rc");
    std::fs::write(&path, rc).unwrap();
    embed_resource::compile(&path, embed_resource::NONE).manifest_optional().unwrap();
}

/// An unbundled executable takes CFBundleName from its `__TEXT,__info_plist` section: the app menu and the Dock
/// name the product instead of the executable.
fn embed_info_plist() {
    let product = manifest_dir().join("../../../port/product.json");
    println!("cargo::rerun-if-changed={}", product.display());
    let product: serde_json::Value = serde_json::from_slice(&std::fs::read(&product).unwrap()).unwrap();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleName</key><string>{}</string><key>CFBundleDisplayName</key><string>{}</string></dict></plist>\n",
        product["nameShort"].as_str().unwrap(),
        product["nameLong"].as_str().unwrap()
    );
    let path = Path::new(&std::env::var("OUT_DIR").unwrap()).join("Info.plist");
    std::fs::write(&path, plist).unwrap();
    println!("cargo::rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", path.display());
}

/// The .ts files of `dir`, without tests and type declarations.
fn collect_ts(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "test" {
                collect_ts(&path, files);
            }
        } else if name.ends_with(".ts") && !name.ends_with(".d.ts") {
            files.push(path);
        }
    }
}
