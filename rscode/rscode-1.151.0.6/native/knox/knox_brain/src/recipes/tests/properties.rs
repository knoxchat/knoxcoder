// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-81: what holds for any text. The seeds are fixed, so a failure comes back.

use super::{Folder, Reply};
use crate::recipes::intent::{fingerprint, similarity};
use crate::recipes::slots::{self, Run};
use crate::recipes::{merge3, paths, preview, replay, tests};
use knox_util::js;
use serde_json::json;

/// The generator of the tests of 2.x, so the cases are the same.
pub struct Random(u32);

impl Random {
    pub fn new(seed: u32) -> Self {
        Self(seed)
    }

    pub fn below(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (f64::from(self.0) / 4_294_967_296.0 * count as f64) as usize
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const WORDS: &[&str] = &[
    "create",
    "react",
    "component",
    "add",
    "login",
    "button",
    "写",
    "组件",
    "install",
    "package",
    "fix",
    "bug",
    "src/app/index.ts",
    "v2",
    "42",
    "https://example.com/x",
    "Header",
    "user_service",
];

fn sentence(random: &mut Random) -> String {
    let count = 1 + random.below(8);
    (0..count).map(|_| *random.pick(WORDS)).collect::<Vec<_>>().join(" ")
}

fn noise(random: &mut Random, max: usize) -> String {
    let alphabet: Vec<char> = "abcXYZ019_-./\\~:;|&$`'\"<>(){}[]*?!#%^= \t\n\0é中".chars().collect();
    let count = random.below(max);
    (0..count).map(|_| *random.pick(&alphabet)).collect()
}

#[test]
fn a_fingerprint_does_not_depend_on_case_space_and_order() {
    let mut random = Random::new(1234);
    for _ in 0..300 {
        let text = sentence(&mut random);
        let found = fingerprint(&text);
        assert_eq!(found.key, found.tokens.join(" "));
        assert_eq!(fingerprint(&found.key).key, found.key, "{text}");
        assert_eq!(fingerprint(&text.to_uppercase()).key, fingerprint(&text.to_lowercase()).key, "{text}");
        assert_eq!(fingerprint(&format!("  {}  ", text.replace(' ', " \t\n "))).key, found.key, "{text}");
        let turned: Vec<&str> = text.split(' ').rev().collect();
        assert_eq!(fingerprint(&turned.join(" ")).key, found.key, "{text}");
        let with_secret = fingerprint(&format!("{text} sk-abcdefghijklmnopqrstuvwxyz0123456789")).key;
        assert!(!with_secret.contains("abcdefghijklmnop"), "{with_secret}");
    }
    for _ in 0..300 {
        let key = fingerprint(&noise(&mut random, 200)).key;
        assert!(key.is_empty() || similarity(&key, &key) == 1.0, "{key}");
    }
}

#[test]
fn a_safe_value_is_no_way_out_and_no_command() {
    let mut random = Random::new(99);
    let safe: Vec<_> = (0..5000).map(|_| noise(&mut random, 30)).filter(|value| slots::is_safe_value(value)).collect();
    assert!(!safe.is_empty());
    let starts = js::regex("^[/~]|^[A-Za-z]:");
    for value in safe {
        assert!(!value.contains("..") && !starts.is_match(&value) && !value.contains(|c| r#"\;|&$`'"<>(){}[]*?!#%^= "#.contains(c) || c <= ' '), "{value:?}");
        // A path is only ever stricter.
        assert!(paths::is_safe(&format!("src/{value}")) || value.contains('/'), "{value:?}");
    }
    let long = "x".repeat(121);
    for value in ["../x", "a/../b", "/etc/passwd", "~/x", "C:\\x", "a;rm -rf /", "$(id)", "`id`", "a b", "a\nb", "", long.as_str(), "-rf"] {
        assert!(!slots::is_safe_value(value), "{value}");
    }
}

#[test]
fn no_slot_has_a_hostile_value() {
    let mut random = Random::new(7);
    let run = |name: &str| -> Run {
        serde_json::from_value(json!({ "intentText": format!("create component {name}"), "files": [{ "path": format!("src/{name}.tsx") }] })).unwrap()
    };
    for _ in 0..300 {
        let hostile = random.pick(&["../../etc", "x;rm", "$(id)", "a/../b", "ok_name", "Header"]);
        let other = random.pick(&["Footer", "Button", "ok_two"]);
        for pair in slots::extract(&run(hostile), &run(other)) {
            assert!(pair.values.iter().all(|value| slots::is_safe_value(value)), "{pair:?}");
        }
    }
}

/// Nothing outside the workspace is safe, whatever the spelling.
#[test]
fn no_safe_path_leaves_the_workspace() {
    let mut random = Random::new(5);
    let parts = ["..", ".", "src", "a.ts", "", ".git", "GIT~1", ".GIT", "C:", "~", " ", "a\\..", "x\0", ".git ", ".git:x", "...", "node_modules"];
    let mut safe = 0;
    for _ in 0..20_000 {
        let count = 1 + random.below(4);
        let separator = *random.pick(&["/", "/", "\\"]);
        let path = (0..count).map(|_| *random.pick(&parts)).collect::<Vec<_>>().join(separator);
        if !paths::is_safe(&path) {
            continue;
        }
        safe += 1;
        assert!(!path.starts_with(['/', '~']) && !path.starts_with("C:") && !path.contains(['\\', '\0']), "{path:?}");
        for part in path.split('/') {
            assert!(!part.starts_with("..") && !part.to_lowercase().starts_with(".git") && !part.eq_ignore_ascii_case("git~1"), "{path:?}");
        }
    }
    assert!(safe > 100, "{safe}");
}

fn lines(random: &mut Random, count: usize) -> Vec<String> {
    (0..count).map(|_| random.pick(&["a", "b", "", "}", "x = 1;"]).to_string()).collect()
}

/// A merge has the edits of both sides, or it is refused: no line of the user gets lost.
#[test]
fn a_merge_keeps_the_edits_of_both_sides() {
    let mut random = Random::new(31);
    let mut merged = 0;
    for _ in 0..2_000 {
        let count = 4 + random.below(20);
        let base: Vec<String> = lines(&mut random, count).iter().enumerate().map(|(n, line)| format!("{n} {line}")).collect();
        let (mut mine, mut theirs) = (base.clone(), base.clone());
        let (at, other) = (random.below(count), random.below(count));
        mine.insert(at, "mine".into());
        theirs[other] = "theirs".into();
        let [base, mine, theirs] = [&base, &mine, &theirs].map(|lines| lines.join("\n"));
        assert_eq!(merge3::merge3(&base, &mine, &base).unwrap(), mine);
        assert_eq!(merge3::merge3(&base, &base, &theirs).unwrap(), theirs);
        assert_eq!(merge3::merge3(&base, &mine, &mine).unwrap(), mine);
        if let Ok(text) = merge3::merge3(&base, &mine, &theirs) {
            merged += 1;
            assert!(text.lines().any(|line| line == "mine") && text.lines().any(|line| line == "theirs"), "{text}");
            assert_eq!(text.lines().count(), count + 1);
        }
    }
    assert!(merged > 500, "{merged}");
}

/// Whatever goes wrong and whenever, the files are as they were, and nothing is written that the preview did not show.
#[tokio::test]
async fn a_failed_replay_leaves_the_files_as_they_were() {
    let mut random = Random::new(83);
    let names = ["a.ts", "b.ts", "src/c.ts", "src/d.ts"];
    let mut ended = std::collections::BTreeMap::new();
    for _ in 0..500 {
        let text = |random: &mut Random| {
            let count = 1 + random.below(5);
            lines(random, count).join("\n")
        };
        let files: Vec<_> = names.iter().filter_map(|name| (random.below(3) > 0).then(|| (*name, text(&mut random)))).collect();
        let shown: Vec<(&str, &str)> = files.iter().map(|(name, text)| (*name, text.as_str())).collect();
        let mut folder = Folder::of(&shown);
        let mut recipe = tests::recipe("anything");
        for name in names {
            if random.below(2) == 0 {
                continue;
            }
            let on_disk = shown.iter().find(|(known, _)| *known == name).map(|(_, text)| *text);
            let before = if random.below(4) == 0 { Some("other") } else { on_disk };
            let after = text(&mut random);
            folder.add_blob(&after);
            recipe.steps.push(Folder::step(name, before, &after));
        }
        match random.below(6) {
            0 => folder = folder.failing("verify", "no"),
            1 => folder = folder.failing(&format!("write {}", random.pick(&names)), "no"),
            2 => folder = folder.failing("checkpoint", "no"),
            3 => folder = folder.linked(random.pick(&names)),
            _ => {}
        }
        let before = folder.files();
        let shown = preview::preview(&recipe, &Default::default(), &folder).await.unwrap();
        assert_eq!((folder.files(), folder.log().len()), (before.clone(), 0));
        let options = replay::Options { writes: shown.writes.clone(), ..replay::Options::default() };
        let outcome = match replay::replay_exact(&recipe, &options, &folder).await {
            Ok(result) => {
                let named = |path: &String| recipe.steps.iter().any(|step| step.path.as_ref() == Some(path));
                let changed = folder.files().into_iter().filter(|(path, text)| before.get(path) != Some(text));
                assert!(changed.map(|(path, _)| path).all(|path| named(&path)));
                result.outcome.as_str()
            }
            Err(_) => "error",
        };
        if outcome != "applied" {
            assert_eq!(folder.files(), before, "{outcome}");
        }
        *ended.entry(outcome).or_insert(0) += 1;
    }
    assert!(["applied", "drifted", "refused", "failed_apply", "failed_verify", "error"].iter().all(|outcome| ended.contains_key(outcome)), "{ended:?}");
    // The answers of a model are no exception.
    let folder = Folder::of(&[("a.ts", "a")]);
    let recipe = crate::recipes::Recipe { steps: vec![write_a(&folder)], ..tests::recipe("anything") };
    for _ in 0..200 {
        let reply = format!("*** Begin Patch\n*** Update File: {}\n-a\n+b\n*** End Patch\n", noise(&mut random, 12).replace(['\n', '\0'], ""));
        if let Ok(plan) = crate::recipes::adapt::plan(&recipe, "anything", &folder, &Reply::new(&reply)).await {
            assert!(plan.writes.keys().chain(plan.extra.keys()).all(|path| paths::is_safe(path)), "{reply}");
        }
    }
}

fn write_a(folder: &Folder) -> crate::recipes::Step {
    folder.add_blob("b");
    Folder::step("a.ts", Some("a"), "b")
}
