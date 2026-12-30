//! workbench/contrib/mediaPreview: the built-in image, video and audio previews, which open image and media files
//! in place of the text editor. Each draws its page in a webview panel without an extension.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Context, Window};
use serde_json::{Value, json};

mod codecs;

use super::Workbench;
use super::custom_editors::{Contribution, CustomEditor, DiffPart, DiffSide, RANK_BUILTIN};
use super::webview_panels::{WEBVIEW_PANEL_SCHEME, WebviewPanel};
use crate::commands::Outcome;
use crate::diff_editor::{CustomDiff, DIFF_EDITOR_SCHEME, Side};
use crate::editor::{TextDocument, uri_value};
use crate::main_thread_quick_open::Owner;
use crate::quick_input::{Entry, Event, Item, Kind, QuickInput};

/// mediaPreview.ts: the editor ids keep the view types of the custom editors the `media-preview` extension had.
pub const IMAGE_PREVIEW_EDITOR_ID: &str = "imagePreview.previewEditor";
const VIDEO_PREVIEW_EDITOR_ID: &str = "vscode.videoPreview";
const AUDIO_PREVIEW_EDITOR_ID: &str = "vscode.audioPreview";
const IMAGE_PREVIEW_FILE_PATTERN: &str = "*.{jpg,jpe,jpeg,png,bmp,gif,ico,webp,avif,svg}";
const VIDEO_PREVIEW_FILE_PATTERN: &str = "*.{mp4,webm}";
const AUDIO_PREVIEW_FILE_PATTERN: &str = "*.{mp3,wav,ogg,oga}";
const SELECT_IMAGE_ZOOM_LEVEL_COMMAND_ID: &str = "imagePreview.selectZoomLevel";
/// `webviewGenericCspSource`.
const CSP_SOURCE: &str = "'self' https://*.vscode-cdn.net";
const IMAGE_PAGE: &str = include_str!("media_preview/image.html");
const PLAYER_PAGE: &str = include_str!("media_preview/player.html");
/// mediaPlayerEditorInput.ts `maxMediaSourceSize`.
const MAX_MEDIA_SOURCE_SIZE: u64 = 200 * 1024 * 1024;
/// mediaCodecs.ts `defaultMaxWholeFileSize`: the largest file read whole for its codecs.
const MAX_WHOLE_FILE_SIZE: u64 = 64 * 1024 * 1024;
/// mediaPreview.ts `gitLfsPointerPrefix` and `gitLfsPointerMaxSize`.
const GIT_LFS_POINTER_PREFIX: &[u8] = b"version https://git-lfs.github.com/spec/v1";
const GIT_LFS_POINTER_MAX_SIZE: u64 = 1024;
/// mediaPreviewActions.ts `SelectImageZoomLevelAction`, `fit` as None.
const ZOOM_LEVEL_PICKS: [Option<f64>; 7] = [Some(10.), Some(5.), Some(2.), Some(1.), Some(0.5), Some(0.2), None];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaKind {
    Image,
    Video,
    Audio,
}

/// What the status bar shows of a preview (mediaPreviewStatusBar.ts), and an image's view state.
#[derive(Clone)]
pub(super) struct MediaPreview {
    kind: MediaKind,
    pub(super) resource: files::Resource,
    file_size: Option<u64>,
    /// mediaPreview.ts `isGitLfsPointer`: the page shows a message in place of the media.
    git_lfs: bool,
    /// `ImageViewerScale`: a number or `"fit"`, Null while no image shows.
    scale: Value,
    dimensions: Option<(u64, u64)>,
    view_state: Value,
    /// The video shows in the modal part, opened by the player's fullscreen control (`_fullscreenGroup`).
    pub(super) expanded: bool,
    /// The side of a diff that had the focus last (sideBySideEditor.ts `lastFocusedSide`).
    last_focused: bool,
}

