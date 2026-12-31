// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which images can be attached, and where a preview is shown (`knoxGuiInput/images.ts`).

use knox_util::js;

const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Images are scaled to fit this square, up or down.
const RESOLUTION: f64 = 1024.;
pub const JPEG_QUALITY: f32 = 0.7;
/// The drop overlay stays this long after the pointer left.
pub const DRAG_LEAVE_HIDE_MS: u64 = 1000;

const TYPES: [&str; 7] = ["image/jpeg", "image/jpg", "image/png", "image/gif", "image/svg", "image/svg+xml", "image/webp"];
const EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// The paths of a `text/uri-list`.
pub fn parse_uri_list(raw: &str) -> Vec<String> {
    raw.lines().map(js::trim).filter(|line| line.starts_with("file:") || line.starts_with('/')).map(str::to_string).collect()
}

fn has_image_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension)))
}

pub fn is_image(mime_type: &str, name: &str) -> bool {
    mime_type.starts_with("image/") || has_image_extension(name)
}

/// Whether the file can be attached. Pickers of the system often leave the type empty; then the name decides.
pub fn accepts_image(mime_type: &str, name: &str, bytes: u64) -> bool {
    bytes < MAX_BYTES && (TYPES.contains(&mime_type) || mime_type.is_empty() && has_image_extension(name))
}

pub fn target_size(width: f64, height: f64) -> (f64, f64) {
    let scale = (RESOLUTION / width).min(RESOLUTION / height);
    (width * scale, height * scale)
}

/// What is said after several images were attached. The failures were each reported on their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadSummary {
    /// `imageUploadPartialSuccess`, a warning.
    Partial { success: usize, total: usize, failed: usize },
    /// `imageUploadSuccess`.
    All { count: usize },
}

pub fn upload_summary(success: usize, total: usize, failed: usize) -> Option<UploadSummary> {
    match (success, failed) {
        (1.., 1..) => Some(UploadSummary::Partial { success, total, failed }),
        (2.., 0) => Some(UploadSummary::All { count: success }),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewPosition {
    /// The middle of the preview.
    pub x: f64,
    /// Its bottom edge, or its top edge when it is `below`.
    pub y: f64,
    pub below: bool,
}

/// Above the thumbnail when there is room, and inside the window.
pub fn preview_position(left: f64, top: f64, width: f64, height: f64, viewport_width: f64) -> PreviewPosition {
    const PREVIEW: (f64, f64) = (324., 224.);
    const GAP: f64 = 10.;
    let half = PREVIEW.0 / 2.;
    let middle = left + width / 2.;
    let x = if middle - half < GAP {
        half + GAP
    } else if middle + half > viewport_width - GAP {
        viewport_width - half - GAP
    } else {
        middle
    };
    let below = top - GAP - PREVIEW.1 < GAP;
    PreviewPosition { x, y: if below { top + height + GAP } else { top - GAP }, below }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_checked_by_type_name_and_size() {
        for (mime_type, name, bytes, accepted) in [
            ("image/png", "a", 10, true),
            ("image/svg+xml", "a.svg", 10, true),
            ("", "a.JPG", 10, true),
            ("", "a.txt", 10, false),
            ("image/tiff", "a.png", 10, false),
            ("image/png", "a.png", MAX_BYTES, false),
        ] {
            assert_eq!(accepts_image(mime_type, name, bytes), accepted, "{mime_type} {name}");
        }
        assert!(is_image("image/tiff", "a") && is_image("", "x.webp") && !is_image("text/plain", "png"));
        assert_eq!(target_size(2048., 1024.), (1024., 512.));
        assert_eq!(parse_uri_list("# x\r\nfile:///a b.png\r\n /b.png\n\nhttp://x"), ["file:///a b.png", "/b.png"]);
    }

    #[test]
    fn the_summary_speaks_of_several() {
        assert_eq!(upload_summary(1, 1, 0), None);
        assert_eq!(upload_summary(0, 2, 2), None);
        assert_eq!(upload_summary(3, 3, 0), Some(UploadSummary::All { count: 3 }));
        assert_eq!(upload_summary(1, 3, 2), Some(UploadSummary::Partial { success: 1, total: 3, failed: 2 }));
    }

    #[test]
    fn the_preview_stays_in_the_window() {
        assert_eq!(preview_position(400., 500., 40., 40., 1000.), PreviewPosition { x: 420., y: 490., below: false });
        assert_eq!(preview_position(0., 20., 40., 40., 1000.), PreviewPosition { x: 172., y: 70., below: true });
        assert_eq!(preview_position(980., 500., 40., 40., 1000.).x, 828.);
    }
}
