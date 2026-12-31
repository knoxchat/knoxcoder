// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the user asked for in a turn, and a short name for the checkpoints that it made (MC-60, MC-61). The name comes from
//! the request and the files, so it costs no model call and holds up no turn.

use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use knox_util::redact::redact_secrets;
use parking_lot::Mutex;
use regex::Regex;
use std::sync::LazyLock;

pub const MAX_INTENT: usize = 280;
pub const MAX_LABEL: usize = 80;
const MAX_SESSIONS: usize = 50;

/// The request on one line, without secrets.
pub fn intent(message: &str) -> String {
    static SPACE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\s+"));
    let redacted = redact_secrets(message);
    let line = SPACE.replace_all(&redacted, " ");
    let line = js::trim(&line);
    if js::len(line) > MAX_INTENT { format!("{}…", js::truncate(line, MAX_INTENT - 1).trim_end_matches(js::is_space)) } else { line.into() }
}

/// Shortens at a word, unless that takes more than half away.
fn clip(text: &str, max: usize) -> String {
    if js::len(text) <= max {
        return text.into();
    }
    let cut = js::truncate(text, max - 1);
    let words = cut.rfind(' ').map(|at| &cut[..at]).filter(|words| js::len(words) * 2 > max);
    let end = |c: char| js::is_space(c) || ",;:.-".contains(c);
    format!("{}…", words.unwrap_or(cut).trim_end_matches(end))
}

/// The longest folder that all files are in, or nothing.
pub fn common_folder<S: AsRef<str>>(files: &[S]) -> String {
    let folder = |file: &S| {
        let mut parts: Vec<String> = file.as_ref().replace('\\', "/").split('/').map(Into::into).collect();
        parts.pop();
        parts
    };
    let mut folders = files.iter().map(folder);
    let mut shared = folders.next().unwrap_or_default();
    for folder in folders {
        let same = shared.iter().zip(&folder).take_while(|(a, b)| a == b).count();
        shared.truncate(same);
    }
    shared.join("/")
}

/// `Add JWT middleware · 3 files in src/auth` (`deriveCheckpointLabel`), from the files alone without a request, and nothing
/// without both. `files` are those the tools of the turn changed.
pub fn label<S: AsRef<str>>(message: &str, files: &[S]) -> String {
    static FILLER: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(concat!(
            r"(?i)^(?:(?:hey|hi|hello|ok|okay|so|and|then)[,\s]+)*(?:(?:please|pls|kindly)[,\s]+)*",
            r"(?:(?:can|could|would|will)\s+you\s+(?:please\s+)?|i\s+(?:want|need|would\s+like)\s+(?:you\s+)?to\s+|i'd\s+like\s+(?:you\s+)?to\s+|",
            r"help\s+me\s+(?:to\s+)?|let'?s\s+)?"
        ))
    });
    let intent = intent(message);
    let request = FILLER.replace(&intent, "");
    let request = request.trim_end_matches(|c: char| js::is_space(c) || "?.!".contains(c));
    let mut rest = request.chars();
    let head: String = rest.next().into_iter().flat_map(char::to_uppercase).chain(rest).collect();

    let files: IndexSet<String> = files.iter().map(|file| file.as_ref().replace('\\', "/")).filter(|file| !file.is_empty()).collect();
    let scope = match files.as_slice().iter().collect::<Vec<_>>()[..] {
        [] => String::new(),
        [file] => file.rsplit('/').next().unwrap_or_default().into(),
        ref files => {
            let folder = common_folder(files);
            let place = if folder.is_empty() { String::new() } else { format!(" in {folder}") };
            format!("{} files{place}", files.len())
        }
    };
    match (head.is_empty(), scope.is_empty()) {
        (true, true) => String::new(),
        (true, false) => clip(&format!("Edited {scope}"), MAX_LABEL),
        (false, true) => clip(&head, MAX_LABEL),
        // The files are named in full, the request takes what is left.
        (false, false) => match MAX_LABEL.checked_sub(js::len(&scope) + 3) {
            Some(room) if room >= 12 => format!("{} · {scope}", clip(&head, room)),
            _ => clip(&head, MAX_LABEL),
        },
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub intent: String,
    pub checkpoint_ids: Vec<String>,
}

/// The turns that are running, one for each session (`TurnIntentRegistry`). In memory: what is lost costs a checkpoint its name.
#[derive(Default)]
pub struct Turns(Mutex<IndexMap<String, Turn>>);

impl Turns {
    /// Starts a turn in place of the one before, and returns the request in one line.
    pub fn begin(&self, session_id: &str, message: &str) -> String {
        if session_id.is_empty() {
            return String::new();
        }
        let intent = intent(message);
        let mut turns = self.0.lock();
        turns.shift_remove(session_id);
        turns.insert(session_id.into(), Turn { intent: intent.clone(), checkpoint_ids: Vec::new() });
        while turns.len() > MAX_SESSIONS {
            turns.shift_remove_index(0);
        }
        intent
    }

