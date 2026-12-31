// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The images of a message: how a file becomes one, and how they are shown.

use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use gpui::{
    Anchor, AnyElement, Bounds, ClipboardEntry, ClipboardItem, Context, DevicePixels, ImageSource, InteractiveElement, IntoElement, MouseButton, ObjectFit,
    ParentElement, PathPromptOptions, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, StyledImage, SvgRenderer, SvgSize, Window, anchored,
    canvas, deferred, div, img, point, px, relative, rgb, size,
};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage, RgbaImage};
use knox_types::ToastType;
use knox_util::log::Logger;
use knox_util::uri;
use knox_view::controller::Controller;
use knox_view::input::images::{JPEG_QUALITY, UploadSummary, accepts_image, is_image, preview_position, target_size, upload_summary};
use knox_view::state::{ChatMode, Target};

use crate::icons::Icon;
use crate::images;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::dialog;

const LOG: Logger = Logger("knox-gui");

/// Between the thumbnail and its preview.
const PREVIEW: (f32, f32) = (300., 200.);

/// A file or a part of the clipboard that may become an image.
struct Source {
    name: String,
    /// Empty when nobody said.
    mime_type: &'static str,
    content: Content,
}

enum Content {
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// As browsers name the type of a file: by the end of its name.
fn mime_type(name: &str) -> &'static str {
    match uri::extension(name).to_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        _ => "",
    }
}

impl Source {
    fn of_file(path: &Path) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Self { mime_type: mime_type(&name), name, content: Content::File(path.to_owned()) }
    }

    fn is_accepted(&self) -> bool {
        let bytes = match &self.content {
            Content::File(path) => std::fs::metadata(path).map(|file| file.len()),
            Content::Bytes(bytes) => Ok(bytes.len() as u64),
        };
        // A file that cannot be read fails when it is.
        accepts_image(self.mime_type, &self.name, bytes.unwrap_or_default())
    }

    fn read(self, svg: &SvgRenderer) -> anyhow::Result<String> {
        let bytes = match self.content {
            Content::File(path) => std::fs::read(path)?,
            Content::Bytes(bytes) => bytes,
        };
        to_url(&bytes, self.mime_type == "image/svg+xml", svg)
    }
}

/// A JPEG of 1024 pixels as a `data:` URL, which every model takes.
fn to_url(bytes: &[u8], is_svg: bool, svg: &SvgRenderer) -> anyhow::Result<String> {
    let image = if is_svg { draw_svg(bytes, svg)? } else { decode(bytes)? };
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, (JPEG_QUALITY * 100.) as u8).encode_image(&on_white(&image))?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)))
}

fn decode(bytes: &[u8]) -> anyhow::Result<RgbaImage> {
    let mut decoder = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?.into_decoder()?;
    let turned = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(turned);
    let (width, height) = target_size(image.width().into(), image.height().into());
    Ok(image.resize_exact((width as u32).max(1), (height as u32).max(1), FilterType::Triangle).into_rgba8())
}

fn draw_svg(bytes: &[u8], svg: &SvgRenderer) -> anyhow::Result<RgbaImage> {
    let parsed = svg.parse_svg(bytes)?;
    let draw = |width: f64| svg.render_parsed(&parsed, SvgSize::Size(size(DevicePixels(width as i32), DevicePixels(0))));
    // A small one says how high it is for its width.
    let small = draw(64.)?.size(0);
    let (width, _) = target_size(f64::from(small.width.0.max(1)), f64::from(small.height.0.max(1)));
    let drawn = draw(width.max(1.))?;
    let size = drawn.size(0);
    let pixels = drawn.as_bytes(0).unwrap_or_default().chunks_exact(4).flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]]).collect();
    RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels).ok_or_else(|| anyhow::anyhow!("The drawing has no size"))
}

