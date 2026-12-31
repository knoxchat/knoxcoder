// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The sessions of a workspace folder (`SessionManager.ts`). They are labels: new checkpoints name the one that is bound, and
//! the list groups by it. They keep their ids over a reload (CP-31), so they are read from the store each time.

use super::CheckpointManager;
use crate::engine::{Engine, LOG};
use crate::folder::Folder;
use crate::store::durable::{SessionRecord, load_sessions, save_sessions};
use crate::store::lock::with_store_lock;
use crate::store::workspace::canonicalize;
use crate::time::Time;
use knox_util::clock;
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;

/// `SessionType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    Chat,
    Manual,
    Agent,
    Debug,
}

impl SessionKind {
    const ALL: [Self; 4] = [Self::Chat, Self::Manual, Self::Agent, Self::Debug];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Manual => "manual",
            Self::Agent => "agent",
            Self::Debug => "debug",
        }
    }
}

/// The hash of a path in the ids of 2.x: `hash * 31 + unit` in 32 bits, in base 36.
fn path_hash(path: &str) -> String {
    let hash = path.encode_utf16().fold(0i32, |hash, unit| hash.wrapping_mul(31).wrapping_add(i32::from(unit)));
    let mut rest = hash.unsigned_abs();
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit(rest % 36, 36).unwrap_or('0'));
        rest /= 36;
        if rest == 0 {
            return digits.into_iter().rev().collect();
        }
    }
}

fn last_used(session: &SessionRecord) -> i64 {
    Time::parse(&session.last_accessed).map_or(0, |time| time.0)
}

impl Engine {
    /// The sessions of this folder that this version knows.
    pub fn sessions(&self) -> Vec<SessionRecord> {
        let known = |session: &SessionRecord| SessionKind::ALL.iter().any(|kind| kind.as_str() == session.kind);
        load_sessions(&self.store).into_iter().filter(known).collect()
    }

    /// The id of the session of a kind, which is used now. Without one there is a new one.
    fn use_session(&self, kind: SessionKind) -> anyhow::Result<String> {
        with_store_lock(&self.store, || {
            let mut sessions = self.sessions();
            let at = sessions.iter().rposition(|session| session.kind == kind.as_str()).unwrap_or_else(|| {
                let (now, metadata) = (clock::now_iso(), json!({ "checkpointManagerNotified": true, "sessionType": kind.as_str() }));
                sessions.push(SessionRecord {
                    id: format!("{}_{}_{}", kind.as_str(), path_hash(&self.root), clock::now_ms()),
                    kind: kind.as_str().into(),
                    workspace_path: self.root.clone(),
                    created: now.clone(),
                    last_accessed: now,
                    metadata: metadata.as_object().cloned(),
                });
                sessions.len() - 1
            });
            sessions[at].last_accessed = clock::now_iso();
            save_sessions(&self.store, &sessions)?;
            Ok(sessions[at].id.clone())
        })?
    }

    /// Forgets the sessions that nobody used for `max_age` ms and returns their ids.
    fn forget_sessions(&self, max_age: i64) -> anyhow::Result<Vec<String>> {
        with_store_lock(&self.store, || {
            let now = clock::now_ms();
            let (old, kept): (Vec<_>, Vec<_>) = self.sessions().into_iter().partition(|session| now - last_used(session) > max_age);
            if !old.is_empty() {
                save_sessions(&self.store, &kept)?;
            }
            Ok(old.into_iter().map(|session| session.id).collect())
        })?
    }
}

impl CheckpointManager {
    /// Makes the session of a kind the one that new checkpoints name, and returns its id (`getSession`).
    pub async fn use_session(&self, kind: SessionKind) -> anyhow::Result<String> {
        let id = self.read_active(move |engine| engine.use_session(kind)).await?;
        self.bind_workspace_session(&id);
        Ok(id)
    }

    /// The sessions of all open folders.
    pub fn workspace_sessions(&self) -> Vec<SessionRecord> {
        self.folders().iter().flat_map(|folder| folder.engine.sessions()).collect()
    }

