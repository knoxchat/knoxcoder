use super::{GLYPH_SIZE, ICONS, IconSelectBox, IconTarget, KeyAction};

fn key(picker: &IconSelectBox, key: &str) -> Option<KeyAction> {
    picker.key_action(&crate::parse_keystroke(key).unwrap())
}

#[test]
fn the_search_keeps_icons_whose_id_contains_it_and_the_focused_icon() {
    let mut picker = IconSelectBox::new(IconTarget::NewProfile);
    assert_eq!(picker.rendered.len(), ICONS.len());
    picker.focus_icon(16);
    assert_eq!(picker.rendered[16], "terminal-debian");
    picker.search = crate::input_box::InputBox::new("TERMINAL".into());
    picker.filter();
    assert_eq!(picker.rendered, ["terminal", "terminal-debian", "terminal-linux", "terminal-ubuntu"]);
    assert_eq!(picker.focused, Some(1));
    picker.search = crate::input_box::InputBox::new("nothing".into());
    picker.filter();
    assert!(picker.rendered.is_empty());
    assert_eq!(picker.focused, None);
}

#[test]
fn rows_move_twelve_icons_and_leave_the_grid_for_the_input_from_the_first_row() {
    let mut picker = IconSelectBox::new(IconTarget::NewProfile);
    picker.focus_next_row(12);
    assert!(picker.grid_focused);
    assert_eq!(picker.focused, Some(0));
    picker.focus_next_row(12);
    assert_eq!(picker.focused, Some(12));
    picker.focus_last();
    picker.focus_next_row(12);
    assert_eq!(picker.focused, Some(82));
    picker.focus_previous_row(12);
    assert_eq!(picker.focused, Some(70));
    picker.focus_first();
    picker.focus_previous();
    assert_eq!(picker.focused, Some(0));
    picker.focus_previous_row(12);
    assert!(!picker.grid_focused);
}

#[test]
fn the_input_keeps_its_caret_keys_and_the_grid_takes_the_arrows() {
    let mut picker = IconSelectBox::new(IconTarget::NewProfile);
    assert_eq!(key(&picker, "left"), None);
    assert_eq!(key(&picker, "a"), None);
    assert_eq!(key(&picker, "down"), Some(KeyAction::NextRow));
    assert_eq!(key(&picker, "enter"), Some(KeyAction::Select));
    assert_eq!(key(&picker, "space"), None);
    assert_eq!(key(&picker, "escape"), Some(KeyAction::Close));
    picker.grid_focused = true;
    assert_eq!(key(&picker, "left"), Some(KeyAction::Previous));
    assert_eq!(key(&picker, "space"), Some(KeyAction::Select));
    assert_eq!(key(&picker, "shift-down"), None);
}

/// iconPicker.test.ts "searches names, aliases, tags, categories, and descriptions for deduplicated codicons"
/// (1.150.0, #351989): a term matches without highlighting the id.
#[test]
fn the_search_matches_codicon_metadata() {
    let mut picker = IconSelectBox::new(IconTarget::Terminal(1));
    for value in ["add", "repo-create", "COMBINE", "action", "create new item"] {
        picker.search = crate::input_box::InputBox::new(value.into());
        picker.filter();
        assert!(picker.rendered.contains(&"add"), "missing add for {value}");
    }
    picker.search = crate::input_box::InputBox::new("repo-create".into());
    picker.filter();
    picker.focus_icon(picker.rendered.iter().position(|icon| *icon == "add").unwrap() as isize);
    assert_eq!(picker.icon_info(), ("Icon name: add".to_string(), Vec::new()));
    picker.search = crate::input_box::InputBox::new("no matching icon".into());
    picker.filter();
    assert!(picker.rendered.is_empty());
}

/// iconPicker.test.ts "searches metadata through registered icon aliases": an icon registered over a codicon takes
/// that codicon's terms.
#[test]
fn a_registered_icon_takes_its_codicons_search_terms() {
    let mut picker = IconSelectBox::new(IconTarget::NewProfile);
    picker.icons = vec![super::DEFAULT_ICON, "vm"];
    for value in ["preferences", "gear"] {
        picker.search = crate::input_box::InputBox::new(value.into());
        picker.filter();
        assert_eq!(picker.rendered, [super::DEFAULT_ICON], "{value}");
    }
}

/// The icon-picker ui-pair drew 15px X glyphs where the reference draws 12px: the codicon span's font wins.
#[test]
fn the_grid_draws_glyphs_at_the_codicon_font_size() {
    let css = std::fs::read_to_string(std::path::Path::new(env!("VSCODE_SRC")).join("src/vs/base/browser/ui/codicons/codicon/codicon.css")).unwrap();
    assert!(css.contains(&format!("font: normal normal normal {GLYPH_SIZE}px/1 codicon;")));
}

/// iconPicker.test.ts "excludes small and compact codicon variants and their aliases while keeping standard icons"
/// and appearanceCustomization.test.ts "does not offer excluded codicon glyphs through exact icon search" (1.151.0,
/// #352674): `debug-stackframe-dot` and `terminal-decoration-mark` share `circle-small-filled`'s glyph.
#[test]
fn profile_icon_picker_excludes_small_and_compact_codicon_variants() {
    let icons = [
        "add", "add-small", "add-compact", "arrow-down", "arrow-small-down", "circle-filled", "circle-filled-compact", "circle-small-filled", "circle-small-filled-compact",
        "debug-stackframe-dot", "terminal-decoration-mark", "close", "close-small", "layout-density-compact",
    ];
    let profile = IconSelectBox::new(IconTarget::NewProfile);
    assert!(profile.rendered.contains(&"terminal"));
    assert!(!profile.rendered.iter().any(|id| id.ends_with("-small") || id.ends_with("-compact")));
    let mut picker = IconSelectBox::new(IconTarget::AppearanceEditor);
    let mut pickable: Vec<&str> = picker.rendered.iter().copied().filter(|id| icons.contains(id)).collect();
    pickable.sort();
    assert_eq!(pickable, ["add", "arrow-down", "circle-filled", "close", "layout-density-compact"]);
    let excluded = ["add-compact", "add-small", "terminal-decoration-mark"];
    for value in excluded {
        picker.search = crate::input_box::InputBox::new(value.into());
        picker.filter();
        assert!(!picker.rendered.iter().any(|id| excluded.contains(id)), "{value}");
    }
}
