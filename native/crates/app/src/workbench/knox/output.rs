// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's output channels: what it logs, and those it fills line by line. Their files are beside the window's log, and the
//! Output view reads them as those of any other channel.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use gpui::{Context, Window};
use knox_host::output::LOG_CHANNEL;

use crate::output::OutputChannel;
use crate::output::logger::LogFile;
use crate::workbench::Workbench;

/// The file of a channel.
fn log_file(path: PathBuf, formatted: bool) -> LogFile {
    LogFile { path, rotating: formatted, formatted }
}

/// Takes what `knox_util::log` writes, for all windows of the process. Empty until the first window has a channel.
struct KnoxLog(OnceLock<Mutex<LogFile>>);

static KNOX_LOG: KnoxLog = KnoxLog(OnceLock::new());

impl log::Log for KnoxLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target() == "knox"
    }

    fn log(&self, record: &log::Record) {
        let Some(file) = self.0.get().filter(|_| self.enabled(record.metadata())) else { return };
        let level = match record.level() {
            log::Level::Error => 5,
            log::Level::Warn => 4,
            log::Level::Info => 3,
            log::Level::Debug => 2,
            log::Level::Trace => 1,
        };
        file.lock().unwrap().append(level, &record.args().to_string());
    }

    fn flush(&self) {}
}

/// The files of a window's channels.
pub(super) struct Channels {
    /// `windowLogsPath`, which all windows of the process share.
    logs: PathBuf,
    /// Those that only this window fills.
    own: PathBuf,
    /// The ones the window has.
    known: Mutex<HashSet<&'static str>>,
}

impl Channels {
    pub fn new(user_data: &Path) -> Self {
        static WINDOWS: AtomicU32 = AtomicU32::new(0);
        let window = WINDOWS.fetch_add(1, Ordering::Relaxed);
        let logs = exthost::session::window_logs_path(user_data);
        // Prompts are nothing for other users of the computer, also not those in the logs of earlier sessions.
        let all = user_data.join("logs");
        if let Err(error) = knox_util::private::folder(&all) {
            eprintln!("cannot protect the logs in {}: {error}", all.display());
        }
        Channels { own: logs.join(format!("output_knox{window}")), logs, known: Mutex::default() }
    }

    fn file(&self, channel: &str) -> PathBuf {
        if channel == LOG_CHANNEL { self.logs.join("knox.log") } else { self.own.join(format!("{channel}.log")) }
    }

    pub fn append(&self, channel: &'static str, line: &str) {
        log_file(self.file(channel), false).append(3, line);
    }

    /// The channel for the window, the first time that somebody asks for it.
    pub fn add(&self, channel: &'static str) -> Option<OutputChannel> {
        self.known.lock().unwrap().insert(channel).then(|| OutputChannel::new(id(channel), channel.to_owned(), self.file(channel), channel == LOG_CHANNEL))
    }

    /// From now on Knox logs into the channel of its name.
    pub fn log_here(&self) {
        // Another window was first.
        if KNOX_LOG.0.set(Mutex::new(log_file(self.file(LOG_CHANNEL), true))).is_ok() && log::set_logger(&KNOX_LOG).is_ok() {
            log::set_max_level(log::LevelFilter::Debug);
        }
    }
}

pub(super) fn id(channel: &str) -> String {
    format!("knox.{channel}")
}

impl Workbench {
    pub(super) fn add_output_channel(&mut self, channel: OutputChannel, window: &mut Window, cx: &mut Context<Self>) {
        self.output.register_channel(channel);
        self.output_channels_changed(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use log::{Level, Log, Record};

    use super::*;

    #[test]
    fn the_channel_has_what_knox_logs_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("knox-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let channels = Channels::new(&dir);
        let channel = channels.add(LOG_CHANNEL).unwrap();
        assert!(channel.log && channels.add(LOG_CHANNEL).is_none(), "a window has it once");
        let knox = KnoxLog(OnceLock::new());
        let log = |target: &str, level, text: &str| knox.log(&Record::builder().target(target).level(level).args(format_args!("{text}")).build());
        log("knox", Level::Error, "before there is a window");
        assert!(knox.0.set(Mutex::new(log_file(channel.file.clone(), true))).is_ok());
        log("knox", Level::Warn, "[Checkpoints] slow");
        log("wgpu", Level::Error, "not of Knox");
        let lines = std::fs::read_to_string(&channel.file).unwrap();
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join("logs")).unwrap().permissions()) & 0o777, 0o700);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(lines.trim_end().ends_with("[warning] [Checkpoints] slow") && lines.lines().count() == 1, "{lines}");
    }
}