    pub fn intent_of(&self, session_id: &str) -> Option<String> {
        self.0.lock().get(session_id).map(|turn| turn.intent.clone()).filter(|intent| !intent.is_empty())
    }

    /// Whether a turn is running, in one session or in any.
    pub fn is_active(&self, session_id: Option<&str>) -> bool {
        let turns = self.0.lock();
        session_id.map_or(!turns.is_empty(), |id| turns.contains_key(id))
    }

    /// Notes a checkpoint that the turn made.
    pub fn attach(&self, session_id: &str, checkpoint_id: &str) {
        if let Some(turn) = self.0.lock().get_mut(session_id)
            && !checkpoint_id.is_empty()
            && !turn.checkpoint_ids.iter().any(|known| known == checkpoint_id)
        {
            turn.checkpoint_ids.push(checkpoint_id.into());
        }
    }

    /// Ends the turn.
    pub fn finish(&self, session_id: &str) -> Option<Turn> {
        self.0.lock().shift_remove(session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [&str; 0] = [];

    #[test]
    fn a_checkpoint_is_named_after_the_request_and_the_files() {
        let auth = ["src/auth/jwt.ts", "src/auth/middleware.ts", "src/auth/index.ts"];
        for (message, files, expected) in [
            ("Can you please add JWT middleware to the API?", &auth[..], "Add JWT middleware to the API · 3 files in src/auth"),
            ("fix the typo", &["a/b/readme.md"], "Fix the typo · readme.md"),
            ("", &["x.ts"], "Edited x.ts"),
            ("", &[], ""),
            ("添加登录接口", &["src/api.ts"], "添加登录接口 · api.ts"),
            ("Hey, so please let's rename it.", &["a.ts", "a.ts", "b\\c.ts"], "Rename it · 2 files"),
            ("i'd like you to help", &[], "Help"),
        ] {
            assert_eq!(label(message, files), expected);
        }
    }

    #[test]
    fn a_long_request_leaves_room_for_the_files() {
        let label = label(&"refactor ".repeat(40), &["src/a.ts", "src/b.ts"]);
        assert!(js::len(&label) <= 80 && label.ends_with("refactor… · 2 files in src"), "{label}");
        let deep = format!("{}/x.ts", "folder/".repeat(12));
        assert_eq!(super::label("tidy up", &[deep.clone(), deep.replace("x.ts", "y.ts")]), "Tidy up");
    }

    #[test]
    fn a_name_has_no_secret() {
        let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
        assert!(!label(&format!("use key {secret} for the call"), &NONE).contains(secret));
    }

    #[test]
    fn folders_and_requests() {
        assert_eq!(common_folder(&["a/b/c.ts", "a/b/d/e.ts"]), "a/b");
        assert_eq!(common_folder(&["a.ts", "b/c.ts"]), "");
        assert_eq!(common_folder(&NONE), "");
        assert_eq!(intent("a \n\n b"), "a b");
        assert_eq!(js::len(&intent(&"x".repeat(1000))), 280);
    }

    #[test]
    fn a_turn_ends_once() {
        let turns = Turns::default();
        turns.begin("s1", "add login");
        assert_eq!(turns.intent_of("s1").as_deref(), Some("add login"));
        for (session, checkpoint) in [("s1", "cp1"), ("s1", "cp1"), ("s1", ""), ("s2", "cpX")] {
            turns.attach(session, checkpoint);
        }
        assert_eq!(turns.finish("s1"), Some(Turn { intent: "add login".into(), checkpoint_ids: vec!["cp1".into()] }));
        assert_eq!((turns.finish("s1"), turns.intent_of("s1")), (None, None));
    }

    #[test]
    fn a_new_turn_replaces_the_one_before() {
        let turns = Turns::default();
        turns.begin("s", "one");
        turns.attach("s", "cp1");
        turns.begin("s", "two");
        assert_eq!(turns.finish("s"), Some(Turn { intent: "two".into(), checkpoint_ids: Vec::new() }));
        for n in 0..60 {
            turns.begin(&n.to_string(), "x");
        }
        assert_eq!((turns.is_active(Some("9")), turns.is_active(Some("10"))), (false, true));
    }

    #[test]
    fn a_turn_is_active_between_its_ends() {
        let turns = Turns::default();
        assert!(!turns.is_active(None));
        turns.begin("s1", "edit");
        assert!(turns.is_active(Some("s1")) && !turns.is_active(Some("other")) && turns.is_active(None));
        turns.finish("s1");
        assert!(!turns.is_active(Some("s1")) && !turns.is_active(None));
    }
}
