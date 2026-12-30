//! A Zed package to test with: Zed's TOML language and grammar from `port/fixtures/zed-toml`, a language Zed calls
//! like VS Code's `shellscript`, a hidden one, a theme family (and one that does not parse), an icon theme, a
//! snippets file and a debug adapter.

use std::path::Path;

/// Writes the package into `folder`, after removing what was there.
pub fn write_package(folder: &Path) {
    let _ = std::fs::remove_dir_all(folder);
    let fixture = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../port/fixtures/zed-toml"));
    let write = |path: &str, text: &str| {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("extension.toml", MANIFEST);
    std::fs::create_dir_all(folder.join("grammars")).unwrap();
    std::fs::copy(fixture.join("toml.wasm"), folder.join("grammars/toml.wasm")).unwrap();
    std::fs::create_dir_all(folder.join("languages/toml")).unwrap();
    for file in ["config.toml", "highlights.scm", "outline.scm"] {
        std::fs::copy(fixture.join(file), folder.join("languages/toml").join(file)).unwrap();
    }
    write("languages/shell/config.toml", "name = \"Shell Script\"\ngrammar = \"bash\"\npath_suffixes = [\"sh\", \"PKGBUILD\"]\ntab_size = 2\ndebuggers = [\"rdbg\"]\n");
    write("languages/hidden/config.toml", "name = \"Inline\"\nhidden = true\nhard_tabs = true\nsoft_wrap = \"editor_width\"\n");
    write("themes/family.json", r##"{ "name": "Fam", "themes": [{ "name": "Fam Dark", "appearance": "dark", "style": { "editor.background": "#101010ff", "syntax": { "keyword": { "color": "#ff0000ff" } } } }, { "name": "Fam Light", "appearance": "light", "style": {} }] }"##);
    write("themes/broken.json", "{ not json");
    write("icon_themes/icons.json", r#"{ "name": "I", "themes": [{ "name": "Icons", "appearance": "dark", "file_suffixes": { "toml": "toml" }, "file_icons": { "toml": { "path": "icons/toml.svg" } } }] }"#);
    write("snippets.json", r#"{ "Table": { "prefix": "table", "body": "[$1]" } }"#);
    write("debug_adapter_schemas/rdbg.json", r#"{ "properties": { "script": { "type": "string" } } }"#);
}

pub const MANIFEST: &str = r#"
id = "toml"
name = "TOML"
description = "TOML support."
version = "1.1.0"
schema_version = 1
authors = ["Ada Example <ada@example.com>"]
repository = "https://github.com/zed-extensions/toml"

[language_servers.taplo]
name = "Taplo"
languages = ["TOML"]

[grammars.toml]
repository = "https://github.com/tree-sitter/tree-sitter-toml"
commit = "342d9be207c2dba869b9967124c679b5e6fd0ebe"

[debug_adapters.rdbg]
"#;
