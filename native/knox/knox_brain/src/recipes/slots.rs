// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-16: the parts of a recipe that vary between two successful runs of the same kind of task, and filling them in for a
//! new request (`slots.ts`).
//!
//! A word of the request that differs is a slot only when it also shows up in what that run wrote; otherwise it is just
//! wording. A value ends up in paths and files, so what could leave the workspace or reach a shell is refused at the source.

use super::{Recipe, Slot, SlotKind, Step, StepKind, paths};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use knox_util::js;
use regex::Regex;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Words that name the thing a slot stands for: "create React component X" makes `componentName`.
const NAMING: [&str; 21] = [
    "component",
    "hook",
    "class",
    "function",
    "service",
    "page",
    "module",
    "route",
    "model",
    "store",
    "controller",
    "endpoint",
    "test",
    "interface",
    "type",
    "util",
    "command",
    "table",
    "package",
    "dependency",
    "library",
];
const FILLERS: [&str; 15] = ["a", "an", "the", "to", "of", "for", "in", "on", "and", "or", "please", "this", "that", "my", "new"];
/// Over this many cells two requests are not compared: such a text was pasted, and its table would take gigabytes.
const MAX_CELLS: usize = 4_000_000;

static FILE_ENDING: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\.[A-Za-z0-9]{1,6}$"));
static NAME: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^(?:[A-Z][A-Za-z0-9_]*|[a-z]+[A-Z][A-Za-z0-9]*)$"));
static MENTION: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(^|\s)@"));

fn is_package_word(word: &str) -> bool {
    matches!(word, "package" | "dependency" | "library" | "install" | "add")
}

/// Whether the word names a thing that is not a package.
fn names_a_thing(word: &str) -> bool {
    NAMING.contains(&word) && !is_package_word(word)
}

fn looks_like_path(word: &str) -> bool {
    word.contains('/') || FILE_ENDING.is_match(word)
}

fn tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| js::is_space(c) || ",;:!?()\"'`".contains(c)).map(|token| token.trim_matches('.')).filter(|token| !token.is_empty()).collect()
}

/// Whether a value may be put into paths and files.
pub fn is_safe_value(value: &str) -> bool {
    let bytes = value.as_bytes();
    let has_drive = bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    bytes.first().is_some_and(|first| first.is_ascii_alphanumeric() || matches!(first, b'_' | b'@'))
        && bytes.len() <= 120
        && bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_@./-".contains(byte))
        && !value.contains("..")
        && !has_drive
}

/// Values, each once whatever its case.
#[derive(Default)]
struct Unique {
    seen: HashSet<String>,
    values: Vec<String>,
}

impl Unique {
    fn add(&mut self, value: &str) {
        if self.seen.insert(value.to_lowercase()) {
            self.values.push(value.to_owned());
        }
    }
}

/// What `text` offers for a slot (MC-32): an obvious path, package or name, not every word. A name is best behind the word
/// for the thing ("component Button", "component called Button"), then before it, and last a word with capitals, which can be
/// a verb ("Create").
pub fn candidates(text: &str, kind: SlotKind) -> Vec<String> {
    let tokens = tokens(text);
    let beside = |at: usize| (at.checked_sub(1).and_then(|at| tokens.get(at)).copied(), tokens.get(at + 1).copied());
    let mut found = Unique::default();
    if kind == SlotKind::Identifier {
        // 2.x took "called" itself for the name.
        let named = |word: &str| matches!(word.to_lowercase().as_str(), "named" | "called");
        let is_name = |word: &&str| js::len(word) > 1 && !named(word) && is_safe_value(word) && !FILLERS.contains(&word.to_lowercase().as_str());
        let things: Vec<usize> = (0..tokens.len()).filter(|at| names_a_thing(&tokens[*at].to_lowercase())).collect();
        let after = things.iter().filter_map(|at| beside(if beside(*at).1.is_some_and(named) { at + 1 } else { *at }).1.filter(is_name));
        let before = things.iter().filter_map(|at| beside(*at).0.filter(is_name));
        let shaped = tokens.iter().copied().filter(|word| NAME.is_match(word) && is_safe_value(word) && !FILLERS.contains(&word.to_lowercase().as_str()));
        after.chain(before).chain(shaped).for_each(|word| found.add(word));
        return found.values;
    }
    for (at, value) in tokens.iter().enumerate().filter(|(_, value)| is_safe_value(value)) {
        let fits = match kind {
            SlotKind::Path => looks_like_path(value),
            SlotKind::Package => {
                let (before, after) = beside(at);
                let is_beside = [before, after].into_iter().flatten().any(|word| is_package_word(&word.to_lowercase()));
                !is_package_word(&value.to_lowercase()) && (value.contains('@') || is_beside)
            }
            SlotKind::Identifier | SlotKind::Text => true,
        };
        if fits {
            found.add(value);
        }
    }
    found.values
}

