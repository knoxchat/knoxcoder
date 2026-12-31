// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What holds for every scene.

use std::panic::{AssertUnwindSafe, catch_unwind};

use gpui::{TestAppContext, px, size};
use knox_gui::testing::Stage;

use crate::scenes::{self, Scene};

fn open(cx: &mut TestAppContext, scene: &'static Scene) -> Stage {
    let mut stage = Stage::open_with(cx, scene.route, |host| {
        scenes::checkpoints::answer(scene.name, host);
        scenes::memory::answer(scene.name, host);
        scenes::department::answer(scene.name, host);
    });
    stage.update(|state| {
        (state.setup_complete, state.locked_route) = (true, scene.route);
        (scene.set)(state);
    });
    stage.controller.run(|controller| async move {
        scenes::checkpoints::open(scene.name, &controller).await;
        scenes::department::open(scene.name, &controller).await;
        scenes::memory::open(scene.name, &controller).await;
    });
    // They wait for what they opened.
    stage.wait(5_000);
    if let Some(draw) = scene.draw {
        stage.show(draw);
    }
    stage.draw();
    stage
}

/// The buttons of a conversation show while it has the keyboard. The way back comes to the conversation first, and passes them.
const SHOWS_MORE: [&str; 2] = ["history", "overlay-history"];

/// In a window that is too small for most of them.
#[gpui::test]
fn the_keyboard_reaches_everything(cx: &mut TestAppContext) {
    let mut failed = Vec::new();
    for scene in scenes::all() {
        let mut stage = open(cx, scene);
        stage.cx.simulate_resize(size(px(400.), px(500.)));
        stage.draw();
        let walk = || if SHOWS_MORE.contains(&scene.name) { stage.walk_there() } else { stage.walk() };
        if let Err(error) = catch_unwind(AssertUnwindSafe(walk)) {
            let why = error.downcast_ref::<String>().cloned().unwrap_or_else(|| "it has panicked".into());
            failed.push(format!("{}: {why}", scene.name));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
