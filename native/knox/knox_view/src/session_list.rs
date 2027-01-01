// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The history page: search, days, selection, and the Markdown of an exported session.

use chrono::{DateTime, Datelike, Days, Local, NaiveDateTime};
use indexmap::IndexSet;
use knox_types::ChatRole;
use knox_util::i18n::Language;
use knox_util::redact::redact_secrets;
use knox_util::{clock, js};

use crate::TEXTS;
use crate::state::{HistoryItem, HistorySession, SessionsState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Pinned,
    Today,
    Yesterday,
    ThisWeek,
    ThisMonth,
    Earlier,
}

impl Section {
    /// Its title in [`crate::TEXTS`].
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::Today => "today",
            Self::Yesterday => "yesterday",
            Self::ThisWeek => "thisWeek",
            Self::ThisMonth => "thisMonth",
            Self::Earlier => "earlierConversations",
        }
    }
}

/// When a session was created, in milliseconds: 1.x saved a date, 2.x saves the number.
fn created(session: &HistorySession) -> Option<i64> {
    parse_time(&session.date)
}

/// A date, or the milliseconds since 1970.
pub(crate) fn parse_time(text: &str) -> Option<i64> {
    js::parse_date(text).or_else(|| js::trim(text).parse().ok())
}

/// The number of today. The sections are others after midnight.
pub fn today() -> i32 {
    Local::now().num_days_from_ce()
}

pub(crate) fn local(time: i64) -> Option<NaiveDateTime> {
    Some(DateTime::from_timestamp_millis(time)?.with_timezone(&Local).naive_local())
}

/// When the user's clock shows `text`, as `2026-01-05T09:03:00`. For tests: they run in every time zone.
#[cfg(test)]
pub(crate) fn when_local(text: &str) -> i64 {
    text.parse::<NaiveDateTime>().unwrap().and_local_timezone(Local).unwrap().timestamp_millis()
}

fn section(time: Option<i64>, now: i64) -> Section {
    let Some((time, now)) = time.and_then(local).zip(local(now)) else { return Section::Earlier };
    let since = |days| now.date().checked_sub_days(Days::new(days)).is_some_and(|day| time.date() >= day);
    match () {
        () if since(0) => Section::Today,
        () if since(1) => Section::Yesterday,
        () if since(7) => Section::ThisWeek,
        () if since(30) => Section::ThisMonth,
        () => Section::Earlier,
    }
}

pub(crate) fn date_text(time: i64, language: Language, is_compact: bool) -> String {
    let format = match (language, is_compact) {
        (Language::English, false) => "%m/%d/%Y, %H:%M",
        (Language::English, true) => "%m/%d/%y, %H:%M",
        (Language::Chinese, false) => "%Y/%m/%d %H:%M",
        (Language::Chinese, true) => "%y/%m/%d %H:%M",
    };
    local(time).map(|time| time.format(format).to_string()).unwrap_or_default()
}

impl HistorySession {
    /// `12/31/2026, 14:05`; empty when the date is damaged. `is_compact` shortens the year.
    pub fn date_label(&self, language: Language, is_compact: bool) -> String {
        created(self).map(|time| date_text(time, language, is_compact)).unwrap_or_default()
    }

    /// The name of its folder.
    pub fn folder_name(&self) -> &str {
        folder_name(&self.workspace_directory)
    }

    fn matches(&self, query: &str) -> bool {
        js::trim(query).is_empty() || matches_text(&self.title, query) || matches_text(self.folder_name(), query)
    }
}

pub fn folder_name(directory: &str) -> &str {
    directory.trim_end_matches('/').rsplit(['/', '\\']).next().unwrap_or_default()
}

fn words(text: &str) -> Vec<String> {
    re!(r"[\n\r\p{Z}\p{P}]+").split(text).filter(|word| !word.is_empty()).map(str::to_lowercase).collect()
}

/// One word of the query starts a word of the text, or is one with a typo in ten letters (as MiniSearch found them).
pub(crate) fn matches_text(text: &str, query: &str) -> bool {
    let words_of_text = words(text);
    words(query).iter().any(|term| {
        let typos = ((term.chars().count() as f64 * 0.1).round() as usize).min(6);
        words_of_text.iter().any(|word| word.starts_with(term) || (typos > 0 && distance(word, term) <= typos))
    })
}

