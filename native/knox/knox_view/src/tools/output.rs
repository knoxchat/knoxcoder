// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a call returned, and the line that sums it up.

use knox_types::ToolStatus;
use knox_util::js;

use crate::activity::step_detail;
use crate::state::{ToolCall, ToolOutputItem};

pub fn join(items: &[ToolOutputItem]) -> String {
    items.iter().map(|item| item.content.as_str()).filter(|content| !content.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The output as one text.
pub fn text(call: &ToolCall) -> String {
    if call.output_items.is_empty() { call.output.clone().unwrap_or_default() } else { join(&call.output_items) }
}

/// `41 lines`, or the short description of the result.
fn hint(call: &ToolCall) -> Option<String> {
    if call.status == ToolStatus::Canceled {
        return Some("canceled".into());
    }
    let first = call.output_items.first();
    let output = first.map(|item| item.content.as_str()).or(call.output.as_deref()).unwrap_or_default();
    let lines = output.split('\n').count();
    if lines > 1 {
        return Some(format!("{lines} lines"));
    }
    let description = first.and_then(|item| item.description.as_deref()).map(js::trim).filter(|text| !text.is_empty() && js::len(text) < 80);
    description.map(Into::into).or_else(|| step_detail(&call.name, &call.parsed_args))
}

/// The line on a folded card: `a.ts · 41 lines`.
pub fn summary(call: &ToolCall) -> String {
    let detail = step_detail(&call.name, &call.parsed_args);
    let hint = hint(call).filter(|hint| Some(hint) != detail.as_ref());
    detail.into_iter().chain(hint).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use crate::json;

    use super::*;

    #[test]
    fn summaries() {
        let call = |content: &str, description: &str| {
            let mut call = ToolCall::new("t1", "builtin_read_file", r#"{"filepath":"src/a.ts"}"#, ToolStatus::Done);
            call.parsed_args = json::parse_args(&call.arguments);
            call.output_items = vec![ToolOutputItem { name: Some("src/a.ts".into()), description: Some(description.into()), content: content.into() }];
            call
        };
        assert_eq!(summary(&call(&"line\n".repeat(40), "file")), "a.ts · 41 lines");
        assert_eq!(summary(&call("x", "file")), "a.ts · file");
        assert_eq!(summary(&call("x", "a.ts")), "a.ts");
        assert_eq!(summary(&ToolCall { status: ToolStatus::Canceled, ..call("x", "") }), "a.ts · canceled");
        assert_eq!(text(&call("x", "")), "x");
    }
}
