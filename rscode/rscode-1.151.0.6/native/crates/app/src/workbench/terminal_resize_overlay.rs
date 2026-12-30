//! terminalResizeDimensionsOverlay.ts: `cols x rows` in the middle of a terminal for 500 ms after it resizes,
//! from a second after it started (`terminal.integrated.resizeDimensionsOverlay.enabled`).

use std::time::Duration;
use gpui::{BoxShadow, Context, div, point, prelude::*, px, rgba};

use super::Workbench;

/// `Constants.ResizeOverlayHideDelay`.
const HIDE_DELAY: Duration = Duration::from_millis(500);
/// The contribution waits a second after the process is ready, to skip the resizes of startup.
const STARTUP_DELAY: Duration = Duration::from_secs(1);

impl Workbench {
    /// Called on every resize the pane's layout makes. A later resize replaces the timer, as `_resizeOverlayHideTimeout` does.
    pub(super) fn show_resize_overlay(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.setting("terminal.integrated.resizeDimensionsOverlay.enabled") == false {
            return;
        }
        let Some(instance) = self.terminal_view.instance(id) else { return };
        if instance.started.elapsed() < STARTUP_DELAY {
            return;
        }
        let label = format!("{} x {}", instance.term.columns(), instance.term.screen_lines());
        let hide = cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(HIDE_DELAY).await;
            workbench
                .update(cx, |workbench, cx| {
                    workbench.terminal_view.resize_overlay = None;
                    cx.notify();
                })
                .ok();
        });
        self.terminal_view.resize_overlay = Some((id, label, hide));
        cx.notify();
    }

    /// `.terminal-resize-overlay`.
    pub(super) fn terminal_resize_overlay(&self, id: u32) -> Option<impl IntoElement + use<>> {
        let (shown, label, _) = self.terminal_view.resize_overlay.as_ref()?;
        if *shown != id {
            return None;
        }
        // modernUI shadows.css: --vscode-shadow-lg, a 12px blur; GPUI's blur_radius is the sigma, half the CSS blur.
        let shadow = BoxShadow { color: rgba(0x00000024).into(), offset: point(px(0.), px(0.)), blur_radius: px(6.), spread_radius: px(0.), inset: false };
        let high_contrast = self.theme.kind.is_high_contrast();
        Some(
            div().absolute().inset_0().flex().items_center().justify_center().child(
                div()
                    .debug_selector(|| "terminal-resize-overlay".into())
                    .px(px(10.))
                    .py(px(4.))
                    // modernUI roundedCorners.css: cornerRadius-large.
                    .rounded(px(8.))
                    .bg(self.color("editorWidget.background"))
                    .text_color(self.color("editorWidget.foreground"))
                    .border_1()
                    .border_color(self.color(if high_contrast { "contrastBorder" } else { "editorWidget.border" }))
                    .when(!high_contrast, |overlay| overlay.shadow(vec![shadow]))
                    .text_size(px(11.))
                    .child(label.clone()),
            ),
        )
    }
}
