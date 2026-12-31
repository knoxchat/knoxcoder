// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What memory tells the rest of the app (`manager/events.ts`, `host/memory/memoryEvents.ts`).

use crate::store::{Db, audit};
use knox_util::clock;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

/// Something that happened to a memory, such as `memory:stored` with its id.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub name: &'static str,
    pub timestamp: String,
    pub data: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// `brain/memoryEvent`.
    Event(Event),
    /// What the Memory page shows is old (`memoryViewUpdated`). It comes once for each call that changed something; whoever draws the page
    /// collects a burst.
    Changed,
}

/// What a call has to tell when it is done.
#[derive(Default)]
pub(super) struct News {
    events: Vec<Event>,
    changed: bool,
}

impl News {
    /// A change that the audit log gets as well (`emit`).
    pub fn happened(&mut self, db: &Db, name: &'static str, data: Value) {
        self.noticed(db, name, data);
        self.changed = true;
    }

    /// A change that is in the audit log already.
    pub fn told(&mut self, name: &'static str, data: Value) {
        self.events.push(Event { name, timestamp: clock::now_iso(), data });
        self.changed = true;
    }

    /// Something for the audit log that changed no memory.
    pub fn noticed(&mut self, db: &Db, name: &'static str, data: Value) {
        audit::event(db, name, &data);
        self.events.push(Event { name, timestamp: clock::now_iso(), data });
    }

    /// A change that has no name.
    pub fn changed(&mut self) {
        self.changed = true;
    }
}

type Listener = Arc<dyn Fn(&Notice) + Send + Sync>;

#[derive(Default)]
pub(super) struct Listeners(Mutex<(u64, Vec<(u64, Listener)>)>);

impl Listeners {
    pub fn add(&self, listener: Listener) -> u64 {
        let mut listeners = self.0.lock();
        listeners.0 += 1;
        let number = listeners.0;
        listeners.1.push((number, listener));
        number
    }

    pub fn remove(&self, number: u64) {
        self.0.lock().1.retain(|(known, _)| *known != number);
    }

    /// A change without a name.
    pub fn changed(&self) {
        self.tell(News { changed: true, ..News::default() });
    }

    /// A listener may call memory again, so none is called under the lock.
    pub fn tell(&self, news: News) {
        let notices: Vec<Notice> = news.events.into_iter().map(Notice::Event).chain(news.changed.then_some(Notice::Changed)).collect();
        if !notices.is_empty() {
            let listeners: Vec<Listener> = self.0.lock().1.iter().map(|(_, listener)| listener.clone()).collect();
            notices.iter().for_each(|notice| listeners.iter().for_each(|listener| listener(notice)));
        }
    }
}
