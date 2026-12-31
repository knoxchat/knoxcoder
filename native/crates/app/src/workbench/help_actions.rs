//! The Help menu's View License (helpActions.ts `OpenLicenseUrlAction`) and Report Issue (issue.contribution.ts). There
//! is no window to write the issue in: GitHub's page for a new issue opens, with what
//! `IssueReporterModel.serialize` tells of the product and the system already in it.

use serde_json::Value;

use super::Workbench;
use super::content_hover::encode_uri_component;
use super::dialogs::os_properties;
use crate::commands::Outcome;

impl Workbench {
    pub(super) fn register_help_commands(&mut self) {
        if let Some(license) = product_url("licenseUrl") {
            self.commands.register("workbench.action.openLicenseUrl", move |_, _, _, cx| {
                cx.open_url(&license);
                Outcome::done()
            });
        }
        if let Some(issues) = product_url("reportIssueUrl") {
            for id in ["workbench.action.openIssueReporter", "vscode.openIssueReporter"] {
                let issues = issues.clone();
                self.commands.register(id, move |_, arguments, _, cx| {
                    let field = |name: &str| arguments.first().and_then(|argument| argument[name].as_str()).unwrap_or_default().to_owned();
                    let (os, arch, release) = os_properties();
                    let body = issue_body(&field("issueBody"), extension_id(&arguments), &crate::product::display_version(), &format!("{os} {arch} {release}"));
                    cx.open_url(&format!("{issues}?title={}&body={}", encode_uri_component(&field("issueTitle")), encode_uri_component(&body)));
                    Outcome::done()
                });
            }
        }
    }
}

fn product_url(key: &str) -> Option<String> {
    crate::product::get(key).as_str().filter(|url| !url.is_empty()).map(str::to_owned)
}

/// The command takes an extension's id, or an object with `extensionId`.
fn extension_id(arguments: &[Value]) -> Option<&str> {
    let argument = arguments.first()?;
    argument.as_str().or(argument["extensionId"].as_str()).filter(|id| !id.is_empty())
}

/// GitHub shows the body in English, whatever the language of the window.
fn issue_body(description: &str, extension: Option<&str>, version: &str, os: &str) -> String {
    let extension = extension.map(|id| format!("Extension: {id}\n")).unwrap_or_default();
    format!("\nType: <b>Bug</b>\n\n{description}\n\n{extension}{} version: {version}\nOS version: {os}\n", crate::product::name_long())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use serde_json::json;

    #[gpui::test]
    fn the_help_menu_opens_the_license_and_the_page_of_a_new_issue(cx: &mut TestAppContext) {
        let (workbench, cx) = crate::workbench::update::tests::workbench(cx);
        let mut run = |id: &str, arguments: Vec<serde_json::Value>| {
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(id, arguments, window, cx)));
            cx.run_until_parked();
            cx.opened_url().unwrap_or_default()
        };
        assert_eq!(run("workbench.action.openLicenseUrl", Vec::new()), "https://github.com/knoxchat/knoxcoder/blob/main/LICENSE.txt");
        let issue = run("workbench.action.openIssueReporter", Vec::new());
        assert!(issue.starts_with("https://github.com/knoxchat/knoxcoder/issues/new?title=&body=%0AType%3A"), "{issue}");
        assert!(issue.contains("KnoxCoder%20version%3A") && issue.contains("OS%20version%3A"), "{issue}");
        let issue = run("vscode.openIssueReporter", vec![json!({ "extensionId": "acme.tool", "issueTitle": "It & that", "issueBody": "Steps" })]);
        assert!(issue.contains("?title=It%20%26%20that&") && issue.contains("Steps") && issue.contains("Extension%3A%20acme.tool"), "{issue}");
    }

    #[test]
    fn the_help_menu_lists_both() {
        let items = crate::menus::workbench_menus();
        for (id, group) in [("workbench.action.openLicenseUrl", "4_legal"), ("workbench.action.openIssueReporter", "3_feedback")] {
            assert!(items.iter().any(|item| item.menu == crate::menus::MenuId::MenubarHelpMenu && item.group == group && matches!(&item.entry, crate::menus::Entry::Command { id: found, .. } if found == id)), "{id}");
        }
    }
}
