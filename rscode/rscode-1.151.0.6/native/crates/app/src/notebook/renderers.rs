//! Notebook output renderers and static preloads (notebookOutputRenderer.ts, the renderer parts of
//! notebookServiceImpl.ts): `contributes.notebookRenderer` and `contributes.notebookPreload`, and which renderer and
//! mime type shows an output (`getOutputMimeTypeInfo`, cellOutputViewModel.ts `pickedMimeType`).

use std::path::PathBuf;

use exthost::scan::ScannedExtension;
use files::glob::{Options, match_pattern};

use crate::extension_point_messages::join_path;

/// notebookCommon.ts `NOTEBOOK_DISPLAY_ORDER`.
pub const DISPLAY_ORDER: [&str; 9] = ["application/json", "application/javascript", "text/html", "image/svg+xml", "text/latex", "text/markdown", "image/png", "image/jpeg", "text/plain"];

#[derive(Clone, Debug)]
pub struct Renderer {
    pub id: String,
    pub entrypoint: PathBuf,
    /// The renderer an extension renderer extends (`entrypoint.extends`).
    pub extends: Option<String>,
    pub mime_types: Vec<String>,
    pub has_dependencies: bool,
    /// `requiresMessaging` other than `never`.
    pub messaging: bool,
    pub is_builtin: bool,
    pub display_name: String,
    pub extension_id: String,
}

/// `contributes.notebookPreload`: a script the notebook webview of `view_type` loads first.
#[derive(Clone, Debug)]
pub struct StaticPreload {
    pub view_type: String,
    pub entrypoint: PathBuf,
    pub roots: Vec<PathBuf>,
}

pub fn renderers(extensions: &[ScannedExtension]) -> Vec<Renderer> {
    let mut renderers = Vec::new();
    for extension in extensions {
        for contribution in extension.description["contributes"]["notebookRenderer"].as_array().into_iter().flatten() {
            let Some(id) = contribution["id"].as_str() else { continue };
            let entrypoint = &contribution["entrypoint"];
            let (path, extends) = match entrypoint.as_str() {
                Some(path) => (path, None),
                None => (entrypoint["path"].as_str().unwrap_or_default(), entrypoint["extends"].as_str().map(str::to_owned)),
            };
            renderers.push(Renderer {
                id: id.to_owned(),
                entrypoint: join_path(&extension.location, path),
                extends,
                mime_types: contribution["mimeTypes"].as_array().into_iter().flatten().filter_map(|mime| mime.as_str()).map(str::to_owned).collect(),
                has_dependencies: contribution["dependencies"].as_array().is_some_and(|list| !list.is_empty()) || contribution["optionalDependencies"].as_array().is_some_and(|list| !list.is_empty()),
                messaging: contribution["requiresMessaging"].as_str().is_some_and(|messaging| messaging != "never"),
                is_builtin: extension.description["isBuiltin"] == true,
                display_name: contribution["displayName"].as_str().unwrap_or_default().to_owned(),
                extension_id: extension.id.clone(),
            });
        }
    }
    renderers
}

pub fn static_preloads(extensions: &[ScannedExtension]) -> Vec<StaticPreload> {
    let mut preloads = Vec::new();
    for extension in extensions {
        if !extension.description["enabledApiProposals"].as_array().is_some_and(|proposals| proposals.iter().any(|proposal| proposal == "contribNotebookStaticPreloads")) {
            continue;
        }
        for contribution in extension.description["contributes"]["notebookPreload"].as_array().into_iter().flatten() {
            let (Some(view_type), Some(entrypoint)) = (contribution["type"].as_str(), contribution["entrypoint"].as_str()) else { continue };
            let roots = contribution["localResourceRoots"].as_array().into_iter().flatten().filter_map(|root| root.as_str()).map(|root| join_path(&extension.location, root)).collect();
            preloads.push(StaticPreload { view_type: view_type.to_owned(), entrypoint: join_path(&extension.location, entrypoint), roots });
        }
    }
    preloads
}

impl Renderer {
    fn matches_mime(&self, mime: &str) -> bool {
        let options = Options { ignore_case: true, ..Options::default() };
        self.extends.is_none() && self.mime_types.iter().any(|pattern| pattern == mime || match_pattern(pattern, mime, options))
    }
}

