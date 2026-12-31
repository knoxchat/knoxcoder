// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A part of the screen for the chat (KN-354, `screenshot.ts`), taken with the tool of the system. Only the user's command
//! takes one, and it is attached to the message, not sent.

use super::{Busy, private_folder};
use crate::{TEXTS, Window};
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use knox_types::ToastType;
use knox_types::protocol::events::UiEvent;
use serde_json::Value;
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

/// The user selects the part in this time, or the tool is stopped.
const SELECT_TIMEOUT: Duration = Duration::from_secs(300);
const UNSUPPORTED: &str = "Screenshot capture not supported on this platform. Use Ctrl+V to paste from clipboard.";
const NO_TOOL: &str = "No screenshot tool found. Install gnome-screenshot or ImageMagick.";

pub(super) type Captures = Busy<()>;

type Tool = (&'static str, Vec<OsString>);

/// The programs that let the user select a part, the first that works counts. No shell reads the file's name.
fn tools(system: &str, file: &Path) -> Vec<Tool> {
    match system {
        "macos" => vec![("screencapture", vec!["-i".into(), file.into()])],
        "linux" => vec![("gnome-screenshot", vec!["-a".into(), "-f".into(), file.into()]), ("import", vec![file.into()])],
        _ => Vec::new(),
    }
}

/// Runs the tools until one is done. False when the user called it off.
async fn capture(system: &str, tools: Vec<Tool>) -> Result<bool> {
    if tools.is_empty() {
        bail!(UNSUPPORTED);
    }
    for (program, args) in tools {
        let run = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).status();
        let status = tokio::time::timeout(SELECT_TIMEOUT, run).await.context("nothing was selected in five minutes")?;
        match status {
            Ok(status) if status.success() => return Ok(true),
            // `screencapture` ends like this after Escape.
            Ok(status) if system == "macos" && status.code() == Some(1) => return Ok(false),
            Ok(status) if system == "macos" => bail!("{program} ended with {status}"),
            Err(error) if system == "macos" => return Err(error).with_context(|| format!("{program} cannot run")),
            _ => {}
        }
    }
    bail!(NO_TOOL)
}

/// The picture as a data URL; `None` when the user called it off.
async fn picture(system: &str, tools: fn(&str, &Path) -> Vec<Tool>) -> Result<Option<String>> {
    let folder = private_folder("knox-screenshot-")?;
    let file = folder.path().join("screenshot.png");
    if !capture(system, tools(system, &file)).await? {
        return Ok(None);
    }
    match tokio::fs::read(&file).await {
        Ok(bytes) => Ok(Some(format!("data:image/png;base64,{}", BASE64_STANDARD.encode(bytes)))),
        // The tools of Linux end well and write nothing.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn take(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    // One selection at a time covers the screen.
    let Some(_capturing) = window.agent.captures.start(()) else { return Ok(Value::Null) };
    match picture(std::env::consts::OS, tools).await {
        Ok(Some(image_url)) => {
            window.messenger.send(UiEvent::AddImage { image_url, name: "screenshot.png".into() });
            window.show(ToastType::Info, TEXTS.t("screenshot.captured")).await?;
        }
        Ok(None) => {}
        Err(error) => {
            let message = TEXTS.t_with("screenshot.failed", &[("message", &format!("{error:#}"))]);
            window.show_error(message).await?;
        }
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_has_its_tools() {
        let file = Path::new("/tmp/knox-fixture/$(x) out.png");
        let of = |system| {
            tools(system, file).into_iter().map(|(program, args)| (program, args.into_iter().map(|arg| arg.into_string().unwrap()).collect::<Vec<_>>()))
        };
        let file = "/tmp/knox-fixture/$(x) out.png".to_owned();
        assert_eq!(of("macos").collect::<Vec<_>>(), [("screencapture", vec!["-i".into(), file.clone()])]);
        let linux = [("gnome-screenshot", vec!["-a".into(), "-f".into(), file.clone()]), ("import", vec![file])];
        assert_eq!(of("linux").collect::<Vec<_>>(), linux);
        assert_eq!(of("windows").count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_next_tool_runs_when_one_fails() {
        let ends = |code: u8| ("sh", vec!["-c".into(), format!("exit {code}").into()]);
        let missing = || ("knox-has-no-such-tool", Vec::new());
        let error = |result: Result<bool>| result.unwrap_err().to_string();
        assert_eq!(error(capture("windows", Vec::new()).await), UNSUPPORTED);
        assert!(!capture("macos", vec![ends(1)]).await.unwrap(), "Escape");
        assert!(error(capture("macos", vec![ends(2)]).await).starts_with("sh ended with"));
        assert!(error(capture("macos", vec![missing()]).await).contains("cannot run"));
        assert!(capture("linux", vec![missing(), ends(0)]).await.unwrap());
        assert!(capture("linux", vec![ends(1), ends(0)]).await.unwrap());
        assert_eq!(error(capture("linux", vec![missing(), ends(1)]).await), NO_TOOL);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_picture_is_a_data_url_and_none_was_called_off() {
        let draws = |_: &str, file: &Path| vec![("sh", vec!["-c".into(), "printf png-bytes > \"$0\"".into(), file.into()])];
        assert_eq!(picture("linux", draws).await.unwrap().as_deref(), Some("data:image/png;base64,cG5nLWJ5dGVz"));
        assert_eq!(picture("linux", |_, _| vec![("true", Vec::new())]).await.unwrap(), None);
        assert_eq!(picture("macos", |_, _| vec![("false", Vec::new())]).await.unwrap(), None);
    }
}
