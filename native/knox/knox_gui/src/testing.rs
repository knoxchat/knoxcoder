// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! For tests: a view on a stage without the editor. A test changes its state, reads what it shows the way a screen reader does, and clicks.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, Focusable, Font, IntoElement, KeyUpEvent, Keystroke, Modifiers, ParentElement, Pixels, Point, Rgba,
    SharedString, Styled, TestAppContext, VisualTestContext, Window, canvas, div, point, px, rgb, size,
};
use knox_util::i18n::Language;
use knox_view::State;
use knox_view::controller::Controller;
use knox_view::state::Route;
use serde_json::Value;
use tokio::runtime::Runtime;

pub use knox_view::testing::{Window as Host, calling, item, profile, reply, user};

use crate::look::{Kind, Look};
use crate::shell::{Highlighter, Shell};
use crate::ui::Ui;
use crate::view::KnoxView;

/// The key of a text field and of a list that selects all.
pub const SELECT_ALL: &str = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };

/// Remembers the links that were opened.
#[derive(Default)]
pub struct TestShell {
    pub links: RefCell<Vec<String>>,
    /// Where the icons of files are, since the test looked last.
    pub icons: Rc<RefCell<Vec<Bounds<Pixels>>>>,
}

impl Shell for TestShell {
    fn codicon(&self, _: &str, size: f32, _: Rgba, _: &App) -> AnyElement {
        div().size(px(size)).into_any_element()
    }

    fn file_icon(&self, _: &str, size: f32, _: &App) -> Option<AnyElement> {
        let icons = self.icons.clone();
        let note = canvas(move |bounds, _, _| icons.borrow_mut().push(bounds), |_, (), _, _| ()).size_full();
        Some(div().size(px(size)).child(note).into_any_element())
    }

    fn folder_icon(&self, _: &str, _: bool, _: f32, _: &App) -> Option<AnyElement> {
        None
    }

    fn highlighter(&self, _: &str, _: Option<&str>, _: &App) -> Option<Box<dyn Highlighter>> {
        None
    }

    fn keys_of(&self, _: &str, _: &App) -> Option<SharedString> {
        None
    }

    fn open_link(&self, link: &str, _: &mut Window, _: &mut App) {
        self.links.borrow_mut().push(link.into());
    }
}

/// In English, without the colours of a theme. Nothing moves in it.
pub fn look(kind: Kind) -> Look {
    let color = |id: &str| (id == "editor.background" || id == "sideBar.background").then(|| rgb(0x1f1f1f));
    let code_font: Font = gpui::font("test");
    Look { kind, theme: Rc::new(color), font: "test".into(), code_font, code_size: 12., language: Language::default(), reduces_motion: true }
}

/// What a screen reader is told of an element.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub role: String,
    pub label: String,
    pub value: String,
    pub is_disabled: bool,
    pub is_on: Option<bool>,
    pub bounds: Bounds<Pixels>,
}

/// What the controller starts runs only while the stage draws, because GPUI's tests have a single thread.
pub struct Stage {
    pub host: Arc<Host>,
    pub controller: Arc<Controller>,
    pub view: Entity<KnoxView>,
    pub shell: Rc<TestShell>,
    pub cx: &'static mut VisualTestContext,
    runtime: Runtime,
}

impl Stage {
    /// The chat for `None`, else a page in a tab of its own. It is 400 pixels wide and 800 high.
    pub fn open(cx: &mut TestAppContext, route: Option<Route>) -> Self {
        Self::open_with(cx, route, |_| {})
    }