/// How many letters to change, add or remove to get from one word to the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, a) in a.chars().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], i + 1);
        for (j, b) in b.iter().enumerate() {
            let changed = diagonal + usize::from(a != *b);
            diagonal = row[j + 1];
            row[j + 1] = changed.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// Sessions whose title or folder matches, newest first.
pub fn search<'a>(sessions: &'a [HistorySession], query: &str) -> Vec<&'a HistorySession> {
    let mut found: Vec<_> = sessions.iter().filter(|session| session.matches(query)).collect();
    found.sort_by_key(|session| std::cmp::Reverse(created(session)));
    found
}

impl SessionsState {
    /// The rows of the page: what matches the query in its title, folder or text, pinned first, then by day.
    pub fn sections(&self) -> Vec<(Section, Vec<&HistorySession>)> {
        let now = clock::now_ms();
        let found = crate::sessions::with_content_hits(&search(&self.list, &self.query), &self.list, &self.content_hits);
        let of = |session: &HistorySession| if self.pinned.contains(&session.id) { Section::Pinned } else { section(created(session), now) };
        let mut sections: Vec<(Section, Vec<&HistorySession>)> = Vec::new();
        for session in found {
            let section = of(session);
            match sections.iter_mut().find(|(it, _)| *it == section) {
                Some((_, sessions)) => sessions.push(session),
                None => sections.push((section, vec![session])),
            }
        }
        sections.sort_by_key(|(section, _)| *section);
        sections
    }

    /// The ids in the order of the page.
    pub fn visible_ids(&self) -> Vec<String> {
        self.sections().iter().flat_map(|(_, sessions)| sessions).map(|session| session.id.clone()).collect()
    }

    /// A click on the box of a row. With Shift, it selects from the last clicked row to this one.
    pub fn select(&mut self, id: &str, is_shift: bool) {
        if let Some(anchor) = self.selection_anchor.clone().filter(|_| is_shift) {
            self.selected = range(&self.visible_ids(), &anchor, id);
            return;
        }
        if !self.selected.shift_remove(id) {
            self.selected.insert(id.into());
        }
        self.selection_anchor = Some(id.into());
    }
}

/// The ids from one to the other. One that is not in the list leaves the other alone.
fn range(ids: &[String], from: &str, to: &str) -> IndexSet<String> {
    let at = |id: &str| ids.iter().position(|it| it == id);
    match (at(from), at(to)) {
        (Some(from), Some(to)) => ids[from.min(to)..=from.max(to)].iter().cloned().collect(),
        (None, Some(_)) => IndexSet::from([to.to_string()]),
        (Some(_), None) => IndexSet::from([from.to_string()]),
        (None, None) => IndexSet::new(),
    }
}

/// `2026-01-02_Hello_World.md`
pub fn export_name(title: &str) -> String {
    let title = re!(r"(?i)[^a-z0-9]+|_+").replace_all(title, "_");
    let title = match title.trim_matches('_') {
        "" => "session",
        title => js::truncate(title, 50),
    };
    format!("{}_{title}.md", clock::now_iso().split('T').next().unwrap_or_default())
}

