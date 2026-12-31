// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_kconfig` (`implementations/kconfig.ts`).

use crate::context::ToolContext;
use crate::folders::{has_file, read_named};
use crate::ripgrep;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, text};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::{ContextItem, Ide, SearchOptions};
use knox_util::{js, uri};
use serde_json::json;

pub struct Kconfig;

#[async_trait]
impl BuiltinTool for Kconfig {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::KCONFIG,
            titles: ["kconfig", "wouldLikeToKconfig", "isReadingKconfig", "hasReadKconfig"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Read Linux/.config symbols without dumping thousands of lines.

Ops:
- get: value of one CONFIG_* from .config (not the whole file)
- search: find a symbol in Kconfig files (rg)
- list: CONFIG_* names matching prefix (cap 40)

If scripts/config exists, the result mentions it. Do not run menuconfig."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["op"],
                "properties": {
                    "op": {"type": "string", "enum": ["get", "search", "list"], "description": "get, search, or list"},
                    "symbol": {"type": "string", "description": "CONFIG_FOO or FOO (get/search)"},
                    "prefix": {"type": "string", "description": "Prefix for list (e.g. CONFIG_MMU or MMU)"},
                    "path": {"type": "string", "description": "Optional .config or Kconfig directory (default workspace root)"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let ide = &*cx.ide;
        let op = text(&args, "op").or_else(|| text(&args, "action")).unwrap_or_default().to_lowercase();
        let symbol = ["symbol", "query"].iter().find_map(|key| args.get(*key)?.as_str()).unwrap_or_default();
        let (path, prefix) = (text(&args, "path"), text(&args, "prefix"));
        let config = || read_named(ide, path, &[".config"], NO_CONFIG);
        let (description, content) = match &*op {
            "" => ("invalid op".into(), "Missing op. Use get, search, or list.".into()),
            "get" => match config_symbol(symbol) {
                None => ("missing symbol".into(), "get needs symbol=CONFIG_FOO (or FOO).".into()),
                Some(symbol) => match config().await? {
                    Err(missing) => ("missing .config".into(), missing.into()),
                    Ok(config) => {
                        let hint = script_hint(&symbol, ide).await?;
                        match value_in(&config, &symbol) {
                            Some(value) => (symbol.clone(), format!("{symbol}={value}{hint}")),
                            None => ("not found".into(), format!("{symbol} is not in .config.{hint}")),
                        }
                    }
                },
            },
            "list" => match config().await? {
                Err(missing) => ("missing .config".into(), missing.into()),
                Ok(config) => ("list".into(), list(&config, prefix.unwrap_or(symbol))),
            },
            "search" => match Some(js::trim(symbol)).filter(|query| !query.is_empty()).or(prefix) {
                None => ("missing query".into(), "search needs symbol=CONFIG_FOO (or a Kconfig identifier).".into()),
                Some(query) => {
                    let options = SearchOptions {
                        path: path.filter(|path| *path != ".").map(str::to_string),
                        file_glob: Some("*Kconfig*".into()),
                        max_results: Some(MAX_FOUND),
                        ..SearchOptions::default()
                    };
                    let folders: Vec<_> = ide.workspace_dirs().await?.iter().map(|dir| uri::to_path(dir)).collect();
                    let wanted = query.strip_prefix("CONFIG_").unwrap_or(query);
                    let mut found = ripgrep::search(&cx.services.ripgrep, &folders, wanted, &options, ripgrep::time_limit()).await?;
                    if js::trim(&found).is_empty() {
                        found = format!("No Kconfig hits for {query}. Try builtin_exact_search query={query} fileGlob=*Kconfig*.");
                    }
                    let hint = script_hint(&config_symbol(query).unwrap_or_default(), ide).await?;
                    ("search".into(), js::trim(&found).to_string() + &hint)
                }
            },
            _ => ("invalid op".into(), format!("Unknown op {op}. Use get, search, or list.")),
        };
        Ok(vec![ContextItem::new("Kconfig", description, content)])
    }
}

const NO_CONFIG: &str = "No .config found. Configure the kernel (make defconfig / olddefconfig) first. Do not dump Kconfig via menuconfig.";
const MAX_LISTED: usize = 40;
const MAX_FOUND: u32 = 30;

/// `FOO` and `CONFIG_FOO` as `CONFIG_FOO`.
fn config_symbol(name: &str) -> Option<String> {
    let name = js::trim(name);
    let name = name.strip_prefix("CONFIG_").unwrap_or(name);
    (!name.is_empty()).then(|| format!("CONFIG_{name}"))
}

/// What a `.config` says about a symbol.
fn value_in(config: &str, symbol: &str) -> Option<String> {
    let unset = format!("# {symbol} is not set");
    if config.split('\n').any(|line| line.strip_prefix(&*unset).is_some_and(|rest| js::trim(rest).is_empty())) {
        return Some("n (not set)".into());
    }
    let value = config.split('\n').find_map(|line| line.strip_prefix(symbol)?.strip_prefix('='))?;
    Some(js::trim(value).into())
}

/// The lines about the symbols with this prefix, also those that are not set.
fn list(config: &str, prefix: &str) -> String {
    let prefix = config_symbol(prefix).unwrap_or_else(|| "CONFIG_".into());
    let is_wanted = |line: &&str| line.strip_prefix("# ").unwrap_or(line).starts_with(&prefix);
    let lines: Vec<&str> = config.split('\n').map(js::trim).filter(is_wanted).take(MAX_LISTED).collect();
    if lines.is_empty() {
        return "(no matching CONFIG_* symbols)".into();
    }
    let footer = if lines.len() == MAX_LISTED { format!("\ntruncated at {MAX_LISTED}; pass a narrower prefix") } else { String::new() };
    lines.join("\n") + &footer
}

/// The kernel has a script that reads and changes the file.
async fn script_hint(symbol: &str, ide: &dyn Ide) -> Result<String> {
    let name = symbol.strip_prefix("CONFIG_").unwrap_or(symbol);
    Ok(if has_file(ide, "scripts/config").await? {
        format!("\n\nscripts/config is present: `scripts/config --file .config --state {name}`")
    } else {
        String::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Services;
    use crate::ripgrep::tests::binary;
    use crate::testing::{Workshop, run};
    use std::sync::Arc;

    const CONFIG: &str = "CONFIG_X86_64=y\n# CONFIG_MMU is not set\nCONFIG_LOCALVERSION=\"-knox\"\nCONFIG_PRINTK=y";

    #[test]
    fn one_symbol_is_read() {
        assert_eq!(config_symbol(" FOO").as_deref(), Some("CONFIG_FOO"));
        assert_eq!((config_symbol("CONFIG_"), config_symbol(" ")), (None, None));
        for (symbol, value) in
            [("CONFIG_X86_64", Some("y")), ("CONFIG_MMU", Some("n (not set)")), ("CONFIG_LOCALVERSION", Some("\"-knox\"")), ("CONFIG_X86", None)]
        {
            assert_eq!(value_in(CONFIG, symbol).as_deref(), value, "{symbol}");
        }
    }

    #[test]
    fn symbols_are_listed_by_prefix() {
        assert_eq!(list(CONFIG, "CONFIG_P"), "CONFIG_PRINTK=y");
        assert_eq!(list(CONFIG, "MM"), "# CONFIG_MMU is not set");
        assert_eq!(list(CONFIG, "").lines().count(), 4);
    }

    /// The texts are those of 2.x.
    #[tokio::test]
    async fn a_symbol_is_searched_in_the_kconfig_files() {
        let Some(ripgrep) = binary() else { return };
        let workshop = Workshop::new().await;
        workshop.write(".config", CONFIG);
        workshop.write("lib/Kconfig.debug", "menu \"printk\"\nconfig PRINTK_TIME\n\tbool \"Show timing\"\n");
        workshop.write("scripts/config", "");
        workshop.write("lib/printk.c", "PRINTK_TIME\n");
        let mut cx = workshop.context();
        cx.services = Arc::new(Services { ripgrep, ..Services::default() });
        for (args, content) in [
            (
                json!({"symbol": "CONFIG_PRINTK_TIME"}),
                "./lib/Kconfig.debug\n1-menu \"printk\"\n2:config PRINTK_TIME\n3-\tbool \"Show timing\"\n\nscripts/config is present: `scripts/config --file .config --state PRINTK_TIME`",
            ),
            (json!({"symbol": "NOPE"}), "No matches found\n\nscripts/config is present: `scripts/config --file .config --state NOPE`"),
            (
                json!({"symbol": "PRINTK", "path": "lib"}),
                "lib/Kconfig.debug\n1:menu \"printk\"\n2:config PRINTK_TIME\n3-\tbool \"Show timing\"\n\nscripts/config is present: `scripts/config --file .config --state PRINTK`",
            ),
        ] {
            let mut args = args;
            args["op"] = "search".into();
            assert_eq!(run(&Kconfig, args, &cx).await.unwrap()[0].content, content);
        }
    }
}
