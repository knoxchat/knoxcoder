//! electron-browser/startupTimings.ts `NativeStartupTimings`: `--prof-append-timers <file>` appends a line with the
//! time of this start, `--prof-duration-markers <from>-<to>` the time between two marks, then the app quits. VS Code
//! takes the same flags, so one script times both on the same marks. Left out: the columns that time V8
//! (`perfBaseline`, the heap) and the check for a newer version.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::Context as _;
use gpui::Context;

use super::Workbench;
use super::unattended_restart::EVENTUALLY;
use super::view_locations::EXPLORER_CONTAINER;
use crate::argv::ParsedArgs;
use crate::editor::is_panel_group;

/// startupTimings.ts `_appendStartupTimes`: the work that follows a start ends first.
const SETTLE: Duration = Duration::from_secs(15);

impl Workbench {
    /// `loaded_again`: `StartupKindToString` of a window that loaded another workbench, `None` for a new window.
    pub(crate) fn report_startup_timings(&self, loaded_again: Option<&'static str>, cx: &mut Context<Self>) {
        let args = crate::argv::parse_and_validate(&cx.global::<crate::AppState>().args[1..]).map(|(args, _)| args).unwrap_or_default();
        if args.non_empty_string("prof-append-timers").is_none() && args.strings("prof-duration-markers").is_empty() {
            return;
        }
        cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(EVENTUALLY).await;
            let Ok(nonstandard) = workbench.update(cx, |workbench, cx| loaded_again.map(String::from).or_else(|| workbench.nonstandard_startup(cx))) else { return };
            cx.background_executor().timer(SETTLE).await;
            // A window that loaded again meanwhile reports its own start.
            if workbench.upgrade().is_none() {
                return;
            }
            if let Err(error) = write_timings(&args, nonstandard) {
                eprintln!("{error:#}");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// `_isStandardStartup`: why this start is not comparable with others, `None` for one that is.
    fn nonstandard_startup(&self, cx: &mut Context<Self>) -> Option<String> {
        let windows = cx.windows().into_iter().filter(|window| window.downcast::<Workbench>().is_some()).count();
        if windows != 1 {
            return Some(format!("Expected window count : 1, Actual : {windows}"));
        }
        if !self.workspace_trust.is_trusted() {
            return Some("Workspace not trusted".into());
        }
        if self.side_bar_visible_container() != Some(EXPLORER_CONTAINER) {
            return Some("Explorer viewlet not visible".into());
        }
        let beside = self.editors.other_groups.iter().filter(|group| !is_panel_group(group.id) && !self.editors.is_side_group(group.id) && !group.editors.is_empty()).count();
        let editors = beside + usize::from(self.editors.active().is_some());
        if editors != 1 {
            return Some(format!("Expected text editor count : 1, Actual : {editors}"));
        }
        if !self.visible_editor_ids().iter().any(|id| matches!(id.as_str(), "workbench.editors.files.textFileEditor" | "workbench.editors.textResourceEditor")) {
            return Some("Active editor is not a text editor".into());
        }
        self.active_panel_id().map(|panel| format!("Current active panel : {}", self.container_title(panel)))
    }
}

fn write_timings(args: &ParsedArgs, nonstandard: Option<String>) -> anyhow::Result<()> {
    if let Some(file) = args.non_empty_string("prof-append-timers") {
        let elapsed = elapsed(crate::perf::between).context("the start has no time")?;
        let start = nonstandard.map_or_else(|| "standard_start".into(), |reason| format!("NO_standard_start : {reason}"));
        let commit = crate::product::get("commit").as_str().and_then(|commit| commit.get(..10)).unwrap_or("0000000000");
        append(Path::new(file), &format!("{elapsed}\t{}\t{commit}\t{}\t{start}\n", crate::product::name_short(), crate::debug::generate_uuid()))?;
    }
    let markers = args.strings("prof-duration-markers");
    if !markers.is_empty() {
        let line = durations(&markers, crate::perf::between);
        match args.non_empty_string("prof-duration-markers-file") {
            Some(file) => append(Path::new(file), &line)?,
            None => println!("{line}"),
        }
    }
    Ok(())
}

/// timerService.ts `ellapsed` of an initial start.
fn elapsed(between: impl Fn(&str, &str) -> Option<f64>) -> Option<f64> {
    between("code/didStartMain", "code/didStartWorkbench")
}

/// Each marker that has a time with it, tab-separated: `ellapsed`, or two marks joined by a dash.
fn durations(markers: &[&str], between: impl Fn(&str, &str) -> Option<f64>) -> String {
    let mut fields = Vec::new();
    for marker in markers {
        let duration = match marker.split('-').collect::<Vec<_>>()[..] {
            ["ellapsed"] => elapsed(&between),
            [from, to] => between(from, to),
            _ => None,
        };
        if let Some(duration) = duration.filter(|duration| *duration != 0.) {
            fields.push((*marker).to_owned());
            fields.push(duration.to_string());
        }
    }
    fields.join("\t") + "\n"
}

fn append(file: &Path, line: &str) -> anyhow::Result<()> {
    let opened = std::fs::OpenOptions::new().create(true).append(true).open(file);
    opened.and_then(|mut file| file.write_all(line.as_bytes())).with_context(|| format!("write {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::durations;

    #[test]
    fn a_marker_without_a_time_is_left_out() {
        let between = |from: &str, to: &str| match (from, to) {
            ("code/didStartMain", "code/didStartWorkbench") => Some(412.),
            ("code/willInitStorage", "code/didInitStorage") => Some(7.),
            ("code/willGenerateNls", "code/didGenerateNls") => Some(0.),
            _ => None,
        };
        let markers = ["ellapsed", "code/willInitStorage-code/didInitStorage", "code/willGenerateNls-code/didGenerateNls", "code/a-code/b", "code/a", "a-b-c"];
        assert_eq!(durations(&markers, between), "ellapsed\t412\tcode/willInitStorage-code/didInitStorage\t7\n");
    }
}