/// A JPEG has nothing to see through. Behind a black drawing, white is what its author saw.
fn on_white(image: &RgbaImage) -> RgbImage {
    let over = |color: u8, alpha: u8| ((u32::from(color) * u32::from(alpha) + 255 * (255 - u32::from(alpha))) / 255) as u8;
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [red, green, blue, alpha] = image.get_pixel(x, y).0;
        image::Rgb([red, green, blue].map(|color| over(color, alpha)))
    })
}

/// Pictures that were decoded, by their URL.
#[derive(Clone, Default)]
pub struct Images(Rc<RefCell<Shown>>);

#[derive(Default)]
struct Shown {
    pictures: Vec<(String, ImageSource)>,
    /// The one under the mouse, and where its thumbnail is.
    preview: Option<(String, Bounds<Pixels>)>,
    /// The one that is shown large, and its name.
    open: Option<(String, SharedString)>,
}

/// Pictures kept, of which the ones used first go first.
const MAX_PICTURES: usize = 64;

impl Images {
    /// The picture of a `data:` URL, which is decoded once.
    pub fn picture(&self, url: &str) -> Option<ImageSource> {
        let pictures = &mut self.0.borrow_mut().pictures;
        if let Some((_, known)) = pictures.iter().find(|(known, _)| known == url) {
            return Some(known.clone());
        }
        let picture = ImageSource::from(images::decode(url)?);
        pictures.drain(..(pictures.len() + 1).saturating_sub(MAX_PICTURES));
        pictures.push((url.to_owned(), picture.clone()));
        Some(picture)
    }

    /// Shows it large, above everything.
    pub fn open(&self, url: &str, name: &SharedString) {
        let mut shown = self.0.borrow_mut();
        (shown.open, shown.preview) = (Some((url.to_owned(), name.clone())), None);
    }

    /// `false`: none was open.
    pub fn close(&self) -> bool {
        self.0.borrow_mut().open.take().is_some()
    }

