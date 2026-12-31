// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tools that run other tools in steps. Off unless `experimental.enableCompositeTools` is set.

pub mod code_review;
pub mod health_check;
pub mod implement_feature;
pub mod investigate_bug;
pub mod learn_codebase;
pub mod migrate;
pub mod smart_edit;

use crate::context::ToolContext;
use crate::tool::{Args, Effect};
use crate::truncate::{MAX_CHARS, cap_chars};
use crate::write;
use anyhow::{Result, anyhow, bail};
use knox_config::policy::{self, PolicyInput};
use knox_config::tool_names;
use knox_types::{ContextItem, PolicyAction};
use knox_util::i18n::t_with;
use knox_util::js;
use regex::{Captures, Regex};
use serde_json::{Value, json};

/// They write files that are not in their arguments, so nothing can lock them or take them back one by one: the checkpoint of the turn has
/// them. 2.x made none, and tried again after a timeout.
const WRITES_ANY_FILE: Effect = Effect::RunsPrograms;

/// A text argument that may be blank, but has to be there.
fn given<'a>(args: &'a Args, key: &str) -> Result<&'a str> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &key)])))
}

fn list(args: &Args, key: &str) -> Option<Vec<String>> {
    Some(args.get(key)?.as_array()?.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

/// Keeps a result that grows with the workspace short.
fn capped(name: impl Into<String>, description: impl Into<String>, content: &str) -> ContextItem {
    ContextItem::new(name, description, cap_chars(content, MAX_CHARS, "name fewer files"))
}

/// The URI and the text of a file, if the policy lets `tool` have it. The policy saw the call as one of a composite tool, whose arguments
/// it does not know.
async fn read(cx: &ToolContext, tool: &str, path: &str) -> Result<(String, String)> {
    let uri = write::target(cx, path).await?;
    let dirs = match &cx.options.workspace_dirs {
        Some(dirs) => dirs.clone(),
        None => cx.ide.workspace_dirs().await?,
    };
    if policy::writes_paths(tool) {
        write::check_place(cx, tool, &uri, &dirs)?;
    } else {
        let args = json!({"filepath": path});
        let narrowing = cx.options.narrowing.as_deref().map(|narrowing| narrowing as policy::Narrowing);
        let input =
            PolicyInput { tool_name: tool, args: Some(&args), policy: cx.options.policy.as_ref(), workspace_dirs: &dirs, narrowing, ..PolicyInput::default() };
        policy::assert_allowed(&input)?;
        // Nobody can be asked here.
        if policy::evaluate(&input).action == Some(PolicyAction::Ask) {
            bail!("Read \"{path}\" with {} instead: it needs a permission.", tool_names::READ_FILE);
        }
    }
    let text = cx.ide.read_file(&uri).await?;
    Ok((uri, text))
}

/// A pattern of the model, in the syntax of JavaScript without look-around and back-references.
fn pattern(pattern: &str) -> Result<Regex> {
    Regex::new(&js::translate(pattern)).map_err(|error| anyhow!("Invalid regular expression: /{pattern}/: {error}"))
}

/// `text.replace(pattern, replacement)` with all matches: `$1`, `$&` and `$$` mean what they mean in JavaScript.
fn replace_all(text: &str, pattern: &Regex, replacement: &str) -> String {
    pattern.replace_all(text, |found: &Captures| expand(found, replacement)).into_owned()
}

fn expand(found: &Captures, replacement: &str) -> String {
    let part = re!(r"\$(?:(\$)|(&)|([0-9]{1,2}))");
    let expanded = part.replace_all(replacement, |mark: &Captures| {
        let group = |digits: &str| digits.parse().ok().filter(|group| (1..found.len()).contains(group));
        let text = |group: usize| found.get(group).map_or("", |group| group.as_str());
        match (mark.get(1), mark.get(2), mark.get(3).map_or("", |digits| digits.as_str())) {
            (Some(_), ..) => "$".to_string(),
            (_, Some(_), _) => text(0).to_string(),
            // `$12` is group 1 and a 2 when there are fewer than twelve groups.
            (.., digits) => match (group(digits), group(&digits[..1])) {
                (Some(whole), _) => text(whole).to_string(),
                (None, Some(first)) => format!("{}{}", text(first), &digits[1..]),
                _ => mark[0].to_string(),
            },
        }
    });
    expanded.into_owned()
}

#[cfg(test)]
mod tests;
