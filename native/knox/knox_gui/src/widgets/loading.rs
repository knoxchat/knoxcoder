// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Task, Window, div, px,
};
use knox_util::clock::now_ms;
use knox_view::activity::{LoadingPattern, format_elapsed};

use super::row;
use crate::look::{Look, fade, mix};
use crate::rich_text::plain;
use crate::ui::Ui;

const TICK: Duration = Duration::from_millis(100);

/// Draws the view again ten times a second, as long as what calls this is drawn.
pub fn tick(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) {
    window.use_keyed_state(id, cx, |_, cx| {
        cx.spawn(async move |clock, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if clock.update(cx, |_: &mut Task<()>, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
    });
}

/// Nine dots that move, what is being done, and for how long.
#[derive(IntoElement)]
pub struct Loading {
    look: Rc<Look>,
    id: ElementId,
    label: SharedString,
    pattern: LoadingPattern,
    /// `None`: since it is drawn.
    since: Option<i64>,
}

pub fn loading(ui: &Ui, id: impl Into<ElementId>, label: impl Into<SharedString>, pattern: LoadingPattern, since: Option<i64>) -> Loading {
    Loading { look: ui.look.clone(), id: id.into(), label: label.into(), pattern, since }
}

/// How bright a dot is at `at` of its round, from its own start.
fn brightness(at: f32) -> f32 {
    let away = (at - 0.5).abs() * 2.;
    0.16 + 0.84 * (1. - away * away * (3. - 2. * away))
}

fn dots(look: &Look, pattern: LoadingPattern, at: f32) -> impl IntoElement + use<> {
    let color = look.primary();
    let round = pattern.duration() as f32;
    let dot = move |delay: Option<u32>| {
        let opacity = delay.map_or(0.07, |delay| brightness((at - delay as f32 / round).rem_euclid(1.)));
        div().size(px(3.)).rounded(px(if pattern == LoadingPattern::Dots { 99. } else { 1. })).bg(fade(color, opacity))
    };
    let delays = pattern.delays();
    let line = |line: usize| div().flex().gap(px(1.)).children(delays[line * 3..line * 3 + 3].iter().map(|delay| dot(*delay)));
    div().flex().flex_col().flex_none().gap(px(1.)).children((0..3).map(line))
}

/// The label with a light that runs over it.
fn shimmer(look: &Look, font: gpui::Font, label: &str, at: f32) -> StyledText {
    let (base, bright) = (look.muted(), look.first(&["editor.foreground", "foreground"], 0xe8e8e8));
    let count = label.chars().count().max(1) as f32;
    let middle = at * 1.6 - 0.3;
    let runs = label.chars().enumerate().map(|(index, letter)| {
        let away = ((index as f32 + 0.5) / count - middle).abs();
        let color = mix(bright, base, (1. - away / 0.2).clamp(0., 1.));
        gpui::TextRun { len: letter.len_utf8(), ..plain(font.clone(), color) }
    });
    StyledText::new(label.to_owned()).with_runs(runs.collect())
}

impl RenderOnce for Loading {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, id, label, pattern, since } = self;
        let began = window.use_keyed_state((id.clone(), "began"), cx, |_, _| now_ms());
        tick((id.clone(), "tick"), window, cx);
        let elapsed = format_elapsed((now_ms() - since.unwrap_or(*began.read(cx))).max(0));
        let name = format!("{label} {elapsed}");
        let mut font = gpui::font(look.font.clone());
        font.weight = FontWeight::MEDIUM;
        let row = row(6.).id(id).role(Role::Status).aria_label(name).h(px(16.)).max_w_full().text_size(px(11.)).line_height(px(16.));
        let row = if look.reduces_motion {
            let text = div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(look.muted()).child(label);
            row.child(dots(&look, pattern, 0.3)).child(text)
        } else {
            let round = Animation::new(Duration::from_millis(pattern.duration().into())).repeat();
            let grid = div().flex_none().with_animation("dots", round, {
                let look = look.clone();
                move |grid, at| grid.child(dots(&look, pattern, at))
            });
            let text = div().min_w_0().whitespace_nowrap().overflow_hidden().with_animation("label", Animation::new(Duration::from_millis(1600)).repeat(), {
                let look = look.clone();
                move |text, at| text.child(shimmer(&look, font.clone(), &label, at))
            });
            row.child(grid).child(text)
        };
        row.child(div().flex_none().font(look.code_font.clone()).text_color(look.muted()).child(elapsed))
    }
}
