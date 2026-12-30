//! viewsWelcomeContribution.ts and viewPane.ts `ViewWelcomeController`: the welcome content of the Explorer's
//! empty view, the Source Control view and empty extension tree views, registered by the workbench and by `contributes.viewsWelcome`.

use std::ops::Range;

use exthost::scan::ScannedExtension;
use gpui::{div, prelude::FluentBuilder, px, Context, Div, InteractiveElement, InteractiveText, ParentElement, StatefulInteractiveElement, Styled, StyledText, Window};

use super::opener::{OpenOptions, Target};
use super::Workbench;
use crate::contextkey::Expr;
use crate::notifications::{parse_linked_text, Node};

/// explorerViewlet.ts `EmptyView.ID`.
pub const EXPLORER_EMPTY_VIEW: &str = "workbench.explorer.emptyView";
/// scm.ts `VIEW_PANE_ID`.
pub const SCM_VIEW: &str = "workbench.scm";

/// `IViewContentDescriptor`; a `when` of "default" shows only while no other content of the view does.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewContent {
    pub content: String,
    pub when: Option<String>,
    pub precondition: Option<String>,
    pub group: Option<String>,
    pub order: Option<f64>,
}

/// explorerViewlet.ts and scm.contribution.ts registrations for a local desktop window (the remote one is left out).
fn workbench_contents(view: &str) -> Vec<ViewContent> {
    let content = |content: String, when: &str, group: Option<&str>| ViewContent { content, when: Some(when.into()), precondition: None, group: group.map(str::to_owned), order: group.map(|_| 1.) };
    match view {
        super::view_panes::SCM_HISTORY_VIEW => vec![content(
            crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scm.contribution#no history items"), "The selected source control provider does not have any source control history items.").into_owned(),
            "scmHistoryItemCount == 0",
            None,
        )],
        EXPLORER_EMPTY_VIEW => {
            let open = crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/explorerViewlet#openFolder"), "Open Folder");
            let recent = crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/explorerViewlet#openRecent"), "Open Recent");
            let add = crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/explorerViewlet#addAFolder"), "add a folder");
            let open_folder = format!("[{open}](command:workbench.action.files.openFolder)");
            vec![
                content(crate::nls::localize_args("vs/workbench/contrib/files/browser/explorerViewlet#noWorkspaceHelp", "You have not yet added a folder to the workspace.\n{0}", &[&format!("[{open}](command:workbench.action.addRootFolder)")]), "workbenchState == 'workspace' && openFolderWorkspaceSupport", Some("2_open")),
                content(
                    crate::nls::localize_args("vs/workbench/contrib/files/browser/explorerViewlet#noFolderHelpWeb", "You have not yet opened a folder.\n{0}\n{1}", &[&format!("[{open}](command:workbench.action.files.openFolderViaWorkspace)"), &format!("[{recent}](command:workbench.action.openRecent)")]),
                    "workbenchState == 'workspace' && !openFolderWorkspaceSupport",
                    Some("2_open"),
                ),
                content(
                    crate::nls::localize_args("vs/workbench/contrib/files/browser/explorerViewlet#noFolderButEditorsHelp", "You have not yet opened a folder.\n{0}\nOpening a folder will close all currently open editors. To keep them open, {1} instead.", &[&open_folder, &format!("[{add}](command:workbench.action.addRootFolder)")]),
                    "editorIsOpen && (workbenchState != 'workspace' && remoteName == '' || workbenchState != 'workspace' && isWeb)",
                    Some("2_open"),
                ),
                content(crate::nls::localize_args("vs/workbench/contrib/files/browser/explorerViewlet#noFolderHelp", "You have not yet opened a folder.\n{0}", &[&open_folder]), "!editorIsOpen && (workbenchState != 'workspace' && remoteName == '' || workbenchState != 'workspace' && isWeb)", Some("2_open")),
            ]
        }
        SCM_VIEW => vec![
            content(crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scm.contribution#no open repo"), "No source control providers registered.").into_owned(), "default", None),
            content(
                crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scm.contribution#no open repo in an untrusted workspace"), "None of the registered source control providers work in Restricted Mode.").into_owned(),
                "scm.providerCount == 0 && isWorkspaceTrustEnabled && !isWorkspaceTrusted",
                None,
            ),
            content(
                format!("[{}](command:workbench.trust.manage)", crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/scm.contribution#manageWorkspaceTrustAction"), "Manage Workspace Trust")),
                "scm.providerCount == 0 && isWorkspaceTrustEnabled && !isWorkspaceTrusted",
                None,
            ),
        ],
        _ => Vec::new(),
    }
}

/// viewsWelcomeExtensionPoint.ts `ViewIdentifierMap`.
fn view_id(view: &str) -> &str {
    match view {
        "explorer" => EXPLORER_EMPTY_VIEW,
        "debug" => "workbench.debug.welcome",
        "scm" => SCM_VIEW,
        "testing" => "workbench.view.testing",
        view => view,
    }
}

/// The view's contents in registration order: the workbench's, then each extension's `viewsWelcome` entries.
pub fn view_contents(view: &str, extensions: &[ScannedExtension]) -> Vec<ViewContent> {
    let mut contents = workbench_contents(view);
    for extension in extensions {
        let proposals = extension.description["enabledApiProposals"].as_array();
        let grouping = proposals.is_some_and(|proposals| proposals.iter().any(|proposal| proposal.as_str().is_some_and(|name| name.split('@').next() == Some("contribViewsWelcome"))));
        for welcome in extension.description["contributes"]["viewsWelcome"].as_array().into_iter().flatten() {
            if crate::contextkey::truthy(welcome.get("group")) && !grouping {
                let message = crate::nls::localize_args(
                    "vs/workbench/contrib/welcomeViews/common/viewsWelcomeContribution#ViewsWelcomeExtensionPoint.proposedAPI",
                    "The viewsWelcome contribution in '{0}' requires 'enabledApiProposals: [\"contribViewsWelcome\"]' in order to use the 'group' proposed property.",
                    &[&extension.id],
                );
                crate::perf::extension_point_message(&extension.id, crate::notifications::Severity::Warning, message);
            }
            let (Some(target), Some(content)) = (welcome["view"].as_str(), welcome["contents"].as_str()) else { continue };
            if view_id(target) != view {
                continue;
            }
            // parseGroupAndOrder: `group` needs the contribViewsWelcome proposal; "group@order".
            let (group, order) = match welcome["group"].as_str().filter(|_| grouping) {
                Some(group) => match group.rfind('@').filter(|index| *index > 0) {
                    Some(index) => (Some(group[..index].to_owned()), group[index + 1..].parse::<f64>().ok().filter(|order| *order != 0.)),
                    None => (Some(group.to_owned()), None),
                },
                None => (None, None),
            };
            let string = |key: &str| welcome[key].as_str().map(str::to_owned);
            contents.push(ViewContent { content: content.to_owned(), when: string("when"), precondition: string("enablement"), group, order });
        }
    }
    // views.ts `compareViewContentDescriptors`, a stable sort.
    contents.sort_by(|a, b| {
        let group = |content: &ViewContent| content.group.clone().unwrap_or_else(|| "9_more".into());
        group(a).cmp(&group(b)).then(a.order.unwrap_or(5.).total_cmp(&b.order.unwrap_or(5.)))
    });
    contents
}

/// `ViewWelcomeController.getContentDescriptors`: the contents whose `when` holds, else the default one.
pub fn visible_contents(contents: &[ViewContent], context: &crate::contextkey::KeyContext) -> Vec<ViewContent> {
    let holds = |when: &Option<String>| when.as_deref().and_then(Expr::deserialize).is_none_or(|when| when.evaluate(context));
    let visible: Vec<ViewContent> = contents.iter().filter(|content| content.when.as_deref() != Some("default") && holds(&content.when)).cloned().collect();
    if visible.is_empty() {
        return contents.iter().filter(|content| content.when.as_deref() == Some("default")).take(1).cloned().collect();
    }
    visible
}

impl Workbench {
    /// The view's `.welcome-view-content`, or `None` when no content shows.
    pub(super) fn view_welcome(&self, view: &str, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let mut context = self.key_context(window);
        if view == super::view_panes::SCM_HISTORY_VIEW {
            context.insert("scmHistoryItemCount".into(), serde_json::json!(self.scm_graph.view_models.len()));
        }
        let contents = visible_contents(&view_contents(view, &self.extensions), &context);
        if contents.is_empty() {
            return None;
        }
        let mut body = div().px(px(20.)).pb(px(13.)).flex().flex_col().items_center().text_size(px(13.)).line_height(px(18.2)).text_color(self.foreground_or("sideBar.foreground"));
        let mut index = 0;
        for content in contents {
            let enabled = content.precondition.as_deref().and_then(Expr::deserialize).is_none_or(|precondition| precondition.evaluate(&context));
            for line in content.content.split('\n').map(str::trim).filter(|line| !line.is_empty()) {
                index += 1;
                let nodes = parse_linked_text(line);
                body = match nodes.as_slice() {
                    [Node::Link { label, href, .. }] => body.child(self.view_welcome_button(index, label, href, enabled, cx)),
                    _ => body.child(div().w_full().mt(px(13.)).child(self.view_welcome_paragraph(index, &nodes, enabled, cx))),
                };
            }
        }
        Some(body)
    }

    /// A `.button-container` with its `monaco-text-button` (`supportIcons`), at most 300px wide; button.css dims a
    /// disabled one.
    fn view_welcome_button(&self, index: usize, label: &str, href: &str, enabled: bool, cx: &mut Context<Self>) -> Div {
        let hover = self.color("button.hoverBackground");
        let foreground = self.color("button.foreground");
        let href = href.to_owned();
        div().w_full().max_w(px(300.)).mt(px(13.)).child(
            div()
                .id(("view-welcome-button", index))
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .text_size(px(12.))
                .line_height(px(16.))
                .bg(self.color("button.background"))
                .text_color(foreground)
                .border_1()
                .border_color(self.theme.color("button.border").unwrap_or(gpui::transparent_black().into()))
                .child(self.button_label(label, foreground))
                .when(!enabled, |button| button.opacity(0.4))
                .when(enabled, |button| {
                    button.cursor_pointer().hover(move |button| button.bg(hover)).on_click(cx.listener(move |workbench, _, window, cx| {
                        drop(workbench.open_link(Target::Text(href.clone()), OpenOptions { allow_commands: true, ..Default::default() }, window, cx));
                    }))
                }),
        )
    }

    /// A `<p>` of text and `Link`s; a disabled command link takes no click.
    fn view_welcome_paragraph(&self, index: usize, nodes: &[Node], enabled: bool, cx: &mut Context<Self>) -> InteractiveText {
        let mut text = String::new();
        let mut links: Vec<(Range<usize>, String)> = Vec::new();
        for node in nodes {
            match node {
                Node::Text(value) => text.push_str(value),
                Node::Link { label, href, .. } => {
                    links.push((text.len()..text.len() + label.len(), href.clone()));
                    text.push_str(label);
                }
            }
        }
        let clickable: Vec<(Range<usize>, String)> = links.iter().filter(|(_, href)| enabled || !href.starts_with("command:")).cloned().collect();
        let link_color = self.color("textLink.foreground");
        let disabled_color = self.color("disabledForeground");
        let highlights = links.iter().map(|(range, href)| {
            let color = if enabled || !href.starts_with("command:") { link_color } else { disabled_color };
            (range.clone(), gpui::HighlightStyle { color: Some(color.into()), ..Default::default() })
        });
        let weak = cx.entity().downgrade();
        let ranges = clickable.iter().map(|(range, _)| range.clone()).collect();
        InteractiveText::new(("view-welcome-text", index), StyledText::new(text).with_highlights(highlights)).on_click(ranges, move |clicked, window, cx| {
            let href = clickable[clicked].1.clone();
            let _ = weak.update(cx, |workbench, cx| drop(workbench.open_link(Target::Text(href), OpenOptions { allow_commands: true, ..Default::default() }, window, cx)));
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn extension(proposals: Value, welcomes: Value) -> ScannedExtension {
        ScannedExtension { id: "vscode.git".into(), location: "/x".into(), description: json!({ "enabledApiProposals": proposals, "contributes": { "viewsWelcome": welcomes } }).into() }
    }

    fn context(pairs: &[(&str, Value)]) -> crate::contextkey::KeyContext {
        pairs.iter().map(|(key, value)| (key.to_string(), value.clone())).collect()
    }

    #[test]
    fn extension_contents_map_the_view_and_sort_by_group_and_order() {
        let git = extension(
            json!(["contribViewsWelcome"]),
            json!([
                { "view": "explorer", "contents": "learn", "group": "5_scm@10" },
                { "view": "explorer", "contents": "clone", "group": "5_scm@1" },
                { "view": "scm", "contents": "other view" },
            ]),
        );
        let contents: Vec<String> = view_contents(EXPLORER_EMPTY_VIEW, &[git]).into_iter().map(|content| content.content).collect();
        assert_eq!(contents.len(), 6);
        assert!(contents[..4].iter().all(|content| content.contains("folder")), "2_open sorts before 5_scm: {contents:?}");
        assert_eq!(contents[4..], ["clone".to_string(), "learn".to_string()]);
    }

    #[test]
    fn group_needs_the_proposal() {
        let contents = view_contents("custom", &[extension(json!([]), json!([{ "view": "custom", "contents": "a", "group": "1_first@2" }]))]);
        assert_eq!((contents[0].group.clone(), contents[0].order), (None, None));
        let warning = "The viewsWelcome contribution in 'vscode.git' requires 'enabledApiProposals: [\"contribViewsWelcome\"]' in order to use the 'group' proposed property.";
        assert!(crate::perf::messages("vscode.git").contains(&(crate::notifications::Severity::Warning, warning.to_owned())));
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/welcomeViews/common/viewsWelcomeContribution": {
                "ViewsWelcomeExtensionPoint.proposedAPI": "Der viewsWelcome-Beitrag in '{0}' erfordert 'enabledApiProposals: [\"contribViewsWelcome\"]', um die vorgeschlagene Eigenschaft 'group' zu verwenden.",
            },
        }));
        let _ = view_contents("custom", &[extension(json!([]), json!([{ "view": "custom", "contents": "a", "group": "1_first@2" }]))]);
        let warning = "Der viewsWelcome-Beitrag in 'vscode.git' erfordert 'enabledApiProposals: [\"contribViewsWelcome\"]', um die vorgeschlagene Eigenschaft 'group' zu verwenden.";
        assert!(crate::perf::messages("vscode.git").contains(&(crate::notifications::Severity::Warning, warning.to_owned())), "{:?}", crate::perf::messages("vscode.git"));
    }

    #[test]
    fn scm_welcome_uses_the_pack_and_keeps_git_content_and_trust_command() {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/scm/browser/scm.contribution": {
                "no history items": "Brak historii.",
                "no open repo": "Brak dostawców.",
                "no open repo in an untrusted workspace": "Tryb ograniczony.",
                "manageWorkspaceTrustAction": "Zarządzaj zaufaniem"
            }
        }));
        let graph = view_contents(crate::workbench::view_panes::SCM_HISTORY_VIEW, &[]);
        assert_eq!(visible_contents(&graph, &context(&[("scmHistoryItemCount", json!(0))]))[0].content, "Brak historii.");
        assert!(visible_contents(&graph, &context(&[("scmHistoryItemCount", json!(1))])).is_empty());
        let contents = view_contents(SCM_VIEW, &[extension(json!([]), json!([{ "view": "scm", "contents": "Zainstaluj Git", "when": "git.missing" }]))]);
        let shown = |pairs: &[(&str, Value)]| visible_contents(&contents, &context(pairs)).into_iter().map(|content| content.content).collect::<Vec<_>>();
        assert_eq!(shown(&[("scm.providerCount", json!(0))]), ["Brak dostawców."]);
        assert_eq!(shown(&[("git.missing", json!(true))]), ["Zainstaluj Git"]);
        assert_eq!(shown(&[("scm.providerCount", json!(0)), ("isWorkspaceTrustEnabled", json!(true)), ("isWorkspaceTrusted", json!(false))]),
            ["Tryb ograniczony.", "[Zarządzaj zaufaniem](command:workbench.trust.manage)"]);
    }

    #[test]
    fn explorer_help_follows_open_editors() {
        let contents = view_contents(EXPLORER_EMPTY_VIEW, &[]);
        let shown = |open: bool| visible_contents(&contents, &context(&[("editorIsOpen", json!(open)), ("workbenchState", json!("empty")), ("remoteName", json!("")), ("openFolderWorkspaceSupport", json!(true))]));
        assert!(shown(false)[0].content.ends_with("[Open Folder](command:workbench.action.files.openFolder)"));
        assert!(shown(true)[0].content.contains("add a folder"));
        assert_eq!(shown(true).len(), 1);
    }

    /// viewPane.ts gives a welcome button `supportIcons`: github's `[$(github) Publish to GitHub](...)`.
    #[gpui::test]
    fn a_welcome_button_draws_its_label_icons(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut workbench = Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
            workbench.extensions = vec![extension(json!([]), json!([{ "view": "explorer", "contents": "[$(github) Publish to GitHub](command:github.publish)" }]))];
            workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
            workbench
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("codicon-github").is_some());
    }

    struct Paragraph;

    impl gpui::Render for Paragraph {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            div().flex().flex_col().child(div().debug_selector(|| "paragraph".into()).text_size(px(13.)).line_height(px(18.2)).child(["a"; 10].join("\n")))
        }
    }

    /// views.css `.welcome-view-content` text at the workbench's 1.4em: Chromium stacks fractional line boxes, so ten
    /// lines are 182px tall, not ten lines snapped to 18px.
    #[gpui::test]
    fn wrapped_lines_keep_their_fractional_line_height(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Paragraph);
        cx.run_until_parked();
        let height = cx.debug_bounds("paragraph").unwrap().size.height;
        assert!((height - px(182.)).abs() < px(0.01), "{height:?}");
    }

    /// Chromium hangs the space after the last word that fits: the git welcome's "...how to use Git" stays on one line
    /// at the side bar width where only the space after "Git" overflows.
    #[gpui::test]
    fn a_trailing_space_past_the_wrap_width_does_not_wrap_the_word_before_it(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Paragraph);
        cx.update(|window, _| {
            let first_line = "To learn more about how to use Git";
            let text = format!("{first_line} and source control in VS Code");
            let run = |len| gpui::TextRun { len, font: gpui::font(".SystemUIFont"), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
            let fits = window.text_system().shape_line(first_line.into(), px(13.), &[run(first_line.len())], None).width + px(1.);
            let lines = window.text_system().shape_text(text.clone().into(), px(13.), &[run(text.len())], Some(fits), None).unwrap();
            let first_break = lines[0].wrap_boundaries().first().map(|boundary| lines[0].runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index);
            assert_eq!(first_break, Some(first_line.len() + 1));
        });
    }
}