/// Where values come from besides the message.
#[derive(Clone, Copy, Debug, Default)]
pub struct Around<'a> {
    /// Open editors, mentioned files, recently edited ones.
    pub paths: &'a [String],
    /// The selected text and the names of focused files.
    pub identifiers: &'a [String],
    pub packages: &'a [String],
    /// What the user is asked to confirm when there is nothing else.
    pub defaults: Option<&'a IndexMap<String, String>>,
}

impl Around<'_> {
    fn values(&self, kind: SlotKind) -> Vec<String> {
        static ENDING: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\.[A-Za-z0-9]{1,8}$"));
        match kind {
            SlotKind::Path => self.paths.to_vec(),
            SlotKind::Package => self.packages.to_vec(),
            SlotKind::Identifier | SlotKind::Text => {
                let names = self.paths.iter().map(|path| ENDING.replace(path.rsplit('/').next().unwrap_or_default(), "").into_owned());
                self.identifiers.iter().cloned().chain(names.filter(|name| !name.is_empty())).collect()
            }
        }
    }
}

/// The values for the slots of a recipe.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Fill {
    pub values: IndexMap<String, String>,
    /// Slots without a value. A recipe is not replayed as it is while there are any.
    pub unfilled: usize,
    /// How many values the message itself has.
    pub from_message: usize,
    /// The values that do not come from the message: ask before they are used.
    pub guessed: IndexMap<String, String>,
}

/// Fills the slots from a new request. That a path or a name differs from the captured one is the point of it.
pub fn fill(slots: &[Slot], message: &str, around: &Around<'_>) -> Fill {
    let text = MENTION.replace_all(message, "$1");
    let mut out = Fill::default();
    let mut used = HashSet::new();
    for slot in slots {
        let is_free = |value: &String| !used.contains(&value.to_lowercase());
        let found = candidates(&text, slot.kind).into_iter().find(is_free);
        let is_from_message = found.is_some();
        let fallback = || {
            let near = around.values(slot.kind).into_iter().find(|value| is_safe_value(value) && is_free(value));
            near.or_else(|| around.defaults?.get(&slot.name).cloned()).filter(|value| is_safe_value(value) && is_free(value))
        };
        let Some(value) = found.or_else(fallback) else {
            out.unfilled += 1;
            continue;
        };
        used.insert(value.to_lowercase());
        if is_from_message {
            out.from_message += 1;
        } else {
            out.guessed.insert(slot.name.clone(), value.clone());
        }
        out.values.insert(slot.name.clone(), value);
    }
    out
}

/// One run of a task.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    pub intent_text: String,
    pub files: Vec<RunFile>,
}

/// A file that a run wrote. The path alone is enough for most slots.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct RunFile {
    pub path: String,
    pub content: Option<String>,
}

impl Run {
    fn output(&self) -> String {
        let files: Vec<String> = self.files.iter().map(|file| format!("{}\n{}", file.path, file.content.as_deref().unwrap_or_default())).collect();
        files.join("\n").to_lowercase()
    }
}

/// A slot with its value in the one run and in the other.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Pair {
    pub slot: Slot,
    pub values: [String; 2],
}

/// Two stretches of words that take each other's place, and where the first one starts.
struct Gap<'a> {
    a: Vec<&'a str>,
    b: Vec<&'a str>,
    at: usize,
}

