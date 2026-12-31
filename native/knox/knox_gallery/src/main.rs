// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shows Knox's views with made-up content in a window of their own, to look at them without the editor. It is not part of the product.
//!
//! `knox_gallery <scene> [--theme dark|light|hc|hc-light] [--size 400x900] [--language zh]`; without a scene it lists them. The themes are
//! those of the VS Code sources in `VSCODE_SRC`.

mod scenes;
mod shell;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use gpui::{AppContext, Bounds, Focusable, WindowBounds, WindowOptions, point, px, size};
use knox_gui::look::{Kind, Look};
use knox_gui::testing::Host;
use knox_gui::view::KnoxView;
use knox_util::i18n::Language;
use knox_view::controller::Controller;

struct Options {
    scene: String,
    theme: (Kind, &'static str),
    size: (f32, f32),
    language: Language,
}

fn options() -> Result<Options> {
    let mut args = std::env::args().skip(1);
    let scene = args.next().unwrap_or_default();
    let mut options = Options { scene, theme: (Kind::Dark, "dark_modern"), size: (400., 900.), language: Language::default() };
    while let Some(option) = args.next() {
        let value = args.next().with_context(|| format!("{option} needs a value"))?;
        match option.as_str() {
            "--theme" => {
                options.theme = match value.as_str() {
                    "dark" => (Kind::Dark, "dark_modern"),
                    "light" => (Kind::Light, "light_modern"),
                    "hc" => (Kind::HighContrastDark, "hc_black"),
                    "hc-light" => (Kind::HighContrastLight, "hc_light"),
                    _ => bail!("no theme {value}"),
                }
            }
            "--size" => {
                let (width, height) = value.split_once('x').context("--size 400x900")?;
                options.size = (width.parse()?, height.parse()?);
            }
            "--language" => options.language = if value.starts_with("zh") { Language::Chinese } else { Language::English },
            _ => bail!("no option {option}"),
        }
    }
    Ok(options)
}

fn main() -> Result<()> {
    let options = options()?;
    let Some(scene) = scenes::all().find(|scene| scene.name == options.scene) else {
        scenes::all().for_each(|scene| println!("{}", scene.name));
        return Ok(());
    };
    let sources = std::env::var("VSCODE_SRC").context("VSCODE_SRC is not set")?;
    let (kind, theme) = options.theme;
    let colors = shell::load_theme(Path::new(&sources), theme)?;
    let runtime = tokio::runtime::Runtime::new()?;
    let host = Host::new("/tmp/knox-gallery");
    // Without an answer, the panel of the review shows an error.
    host.reply("agent/review", serde_json::json!({ "enabled": false }));
    scenes::checkpoints::answer(scene.name, &host);
    scenes::memory::answer(scene.name, &host);
    scenes::department::answer(scene.name, &host);
    let messenger = host.messenger.get().context("no messenger")?.clone();
    let controller = Controller::start(scene.route, host.clone(), messenger, runtime.handle().clone());
    // The first load is over when the scene sets its state.
    std::thread::sleep(std::time::Duration::from_millis(300));
    controller.store.update(|state| {
        state.language = options.language;
        (state.setup_complete, state.locked_route) = (true, scene.route);
        (scene.set)(state);
    });
    runtime.block_on(async {
        scenes::checkpoints::open(scene.name, &controller).await;
        scenes::department::open(scene.name, &controller).await;
        scenes::memory::open(scene.name, &controller).await;
    });
    gpui_platform::application().run(move |cx| {
        let (width, height) = options.size;
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(width), px(height)));
        let window = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), titlebar: None, ..WindowOptions::default() };
        let opened = cx.open_window(window, move |window, cx| {
            let look = Look {
                kind,
                theme: Rc::new(move |id| colors.get(id).copied()),
                font: "DejaVu Sans".into(),
                code_font: gpui::font("DejaVu Sans Mono"),
                code_size: 12.,
                language: options.language,
                reduces_motion: true,
            };
            look.set_for_tooltips(cx);
            let view = cx.new(|cx| KnoxView::new(controller, look, Rc::new(shell::GalleryShell), window, cx));
            view.update(cx, |view, _| view.stand_in = scene.draw.map(|draw| Rc::new(draw) as knox_gui::view::StandIn));
            window.focus(&view.focus_handle(cx), cx);
            view
        });
        cx.spawn(async move |cx| {
            if let Err(error) = opened.await {
                eprintln!("no window: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    Ok(())
}
