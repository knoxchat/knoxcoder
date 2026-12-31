// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The pictures of messages, which come as `data:` URIs.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use gpui::{
    ClickEvent, Image, ImageFormat, ImageSource, InteractiveElement, ObjectFit, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, StyledImage, Window, div, img, px,
};

use crate::look::tooltip;
use crate::ui::Ui;
use crate::widgets::focus_ring;

/// `None`: not a picture in the text itself. Those of the web are not loaded, because a reply could tell a server about its reader.
pub fn decode(uri: &str) -> Option<Arc<Image>> {
    let (head, data) = uri.strip_prefix("data:")?.split_once(',')?;
    let kind = head.strip_suffix(";base64")?;
    let format = ImageFormat::from_mime_type(if kind == "image/jpg" { "image/jpeg" } else { kind })?;
    Some(Arc::new(Image::from_bytes(format, STANDARD.decode(data.trim()).ok()?)))
}

/// A small picture that a click opens.
pub fn thumb(
    ui: &Ui,
    id: impl Into<gpui::ElementId>,
    image: &Arc<Image>,
    name: impl Into<SharedString>,
    open: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<gpui::Div> {
    let name = name.into();
    let border = ui.contrast_border().unwrap_or(ui.border());
    focus_ring(&ui.look, div().id(id))
        .role(Role::Button)
        .aria_label(name.clone())
        .tab_index(0)
        .tooltip(tooltip(name))
        .flex_none()
        .relative()
        .size(px(36.))
        .overflow_hidden()
        .rounded(px(2.))
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover({
            let color = ui.primary();
            move |style| style.border_color(color)
        })
        .on_click(open)
        .child(img(ImageSource::Image(image.clone())).size_full().object_fit(ObjectFit::Cover))
}

/// In a line of text.
pub fn small(image: &Arc<Image>, size: f32) -> gpui::Div {
    let picture = img(ImageSource::Image(image.clone())).size_full().object_fit(ObjectFit::Contain);
    div().flex_none().size(px(size)).rounded(px(2.)).overflow_hidden().child(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_in_the_text_are_read() {
        let png = "data:image/png;base64,iVBORw0KGgo=";
        assert_eq!(decode(png).map(|image| (image.format(), image.bytes().len())), Some((ImageFormat::Png, 8)));
        assert!(decode("data:image/jpg;base64,/9j/").is_some_and(|image| image.format() == ImageFormat::Jpeg));
        for other in ["https://example.com/a.png", "data:text/html;base64,PGI+", "data:image/png;base64,***", "data:image/png,abc", ""] {
            assert!(decode(other).is_none(), "{other}");
        }
    }
}