/// The stretches in which two requests differ, by the longest common part, whatever the case.
fn gaps<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Gap<'a>> {
    let lower = |words: &[&str]| words.iter().map(|word| word.to_lowercase()).collect::<Vec<_>>();
    let (low_a, low_b) = (lower(a), lower(b));
    let width = b.len() + 1;
    let Some(cells) = (a.len() + 1).checked_mul(width).filter(|cells| *cells <= MAX_CELLS) else { return Vec::new() };
    let mut common = vec![0_u32; cells];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            let (down, right) = (common[(i + 1) * width + j], common[i * width + j + 1]);
            common[i * width + j] = if low_a[i] == low_b[j] { common[(i + 1) * width + j + 1] + 1 } else { down.max(right) };
        }
    }
    let mut out = Vec::new();
    let mut open: Option<Gap<'a>> = None;
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && low_a[i] == low_b[j] {
            out.extend(open.take());
            i += 1;
            j += 1;
            continue;
        }
        let gap = open.get_or_insert_with(|| Gap { a: Vec::new(), b: Vec::new(), at: i });
        if j == b.len() || (i < a.len() && common[(i + 1) * width + j] >= common[i * width + j + 1]) {
            gap.a.push(a[i]);
            i += 1;
        } else {
            gap.b.push(b[j]);
            j += 1;
        }
    }
    out.extend(open);
    out
}

fn kind_of(value: &str, beside: &[String]) -> SlotKind {
    if looks_like_path(value) {
        SlotKind::Path
    } else if !beside.iter().any(|word| names_a_thing(word)) && beside.iter().any(|word| is_package_word(word)) {
        // A noun such as "component" says more than a verb such as "add".
        SlotKind::Package
    } else {
        SlotKind::Identifier
    }
}

fn name_of(kind: SlotKind, beside: &[String]) -> String {
    if kind == SlotKind::Path {
        return "targetPath".into();
    }
    match beside.iter().find(|word| NAMING.contains(&word.as_str())).map(String::as_str) {
        Some("dependency" | "library") => "packageName".into(),
        Some(word) => format!("{word}Name"),
        None if kind == SlotKind::Package => "packageName".into(),
        None => "name".into(),
    }
}

/// The slots that vary between two successful runs. None when nothing safe that the output confirms differs.
pub fn extract(a: &Run, b: &Run) -> Vec<Pair> {
    let (words_a, words_b) = (tokens(&a.intent_text), tokens(&b.intent_text));
    let (output_a, output_b) = (a.output(), b.output());
    let mut out: Vec<Pair> = Vec::new();
    let mut seen = HashSet::new();
    // Only a swap of as many words is a substitution; more or fewer are another wording.
    for gap in gaps(&words_a, &words_b).iter().filter(|gap| gap.a.len() == gap.b.len()) {
        for (at, (value_a, value_b)) in (gap.at..).zip(gap.a.iter().zip(&gap.b)) {
            let (low_a, low_b) = (value_a.to_lowercase(), value_b.to_lowercase());
            // Each value is in the output of its own run and in no other.
            let is_confirmed = output_a.contains(&low_a) && output_b.contains(&low_b) && !output_a.contains(&low_b) && !output_b.contains(&low_a);
            if !is_safe_value(value_a) || !is_safe_value(value_b) || !is_confirmed || !seen.insert((low_a, low_b)) {
                continue;
            }
            let near = [at.checked_sub(2), at.checked_sub(1), Some(at + 1), Some(at + 2)];
            let beside: Vec<String> = near.into_iter().flatten().filter_map(|at| words_a.get(at)).map(|word| word.to_lowercase()).collect();
            let kind = kind_of(value_a, &beside);
            let base = name_of(kind, &beside);
            let is_taken = |name: &str| out.iter().any(|pair| pair.slot.name == name);
            let name = std::iter::once(base.clone()).chain((2..).map(|n| format!("{base}{n}"))).find(|name| !is_taken(name)).unwrap_or(base);
            out.push(Pair { slot: Slot { name, kind, ..Slot::default() }, values: [value_a.to_string(), value_b.to_string()] });
        }
    }
    out
}

/// One value put in the place of another.
struct Swap<'a> {
    kind: SlotKind,
    from: String,
    to: &'a str,
}

