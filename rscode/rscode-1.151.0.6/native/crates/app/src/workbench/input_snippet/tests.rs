use super::*;
use crate::input_box::Motion;

const INDENTATION: Indentation = Indentation { tab_size: 4, indent_size: None, insert_spaces: true };

fn insert(running: Option<InputSnippet>, input: &mut InputBox, template: &str) -> Option<InputSnippet> {
    InputSnippet::insert(running, input, &crate::editor::expand_snippet(template, "", true, INDENTATION, |_| None))
}

/// Types `text` char by char, as the keyboard does.
fn type_text(mut snippet: Option<InputSnippet>, input: &mut InputBox, text: &str) -> Option<InputSnippet> {
    for char in text.chars() {
        snippet = snippet.expect("a running session").follow(input, |input| input.insert(None, &char.to_string()));
    }
    snippet
}

#[test]
fn a_repeated_placeholder_takes_the_typed_text_and_one_undo_takes_it_back() {
    let mut input = InputBox::new("see ".into());
    input.selection = (4, 4);
    let snippet = insert(None, &mut input, "${1:name} and ${1:name}, ${2:end}");
    assert_eq!((input.value.as_str(), input.selected_text().as_str()), ("see name and name, end", "name"));
    let snippet = type_text(snippet, &mut input, "ab");
    assert_eq!((input.value.as_str(), input.selection), ("see ab and ab, end", (6, 6)));
    let snippet = snippet.unwrap().follow(&mut input, |input| input.delete(Motion::Left));
    assert_eq!(input.value, "see a and a, end");
    let snippet = snippet.unwrap().step(&mut input, true, INDENTATION);
    assert_eq!(input.selected_text(), "end");
    assert!(snippet.unwrap().step(&mut input, true, INDENTATION).is_none(), "the final stop at the end ends the session");
    input.undo(false);
    assert_eq!(input.value, "see ab and ab, end");
}

#[test]
fn leaving_a_placeholder_applies_its_transform() {
    let mut input = InputBox::default();
    let snippet = insert(None, &mut input, "${1/(.*)/${1:/upcase}/}-${2:b}-$0");
    let snippet = type_text(snippet, &mut input, "fix");
    assert_eq!(input.value, "fix-b-");
    let snippet = snippet.unwrap().step(&mut input, true, INDENTATION);
    assert_eq!((input.value.as_str(), input.selected_text().as_str()), ("FIX-b-", "b"));
    let snippet = snippet.unwrap().step(&mut input, false, INDENTATION);
    assert_eq!(input.selected_text(), "FIX");
    assert!(snippet.is_some());
}

#[test]
fn undoing_the_insert_moving_out_or_a_new_value_ends_the_session() {
    let start = |input: &mut InputBox| {
        input.set_value("one ".into());
        insert(None, input, "${1:a}\n${2:b}$0").expect("a session")
    };
    let mut input = InputBox::default();
    input.insert(None, "x");
    let snippet = start(&mut input);
    assert!(snippet.follow(&mut input, |input| input.undo(false)).is_none());
    assert_eq!(input.value, "one ");
    let snippet = start(&mut input);
    assert!(snippet.follow(&mut input, |input| input.move_caret(Motion::ValueStart, false)).is_none());
    let snippet = start(&mut input);
    input.set_value("set from elsewhere".into());
    assert!(snippet.step(&mut input, true, INDENTATION).is_none());
    assert_eq!(input.value, "set from elsewhere");
}

#[test]
fn a_snippet_inside_a_placeholder_joins_the_session() {
    let mut input = InputBox::default();
    let snippet = insert(None, &mut input, "f(${1:x}) ${2:y} $0");
    let snippet = insert(snippet, &mut input, "[${1:m}, ${2:n}]");
    assert_eq!((input.value.as_str(), input.selected_text().as_str()), ("f([m, n]) y ", "m"));
    let mut snippet = snippet;
    for next in ["n", "", "y"] {
        snippet = snippet.expect("a running session").step(&mut input, true, INDENTATION);
        assert_eq!(input.selected_text(), next);
    }
}

#[test]
fn undoing_an_edit_of_a_repeated_placeholder_keeps_the_snippet_session() {
    let mut input = InputBox::default();
    let snippet = insert(None, &mut input, "${1:name} and ${1:name}, ${2:end}");
    let snippet = type_text(snippet, &mut input, "ab");
    assert_eq!(input.value, "ab and ab, end");

    let snippet = snippet.expect("a running session").follow(&mut input, |input| input.undo(false));
    assert!(snippet.is_some(), "undoing the insert on a repeated placeholder must keep the session");
    assert_eq!(input.value, "a and a, end");

    let snippet = snippet.expect("a running session").follow(&mut input, |input| input.undo(false));
    assert!(snippet.is_some(), "undoing the selection replacement on a repeated placeholder must keep the session");
    assert_eq!(input.value, "name and name, end");

    let snippet = type_text(snippet, &mut input, "xy");
    assert_eq!(input.value, "xy and xy, end");
    let snippet = snippet.expect("a running session").step(&mut input, true, INDENTATION);
    assert_eq!(input.selected_text(), "end");
    assert!(snippet.is_some());

    // Undo and redo a delete on a repeated placeholder as well.
    let mut input = InputBox::default();
    let snippet = insert(None, &mut input, "${1:name} and ${1:name}, ${2:end}");
    let snippet = type_text(snippet, &mut input, "ab");
    let snippet = snippet.expect("a running session").follow(&mut input, |input| input.delete(Motion::Left));
    assert_eq!(input.value, "a and a, end");
    let snippet = snippet.expect("a running session").follow(&mut input, |input| input.undo(false));
    assert!(snippet.is_some());
    assert_eq!(input.value, "ab and ab, end");
    let snippet = snippet.expect("a running session").follow(&mut input, |input| input.undo(true));
    assert!(snippet.is_some(), "redoing the repeated placeholder edit must keep the session");
    assert_eq!(input.value, "a and a, end");
}