/// `getOutputMimeTypeInfo`: the mimes of an output in display order (`notebook.displayOrder` and then the default
/// order), each with every renderer that takes it, best first (`findBestRenderers` without a kernel: the renderer
/// `preferred` names for the mime, then other renderers before built-in ones, a renderer with kernel dependencies
/// first), or with `None` (`RENDERER_NOT_AVAILABLE`) when none does; those come last.
pub fn output_mime_types<'a>(display_order: &[String], mimes: &[&'a str], renderers: &'a [Renderer], preferred: impl Fn(&str) -> Option<&'a str>) -> Vec<(&'a str, Option<&'a Renderer>)> {
    let mut available = Vec::new();
    let mut unavailable = Vec::new();
    for mime in sort_mimes(display_order, mimes) {
        let mut candidates: Vec<&Renderer> = renderers.iter().filter(|renderer| renderer.matches_mime(mime)).collect();
        let preferred = preferred(mime);
        candidates.sort_by_key(|renderer| (preferred != Some(renderer.id.as_str()), renderer.is_builtin, !renderer.has_dependencies));
        match candidates.is_empty() {
            true => unavailable.push((mime, None)),
            false => available.extend(candidates.into_iter().map(|renderer| (mime, Some(renderer)))),
        }
    }
    available.extend(unavailable);
    available
}

/// The mime type and renderer that show an output (cellOutputViewModel.ts `resolveMimeTypes`): the first with a
/// renderer. None when no renderer takes any of its mimes.
#[cfg(test)]
pub fn pick_output_renderer<'a>(display_order: &[String], mimes: &[&'a str], renderers: &'a [Renderer], preferred: impl Fn(&str) -> Option<&'a str>) -> Option<(&'a str, &'a Renderer)> {
    output_mime_types(display_order, mimes, renderers, preferred).into_iter().find_map(|(mime, renderer)| renderer.map(|renderer| (mime, renderer)))
}

/// notebookCommon.ts `MimeTypeDisplayOrder.prioritize`: `chosen` moves before the mimes of `others` that came
/// before it, or goes first when no pattern matches it.
pub fn prioritize_mime(order: &mut Vec<String>, chosen: &str, others: &[&str]) {
    let options = Options { ignore_case: false, ..Options::default() };
    let find = |order: &[String], mime: &str, end: usize| order[..end].iter().position(|pattern| pattern == mime || match_pattern(pattern, mime, options));
    let Some(chosen_index) = find(order, chosen, order.len()) else {
        order.insert(0, chosen.to_owned());
        return;
    };
    let mut before: Vec<usize> = others.iter().filter_map(|mime| find(order, mime, chosen_index)).collect();
    before.sort_unstable();
    before.dedup();
    let moved: Vec<String> = before.iter().map(|index| order[*index].clone()).collect();
    order.splice(chosen_index + 1..chosen_index + 1, moved);
    for index in before.into_iter().rev() {
        order.remove(index);
    }
}

