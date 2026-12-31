// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The card of the tool search (K-021).

use knox_util::js;
use serde_json::Value;

use super::output;
use crate::state::ToolCall;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolSearch {
    /// The names the model asked for, else its words.
    pub requested: String,
    pub loaded: Vec<String>,
    /// Those it could call before.
    pub already: Vec<String>,
    pub no_match: bool,
}

pub fn parse(call: &ToolCall) -> ToolSearch {
    let names: Vec<_> = call.parsed_args.get("names").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let query = call.parsed_args.get("query").and_then(Value::as_str).unwrap_or_default();
    let output = output::text(call);
    let list = |pattern: &regex::Regex| {
        let list = pattern.captures(&output).map(|found| found.extract::<1>().1[0]).unwrap_or_default();
        list.split(',').map(js::trim).filter(|name| !name.is_empty()).map(Into::into).collect()
    };
    ToolSearch {
        requested: if names.is_empty() { js::trim(query).into() } else { names.join(", ") },
        loaded: list(re!(r"(?m)^Loaded: ([^\n]*?)\. Call them")),
        already: list(re!(r"(?m)^Already available: ([^\n]*?)\.$")),
        no_match: output.lines().any(|line| line.starts_with("No tool matched.")),
    }
}

#[cfg(test)]
mod tests {
    use knox_types::ToolStatus;

    use super::*;
    use crate::json;

    #[test]
    fn loaded_available_and_missing() {
        let parse = |args: &str, output: &str| {
            let mut call = ToolCall::new("t", "builtin_tool_search", args, ToolStatus::Done);
            (call.parsed_args, call.output) = (json::parse_args(args), Some(output.into()));
            parse(&call)
        };
        let search = |requested: &str, loaded: &[&str], already: &[&str], no_match| ToolSearch {
            requested: requested.into(),
            loaded: loaded.iter().map(ToString::to_string).collect(),
            already: already.iter().map(ToString::to_string).collect(),
            no_match,
        };
        assert_eq!(
            parse(r#"{"names": ["git_log", "git_blame"]}"#, "Loaded: builtin_git_log, builtin_git_blame. Call them on your next step."),
            search("git_log, git_blame", &["builtin_git_log", "builtin_git_blame"], &[], false)
        );
        assert_eq!(
            parse(r#"{"query": "git"}"#, "Loaded: builtin_git_log. Call them on your next step.\nAlready available: builtin_git_diff."),
            search("git", &["builtin_git_log"], &["builtin_git_diff"], false)
        );
        assert_eq!(parse(r#"{"query": "zzz"}"#, "No tool matched. Available to load: builtin_a, builtin_b."), search("zzz", &[], &[], true));
    }
}