/// The session as Markdown, without secrets.
pub fn export_markdown(title: &str, workspace_directory: &str, history: &[impl AsRef<HistoryItem>], language: Language) -> String {
    let t = |key: &str| TEXTS.translate(language, key, &[]);
    let now = local(clock::now_ms()).map(|now| now.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
    let mut text = format!("### [Knox](https://knoxos.com) {}\n {}: {now}\n\n**{}:** {title}", t("knoxSessionTranscript"), t("exported"), t("sessionLabel"));
    if !workspace_directory.is_empty() {
        text += &format!("\n**{}:** {}", t("workspaceLabel"), folder_name(workspace_directory));
    }
    if history.is_empty() {
        text += &format!("\n\n_{}_", t("noMessagesInSession"));
    }
    for item in history.iter().map(AsRef::as_ref) {
        let role = t(if item.role == ChatRole::User { "userRole" } else { "assistantRole" });
        let quoted = redact_secrets(&item.content).split('\n').map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
        text += &format!("\n\n#### _{role}_\n\n{quoted}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, title: &str, date: String, workspace_directory: &str) -> HistorySession {
        HistorySession { id: id.into(), title: title.into(), date, workspace_directory: workspace_directory.into() }
    }

    const DAY: i64 = 86_400_000;

    #[test]
    fn days_and_pins() {
        let now = clock::now_ms();
        clock::set_for_test(Some(now));
        let mut state = SessionsState {
            list: vec![
                session("3", "Old notes", (now - 40 * DAY).to_string(), ""),
                session("2", "Kernel boot", js::iso_string(now - 3 * DAY), ""),
                session("1", "Snake game", js::iso_string(now), ""),
                session("4", "Lost", "x".into(), ""),
            ],
            ..SessionsState::default()
        };
        let sections = |state: &SessionsState| {
            state.sections().iter().map(|(section, rows)| (*section, rows.iter().map(|it| it.id.clone()).collect())).collect::<Vec<(_, Vec<_>)>>()
        };
        let ids = |ids: &[&str]| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(sections(&state), [(Section::Today, ids(&["1"])), (Section::ThisWeek, ids(&["2"])), (Section::Earlier, ids(&["3", "4"]))]);
        state.pinned = ids(&["2"]);
        state.query = "kernel".into();
        state.content_hits.insert("3".into(), "…".into());
        assert_eq!(sections(&state), [(Section::Pinned, ids(&["2"])), (Section::Earlier, ids(&["3"]))]);
        let noon = Local::now().date_naive().and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).unwrap().timestamp_millis();
        assert_eq!(section(Some(noon - DAY), noon), Section::Yesterday);
        assert_eq!(section(Some(noon - 20 * DAY), noon), Section::ThisMonth);
        clock::set_for_test(None);
    }

    #[test]
    fn searching() {
        for (title, query, expected) in [
            ("Refactor the parser", "parser", true),
            ("Refactor the parser", "nothing parser", true),
            ("Refactor the parser", "parsr", true),
            ("Refactor the parser", "pxrsxr", false),
            ("Implementation notes", "implementasion", true),
            ("Implementation notes", "zzz", false),
            ("create a user login form", "log", true),
        ] {
            assert_eq!(matches_text(title, query), expected, "{query}");
        }
        let ship = session("w", "Ship API", String::new(), "/Users/me/demo/");
        assert!(ship.matches("demo") && ship.matches(" ") && !ship.matches("zzz"));
        assert_eq!((folder_name("file:///tmp/knoxcoder"), folder_name("")), ("knoxcoder", ""));
    }

    #[test]
    fn selecting() {
        let date = |at: i64| js::iso_string(at * DAY);
        let mut state =
            SessionsState { list: vec![session("a", "", date(3), ""), session("b", "", date(2), ""), session("c", "", date(1), "")], ..Default::default() };
        let selected = |state: &SessionsState| state.selected.iter().cloned().collect::<String>();
        state.select("a", false);
        state.select("c", true);
        assert_eq!(selected(&state), "abc");
        state.select("b", false);
        assert_eq!(selected(&state), "ac");
        state.select("gone", true);
        assert_eq!(selected(&state), "b");
    }

    #[test]
    fn dates() {
        let noon = DateTime::parse_from_rfc3339("2026-01-02T12:00:00Z").unwrap().timestamp_millis();
        let shown = local(noon).unwrap();
        let session = session("a", "", noon.to_string(), "");
        assert_eq!(session.date_label(Language::English, false), shown.format("%m/%d/%Y, %H:%M").to_string());
        assert_eq!(session.date_label(Language::Chinese, true), shown.format("%y/%m/%d %H:%M").to_string());
        assert_eq!(HistorySession::default().date_label(Language::English, false), "");
    }

    #[test]
    fn exports() {
        clock::set_for_test(Some(1_767_312_000_000));
        assert_eq!([export_name("Hello World!"), export_name("你好")], ["2026-01-02_Hello_World.md", "2026-01-02_session.md"]);
        clock::set_for_test(None);
        let none: [std::sync::Arc<HistoryItem>; 0] = [];
        let english = export_markdown("Ship", "/w/demo", &none, Language::English);
        for text in ["Knox session transcript", "**Session:** Ship\n**Workspace:** demo", "_No messages in this session._"] {
            assert!(english.contains(text), "{english}");
        }
        let secrets = [["AKIA", "IOSFODNN7EXAMPLE"].concat(), "postgres://admin:s3cretpass@db.local/x".into()];
        let ask = std::sync::Arc::new(HistoryItem::new(ChatRole::User, format!("use {} and\n{}", secrets[0], secrets[1])));
        let chinese = export_markdown("Ship", "", &[ask], Language::Chinese);
        assert!(chinese.contains("Knox 会话记录") && chinese.contains("#### _用户_\n\n> use "), "{chinese}");
        assert!(!chinese.contains("IOSFODNN7EXAMPLE") && !chinese.contains("s3cretpass"));
    }
}