    /// `answer`: what the host has for the first page.
    pub fn open_with(cx: &mut TestAppContext, route: Option<Route>, answer: impl FnOnce(&Host)) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("a runtime");
        let host = Host::new("/tmp/knox-gui-stage");
        // Without an answer, the panel of the review shows an error.
        host.reply("agent/review", serde_json::json!({ "enabled": false }));
        answer(&host);
        let messenger = host.messenger.get().expect("a messenger").clone();
        let controller = Controller::start(route, host.clone(), messenger, runtime.handle().clone());
        let shell = Rc::new(TestShell::default());
        let (own, shown) = (shell.clone(), controller.clone());
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let view = KnoxView::new(shown, look(Kind::Dark), own, window, cx);
            window.focus(&view.focus_handle(cx), cx);
            view
        });
        // The window lives as long as the test, and its context with it.
        let cx: &'static mut VisualTestContext = Box::leak(Box::new(cx.clone()));
        cx.simulate_resize(size(px(400.), px(800.)));
        cx.simulate_accessibility_activation();
        // Only what is in the active window is told that it has the focus.
        cx.update(|window, _| window.activate_window());
        let mut stage = Self { host, controller, view, shell, cx, runtime };
        stage.settle();
        stage
    }

    /// Lets everything run that does not wait for a timer, and draws.
    pub fn settle(&mut self) {
        self.wait(1);
    }

    /// Lets so many milliseconds pass for the controller. A test does not wait for them.
    pub fn wait(&mut self, ms: u64) {
        self.cx.run_until_parked();
        self.runtime.block_on(async { tokio::time::sleep(Duration::from_millis(ms)).await });
        self.cx.run_until_parked();
    }

    /// Draws this in the place of the page.
    pub fn show(&mut self, draw: impl Fn(&Ui, &mut Window, &mut Context<KnoxView>) -> AnyElement + 'static) {
        self.view.update(self.cx, |view, cx| {
            view.stand_in = Some(Rc::new(draw));
            cx.notify();
        });
        self.settle();
    }

    /// Changes the state as the controller would, and draws it.
    pub fn update(&mut self, change: impl FnOnce(&mut State)) {
        self.controller.store.update(change);
        self.draw();
    }

    pub fn draw(&mut self) {
        self.view.update(self.cx, |_, cx| cx.notify());
        self.settle();
    }

    pub fn resize(&mut self, width: f32, height: f32) {
        self.cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
        self.draw();
        // The chat knows its new width after the first frame.
        self.draw();
    }

    pub fn state<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        self.controller.store.read(read)
    }

    /// Everything that the view shows and names, from the top to the bottom.
    pub fn nodes(&mut self) -> Vec<Node> {
        let tree = self.tree();
        let mut nodes = Vec::new();
        collect(&tree, &tree["root"], &mut nodes);
        nodes
    }

    /// What has the keyboard, if a screen reader is told of it.
    pub fn focused(&mut self) -> Option<Node> {
        let tree = self.tree();
        let id = tree["gpui_focus"].as_str()?;
        tree["nodes"].get(id).map(|node| read(&tree, node))
    }

    fn tree(&mut self) -> Value {
        let tree = self.cx.update(|window, _| window.debug_a11y_tree_json()).expect("an accessible tree");
        serde_json::from_str(&tree).expect("JSON")
    }

    /// The first element with this label or value.
    pub fn find(&mut self, text: &str) -> Node {
        let nodes = self.nodes();
        let found = nodes.iter().find(|node| node.label == text || node.value == text);
        found
            .cloned()
            .unwrap_or_else(|| panic!("nothing says {text:?}, but: {:#?}", nodes.iter().map(|node| (&node.role, &node.label, &node.value)).collect::<Vec<_>>()))
    }

    pub fn shows(&mut self, text: &str) -> bool {
        self.nodes().iter().any(|node| node.label.contains(text) || node.value.contains(text))
    }

    /// Clicks into the middle of what [`Self::find`] finds.
    pub fn click(&mut self, text: &str) {
        let place = self.find(text).bounds.center();
        self.click_at(place);
    }

    pub fn click_at(&mut self, place: Point<Pixels>) {
        self.cx.simulate_click(place, Modifiers::default());
        self.settle();
    }

    /// Goes on with Tab until the keyboard is at such a control.
    #[track_caller]
    pub fn tab_to(&mut self, is_it: impl Fn(&Node) -> bool) {
        for _ in 0..200 {
            if self.focused().is_some_and(|node| is_it(&node)) {
                return;
            }
            self.press("tab");
        }
        panic!("Tab does not reach it");
    }

    /// Goes with Tab through everything that takes the keyboard, and back. Each comes once, and comes into view. Returns their labels.
    #[track_caller]
    pub fn walk(&mut self) -> Vec<String> {
        let there = self.walk_there();
        let mut back = self.walk_one_way(true, Some(there.len()));
        back.reverse();
        let same = there.iter().zip(&back).take_while(|(there, back)| there == back).count();
        let next = |labels: &[String]| labels[same..].iter().take(4).cloned().collect::<Vec<_>>();
        assert!(there == back, "after {:?} there is {:?}, but on the way back {:?}", there[..same].last(), next(&there), next(&back));
        there
    }

    /// The first half of [`Self::walk`].
    #[track_caller]
    pub fn walk_there(&mut self) -> Vec<String> {
        self.walk_one_way(false, None)
    }

    /// From the last one to the first.
    #[track_caller]
    pub fn walk_back(&mut self) -> Vec<String> {
        self.walk_one_way(true, None)
    }

    /// Until it comes to the first one again, or so many.
    #[track_caller]
    fn walk_one_way(&mut self, is_back: bool, count: Option<usize>) -> Vec<String> {
        let mut stops: Vec<(FocusHandle, String)> = Vec::new();
        self.cx.update(|window, cx| window.blur(cx));
        loop {
            // As the keys do. Shift+Tab has another meaning in the chat.
            self.cx.simulate_keystrokes("f13");
            self.view.update_in(self.cx, |_, window, cx| crate::widgets::tab(is_back, window, cx));
            self.settle();
            let Some(focus) = self.cx.update(|window, cx| window.focused(cx)) else { return Vec::new() };
            let Some(Node { role, label, bounds, .. }) = self.focused() else { panic!("something without a name comes after {:?}", stops.last()) };
            let label = format!("{role} {label}");
            if let Some(first) = stops.iter().position(|(known, _)| *known == focus) {
                let mut labels: Vec<String> = stops.into_iter().map(|(_, label)| label).collect();
                // The first ones have another handle now if they are in a row that was not drawn for a while.
                let again = labels.split_off(labels.len() - first);
                assert_eq!(again, labels[..first], "{label} comes twice, after {:?}", labels.last());
                return labels;
            }
            // In a list that is less high than its row, not all of the row is in view.
            let window = self.cx.update(|window, _| window.viewport_size());
            let room = self.cx.update(|window, cx| crate::widgets::room_of_keyboard(window, cx)).unwrap_or(window.height);
            let (above, below) = (bounds.top() < px(-1.), bounds.bottom() > window.height + px(1.));
            assert!(!above && !below || bounds.size.height > room, "{label} is out of view, at {bounds:?}");
            assert!(bounds.right() > px(0.) && bounds.left() < window.width, "{label} is beside the view, at {bounds:?}");
            stops.push((focus, label));
            if Some(stops.len()) == count {
                return stops.into_iter().map(|(_, label)| label).collect();
            }
            assert!(stops.len() < 2_000, "it does not end: {:?}", &stops[1_990..]);
        }
    }

    pub fn press(&mut self, keys: &str) {
        let os = self.cx.update(|_, cx| cx.platform_info().os);
        for key in keys.split_whitespace() {
            self.cx.simulate_keystrokes(key);
            // A button is pressed when its key comes up.
            let keystroke = Keystroke::parse_with_os(key, os).expect("a key");
            self.cx.simulate_event(KeyUpEvent { keystroke });
        }
        self.settle();
    }
}

/// The node `id` and those in it.
fn collect(tree: &Value, id: &Value, nodes: &mut Vec<Node>) {
    let node = &tree["nodes"][id.as_str().unwrap_or_default()];
    nodes.push(read(tree, node));
    node["children"].as_array().into_iter().flatten().for_each(|child| collect(tree, child, nodes));
}

fn read(tree: &Value, node: &Value) -> Node {
    let aria = &node["aria"];
    let text = |key: &str| aria[key].as_str().unwrap_or_default().to_owned();
    let scale = tree["frame"]["scale_factor"].as_f64().unwrap_or(1.);
    let edge = |index: usize| px((node["bounds"][index].as_f64().unwrap_or_default() / scale) as f32);
    let bounds = Bounds::from_corners(point(edge(0), edge(1)), point(edge(2), edge(3)));
    let is_on = aria["toggled"].as_str().map(|toggled| toggled == "True");
    Node { role: text("role"), label: text("label"), value: text("value"), is_disabled: aria["disabled"] == true, is_on, bounds }
}