impl Swap<'_> {
    /// Everywhere, for paths and checks.
    fn plain(&self, text: &str) -> String {
        text.replace(&self.from, self.to)
    }

    /// In the text of a file. A name or a package is not replaced inside a longer one.
    fn in_text(&self, text: &str) -> String {
        if self.kind == SlotKind::Path || self.from == self.to {
            return self.plain(text);
        }
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        let mut at = 0;
        while let Some(found) = text[at..].find(&self.from).map(|found| at + found) {
            let end = found + self.from.len();
            let is_open = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '@');
            let is_part = text[..found].ends_with(is_open) || text[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
            if is_part {
                at = found + 1;
            } else {
                out.push_str(&text[done..found]);
                out.push_str(self.to);
                (done, at) = (end, end);
            }
        }
        out + &text[done..]
    }
}

/// A recipe with its slots filled, and the texts for its files, which [`preview`](super::preview::preview) takes instead of
/// the blobs. There are none when the values are those of the recipe.
#[derive(Clone, Debug)]
pub struct Applied {
    pub recipe: Recipe,
    pub texts: IndexMap<String, String>,
}

/// Puts values into the paths and the texts of a recipe; `contents` are the texts of its files. The error says why not:
/// a slot is empty, or a value or the path it makes is not safe.
pub fn apply(recipe: &Recipe, values: &IndexMap<String, String>, contents: &IndexMap<String, String>) -> Result<Applied> {
    let as_it_is = || Applied { recipe: recipe.clone(), texts: IndexMap::new() };
    if recipe.slots.is_empty() {
        return Ok(as_it_is());
    }
    if let Some((name, _)) = values.iter().find(|(name, value)| recipe.slots.iter().any(|slot| slot.name == **name) && !is_safe_value(value)) {
        bail!("unsafe slot value for {name}");
    }
    let missing: Vec<&str> = recipe.slots.iter().map(|slot| slot.name.as_str()).filter(|name| values.get(*name).is_none_or(String::is_empty)).collect();
    if !missing.is_empty() {
        bail!("unfilled slots: {}", missing.join(", "));
    }
    let everything: Vec<&str> =
        recipe.steps.iter().map(Step::subject).chain(contents.values().map(String::as_str)).chain([recipe.intent_text.as_str()]).collect();
    let everything = everything.join("\n");
    let mut swaps = Vec::new();
    for slot in &recipe.slots {
        let owned = recipe.slot_values.get(&slot.name).filter(|value| !value.is_empty());
        let captured = owned.into_iter().chain(&slot.examples).find(|value| everything.contains(value.as_str())).or(owned);
        let Some(from) = captured else { bail!("no captured value for slot {}", slot.name) };
        if !is_safe_value(from) {
            bail!("unsafe slot value for {}", slot.name);
        }
        swaps.push(Swap { kind: slot.kind, from: from.clone(), to: &values[&slot.name] });
    }
    // The longest first, so that a value within another one does not break it.
    swaps.sort_by_key(|swap| Reverse(swap.from.len()));
    if swaps.iter().all(|swap| swap.from == swap.to) {
        return Ok(as_it_is());
    }

    let plain = |text: &str| swaps.iter().fold(text.to_owned(), |text, swap| swap.plain(&text));
    let mut out = Applied { recipe: recipe.clone(), texts: IndexMap::new() };
    for step in out.recipe.steps.iter_mut().filter(|step| step.is_file()) {
        let before = step.path.take().unwrap_or_default();
        let path = plain(&before);
        if !paths::is_safe(&path) {
            bail!("substituted path is not inside the workspace: {path}");
        }
        // It is another file, so the version that the recipe started from is not its own.
        if path != before {
            step.base_blob_hash = None;
        }
        if step.kind == StepKind::WriteFile {
            let Some(text) = contents.get(&before) else { bail!("no contents for {before}") };
            if text.contains('\0') {
                bail!("binary file cannot be slot-substituted: {before}");
            }
            out.texts.insert(path.clone(), swaps.iter().fold(text.clone(), |text, swap| swap.in_text(&text)));
        }
        step.path = Some(path);
    }
    for precondition in &mut out.recipe.preconditions {
        precondition.value = plain(&precondition.value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::{Precondition, Status};

    fn slot(name: &str, kind: SlotKind) -> Slot {
        Slot { name: name.into(), kind, ..Slot::default() }
    }

    /// A run that wrote files, given as `path` or `path=content`; `@Name` is the component of that name.
    fn run(intent: &str, files: &[&str]) -> Run {
        let file = |file: &&str| match (file.strip_prefix('@'), file.split_once('=')) {
            (Some(name), _) => {
                RunFile { path: format!("src/components/{name}.tsx"), content: Some(format!("export function {name}() {{ return <div>{name}</div>; }}")) }
            }
            (_, Some((path, content))) => RunFile { path: path.into(), content: Some(content.into()) },
            _ => RunFile { path: file.to_string(), content: None },
        };
        Run { intent_text: intent.into(), files: files.iter().map(file).collect() }
    }

    #[test]
    fn what_varies_and_shows_in_the_output_is_a_slot() {
        type Case<'a> = ((&'a str, &'a [&'a str]), (&'a str, &'a [&'a str]), &'a [(&'a str, SlotKind)]);
        let cases: &[Case<'_>] = &[
            (("Create a React component Button", &["@Button"]), ("Create a React component Card", &["@Card"]), &[("componentName", SlotKind::Identifier)]),
            (("add a Button component", &["src/Button.tsx"]), ("add a Card component", &["src/Card.tsx"]), &[("componentName", SlotKind::Identifier)]),
            (
                ("install package lodash", &["package.json=\"lodash\": \"^4\""]),
                ("install package zod", &["package.json=\"zod\": \"^3\""]),
                &[("packageName", SlotKind::Package)],
            ),
            (("create file src/a/util.ts", &["src/a/util.ts"]), ("create file src/b/util.ts", &["src/b/util.ts"]), &[("targetPath", SlotKind::Path)]),
            // Only the wording differs.
            (("please create a Button component", &["@Button"]), ("quickly create a Button component", &["@Button"]), &[]),
            (("create a red component Button", &["@Button"]), ("create a blue component Button", &["@Button"]), &[]),
            // Both values are in the same output.
            (("create component Button", &["@Button", "@Card"]), ("create component Card", &["@Button", "@Card"]), &[]),
            (
                ("create component Button and component Icon", &["@Button", "@Icon"]),
                ("create component Card and component Badge", &["@Card", "@Badge"]),
                &[("componentName", SlotKind::Identifier), ("componentName2", SlotKind::Identifier)],
            ),
            (("CREATE component Button", &["@Button"]), ("create component Card", &["@Card"]), &[("componentName", SlotKind::Identifier)]),
            // A value that is not safe is never a slot.
            (("create file ../evil.ts", &["../evil.ts"]), ("create file ok.ts", &["ok.ts"]), &[]),
        ];
        for ((intent_a, files_a), (intent_b, files_b), expected) in cases {
            let found = extract(&run(intent_a, files_a), &run(intent_b, files_b));
            let slots: Vec<_> = found.iter().map(|pair| (pair.slot.name.as_str(), pair.slot.kind)).collect();
            assert_eq!(&slots, expected, "{intent_a}");
        }
        let pairs = extract(&run("Create a React component Button", &["@Button"]), &run("Create a React component Card", &["@Card"]));
        assert_eq!(pairs[0].values, ["Button", "Card"]);
        // A pasted book is not compared.
        let long = "word ".repeat(3000);
        assert_eq!(extract(&run(&format!("{long}Button"), &["@Button"]), &run(&format!("other {long}Card"), &["@Card"])), []);
    }

    #[test]
    fn slots_are_filled_from_the_message() {
        let fill = |kind, message: &str| super::fill(&[slot("x", kind)], message, &Around::default());
        for (kind, message, value) in [
            (SlotKind::Identifier, "please create a React component Button", Some("Button")),
            (SlotKind::Identifier, "create a React component called Card", Some("Card")),
            (SlotKind::Identifier, "create a component named `card`", Some("card")),
            (SlotKind::Path, "create file src/b/util.ts", Some("src/b/util.ts")),
            (SlotKind::Path, "create @src/b/util.ts", Some("src/b/util.ts")),
            (SlotKind::Identifier, "add a lint script to package.json", None),
            (SlotKind::Path, "create file ../evil.ts", None),
        ] {
            let filled = fill(kind, message);
            assert_eq!(filled.values.get("x").map(String::as_str), value, "{message}");
            assert_eq!((filled.unfilled, filled.from_message, filled.guessed.len()), if value.is_some() { (0, 1, 0) } else { (1, 0, 0) }, "{message}");
        }
        assert_eq!(super::fill(&[], "create a React component Button", &Around::default()), Fill::default());
    }

    #[test]
    fn what_the_message_lacks_is_guessed_from_the_editor() {
        let (paths, identifiers) = (["src/Header.tsx".to_owned()], ["Header".to_owned()]);
        let around = Around { paths: &paths, identifiers: &identifiers, ..Around::default() };
        let filled = fill(&[slot("componentName", SlotKind::Identifier)], "create a component", &around);
        assert_eq!((filled.unfilled, filled.from_message), (0, 0));
        assert_eq!((filled.values["componentName"].as_str(), filled.guessed["componentName"].as_str()), ("Header", "Header"));
        let defaults = IndexMap::from([("componentName".to_owned(), "Footer".to_owned())]);
        let around = Around { defaults: Some(&defaults), ..Around::default() };
        assert_eq!(fill(&[slot("componentName", SlotKind::Identifier)], "create a component", &around).guessed, defaults);
    }

    const PATH: &str = "src/components/Button.tsx";
    const BUTTON: &str = "export function Button() { return <div>Button</div>; }";

    fn apply_name(name: &str) -> Result<Applied> {
        let recipe = Recipe {
            id: "r".into(),
            status: Status::Verified,
            intent_text: "Create a React component Button".into(),
            slots: vec![Slot { examples: vec!["Button".into(), "Card".into()], ..slot("componentName", SlotKind::Identifier) }],
            slot_values: IndexMap::from([("componentName".into(), "Button".into())]),
            preconditions: vec![Precondition::new("file_absent", PATH)],
            steps: vec![Step { kind: StepKind::WriteFile, path: Some(PATH.into()), blob_hash: Some("h".into()), ..Step::default() }],
            ..Recipe::default()
        };
        apply(&recipe, &IndexMap::from([("componentName".into(), name.into())]), &IndexMap::from([(PATH.into(), BUTTON.into())]))
    }

    #[test]
    fn a_value_goes_into_the_path_the_text_and_the_checks() {
        let applied = apply_name("Card").unwrap();
        assert_eq!(applied.recipe.steps[0].path.as_deref(), Some("src/components/Card.tsx"));
        assert_eq!(applied.texts["src/components/Card.tsx"], "export function Card() { return <div>Card</div>; }");
        assert_eq!(applied.recipe.preconditions[0].value, "src/components/Card.tsx");
        for hostile in ["../Evil", "/etc/passwd", "$TOKEN", ""] {
            assert!(apply_name(hostile).is_err(), "{hostile}");
        }
        // The captured value changes nothing.
        let same = apply_name("Button").unwrap();
        assert_eq!((same.recipe.steps[0].path.as_deref(), same.texts.len()), (Some(PATH), 0));
    }

    #[test]
    fn a_name_within_a_longer_one_stays() {
        let swap = Swap { kind: SlotKind::Identifier, from: "Button".into(), to: "Card" };
        assert_eq!(swap.in_text("Button ButtonGroup MyButton $Button @Button Button.x ButtonButton éButton"), {
            "Card ButtonGroup MyButton $Button @Button Card.x ButtonButton éCard"
        });
    }

    #[test]
    fn safe_values() {
        for value in ["Button", "@scope/pkg", "src/a-b/c.ts", "my_hook2"] {
            assert!(is_safe_value(value), "{value}");
        }
        for value in ["../etc", "a/../b", "/etc/passwd", "~/x", "C:\\x", "C:x", "a;rm", "a b", "$(x)", "a|b", "`x`", "", "a\nb", &"a".repeat(121)] {
            assert!(!is_safe_value(value), "{value}");
        }
    }
}
