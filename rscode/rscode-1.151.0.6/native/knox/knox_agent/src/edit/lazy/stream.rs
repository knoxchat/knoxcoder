// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lets a model rewrite the file with the new code in it, and fills in what the model marks as unchanged.

use super::replace::{LINES_BELOW, replacement_by_matching, replacement_by_model};
use crate::edit::{DiffStream, LineStream, lines, split_lines, stream_diff};
use anyhow::{Result, bail};
use async_stream::try_stream;
use futures::{StreamExt, TryStreamExt, stream};
use knox_types::{CancellationToken, ChatMessage, CompletionOptions, Llm};
use knox_util::i18n::t_with;
use std::sync::Arc;

const UNCHANGED_CODE: &str = "UNCHANGED CODE";

/// `fast_llm` finds unchanged code that the lines around its mark do not. Only models that follow the format are supported.
pub async fn stream_lazy_apply(
    old_code: &str,
    filename: &str,
    new_code: &str,
    llm: &dyn Llm,
    fast_llm: Arc<dyn Llm>,
    cancel: CancellationToken,
) -> Result<DiffStream> {
    if !llm.model().contains("sonnet") {
        bail!(t_with("modelDoesNotSupportLazy", &[("model", &llm.model())]));
    }
    let answer = llm.stream_chat(lazy_apply_prompt(old_code, filename, new_code), cancel.clone(), CompletionOptions::default()).await?;
    let code = lines::stop_at(lines::stream_lines(lines::chat_text(answer)), &["```"]);
    let code = lines::trim_line_ends(lines::drop_first_empty_line(code));
    let old_lines = split_lines(old_code).into_iter().map(str::to_owned).collect();
    let code = fill_unchanged_code(code, old_code.to_owned(), fast_llm, cancel);
    Ok(lines::drop_empty_insertions(stream_diff(old_lines, code)))
}

fn lazy_apply_prompt(old_code: &str, filename: &str, new_code: &str) -> Vec<ChatMessage> {
    let request = format!(
        "ORIGINAL CODE:
```{filename}
{old_code}
```

NEW CODE:
```
{new_code}
```

Above is a code block containing the original version of a file (ORIGINAL CODE) and below it is a code snippet (NEW CODE) that was suggested as modification \
to the original file. Your task is to apply the NEW CODE to the ORIGINAL CODE and show what the entire file would look like after it is applied.
- Your response should be a code block containing a rewritten version of the file.
- Whenever any part of the code is the same as before, you may simply indicate this with a comment that says \"{UNCHANGED_CODE}\" instead of rewriting.
- You must keep at least one line above and below from the original code, so that we can identify what the previous code was.
- Do not place miscellaneous \"{UNCHANGED_CODE}\" comments at the top or bottom of the file when there is nothing to replace them.
- The code should always be syntactically valid, even with the comments."
    );
    let answer = format!("Sure! Here's the modified version of the file after applying the new code:\n```{filename}");
    vec![ChatMessage::user(request), ChatMessage::assistant(answer)]
}

fn fill_unchanged_code(mut code: LineStream, old_code: String, fast_llm: Arc<dyn Llm>, cancel: CancellationToken) -> LineStream {
    try_stream! {
        let mut written: Vec<String> = Vec::new();
        while let Some(line) = code.next().await.transpose()? {
            if !line.contains(UNCHANGED_CODE) {
                written.push(line.clone());
                yield line;
                continue;
            }
            // The lines after the mark say where the unchanged code ends.
            let below: Vec<String> = code.by_ref().take(LINES_BELOW).try_collect().await?;
            let mut unchanged = unchanged_code(&old_code, &written, &below, &*fast_llm, cancel.clone()).await?;
            while let Some(line) = unchanged.next().await.transpose()? {
                written.push(line.clone());
                yield line;
            }
            for line in below {
                written.push(line.clone());
                yield line;
            }
        }
    }
    .boxed()
}

async fn unchanged_code(old_code: &str, before: &[String], after: &[String], fast_llm: &dyn Llm, cancel: CancellationToken) -> Result<LineStream> {
    let old_lines: Vec<&str> = old_code.split('\n').collect();
    match replacement_by_matching(&old_lines, before, after) {
        // One empty line is taken for nothing to fill in.
        Some([""]) => Ok(stream::empty().boxed()),
        Some(lines) => Ok(stream::iter(lines.iter().map(|line| Ok((*line).to_owned())).collect::<Vec<_>>()).boxed()),
        None => replacement_by_model(fast_llm, old_code, before, after, cancel).await,
    }
}