/// `MimeTypeDisplayOrder.sort`: each pattern of the order takes the first remaining mime it matches; the rest
/// follow by their place in the default order.
fn sort_mimes<'a>(display_order: &[String], mimes: &[&'a str]) -> Vec<&'a str> {
    let options = Options { ignore_case: false, ..Options::default() };
    let mut remaining: Vec<&str> = mimes.to_vec();
    let mut sorted = Vec::new();
    for pattern in display_order.iter().map(String::as_str).chain(DISPLAY_ORDER) {
        if let Some(index) = remaining.iter().position(|mime| *mime == pattern || match_pattern(pattern, mime, options)) {
            sorted.push(remaining.remove(index));
        }
    }
    let rank = |mime: &&str| DISPLAY_ORDER.iter().position(|default| default == mime).map_or(-1, |index| index as i64);
    remaining.sort_by_key(rank);
    sorted.extend(remaining);
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renderer(id: &str, mimes: &[&str], builtin: bool) -> Renderer {
        Renderer { id: id.into(), entrypoint: PathBuf::new(), extends: None, mime_types: mimes.iter().map(|mime| mime.to_string()).collect(), has_dependencies: false, messaging: false, is_builtin: builtin, display_name: String::new(), extension_id: String::new() }
    }

    #[test]
    fn picks_the_mime_first_in_display_order_with_a_renderer() {
        let renderers = [renderer("vscode.builtin-renderer", &["text/plain", "image/png", "application/vnd.code.notebook.stdout"], true), renderer("other", &["image/*"], false)];
        let pick = |order: &[String], mimes: &[&'static str]| pick_output_renderer(order, mimes, &renderers, |_| None).map(|(mime, renderer)| (mime.to_owned(), renderer.id.clone()));
        assert_eq!(pick(&[], &["text/plain", "image/png"]), Some(("image/png".into(), "other".into())));
        assert_eq!(pick(&["text/plain".into()], &["image/png", "text/plain"]), Some(("text/plain".into(), "vscode.builtin-renderer".into())));
        assert_eq!(pick(&[], &["application/vnd.code.notebook.stdout"]), Some(("application/vnd.code.notebook.stdout".into(), "vscode.builtin-renderer".into())));
        assert_eq!(pick(&[], &["application/x-unknown"]), None);
    }

    #[test]
    fn lists_every_renderer_of_each_mime_and_the_unavailable_ones_last() {
        let renderers = [renderer("vscode.builtin-renderer", &["text/plain", "image/png"], true), renderer("other", &["image/*"], false)];
        let list = |preferred: Option<&'static str>| -> Vec<(String, Option<String>)> {
            output_mime_types(&[], &["application/x-unknown", "text/plain", "image/png"], &renderers, |mime| preferred.filter(|_| mime == "image/png"))
                .into_iter()
                .map(|(mime, renderer)| (mime.to_owned(), renderer.map(|renderer| renderer.id.clone())))
                .collect()
        };
        let entry = |mime: &str, renderer: Option<&str>| (mime.to_owned(), renderer.map(str::to_owned));
        assert_eq!(list(None), [entry("image/png", Some("other")), entry("image/png", Some("vscode.builtin-renderer")), entry("text/plain", Some("vscode.builtin-renderer")), entry("application/x-unknown", None)]);
        assert_eq!(list(Some("vscode.builtin-renderer"))[0], entry("image/png", Some("vscode.builtin-renderer")));
    }

    #[test]
    fn prioritize_moves_the_chosen_mime_before_the_others() {
        let mut order: Vec<String> = Vec::new();
        prioritize_mime(&mut order, "text/plain", &["text/html", "text/plain"]);
        assert_eq!(order, ["text/plain"]);
        let mut order: Vec<String> = ["text/html", "image/png", "text/plain"].map(String::from).to_vec();
        prioritize_mime(&mut order, "text/plain", &["text/html", "text/plain"]);
        assert_eq!(order, ["image/png", "text/plain", "text/html"]);
    }

    #[test]
    fn entrypoints_and_roots_resolve_their_dot_segments() {
        // notebookOutputRenderer.ts joins them with `joinPath`. The markdown renderer's `./notebook-out/index.js` kept as
        // it is put a `.` segment in its own resource root, so the webview's request for the resolved path was refused.
        let extension = ScannedExtension {
            id: "test.ext".into(),
            location: "/ext".into(),
            description: serde_json::json!({
                "enabledApiProposals": ["contribNotebookStaticPreloads"],
                "contributes": {
                    "notebookRenderer": [
                        { "id": "r", "entrypoint": "./notebook-out/index.js", "mimeTypes": ["text/markdown"] },
                        { "id": "e", "entrypoint": { "extends": "r", "path": "./out/../dist/e.js" }, "mimeTypes": [] }
                    ],
                    "notebookPreload": [{ "type": "jupyter-notebook", "entrypoint": "./preload/p.js", "localResourceRoots": ["./media"] }]
                }
            }).into(),
        };
        let path = |parts: &[&str]| parts.iter().fold(PathBuf::from("/ext"), |path, part| path.join(part)).to_string_lossy().into_owned();
        let shown = |path: &PathBuf| path.to_string_lossy().into_owned();
        let renderers = renderers(std::slice::from_ref(&extension));
        assert_eq!(renderers.iter().map(|renderer| shown(&renderer.entrypoint)).collect::<Vec<_>>(), [path(&["notebook-out", "index.js"]), path(&["dist", "e.js"])]);
        let preloads = static_preloads(std::slice::from_ref(&extension));
        assert_eq!(shown(&preloads[0].entrypoint), path(&["preload", "p.js"]));
        assert_eq!(preloads[0].roots.iter().map(shown).collect::<Vec<_>>(), [path(&["media"])]);
        // The roots as the notebook editor gives its webview, and the dot-free paths the webview asks for.
        let folders: Vec<PathBuf> = renderers.iter().map(|renderer| &renderer.entrypoint).chain(preloads.iter().map(|preload| &preload.entrypoint)).filter_map(|entrypoint| entrypoint.parent().map(PathBuf::from)).collect();
        let roots = crate::webview::file_roots(&folders);
        for request in ["/ext/notebook-out/index.js", "/ext/dist/e.js", "/ext/preload/p.js"] {
            let resource = files::Resource { scheme: "file".into(), authority: String::new(), path: request.into(), query: String::new() };
            assert!(crate::webview::is_contained(&resource, &roots), "{request} is outside {folders:?}");
        }
    }
}