    /// The thumbnails, each with a cross that calls `remove`. `name` is the key of what a screen reader says.
    pub fn draw(&self, ui: &Ui, urls: &[&str], name: &str, remove: Option<Rc<dyn Fn(usize, &Arc<Controller>)>>) -> Option<AnyElement> {
        if urls.is_empty() {
            return None;
        }
        let edge = ui.first(&["widget.border", "panel.border"], 0x808080);
        let thumbs = urls.iter().enumerate().map(|(index, url)| {
            let alt = ui.text_with(name, &[("index", &(index + 1))]);
            let place = Rc::new(Cell::new(Bounds::default()));
            let measured = place.clone();
            let (hovered, url_text) = (self.clone(), url.to_string());
            let (opened, open_url, open_name) = (self.clone(), url.to_string(), alt.clone());
            let view = ui.view.clone();
            let cross = remove.clone().map(|remove| {
                let title = ui.text("deleteImage");
                div()
                    .id("remove")
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .tab_index(0)
                    .absolute()
                    .top(px(-1.))
                    .right(px(-1.))
                    .size(px(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(0xf1416c))
                    .cursor_pointer()
                    .opacity(0.)
                    .group_hover("thumb", |style| style.opacity(1.))
                    .focus_visible(|style| style.opacity(1.))
                    .tooltip(tooltip(title))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(ui.change(move |view, _, _| {
                        view.composer.images.0.borrow_mut().preview = None;
                        remove(index, view.controller());
                    }))
                    .child(Icon::X.draw(9., rgb(0xffffff)))
            });
            div()
                .id(("thumb", index))
                .group("thumb")
                .role(Role::Button)
                .aria_label(alt)
                .tab_index(0)
                .relative()
                .size(px(36.))
                .border_1()
                .border_color(edge)
                .rounded(px(2.))
                .bg(ui.first(&["button.secondaryBackground", "editor.background"], 0x2d2d2d))
                .cursor_pointer()
                .hover(|style| style.border_color(rgb(0x159994)))
                .focus_visible(|style| style.border_color(rgb(0x159994)))
                .on_hover(move |is_over, _, cx| {
                    let shown = &mut hovered.0.borrow_mut().preview;
                    if *is_over {
                        *shown = Some((url_text.clone(), place.get()));
                    } else if shown.as_ref().is_some_and(|(shown, _)| *shown == url_text) {
                        *shown = None;
                    }
                    // An error means that the view has closed.
                    _ = view.update(cx, |_, cx| cx.notify());
                })
                .on_click(ui.change(move |_, _, _| opened.open(&open_url, &open_name)))
                .child(canvas(move |bounds, _, _| measured.set(bounds), |_, (), _, _| ()).absolute().inset_0())
                .children(self.picture(url).map(|picture| img(picture).size_full().object_fit(ObjectFit::Cover)))
                .children(cross)
        });
        let row = div()
            .id(SharedString::from(name.to_owned()))
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .p(px(6.))
            .mb(px(4.))
            .border_1()
            .border_color(ui.border())
            .rounded(px(4.))
            .bg(ui.first(&["input.background"], 0x1e1e1e))
            .children(thumbs.collect::<Vec<_>>());
        Some(row.into_any_element())
    }

    /// What is above everything: the preview of a thumbnail, and the image that was opened.
    pub fn draw_above(&self, ui: &Ui, window: &Window) -> Vec<AnyElement> {
        let (preview, open) = {
            let shown = self.0.borrow();
            (shown.preview.clone(), shown.open.clone())
        };
        let preview = preview.and_then(|(url, thumb)| {
            let side = |pixels: Pixels| f64::from(f32::from(pixels));
            let viewport = window.viewport_size();
            let place = preview_position(side(thumb.left()), side(thumb.top()), side(thumb.size.width), side(thumb.size.height), side(viewport.width));
            let card = div()
                .p(px(12.))
                .rounded(px(8.))
                .border_2()
                .border_color(rgb(0x159994))
                .bg(ui.first(&["menu.background", "editor.background"], 0x000000))
                .shadow_lg()
                .child(img(self.picture(&url)?).max_w(px(PREVIEW.0)).max_h(px(PREVIEW.1)).object_fit(ObjectFit::Contain));
            let anchor = if place.below { Anchor::TopCenter } else { Anchor::BottomCenter };
            let place = anchored().anchor(anchor).position(point(px(place.x as f32), px(place.y as f32))).snap_to_window_with_margin(px(8.));
            Some(deferred(place.child(card)).with_priority(4).into_any_element())
        });
        let open = open.and_then(|(url, name)| {
            let close = ui.change::<()>(|view, _, _| _ = view.composer.images.close());
            let picture = img(self.picture(&url)?).max_w_full().max_h(relative(1.)).object_fit(ObjectFit::Contain);
            let picture = div()
                .id("picture")
                .role(Role::Image)
                .aria_label(name.clone())
                .flex()
                .justify_center()
                .max_h(window.viewport_size().height * 0.8)
                .child(picture);
            let dialog = dialog(ui, "image-viewer", move |window, cx| close(&(), window, cx)).title(name).width(900.).child(picture);
            Some(deferred(dialog).with_priority(3).into_any_element())
        });
        preview.into_iter().chain(open).collect()
    }
}

/// Shown over the place where images can be dropped.
pub fn drop_hint(ui: &Ui) -> AnyElement {
    let text = ui.text("dragAndDropImages");
    div()
        .id("drop-hint")
        .role(Role::Label)
        .aria_label(text.clone())
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(12.))
        .rounded(px(6.))
        .bg(fade(ui.first(&["badge.background"], 0x159994), 0.5))
        .text_size(px(14.))
        .text_center()
        .text_color(ui.foreground())
        .child(text)
        .into_any_element()
}

/// Whether a dragged file would be attached as an image.
pub fn is_image_file(path: &Path) -> bool {
    let name = path.to_string_lossy();
    is_image(mime_type(&name), &name)
}