    /// Goes on with the session that was used last in the active folder.
    pub(super) async fn bind_last_session(&self) {
        let Some(folder) = self.active() else { return };
        match folder.read(|engine| engine.sessions().into_iter().max_by_key(last_used)).await {
            Ok(Some(session)) => self.bind_workspace_session(&session.id),
            Ok(None) => {}
            Err(error) => LOG.warn(format!("Cannot read the checkpoint sessions: {error:#}")),
        }
    }

    /// New checkpoints do not name a session of a folder that is closed. The file of the folder stays.
    pub(super) fn leave_folders(&self, before: &[Arc<Folder>]) {
        let open = self.folders();
        let is_closed = |folder: &&Arc<Folder>| !open.iter().any(|open| canonicalize(&open.engine.root) == canonicalize(&folder.engine.root));
        for session in before.iter().filter(is_closed).flat_map(|folder| folder.engine.sessions()) {
            self.clear_workspace_session(Some(&session.id));
        }
    }

    /// Forgets sessions of all folders that nobody used for `max_age` ms, and returns how many (`cleanupStaleSessions`).
    pub async fn clean_up_sessions(&self, max_age: i64) -> anyhow::Result<usize> {
        let mut forgotten = 0;
        for folder in self.folders() {
            for id in folder.read(move |engine| engine.forget_sessions(max_age)).await?? {
                self.clear_workspace_session(Some(&id));
                forgotten += 1;
            }
        }
        Ok(forgotten)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Window;

    #[test]
    fn hashes_are_those_of_2x() {
        // Computed with `hashString` in Node.
        for (path, hash) in [("", "0"), ("/tmp/cp31-workspace", "k9w20q"), ("/home/josé/проект", "zuyxf"), ("C:\\work\\knox", "eu70lq")] {
            assert_eq!(path_hash(path), hash, "{path}");
        }
    }

    #[tokio::test]
    async fn sessions_keep_their_ids_over_a_reload() {
        let window = Window::open(&["a", "b"], &[("a/x.ts", "1"), ("b/x.ts", "1")]).await;
        let chat = window.manager.use_session(SessionKind::Chat).await.unwrap();
        assert!(chat.starts_with(&format!("chat_{}_", path_hash(&window.path("a")))));
        let manual = window.manager.use_session(SessionKind::Manual).await.unwrap();
        assert_eq!(window.manager.use_session(SessionKind::Chat).await.unwrap(), chat);
        assert_eq!(window.manager.workspace_sessions().iter().map(|session| &session.id).collect::<Vec<_>>(), [&chat, &manual]);
        assert_eq!(window.manager.shared.session(), Some(chat.clone()));

        // The next window goes on with the one that was used last.
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        window.manager.use_session(SessionKind::Manual).await.unwrap();
        let next = window.again();
        next.open().await;
        assert_eq!(next.shared.session(), Some(manual.clone()));
        assert_eq!(next.use_session(SessionKind::Chat).await.unwrap(), chat);
        let id = next.create(Default::default()).await.unwrap().unwrap();
        let checkpoint = next.active().unwrap().engine.find(&id).unwrap();
        assert_eq!((checkpoint.session_id, checkpoint.conversation_context), (Some(chat.clone()), None));

        // A closed folder has no say any more, but its file stays.
        window.set_folders(&["b"]);
        next.folders_changed().await;
        assert_eq!((next.shared.session(), next.workspace_sessions().len()), (None, 0));
        window.set_folders(&["a"]);
        next.folders_changed().await;
        assert_eq!(next.shared.session(), Some(chat.clone()));

        assert_eq!(next.clean_up_sessions(3_600_000).await.unwrap(), 0);
        assert_eq!(next.clean_up_sessions(-1).await.unwrap(), 2);
        assert_eq!((next.shared.session(), next.workspace_sessions().len()), (None, 0));
    }
}