/// The built-in previews as the editor resolver ranks them (`RegisteredEditorPriority.builtin`).
pub(super) fn media_preview_contributions() -> Vec<Contribution> {
    let contribution = |view_type: &str, display_name: &str, pattern: &str| Contribution {
        view_type: view_type.to_owned(),
        display_name: display_name.to_owned(),
        provider: crate::nls::localize_key(Some("vs/workbench/contrib/customEditor/common/contributedCustomEditors#builtinProviderDisplayName"), "Built-in").into_owned(),
        patterns: vec![pattern.to_owned()],
        rank: RANK_BUILTIN,
        diff_rank: RANK_BUILTIN,
        when: None,
        max_file_size: None,
        accessibility_help: None,
    };
    vec![
        contribution(IMAGE_PREVIEW_EDITOR_ID, &crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPreview.contribution#imagePreview.displayName"), "Image Preview"), IMAGE_PREVIEW_FILE_PATTERN),
        contribution(VIDEO_PREVIEW_EDITOR_ID, &crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPreview.contribution#videoPreview.displayName"), "Video Preview"), VIDEO_PREVIEW_FILE_PATTERN),
        contribution(AUDIO_PREVIEW_EDITOR_ID, &crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPreview.contribution#audioPreview.displayName"), "Audio Preview"), AUDIO_PREVIEW_FILE_PATTERN),
    ]
}

pub(super) fn media_kind(editor_id: &str) -> Option<MediaKind> {
    match editor_id {
        IMAGE_PREVIEW_EDITOR_ID => Some(MediaKind::Image),
        VIDEO_PREVIEW_EDITOR_ID => Some(MediaKind::Video),
        AUDIO_PREVIEW_EDITOR_ID => Some(MediaKind::Audio),
        _ => None,
    }
}

impl Workbench {
    pub(super) fn register_media_preview_commands(&mut self) {
        self.commands.register("imagePreview.zoomIn", |workbench, _, _, _| workbench.post_to_active_image(json!({ "type": "zoom-in" })));
        self.commands.register("imagePreview.zoomOut", |workbench, _, _, _| workbench.post_to_active_image(json!({ "type": "zoom-out" })));
        self.commands.register(SELECT_IMAGE_ZOOM_LEVEL_COMMAND_ID, |workbench, _, window, cx| {
            if workbench.active_media_preview().is_some_and(|media| media.kind == MediaKind::Image) {
                workbench.show_zoom_level_picker(window, cx);
            }
            Outcome::done()
        });
        // mediaPreviewActions.ts: reopening as text or as preview are offered for SVG files.
        self.commands.register("imagePreview.reopenAsText", |workbench, _, window, cx| workbench.reopen_active_editor_with(Some("default".into()), window, cx));
        self.commands.register("imagePreview.reopenAsPreview", |workbench, _, window, cx| {
            workbench.reopen_active_editor_with(Some(IMAGE_PREVIEW_EDITOR_ID.into()), window, cx)
        });
    }

    /// mediaPreview.contribution.ts `createEditorInput`: one preview per file and editor in the target group.
    pub(super) fn open_media_preview(&mut self, kind: MediaKind, view_type: &str, resource: &Value, options: &Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        if !self.enter_requested_modal_group(&options["position"], window, cx) {
            self.activate_column(&options["position"], None);
        }
        // mediaPreview.contribution.ts registers without `singlePerResource`: a preview in another group stays, the
        // active group gets its own. A diff's sides show in the diff editor's tab.
        let in_active_group = |panel: &WebviewPanel| self.editors.editors.iter().any(|editor| panel.shows(editor));
        let shows = |panel: &WebviewPanel| panel.view_type == view_type && panel.custom.as_ref().is_some_and(|custom| custom.diff.is_none() && custom.resource == *resource) && in_active_group(panel);
        let handle = match self.webview_panels.panels.iter().find(|panel| shows(panel)) {
            Some(panel) => panel.handle.clone(),
            None => {
                let handle = format!("media-preview-{}", self.webview_panels.panels.len() + self.editors.editors.len() + nanos() as usize);
                let placeholder = super::webview_panels::webview_panel_path(Some(view_type), &handle);
                let document = TextDocument::from_text(WEBVIEW_PANEL_SCHEME, &placeholder, "", "utf8".into(), None, &self.languages, &self.settings.lock().unwrap());
                self.add_media_preview_panel(kind, view_type, resource, handle.clone(), (WEBVIEW_PANEL_SCHEME, placeholder), None, cx);
                self.leave_locked_group(WEBVIEW_PANEL_SCHEME, &document.path);
                self.editors.open(document, options["pinned"] != true);
                handle
            }
        };
        let (_, index) = self.webview_editor_group(&handle).expect("the preview's editor is open");
        self.editors.activate(index);
        if options["pinned"] == true {
            self.editors.pin(index);
        }
        self.editors_changed(cx);
        if options["preserveFocus"] != true {
            self.focus_webview_panel(&handle, window, cx);
        }
        Outcome::done()
    }

    /// mediaPreview.contribution.ts `createDiffEditorInput`: a `DiffEditorInput` of a preview per side, shown side by
    /// side over the diff editor's tab.
    pub(super) fn open_media_preview_diff(&mut self, kind: MediaKind, view_type: &str, original: Side, modified: Side, label: Option<String>, options: &Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let mut diff_options = options.clone();
        diff_options["preserveFocus"] = json!(true);
        let custom = CustomDiff { view_type: view_type.to_owned(), inline: false };
        self.show_diff_editor(original.clone(), modified.clone(), label, Some(custom), &diff_options, window, cx);
        let tab = self.editors.active_tab().expect("just shown");
        let (tab_id, tab_path) = (tab.model_id, tab.document().path.clone());
        let (original, modified) = (uri_value(&original.scheme, &original.path), uri_value(&modified.scheme, &modified.path));
        let mut handle = String::new();
        for (side, resource) in [(DiffSide::Original, &original), (DiffSide::Modified, &modified)] {
            let shown = self.webview_panels.panels.iter().find(|panel| panel.scheme == DIFF_EDITOR_SCHEME && panel.path == tab_path && panel.custom.as_ref().and_then(|custom| custom.diff.as_ref()).is_some_and(|part| part.side == side && part.tab == tab_id));
            handle = match shown {
                Some(panel) => panel.handle.clone(),
                None => {
                    let handle = self.next_custom_editor_handle();
                    let diff = DiffPart { side, original: original.clone(), modified: modified.clone(), joint: false, tab: tab_id };
                    self.add_media_preview_panel(kind, view_type, resource, handle.clone(), (DIFF_EDITOR_SCHEME, tab_path.clone()), Some(diff), cx);
                    handle
                }
            };
        }
        self.editors_changed(cx);
        if options["preserveFocus"] != true {
            self.focus_webview_panel(&handle, window, cx);
        }
        Outcome::done()
    }

    /// The webview panel of a preview over the tab `scheme` and `path`, a diff's side or its own tab.
    fn add_media_preview_panel(&mut self, kind: MediaKind, view_type: &str, resource: &Value, handle: String, (scheme, path): (&str, PathBuf), diff: Option<DiffPart>, cx: &mut Context<Self>) {
        let media_resource = exthost::main_thread_files::resource(resource);
        let title = media_resource.basename().to_owned();
        let root = media_resource.dirname();
        let roots = json!({ "enableScripts": true, "localResourceRoots": [{ "scheme": root.scheme, "authority": root.authority, "path": root.path }] });
        // mediaPlayerEditorInput.ts keeps the webview while hidden, so playback goes on.
        let retain = kind != MediaKind::Image;
        // shortcut: a diff side's video does not open in the modal part, which shows a tab's own panel.
        let allow_fullscreen = diff.is_none() && self.can_open_media_fullscreen(kind);
        let custom = Some(CustomEditor { resource: resource.clone(), resolved: true, backup_id: None, navigation: super::custom_editors::Navigation::None, outline: None, diff });
        let mut panel = WebviewPanel::new(handle.clone(), scheme.into(), path, view_type, title, &Value::Null, roots, retain, custom);
        let media = MediaPreview { kind, resource: media_resource.clone(), file_size: None, git_lfs: false, scale: Value::Null, dimensions: None, view_state: Value::Null, expanded: false, last_focused: false };
        panel.media = Some(media);
        panel.allow_fullscreen = allow_fullscreen;
        self.webview_panels.panels.push(panel);
        self.resolve_media_preview(handle, media_resource, cx);
    }

    /// `DiffEditorInput.copy` of a media diff: the split's tab gets previews of its own, their pages as they are.
    pub(super) fn copy_media_preview_diff(&mut self, source: u32, copy: u32, cx: &mut Context<Self>) {
        let sides: Vec<_> = self
            .webview_panels
            .panels
            .iter()
            .filter_map(|panel| {
                let custom = panel.custom.as_ref()?;
                let part = custom.diff.as_ref().filter(|part| part.tab == source)?;
                let diff = DiffPart { side: part.side, original: part.original.clone(), modified: part.modified.clone(), joint: false, tab: copy };
                let page = (panel.html.clone(), panel.content_options.clone(), panel.media.clone()?);
                Some((panel.path.clone(), panel.view_type.clone(), panel.title.clone(), custom.resource.clone(), diff, page))
            })
            .collect();
        for (path, view_type, title, resource, diff, (html, content_options, mut media)) in sides {
            media.last_focused = false;
            // Split before the file's stat answered: the copy has no page yet and waits for a stat of its own.
            let unresolved = html.is_empty().then(|| media.resource.clone());
            let handle = self.next_custom_editor_handle();
            let custom = CustomEditor { resource, resolved: true, backup_id: None, navigation: super::custom_editors::Navigation::None, outline: None, diff: Some(diff) };
            let mut panel = WebviewPanel::new(handle.clone(), DIFF_EDITOR_SCHEME.into(), path, &view_type, title, &Value::Null, content_options, media.kind != MediaKind::Image, Some(custom));
            panel.html = html;
            panel.media = Some(media);
            self.webview_panels.panels.push(panel);
            if let Some(resource) = unresolved {
                self.resolve_media_preview(handle, resource, cx);
            }
        }
    }

    /// mediaPlayerEditorInput.ts `_render` and `_updateFileSize`: the file service's stat and Git LFS check, then the page.
    fn resolve_media_preview(&mut self, handle: String, resource: files::Resource, cx: &mut Context<Self>) {
        let stat = self.host.stat_file(resource.clone());
        cx.spawn(async move |workbench, cx| {
            let file_size = stat.await.ok().and_then(Result::ok).map(|stat| stat.size);
            let git_lfs = match file_size {
                Some(1..=GIT_LFS_POINTER_MAX_SIZE) if resource.scheme == "git" => {
                    let Ok(read) = workbench.update(cx, |workbench, _| workbench.host.read_file(resource)) else { return };
                    read.await.ok().and_then(Result::ok).is_some_and(|bytes| bytes.starts_with(GIT_LFS_POINTER_PREFIX))
                }
                _ => false,
            };
            let _ = workbench.update(cx, |workbench, cx| {
                let (auto_play, looped) = (workbench.setting("mediaPreview.video.autoPlay"), workbench.setting("mediaPreview.video.loop"));
                let fullscreen = workbench.can_open_media_fullscreen(MediaKind::Video);
                let Some(panel) = workbench.webview_panel_mut(&handle) else { return };
                let Some(media) = &mut panel.media else { return };
                media.file_size = file_size;
                media.git_lfs = git_lfs;
                panel.html = media.page(&auto_play, &looped, fullscreen && panel.allow_fullscreen);
                panel.update_content();
                cx.notify();
            });
        })
        .detach();
    }

    /// A message a preview's page posted: mediaPlayerEditorInput.ts `webview.onMessage`, and the image viewer's
    /// `onDidChangeScale` with the dimensions it decoded.
    pub(super) fn handle_media_preview_message(&mut self, handle: &str, message: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.webview_panel_mut(handle) else { return };
        let Some(media) = &mut panel.media else { return };
        match message["type"].as_str().unwrap_or_default() {
            "image-info" => {
                media.scale = message["scale"].clone();
                media.dimensions = message["width"].as_u64().zip(message["height"].as_u64());
                media.view_state = message["viewState"].clone();
                let page = media.page(&Value::Null, &Value::Null, false);
                panel.html = page;
                cx.notify();
            }
            request @ ("get-codecs" | "get-webm-type") => {
                let (request, kind, resource, handle) = (request.to_owned(), media.kind, media.resource.clone(), handle.to_owned());
                // mediaCodecs.ts `createReader`: a provider without range reads is read whole, up to a limit.
                let limit = if request == "get-codecs" { MAX_WHOLE_FILE_SIZE } else { MAX_MEDIA_SOURCE_SIZE };
                let whole_file = (resource.scheme != "file" && media.file_size.is_some_and(|size| size <= limit)).then(|| self.host.read_file(resource.clone()));
                cx.spawn(async move |workbench, cx| {
                    let info = match whole_file {
                        Some(read) => read.await.ok().and_then(Result::ok).and_then(|bytes| codecs::read_media_info(bytes.len() as u64, |position, length| Ok(bytes[position as usize..][..length as usize].to_vec()))),
                        None if resource.scheme != "file" => None,
                        None => {
                            let path = files::disk::fs_path(&resource);
                            cx.background_executor().spawn(async move { codecs::read_file_media_info(&path) }).await
                        }
                    };
                    let message = match request.as_str() {
                        "get-codecs" => codecs_message(kind, &resource, info),
                        _ => Some(webm_type_message(info)),
                    };
                    let _ = workbench.update(cx, |workbench, _| {
                        if let Some(message) = message
                            && let Some(panel) = workbench.webview_panel_mut(&handle)
                        {
                            post_media_message(panel, message);
                        }
                    });
                })
                .detach();
            }
            // mediaPreviewErrors.ts `reopenInTextEditor`: a diff stays, its side opens in a text editor of its own.
            "reopen-as-text" => {
                let side = panel.custom.as_ref().filter(|custom| custom.diff.is_some()).map(|custom| custom.resource.clone());
                drop(match side {
                    Some(resource) => self.open_with_resolver(&resource, Some("default"), json!({ "pinned": true }), window, cx),
                    None => self.reopen_active_editor_with(Some("default".into()), window, cx),
                });
            }
            // The native control went fullscreen: the page leaves it, then asks for the modal part.
            "prepare-fullscreen" => post_media_message(panel, json!({ "type": "exit-native-fullscreen" })),
            "toggle-fullscreen" => self.toggle_media_fullscreen(handle, window, cx),
            "get-fullscreen" => {
                let path = panel.path.clone();
                let expanded = self.media_in_modal(&path);
                let panel = self.webview_panel_mut(handle).expect("found above");
                post_media_message(panel, json!({ "type": "fullscreen", "expanded": expanded }));
            }
            "open-externally" if can_open_externally(&media.resource) => {
                let path = files::disk::fs_path(&media.resource);
                cx.open_with_system(&path);
            }
            _ => {}
        }
    }

    /// mediaPlayerEditorInput.ts `_canOpenFullscreen`: a video, unless the modal part is off.
    fn can_open_media_fullscreen(&self, kind: MediaKind) -> bool {
        kind == MediaKind::Video && self.setting("workbench.editor.useModal") != json!("off")
    }

    /// `_toggleFullscreen`: the expanded video's modal editor closes; an inline one opens its own input in the modal
    /// part, sharing the panel, so the video element and its playback go on.
    fn toggle_media_fullscreen(&mut self, handle: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.webview_panels.panels.iter().find(|panel| panel.handle == handle) else { return };
        let Some(media) = &panel.media else { return };
        let (kind, path) = (media.kind, panel.path.clone());
        if self.media_in_modal(&path) {
            self.activate_group(crate::editor::MODAL_GROUP);
            let index = self.editors.editors.iter().position(|editor| editor.document().is(WEBVIEW_PANEL_SCHEME, &path)).expect("the modal part shows it");
            return drop(self.close_editors(vec![index], window, cx));
        }
        if !self.can_open_media_fullscreen(kind) {
            return;
        }
        let document = TextDocument::from_text(WEBVIEW_PANEL_SCHEME, &path, "", "utf8".into(), None, &self.languages, &self.settings.lock().unwrap());
        self.editors.ensure_detached_group(crate::editor::MODAL_GROUP);
        self.activate_group(crate::editor::MODAL_GROUP);
        self.editors.open(document, false);
        self.editors_changed(cx);
        let panel = self.webview_panel_mut(handle).expect("found above");
        panel.media.as_mut().expect("found above").expanded = true;
        post_media_message(panel, json!({ "type": "fullscreen", "expanded": true }));
        self.focus_webview_panel(handle, window, cx);
    }

    /// The modal part closed an expanded video (Escape, its close button): the page shows it inline again.
    pub(super) fn sync_media_fullscreen(&mut self) {
        let modal = self.modal_active_editor().filter(|editor| editor.document().scheme == WEBVIEW_PANEL_SCHEME).map(|editor| editor.document().path.clone());
        for panel in &mut self.webview_panels.panels {
            let in_modal = modal.as_ref() == Some(&panel.path);
            let Some(media) = panel.media.as_mut().filter(|media| media.expanded && !in_modal) else { continue };
            media.expanded = false;
            post_media_message(panel, json!({ "type": "fullscreen", "expanded": false }));
        }
    }

    /// The modal part's active editor is the preview's (`.modal-editor-part` holds its overlay anchor).
    fn media_in_modal(&self, path: &Path) -> bool {
        self.modal_active_editor().is_some_and(|editor| editor.document().is(WEBVIEW_PANEL_SCHEME, path))
    }

    /// mediaPreviewStatusBar.ts: the zoom (Select Zoom Level), dimensions and file size entries of the active preview.
    pub(super) fn media_preview_status_entries(&self) -> Vec<(String, &'static str, &'static str, &'static str)> {
        let Some(media) = self.active_media_preview() else { return Vec::new() };
        let mut entries = Vec::new();
        if !media.scale.is_null() {
            entries.push((zoom_label(media.scale.as_f64()), "Select Zoom Level", SELECT_IMAGE_ZOOM_LEVEL_COMMAND_ID, "status.imagePreview.zoom"));
        }
        if let Some((width, height)) = media.dimensions {
            entries.push((format!("{width}x{height}"), "", "", "status.imagePreview.dimensions"));
        }
        if let Some(size) = media.file_size {
            entries.push((format_size(size), "", "", "status.mediaPreview.fileSize"));
        }
        entries
    }

    /// activeMediaPreview.ts `getActiveInnerEditorPane`: the active tab's preview, for a diff the side focused last,
    /// at first the modified one. It stays that side while the status bar or a quick pick has the focus.
    pub(super) fn active_media_panel(&self) -> Option<&WebviewPanel> {
        let tab = self.editors.active_tab()?;
        let shown = || self.webview_panels.panels.iter().filter(|panel| panel.media.is_some() && panel.shows(tab));
        let original = |panel: &WebviewPanel| panel.diff_part().is_some_and(|part| part.side == DiffSide::Original);
        shown().find(|panel| panel.media.as_ref().is_some_and(|media| media.last_focused)).or_else(|| shown().find(|panel| !original(panel)))
    }

    fn active_media_preview(&self) -> Option<&MediaPreview> {
        self.active_media_panel()?.media.as_ref()
    }

    /// The focus moved into a preview's page: a diff's status entries and zoom commands follow it to that side.
    pub(super) fn media_preview_focused(&mut self, handle: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.webview_panel_mut(handle).and_then(|panel| panel.diff_part()).map(|part| part.tab) else { return };
        for panel in self.webview_panels.panels.iter_mut().filter(|panel| panel.diff_part().is_some_and(|part| part.tab == tab)) {
            let focused = panel.handle == handle;
            if let Some(media) = &mut panel.media {
                media.last_focused = focused;
            }
        }
        cx.notify();
    }

    fn post_to_active_image(&mut self, message: Value) -> Outcome {
        let active = self.active_media_panel().filter(|panel| panel.media.as_ref().is_some_and(|media| media.kind == MediaKind::Image));
        if let Some(handle) = active.map(|panel| panel.handle.clone()) {
            post_media_message(self.webview_panel_mut(&handle).expect("found above"), message);
        }
        Outcome::done()
    }

    fn show_zoom_level_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = ZOOM_LEVEL_PICKS.iter().enumerate().map(|(handle, scale)| Entry::Item(Item { handle: handle as i64, label: zoom_label(*scale), ..Item::default() })).collect();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPreviewActions#imagePreview.selectZoomLevelPlaceholder"), "Select zoom level").into_owned());
        input.set_items(entries);
        let id = self.quick_inputs.add(input, Owner::ImageZoom);
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    pub fn image_zoom_picker_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Accept(_) => {
                let Some(&handle) = self.quick_inputs.get(id).and_then(|input| input.selected_handles().first().copied()).as_ref() else { return };
                self.hide_quick_input_by_id(id, window, cx);
                let scale = ZOOM_LEVEL_PICKS[handle as usize].map_or(json!("fit"), |scale| json!(scale));
                self.post_to_active_image(json!({ "type": "set-scale", "scale": scale }));
            }
            Event::Hide => self.quick_inputs.remove(id),
            _ => {}
        }
    }
}

impl MediaPreview {
    /// The preview's page: imagePreviewEditor.ts and imageViewer.ts for images, mediaPlayerEditorInput.ts `_getHtml`
    /// for video and audio.
    fn page(&self, auto_play: &Value, looped: &Value, fullscreen: bool) -> String {
        let name = self.resource.basename();
        // mediaPlayerEditorInput.ts' `version` query against the cache, unless the resource has a query.
        let mut src = as_webview_uri(&self.resource);
        if self.resource.query.is_empty() {
            src.push_str(&format!("?version={}", nanos() / 1_000_000));
        }
        let nonce = format!("{:032x}", nanos());
        let page = match self.kind {
            MediaKind::Image => {
                // A Git LFS pointer gets no source, so the page shows its message where a decode error goes.
                let (src, load_error) = match self.git_lfs {
                    true => (String::new(), crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/imagePreviewEditor#imagePreview.gitLfs"), "The image is stored with Git LFS and is not available for preview.")),
                    false => (src, crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/imagePreviewEditor#imagePreview.loadError"), "An error occurred while loading the image.")),
                };
                IMAGE_PAGE
                    .replace("{{aria_label}}", &escape(&crate::nls::localize_args("vs/workbench/contrib/mediaPreview/browser/imagePreviewEditor#imagePreview.ariaLabel", "Image Preview: {0}", &[&name])))
                    .replace("{{src}}", &json!(src).to_string())
                    // The view state comes back from the page: `<` escaped so a `</script>` in it stays a string.
                    .replace("{{view_state}}", &self.view_state.to_string().replace('<', "\\u003c"))
                    .replace("{{load_error}}", &json!(load_error).to_string().replace('<', "\\u003c"))
            }
            MediaKind::Audio | MediaKind::Video => {
                let audio = self.kind == MediaKind::Audio;
                let media = match audio {
                    true => format!("<audio src=\"{}\" controls></audio>", escape(&src)),
                    false => {
                        let auto_play = if *auto_play == true { " autoplay muted" } else { "" };
                        let looped = if *looped == true { " loop" } else { "" };
                        // The page hands the native fullscreen control to the modal part.
                        let fullscreen = match fullscreen {
                            true => format!(" data-fullscreen-dialog aria-description=\"{}\"", escape(&crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.fullscreenDescription"), "Use the player's fullscreen control to view the video in a floating dialog. Press Escape to return to the inline player."))),
                            false => String::new(),
                        };
                        format!("<video src=\"{}\" controls playsinline{fullscreen}{auto_play}{looped}></video>", escape(&src))
                    }
                };
                let error = match (audio, self.git_lfs) {
                    (true, true) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#audioPreview.gitLfs"), "The audio file is stored with Git LFS and is not available for preview."),
                    (false, true) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.gitLfs"), "The video file is stored with Git LFS and is not available for preview."),
                    (true, false) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#audioPreview.loadError"), "An error occurred while loading the audio file."),
                    (false, false) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.loadError"), "An error occurred while loading the video file."),
                };
                // The file only holds a pointer to the media, so the page does not try to play it.
                let (media, body_class) = if self.git_lfs { (String::new(), " class=\"error\"") } else { (media, "") };
                PLAYER_PAGE
                    .replace("{{body_class}}", body_class)
                    .replace("{{media}}", &media)
                    .replace("{{error_message}}", &escape(&error))
                    .replace("{{max_media_source_size}}", &MAX_MEDIA_SOURCE_SIZE.to_string())
            }
        };
        let open = match self.kind {
            MediaKind::Image => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/imagePreviewEditor#mediaPreview.openInTextEditor"), "Open in Text Editor"),
            _ => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#mediaPreview.openInTextEditor"), "Open in Text Editor"),
        };
        page.replace("{{csp_source}}", CSP_SOURCE).replace("{{nonce}}", &nonce).replace("{{open_in_text_editor}}", &escape(&open))
    }
}

/// The bridge's `deserialize` takes the message as JSON text, as extHostWebviewMessaging.ts sends it.
fn post_media_message(panel: &mut WebviewPanel, message: Value) {
    if let Some(webview) = panel.webview.as_mut() {
        webview.send("message", json!({ "message": message.to_string(), "buffers": [] }));
    }
}

/// mediaPlayerEditorInput.ts `_postCodecs`: the video (of a video preview) and audio codecs as MIME types, with the
/// warning the page shows when it can play none of a kind; None when the file has no such tracks.
fn codecs_message(kind: MediaKind, resource: &files::Resource, info: Option<codecs::MediaInfo>) -> Option<Value> {
    let info = info?;
    let preview_kind = if kind == MediaKind::Audio { "audio" } else { "video" };
    let open_externally: Vec<Value> = match can_open_externally(resource) {
        true => vec![json!({ "label": crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#mediaPreview.openExternally"), "Open File"), "message": "open-externally" })],
        false => Vec::new(),
    };
    let codecs = |track_kind: &str| {
        let tracks: Vec<_> = info.tracks.iter().filter(|track| track.kind == track_kind).collect();
        let first = tracks.first()?;
        let mut actions = open_externally.clone();
        // Only a file whose own kind of track cannot play fails to load.
        if track_kind == preview_kind {
            actions.push(json!({ "label": crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#mediaPreview.openInTextEditor"), "Open in Text Editor"), "message": "reopen-as-text" }));
        }
        let mime_types: Vec<String> = tracks.iter().map(|track| format!("{track_kind}/{}; codecs=\"{}\"", info.container, track.codec)).collect();
        Some(json!({ "mimeTypes": mime_types, "warning": unsupported_codec_warning(preview_kind, first), "actions": actions }))
    };
    let video = if kind == MediaKind::Video { codecs("video") } else { None };
    let audio = codecs("audio");
    if video.is_none() && audio.is_none() {
        return None;
    }
    Some(json!({ "type": "codecs", "video": video, "audio": audio }))
}

/// mediaPlayerEditorInput.ts `_getUnsupportedCodecWarning`.
fn unsupported_codec_warning(preview_kind: &str, track: &codecs::Track) -> String {
    match (track.kind, preview_kind, track.name) {
        ("video", _, Some(name)) => crate::nls::localize_args("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.unsupportedVideoCodec", "This video uses the {0} codec, which can't be played in the video preview.", &[name]),
        ("video", _, None) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.unsupportedUnknownVideoCodec"), "This video uses a codec that can't be played in the video preview.").into_owned(),
        (_, "audio", Some(name)) => crate::nls::localize_args("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#audioPreview.unsupportedCodec", "This audio file uses the {0} codec, which can't be played in the audio preview.", &[name]),
        (_, "audio", None) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#audioPreview.unsupportedUnknownCodec"), "This audio file uses a codec that can't be played in the audio preview.").into_owned(),
        (_, _, Some(name)) => crate::nls::localize_args("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.unsupportedAudioCodec", "This video's audio uses the {0} codec, which can't be played in the video preview.", &[name]),
        (_, _, None) => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPlayerEditorInput#videoPreview.unsupportedUnknownAudioCodec"), "This video's audio uses a codec that can't be played in the video preview.").into_owned(),
    }
}

/// mediaPlayerEditorInput.ts `_postWebmType`: a WebM file's type with the codecs of all its tracks, for Media Source
/// Extensions.
fn webm_type_message(info: Option<codecs::MediaInfo>) -> Value {
    let mut codecs: Vec<String> = Vec::new();
    for track in info.iter().filter(|info| info.container == "webm").flat_map(|info| &info.tracks) {
        if !codecs.contains(&track.codec) {
            codecs.push(track.codec.clone());
        }
    }
    let mime_type = (!codecs.is_empty()).then(|| format!("video/webm; codecs=\"{}\"", codecs.join(",")));
    json!({ "type": "webm-type", "mimeType": mime_type })
}

/// mediaPlayerEditorInput.ts `_canOpenExternally`: only files with a media extension, never ones the OS would run.
fn can_open_externally(resource: &files::Resource) -> bool {
    let mime_type = crate::webview::mime_type(Path::new(&resource.path));
    resource.scheme == "file" && (mime_type.starts_with("audio/") || mime_type.starts_with("video/"))
}

/// mediaPreviewStatusBar.ts `getImageZoomLabel`, None for `fit`.
fn zoom_label(scale: Option<f64>) -> String {
    match scale {
        Some(scale) => crate::nls::localize_args("vs/workbench/contrib/mediaPreview/browser/mediaPreviewStatusBar#imagePreview.zoomPercent", "{0}%", &[&(scale * 100.).round().to_string()]),
        None => crate::nls::localize_key(Some("vs/workbench/contrib/mediaPreview/browser/mediaPreviewStatusBar#imagePreview.zoomFit"), "Whole Image").into_owned(),
    }
}

/// files.ts `ByteSize.formatSize`.
pub(super) fn format_size(size: u64) -> String {
    const KB: f64 = 1024.;
    let size = size as f64;
    match size {
        size if size < KB => crate::nls::localize_args("vs/platform/files/common/files#sizeB", "{0}B", &[&size.to_string()]),
        size if size < KB * KB => crate::nls::localize_args("vs/platform/files/common/files#sizeKB", "{0}KB", &[&format!("{:.2}", size / KB)]),
        size if size < KB * KB * KB => crate::nls::localize_args("vs/platform/files/common/files#sizeMB", "{0}MB", &[&format!("{:.2}", size / KB / KB)]),
        size if size < KB * KB * KB * KB => crate::nls::localize_args("vs/platform/files/common/files#sizeGB", "{0}GB", &[&format!("{:.2}", size / KB / KB / KB)]),
        size => crate::nls::localize_args("vs/platform/files/common/files#sizeTB", "{0}TB", &[&format!("{:.2}", size / KB / KB / KB / KB)]),
    }
}

/// strings.ts `escape`, then htmlContent.ts `escapeDoubleQuotes`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `URI.toString` path encoding of a file path.
pub(super) fn encode_path(path: &Path) -> String {
    let mut encoded = String::new();
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => encoded.push(byte as char),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// webview.ts `asWebviewUri` without a remote, with `encodeAuthority`.
pub(super) fn as_webview_uri(resource: &files::Resource) -> String {
    let mut authority = String::new();
    for character in resource.authority.chars() {
        if character.is_ascii_alphanumeric() {
            authority.push(character);
            continue;
        }
        for unit in character.encode_utf16(&mut [0; 2]) {
            authority.push_str(&format!("-{unit:04x}"));
        }
    }
    let mut uri = format!("https://{}+{authority}.vscode-resource.vscode-cdn.net{}", resource.scheme, encode_path(Path::new(&resource.path)));
    if !resource.query.is_empty() {
        uri.push_str(&format!("?{}", encode_path(Path::new(&resource.query))));
    }
    uri
}

fn nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock is past 1970").as_nanos()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use super::*;
    use crate::host_sync::HostMessage;

    #[test]
    fn formats_labels_as_the_status_bar_does() {
        assert_eq!(zoom_label(None), "Whole Image");
        assert_eq!(zoom_label(Some(0.5)), "50%");
        assert_eq!(zoom_label(Some(1.0 / 3.0)), "33%");
        assert_eq!(format_size(1000), "1000B");
        assert_eq!(format_size(1536), "1.50KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.00MB");
        assert_eq!(encode_path(Path::new("/a b/c#.png")), "/a%20b/c%23.png");
    }

    #[test]
    fn webview_uris_name_the_resource_back() {
        let resource = files::Resource { scheme: "git".into(), authority: "my-host".into(), path: "/w/a b.png".into(), query: r#"{"ref":"HEAD"}"#.into() };
        let uri = as_webview_uri(&resource);
        assert_eq!(uri, "https://git+my-002dhost.vscode-resource.vscode-cdn.net/w/a%20b.png?%7B%22ref%22%3A%22HEAD%22%7D");
        let (host, rest) = uri.strip_prefix("https://").unwrap().split_once('/').unwrap();
        let (path, query) = rest.split_once('?').unwrap();
        let named = crate::webview::resource_uri(host, &crate::uri::percent_decode(&format!("/{path}")), &crate::uri::percent_decode(query));
        assert_eq!(named, Some(resource));
    }

    /// mediaPlayerEditorInput.ts `_postCodecs` and `_postWebmType` over the tracks mediaCodecs.ts reads.
    #[test]
    fn answers_the_player_page_with_the_file_s_codecs() {
        let track = |kind, codec: &str, name| codecs::Track { kind, codec: codec.into(), name };
        let info = || Some(codecs::MediaInfo { container: "webm", tracks: vec![track("video", "vp9", Some("VP9")), track("audio", "opus", Some("Opus")), track("audio", "opus", Some("Opus"))] });
        let file = |path: &str| files::Resource::file(path);
        let message = codecs_message(MediaKind::Video, &file("/w/a.webm"), info()).unwrap();
        assert_eq!(message["video"]["mimeTypes"], json!(["video/webm; codecs=\"vp9\""]));
        assert_eq!(message["video"]["warning"], "This video uses the VP9 codec, which can't be played in the video preview.");
        assert_eq!(message["video"]["actions"], json!([{ "label": "Open File", "message": "open-externally" }, { "label": "Open in Text Editor", "message": "reopen-as-text" }]));
        assert_eq!(message["audio"]["warning"], "This video's audio uses the Opus codec, which can't be played in the video preview.");
        assert_eq!(message["audio"]["actions"], json!([{ "label": "Open File", "message": "open-externally" }]));
        let audio = codecs_message(MediaKind::Audio, &file("/w/a.wav"), Some(codecs::MediaInfo { container: "wav", tracks: vec![track("audio", "17", None)] })).unwrap();
        assert_eq!((audio["video"].clone(), audio["audio"]["warning"].clone()), (Value::Null, json!("This audio file uses a codec that can't be played in the audio preview.")));
        assert_eq!(codecs_message(MediaKind::Video, &file("/w/a.mp4"), Some(codecs::MediaInfo { container: "mp4", tracks: vec![] })), None);
        assert_eq!(webm_type_message(info())["mimeType"], "video/webm; codecs=\"vp9,opus\"");
        assert_eq!(webm_type_message(None)["mimeType"], Value::Null);
    }

    #[test]
    fn preview_translates_controls_and_escapes_the_image_name_and_script_text() {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/mediaPreview/browser/imagePreviewEditor": {
                "imagePreview.ariaLabel": "{0} — podgląd",
                "imagePreview.loadError": "Błąd </script>",
                "mediaPreview.openInTextEditor": "Otwórz w edytorze"
            },
            "vs/workbench/contrib/mediaPreview/browser/mediaPreviewStatusBar": { "imagePreview.zoomPercent": "% {0}" }
        }));
        let media = MediaPreview { kind: MediaKind::Image, resource: files::Resource::file("/w/A&B{0}.png"), file_size: None, git_lfs: false, scale: Value::Null, dimensions: None, view_state: Value::Null, expanded: false, last_focused: false };
        let page = media.page(&Value::Null, &Value::Null, false);
        assert!(page.contains("A&amp;B{0}.png — podgląd"));
        assert!(page.contains("Otwórz w edytorze"));
        assert!(page.contains(r"Błąd \u003c/script>"));
        assert_eq!(zoom_label(Some(1.25)), "% 125");
        assert_eq!(zoom_label(None), "Whole Image");
    }

    #[test]
    fn fills_every_placeholder_of_the_pages() {
        for kind in [MediaKind::Image, MediaKind::Video, MediaKind::Audio] {
            for git_lfs in [false, true] {
                let media = MediaPreview { kind, resource: files::Resource::file("/w/a.png"), file_size: None, git_lfs, scale: Value::Null, dimensions: None, view_state: json!({ "x": "</script>" }), expanded: false, last_focused: false };
                let page = media.page(&json!(true), &json!(false), true);
                assert!(!page.contains("{{"), "{page}");
                assert!(!page.contains("\"</script>"), "{page}");
            }
        }
    }

    #[gpui::test]
    fn opens_a_startup_image_in_its_preview_without_a_resolver_cache(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png");
        workbench.update_in(cx, |workbench, window, cx| workbench.open_startup_file(image, &[], false, window, cx));
        let scheme = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().scheme.clone()));
        assert_eq!(scheme.as_deref(), Some(WEBVIEW_PANEL_SCHEME));
    }

    /// The `git` file system of the git extension, with a Git LFS pointer and an image.
    struct GitFiles;

    impl GitFiles {
        fn bytes(path: &str) -> Vec<u8> {
            match path {
                "/w/clip.mp4" => b"version https://git-lfs.github.com/spec/v1\noid sha256:4d7a\nsize 12345\n".to_vec(),
                _ => vec![0x89; 2048],
            }
        }
    }

    impl files::FileSystem for GitFiles {
        fn capabilities(&mut self, _scheme: &str) -> Option<u32> {
            Some(files::PROVIDER_READONLY)
        }
        fn stat(&mut self, resource: &files::Resource) -> files::Result<files::Stat> {
            Ok(files::Stat { file_type: files::FILE, ctime: 0, mtime: 0, size: Self::bytes(&resource.path).len() as u64, permissions: None })
        }
        fn read_file(&mut self, resource: &files::Resource, _: &dyn Fn() -> bool) -> files::Result<Vec<u8>> {
            Ok(Self::bytes(&resource.path))
        }
        fn read_dir(&mut self, _: &files::Resource) -> files::Result<Vec<(String, u32)>> {
            unreachable!()
        }
        fn write_file(&mut self, _: &files::Resource, _: &[u8], _: bool, _: bool) -> files::Result<()> {
            unreachable!()
        }
        fn mkdir(&mut self, _: &files::Resource) -> files::Result<()> {
            unreachable!()
        }
        fn delete(&mut self, _: &files::Resource, _: bool, _: bool) -> files::Result<()> {
            unreachable!()
        }
        fn rename(&mut self, _: &files::Resource, _: &files::Resource, _: bool) -> files::Result<()> {
            unreachable!()
        }
        fn copy(&mut self, _: &files::Resource, _: &files::Resource, _: bool) -> files::Result<()> {
            unreachable!()
        }
    }

    impl files::operations::WorkingCopyFiles for GitFiles {
        fn participate(&mut self, _: files::operations::FileOperation, _: &[files::operations::SourceTarget], _: files::operations::UndoInfo) {}
        fn did_run(&mut self, _: files::operations::FileOperation, _: &[files::operations::SourceTarget]) {}
        fn enable_trash(&mut self) -> bool {
            false
        }
        fn empty_file(&mut self, _: &files::Resource) -> Vec<u8> {
            unreachable!()
        }
    }

    /// mediaPlayerEditorInput.ts `_render` and imagePreviewEditor.ts `_loadImage` of a `git` resource: read through
    /// the file service, a Git LFS pointer as a message.
    #[gpui::test]
    fn previews_read_git_resources_and_show_git_lfs_pointers_as_a_message(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (sender, host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let answer_host = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                while let Ok(message) = host.try_recv() {
                    if let Some(work) = message.files {
                        work.run(&mut GitFiles);
                    }
                }
                cx.run_until_parked();
            }
        };
        let preview = |kind, view_type: &str, path: &str, cx: &mut gpui::VisualTestContext| {
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.open_media_preview(kind, view_type, &crate::editor::uri_value("git", Path::new(path)), &json!({}), window, cx)));
            answer_host(cx);
            workbench.read_with(cx, |workbench, _| {
                let panel = workbench.webview_panels.panels.last().unwrap();
                (panel.html.clone(), panel.content_options["localResourceRoots"].clone(), workbench.media_preview_status_entries().into_iter().map(|entry| entry.0).collect::<Vec<_>>())
            })
        };
        let (html, roots, status) = preview(MediaKind::Video, VIDEO_PREVIEW_EDITOR_ID, "/w/clip.mp4", cx);
        assert!(html.contains("<body class=\"error\"") && html.contains("The video file is stored with Git LFS and is not available for preview.") && !html.contains("<video"), "{html}");
        assert_eq!((roots, status), (json!([{ "scheme": "git", "authority": "", "path": "/w" }]), vec!["70B".to_owned()]));
        let (html, _, status) = preview(MediaKind::Image, IMAGE_PREVIEW_EDITOR_ID, "/w/a.png", cx);
        assert!(html.contains("\"https://git+.vscode-resource.vscode-cdn.net/w/a.png?version=") && !html.contains("Git LFS"), "{html}");
        assert_eq!(status, ["2.00KB"]);
    }

    fn git_image(reference: &str) -> Value {
        json!({ "scheme": "git", "path": "/w/a.png", "query": json!({ "path": "/w/a.png", "ref": reference }).to_string() })
    }

    /// The diff of an image's `HEAD` version and `modified`, and the previews' file requests it has not answered yet.
    fn open_image_diff(modified: Value, cx: &mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext, Receiver<HostMessage>, Vec<HostMessage>) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (sender, host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let image = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png")).unwrap();
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![git_image("HEAD"), modified], window, cx)));
        let mut files = Vec::new();
        for _ in 0..3 {
            for message in host.try_iter() {
                if message.method == "resolveTextContent" {
                    let _ = message.reply.expect("a call").send(Ok(json!(image)));
                } else if message.files.is_some() {
                    files.push(message);
                }
            }
            cx.run_until_parked();
        }
        (workbench, cx, host, files)
    }

    fn answer_files(held: Vec<HostMessage>, host: &Receiver<HostMessage>, cx: &mut gpui::VisualTestContext) {
        held.into_iter().filter_map(|message| message.files).for_each(|work| work.run(&mut GitFiles));
        for _ in 0..3 {
            cx.run_until_parked();
            host.try_iter().filter_map(|message| message.files).for_each(|work| work.run(&mut GitFiles));
        }
        cx.run_until_parked();
    }

    /// The handles of the active diff's sides, original first.
    fn diff_side_handles(workbench: &Workbench) -> [String; 2] {
        let tab = workbench.editors.active_tab().expect("the diff's tab");
        [DiffSide::Original, DiffSide::Modified].map(|side| {
            let panel = workbench.webview_panels.panels.iter().find(|panel| panel.shows(tab) && panel.diff_part().is_some_and(|part| part.side == side));
            panel.expect("the side's preview").handle.clone()
        })
    }

    /// mediaPreview.contribution.ts `createDiffEditorInput`: a changed image opens a diff of an Image Preview per side,
    /// also when both sides are git resources whose query holds the path (git.ts `toGitUri`), as a staged file's are.
    #[gpui::test]
    fn an_image_diff_shows_the_image_preview_of_each_side(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, host, files) = open_image_diff(git_image(""), cx);
        answer_files(files, &host, cx);
        let sides = |workbench: &Workbench| {
            let tab = workbench.editors.active_tab().expect("the diff's tab").model_id;
            let sides = workbench.webview_panels.panels.iter().filter_map(|panel| {
                let custom = panel.custom.as_ref()?;
                let part = custom.diff.as_ref().filter(|part| part.tab == tab)?;
                let page = panel.media.is_some() && panel.html.contains("\"https://git+.vscode-resource.vscode-cdn.net/w/a.png?%7B");
                Some((part.side == DiffSide::Original, custom.resource["query"].clone(), page))
            });
            sides.collect::<Vec<_>>()
        };
        let query = |reference: &str| git_image(reference)["query"].clone();
        workbench.update_in(cx, |workbench, window, cx| {
            let diff = workbench.editors.active_diff().expect("the diff editor");
            let image_diff = CustomDiff { view_type: IMAGE_PREVIEW_EDITOR_ID.into(), inline: false };
            assert!(diff.custom == Some(image_diff), "an image diff, not a text diff of the bytes");
            assert_eq!(sides(workbench), [(true, query("HEAD"), true), (false, query(""), true)]);
            // The breadcrumbs show the modified side's file, without the git query.
            let editor = workbench.editors.active().expect("the diff's editor");
            assert_eq!(workbench.breadcrumbs_resource(editor, None), ("file".to_owned(), PathBuf::from("/w/a.png")));
            drop(workbench.execute_command("workbench.action.splitEditorRight", Vec::new(), window, cx));
        });
        cx.run_until_parked();
        // `DiffEditorInput.copy`: the split's diff gets previews of its own.
        workbench.read_with(cx, |workbench, _| assert_eq!(sides(workbench), [(true, query("HEAD"), true), (false, query(""), true)]));
        workbench.update_in(cx, |workbench, window, _| assert!(!workbench.editor_focus.is_focused(window), "the preview has the focus, not the hidden text editor"));
    }

    /// `DiffEditorInput.copy` of a diff split before the file service answered: the copy's previews get their pages too.
    #[gpui::test]
    fn an_image_diff_split_before_its_files_are_read_shows_both_images(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, host, files) = open_image_diff(git_image(""), cx);
        let original = workbench.read_with(cx, |workbench, _| diff_side_handles(workbench));
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.splitEditorRight", Vec::new(), window, cx)));
        cx.run_until_parked();
        let copy = workbench.read_with(cx, |workbench, _| diff_side_handles(workbench));
        assert!(original.iter().all(|handle| !copy.contains(handle)), "the split has previews of its own");
        answer_files(files, &host, cx);
        workbench.update_in(cx, |workbench, _, _| {
            for handle in original.iter().chain(&copy) {
                let panel = workbench.webview_panel_mut(handle).expect("an open preview");
                assert!(panel.html.contains("\"https://git+.vscode-resource.vscode-cdn.net/w/a.png?%7B"), "{handle}: {}", panel.html);
            }
        });
    }

    /// mediaPreviewStatusBar.ts and mediaPreviewActions.ts act on the side of a diff that was focused last.
    #[gpui::test]
    fn an_image_diffs_status_and_zoom_follow_the_side_focused_last(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, host, files) = open_image_diff(git_image(""), cx);
        answer_files(files, &host, cx);
        let [original, modified] = workbench.read_with(cx, |workbench, _| diff_side_handles(workbench));
        workbench.update_in(cx, |workbench, window, cx| {
            for (handle, scale, width) in [(&original, 0.5, 10), (&modified, 2., 20)] {
                workbench.handle_media_preview_message(handle, &json!({ "type": "image-info", "scale": scale, "width": width, "height": width }), window, cx);
            }
            let status = |workbench: &Workbench| workbench.media_preview_status_entries().into_iter().map(|entry| entry.0).collect::<Vec<_>>();
            let zoomed = |workbench: &Workbench| workbench.active_media_panel().map(|panel| panel.handle.clone());
            assert_eq!((status(workbench), zoomed(workbench)), (vec!["200%".to_owned(), "20x20".to_owned(), "2.00KB".to_owned()], Some(modified.clone())), "the modified side at first");
            let mut send = |workbench: &mut Workbench, handle: &str, channel: &str| {
                workbench.handle_webview_event(crate::webview::WebviewEvent { id: handle.to_owned(), channel: channel.to_owned(), data: Value::Null, read: None }, window, cx);
            };
            send(workbench, &original, "did-focus");
            // The zoom entry and its quick pick take the focus from the page.
            send(workbench, &original, "did-blur");
            assert_eq!((status(workbench), zoomed(workbench)), (vec!["50%".to_owned(), "10x10".to_owned(), "2.00KB".to_owned()], Some(original.clone())));
            send(workbench, &modified, "did-focus");
            assert_eq!(zoomed(workbench), Some(modified.clone()));
        });
    }

    /// mediaPreviewErrors.test.ts 'opens previews shown in diffs separately'.
    #[gpui::test]
    fn an_image_diffs_open_in_text_editor_keeps_the_diff(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, host, files) = open_image_diff(git_image(""), cx);
        answer_files(files, &host, cx);
        let [original, _] = workbench.read_with(cx, |workbench, _| diff_side_handles(workbench));
        workbench.update_in(cx, |workbench, window, cx| workbench.handle_media_preview_message(&original, &json!({ "type": "reopen-as-text" }), window, cx));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| {
            let tabs: Vec<_> = workbench.editors.editors.iter().map(|editor| editor.document().scheme.clone()).collect();
            assert_eq!(tabs, [DIFF_EDITOR_SCHEME, "git"]);
            assert_eq!(workbench.editors.active_tab().expect("the side's text editor").document().uri()["query"], git_image("HEAD")["query"]);
            assert!(workbench.webview_panels.panels.iter().any(|panel| panel.handle == original), "the diff keeps its previews");
        });
    }

    /// mediaPreview.contribution.ts `createEditorInput`: the image of an open diff opens in a tab of its own.
    #[gpui::test]
    fn the_image_of_an_open_diff_opens_in_its_own_tab(cx: &mut gpui::TestAppContext) {
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png");
        let (workbench, cx, host, files) = open_image_diff(uri_value("file", &image), cx);
        answer_files(files, &host, cx);
        workbench.read_with(cx, |workbench, _| assert!(workbench.active_media_panel().is_some_and(|panel| panel.diff_part().is_some())));
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(image.clone(), true, window, cx));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| {
            assert_eq!(workbench.editors.active_tab().expect("the preview's tab").document().scheme, WEBVIEW_PANEL_SCHEME);
            assert!(workbench.active_media_panel().is_some_and(|panel| panel.diff_part().is_none()));
        });
    }

    /// editorGroupView.ts `replaceEditors`: Reopen Editor With puts the replacement in the replaced editor's place.
    #[gpui::test]
    fn the_video_players_fullscreen_control_opens_it_in_the_modal_part_and_escape_brings_it_back(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/video.mp4");
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(video.clone(), true, window, cx));
        cx.run_until_parked();
        let (handle, path) = workbench.read_with(cx, |workbench, _| {
            let panel = workbench.webview_panels.panels.iter().find(|panel| panel.media.is_some()).expect("the video preview");
            // mediaPlayerEditorInput.ts `create`: `allowFullscreen` and the page's `data-fullscreen-dialog` with `useModal` on.
            assert!(panel.allow_fullscreen);
            assert!(panel.html.contains("data-fullscreen-dialog"), "{}", panel.html);
            (panel.handle.clone(), panel.path.clone())
        });
        let toggle = json!({ "type": "toggle-fullscreen" });
        workbench.update_in(cx, |workbench, window, cx| workbench.handle_media_preview_message(&handle, &toggle, window, cx));
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, _, _| {
            assert!(workbench.media_in_modal(&path), "the same input opens in the modal part");
            let grid = workbench.with_group(workbench.groups_in_grid_order()[0], |workbench| workbench.editors.active().map(|editor| editor.document().path.clone()));
            assert_eq!(grid.as_deref(), Some(path.as_path()), "the grid group keeps its editor, without the webview");
            assert!(workbench.webview_panels.panels.iter().any(|panel| panel.media.as_ref().is_some_and(|media| media.expanded)));
            assert!(!workbench.modal_can_move_to_editor_area(), "Open Modal Editor in Main Window is hidden");
        });
        // The page's Escape while expanded asks to toggle again: the modal editor closes and the video is inline.
        workbench.update_in(cx, |workbench, window, cx| workbench.handle_media_preview_message(&handle, &toggle, window, cx));
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, _, _| {
            assert!(!workbench.modal_group_open());
            workbench.sync_media_fullscreen();
            assert!(!workbench.webview_panels.panels.iter().any(|panel| panel.media.as_ref().is_some_and(|media| media.expanded)));
        });
    }

    #[gpui::test]
    fn a_reopened_preview_keeps_its_tab_position(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png");
        let text = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.open_file(image.clone(), true, window, cx);
            workbench.open_file(text.clone(), true, window, cx);
            workbench.open_file(image.clone(), true, window, cx);
        });
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.reopen_with(&crate::editor::uri_value("file", &image), IMAGE_PREVIEW_EDITOR_ID, super::super::custom_editors::TEXT_EDITOR_ID, false, window, cx));
        });
        cx.run_until_parked();
        let tabs = workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| (editor.document().scheme.clone(), editor.document().path.clone())).collect::<Vec<_>>());
        assert_eq!(tabs, [("file".to_owned(), image), ("file".to_owned(), text)]);
    }

    /// editorGroupView.ts `replaceEditors` closes the text editor an image preview replaces, as Reopen as Preview does.
    #[gpui::test]
    fn reopening_as_text_and_back_keeps_one_tab(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png");
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(image.clone(), true, window, cx));
        cx.run_until_parked();
        let schemes = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.document().scheme.clone()).collect::<Vec<_>>());
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("imagePreview.reopenAsText", Vec::new(), window, cx)));
        cx.run_until_parked();
        assert_eq!(schemes(cx), ["file"]);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("imagePreview.reopenAsPreview", Vec::new(), window, cx)));
        cx.run_until_parked();
        assert_eq!(schemes(cx), [WEBVIEW_PANEL_SCHEME]);
    }

    /// mediaPreview.contribution.ts registers without `singlePerResource`: opening an image previewed in another
    /// group gives the active group a preview of its own.
    #[gpui::test]
    fn an_image_previewed_in_another_group_gets_a_preview_in_the_active_one(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png");
        let text = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.open_file(image.clone(), true, window, cx);
            workbench.open_file(text.clone(), true, window, cx);
            workbench.execute_command("workbench.action.splitEditorRight", Vec::new(), window, cx);
        });
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(image.clone(), true, window, cx));
        cx.run_until_parked();
        let (active, schemes) = workbench.read_with(cx, |workbench, _| {
            let groups = workbench.groups_in_grid_order();
            let schemes = |group| workbench.editors.group_tabs(group).0.iter().map(|editor| editor.document().scheme.clone()).collect::<Vec<_>>();
            (workbench.editors.id == groups[1], [schemes(groups[0]), schemes(groups[1])])
        });
        assert!(active, "the second group stays active");
        assert_eq!(schemes, [[WEBVIEW_PANEL_SCHEME, "file"], ["file", WEBVIEW_PANEL_SCHEME]]);
    }
}