impl KnoxView {
    /// Attaches what can be read. The rest is told to the user.
    fn attach(&mut self, target: Target, sources: Vec<Source>, cx: &mut Context<Self>) {
        let controller = self.controller().clone();
        // The message that is edited now may be another one when the image is ready.
        let message = controller.store.read(|state| state.chat.editing_user);
        let svg = cx.svg_renderer();
        let total = sources.len();
        let reads: Vec<_> = sources
            .into_iter()
            .map(|source| {
                let svg = svg.clone();
                cx.background_executor().spawn(async move {
                    let name = source.name.clone();
                    let url = source.is_accepted().then(|| source.read(&svg));
                    (name, url)
                })
            })
            .collect();
        cx.spawn(async move |view, cx| {
            let (mut done, mut failed) = (0, 0);
            for read in reads {
                let (name, url) = read.await;
                if let Some(Ok(url)) = url {
                    done += 1;
                    match target {
                        Target::Composer => controller.add_image(name, url),
                        Target::EditedMessage => {
                            controller.store.update_if(|state| {
                                let is_open = state.chat.editing_user == message && message.is_some();
                                if is_open {
                                    state.composer.historical_images.push(url);
                                }
                                is_open
                            });
                        }
                    }
                    continue;
                }
                if let Some(Err(error)) = url {
                    failed += 1;
                    LOG.warn(format!("An image could not be read: {error:#}"));
                }
                // An error means that the view has closed.
                _ = view.update(cx, |view, cx| {
                    let text = view.ui(cx).text("imageSizeFormatError");
                    controller.toast(ToastType::Error, text.into());
                });
            }
            let Some(summary) = upload_summary(done, total, failed) else { return };
            _ = view.update(cx, |view, cx| {
                let ui = view.ui(cx);
                match summary {
                    UploadSummary::All { count } => {
                        controller.toast(ToastType::Info, ui.text_with("imageUploadSuccess", &[("count", &count)]).into());
                    }
                    UploadSummary::Partial { success, total, failed } => {
                        let text = ui.text_with("imageUploadPartialSuccess", &[("success", &success), ("total", &total), ("failed", &failed)]);
                        controller.toast(ToastType::Warning, text.into());
                    }
                }
            });
        })
        .detach();
    }

    /// `true`: nothing of it goes into the text.
    pub(super) fn paste_into(&mut self, target: Target, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut sources = Vec::new();
        for entry in &item.entries {
            match entry {
                ClipboardEntry::String(_) => {}
                ClipboardEntry::Image(image) => {
                    let mime_type = image.format.mime_type();
                    let name = format!("image.{}", image.format.extension());
                    sources.push(Source { name, mime_type, content: Content::Bytes(image.bytes.clone()) });
                }
                ClipboardEntry::ExternalPaths(paths) => sources.extend(paths.paths().iter().map(|path| Source::of_file(path))),
            }
        }
        if sources.is_empty() {
            return false;
        }
        if self.controller().store.read(|state| state.models.images_supported) {
            self.attach(target, sources, cx);
        }
        // Text that comes with the image is typed; in a sent message the image is all that counts.
        target == Target::EditedMessage || !item.entries.iter().any(|entry| matches!(entry, ClipboardEntry::String(text) if !text.text().is_empty()))
    }

    /// The button that attaches images. Other files that the user picks become mentions, or files to edit.
    pub(super) fn pick_images(&mut self, target: Target, cx: &mut Context<Self>) {
        let title = self.ui(cx).text("attachImage");
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some(title) });
        cx.spawn(async move |view, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(error)) => return LOG.warn(format!("No files could be picked: {error:#}")),
                // The user changed their mind, or the window closed.
                Ok(Ok(None)) | Err(_) => return,
            };
            let sort = async move { paths.into_iter().partition::<Vec<_>, _>(|path| Source::of_file(path).is_accepted()) };
            let (images, others) = cx.background_executor().spawn(sort).await;
            // An error means that the view has closed.
            _ = view.update(cx, |view, cx| {
                if !images.is_empty() {
                    view.attach(target, images.iter().map(|path| Source::of_file(path)).collect(), cx);
                }
                view.drop_uris(others.iter().map(|path| uri::editor_uri(path)).collect());
            });
        })
        .detach();
    }

    /// Files dropped on the chat: images are attached, others become mentions, or files to edit.
    pub fn drop_files(&mut self, target: Target, paths: &[PathBuf], cx: &mut Context<Self>) {
        let (images, others): (Vec<_>, Vec<_>) = paths.iter().partition(|path| is_image_file(path));
        let (warning, supports_images) = {
            let ui = self.ui(cx);
            let supports_images = ui.state.models.images_supported;
            let warning = match target {
                _ if !images.is_empty() && !supports_images => Some("modelNoImageSupport"),
                Target::EditedMessage if !supports_images => Some("modelNoImageSupport"),
                Target::EditedMessage if images.is_empty() && !others.is_empty() => Some("pleaseDropImageFiles"),
                _ => None,
            };
            (warning.map(|key| ui.text(key)), supports_images)
        };
        if let Some(warning) = warning {
            self.controller().toast(ToastType::Warning, warning.into());
        }
        if supports_images && !images.is_empty() {
            self.attach(target, images.into_iter().map(|path| Source::of_file(path)).collect(), cx);
        }
        if target == Target::Composer {
            self.drop_uris(others.into_iter().map(|path| uri::editor_uri(path)).collect());
        }
    }

    /// Files from the editor itself, such as its explorer or its tabs: each becomes a mention, or a file to edit in Edit mode.
    pub fn drop_uris(&mut self, uris: Vec<String>) {
        if uris.is_empty() {
            return;
        }
        let controller = self.controller();
        if controller.store.read(|state| state.chat.mode == ChatMode::Edit) {
            controller.run(|this| async move { this.add_files_to_edit(&uris).await });
        } else {
            uris.iter().for_each(|uri| controller.mention_file(uri));
        }
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgba};

    use super::*;

    fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, height, Rgba(color)).write_to(&mut bytes, ImageFormat::Png).expect("a picture");
        bytes.into_inner()
    }

    fn opened(url: &str) -> RgbImage {
        let data = url.strip_prefix("data:image/jpeg;base64,").expect("a JPEG");
        image::load_from_memory(&STANDARD.decode(data).expect("base64")).expect("a picture").into_rgb8()
    }

    fn renderer() -> SvgRenderer {
        SvgRenderer::new(Arc::new(()))
    }

    #[test]
    fn images_become_jpegs_that_fit() {
        let image = opened(&to_url(&png(64, 32, [200, 0, 0, 255]), false, &renderer()).expect("a url"));
        assert_eq!(image.dimensions(), (1024, 512));
        assert!(image.get_pixel(500, 200).0[0] > 190);
        let image = opened(&to_url(&png(2, 2, [0, 0, 0, 0]), false, &renderer()).expect("a url"));
        assert!(image.get_pixel(5, 5).0.iter().all(|color| *color > 250), "nothing behind it is white");
        assert!(to_url(b"not a picture", false, &renderer()).is_err());
    }

    #[test]
    fn drawings_are_drawn_at_the_size_they_get() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="40"><rect width="10" height="40" fill="#0000ff"/></svg>"##;
        let image = opened(&to_url(svg, true, &renderer()).expect("a url"));
        assert_eq!(image.dimensions(), (256, 1024));
        assert!(image.get_pixel(100, 500).0[2] > 240);
    }

    #[test]
    fn a_picture_is_decoded_once() {
        let images = Images::default();
        let url = to_url(&png(4, 4, [1, 2, 3, 255]), false, &renderer()).expect("a url");
        assert!(images.picture(&url).is_some() && images.picture("data:image/jpeg,plain").is_none());
        assert!(images.picture("https://example.com/a.png").is_none(), "a server would learn who reads");
        for index in 0..MAX_PICTURES + 5 {
            images.picture(&format!("data:image/png;base64,{}", STANDARD.encode([index as u8])));
        }
        assert_eq!(images.0.borrow().pictures.len(), MAX_PICTURES);
    }
}
