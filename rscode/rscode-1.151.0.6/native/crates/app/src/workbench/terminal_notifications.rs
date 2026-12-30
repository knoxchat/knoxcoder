//! terminal.notification.contribution.ts: a terminal's OSC 99 notifications through the notification service, with
//! its buttons, Dismiss and Disable Terminal Notifications, the `w=` auto close and the reports back to the process.

use std::time::Duration;

use gpui::{Context, Window};
use serde_json::{Value, json};

use super::Workbench;
use crate::notifications::{Action, Notification, Run, Severity};
use crate::terminal::osc99::{Effect, Env, Shown};

const ENABLE_NOTIFICATIONS: &str = "terminal.integrated.enableNotifications";
/// Reply values of the secondary actions, past any button index.
const DISMISS: u64 = u64::MAX - 1;
const DISABLE: u64 = u64::MAX;

impl Workbench {
    /// The OSC 99 sequences the instance's last output carried.
    pub(super) fn terminal_osc99(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        // A normal echo has no notification. Resolve view visibility only for complete OSC 99 sequences.
        if self.terminal_view.instance(id).is_none_or(|instance| instance.osc99_sequences.is_empty()) {
            return;
        }
        let group_visible = self.terminal_view.group_instances().into_iter().any(|group| group.contains(&id) && self.terminal_view.active_instance_id().is_some_and(|active| group.contains(&active)));
        let env = Env { enabled: self.setting(ENABLE_NOTIFICATIONS) == true, window_focused: window.is_window_active(), terminal_visible: self.terminal_view_visible() && group_visible };
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let mut effects = Vec::new();
        for data in std::mem::take(&mut instance.osc99_sequences) {
            effects.extend(instance.osc99.handle(&data, &env));
        }
        self.apply_osc99_effects(id, effects, window, cx);
    }

    /// Revoke pending callbacks before closing the old process's notifications. A reused
    /// terminal keeps its instance id and its next handler can issue the same key.
    pub(super) fn clear_terminal_notifications(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let keys: Vec<_> = self.terminal_view.osc99_notifications.extract_if(.., |entry| entry.0 == id).map(|entry| entry.2).collect();
        for key in keys {
            self.close_notification(key, window, cx);
        }
    }

    fn apply_osc99_effects(&mut self, id: u32, effects: Vec<Effect>, window: &mut Window, cx: &mut Context<Self>) {
        for effect in effects {
            match effect {
                Effect::Show(shown) => self.show_osc99_notification(id, shown, window, cx),
                Effect::Update(shown) => {
                    // `updateMessage`, `updateSeverity`, `updateActions`: the toast is replaced in place.
                    if let Some(key) = self.osc99_notification_key(id, shown.key) {
                        self.terminal_view.osc99_notifications.retain(|(_, _, notification)| *notification != key);
                        self.notifications.replies.remove(&key);
                        self.close_notification(key, window, cx);
                    }
                    self.show_osc99_notification(id, shown, window, cx);
                }
                Effect::Close(key) => {
                    if let Some(notification) = self.osc99_notification_key(id, key) {
                        self.close_notification(notification, window, cx);
                    }
                }
                Effect::Focus => {
                    self.terminal_view.set_active(id);
                    self.execute_command("workbench.action.terminal.focus", Vec::new(), window, cx);
                }
                Effect::Write(text) => {
                    if let Some(instance) = self.terminal_view.instance_mut(id) {
                        instance.answer_notification(&text);
                    }
                }
            }
        }
    }

    fn show_osc99_notification(&mut self, id: u32, shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        let mut notification = Notification::new(if shown.warning { Severity::Warning } else { Severity::Info }, shown.message);
        notification.id = shown.id.as_ref().map(|id| format!("terminal.osc99.{id}"));
        notification.source = Some(crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/notification/browser/terminalNotificationHandler#terminalNotificationSource"), "Terminal").into_owned());
        notification.source_id = Some("terminal".into());
        if let Some(priority) = shown.priority {
            notification.priority = priority;
        }
        for (index, label) in shown.buttons.iter().enumerate().filter(|(_, label)| !label.is_empty()) {
            notification.primary.push(Action { id: format!("terminal.osc99.button.{index}"), label: label.clone(), run: Run::Reply(index as u64 + 1) });
        }
        notification.secondary = vec![
            Action { id: "terminal.osc99.dismiss".into(), label: crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/notification/browser/terminalNotificationHandler#terminalNotificationDismiss"), "Dismiss").into_owned(), run: Run::Reply(DISMISS) },
            Action { id: "terminal.osc99.disable".into(), label: crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/notification/browser/terminalNotificationHandler#terminalNotificationDisable"), "Disable Terminal Notifications").into_owned(), run: Run::Reply(DISABLE) },
        ];
        let Some(key) = self.notify(notification) else { return };
        let (sender, receiver) = futures::channel::oneshot::channel();
        self.notifications.replies.insert(key, sender);
        self.terminal_view.osc99_notifications.push((id, shown.key, key));
        let handler_key = shown.key;
        cx.spawn_in(window, async move |workbench, cx| {
            let answer = receiver.await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                // Replaced by an update: the new notification answers from now on.
                if !workbench.terminal_view.osc99_notifications.contains(&(id, handler_key, key)) {
                    return;
                }
                let Some(instance) = workbench.terminal_view.instance_mut(id) else { return };
                let effects = match answer {
                    Ok(Ok(Value::Number(reply))) => match reply.as_u64() {
                        Some(DISABLE) => {
                            workbench.update_setting(ENABLE_NOTIFICATIONS, json!(false));
                            let Some(instance) = workbench.terminal_view.instance_mut(id) else { return };
                            instance.osc99.dismissed(handler_key)
                        }
                        Some(DISMISS) => instance.osc99.dismissed(handler_key),
                        Some(button) => instance.osc99.button(handler_key, button as usize),
                        None => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                // A button closes its notification itself; closing it again does nothing.
                workbench.apply_osc99_effects(id, effects, window, cx);
                workbench.terminal_view.osc99_notifications.retain(|entry| *entry != (id, handler_key, key));
                let Some(instance) = workbench.terminal_view.instance_mut(id) else { return };
                let closed = instance.osc99.closed(handler_key);
                workbench.apply_osc99_effects(id, closed, window, cx);
            });
        })
        .detach();
        if let Some(ms) = shown.auto_close_ms {
            cx.spawn_in(window, async move |workbench, cx| {
                cx.background_executor().timer(Duration::from_millis(ms)).await;
                let _ = workbench.update_in(cx, |workbench, window, cx| {
                    if !workbench.terminal_view.osc99_notifications.contains(&(id, handler_key, key)) {
                        return;
                    }
                    let Some(instance) = workbench.terminal_view.instance_mut(id) else { return };
                    let effects = instance.osc99.auto_closed(handler_key);
                    workbench.apply_osc99_effects(id, effects, window, cx);
                });
            })
            .detach();
        }
    }

    fn osc99_notification_key(&self, id: u32, handler_key: u64) -> Option<u64> {
        self.terminal_view.osc99_notifications.iter().find(|(instance, key, _)| *instance == id && *key == handler_key).map(|(_, _, notification)| *notification)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn ordinary_echo_does_not_drop_or_replay_a_split_osc99(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        workbench.update_in(cx, |workbench, window, cx| {
            let id = workbench.terminal_view.create_detached(80, 10, workbench.terminal_config());
            workbench.terminal_data(id, b"x\x1b]99;i=split;Hello", window, cx);
            assert!(workbench.terminal_view.osc99_notifications.is_empty());
            workbench.terminal_data(id, b" World\x07", window, cx);
            assert_eq!(workbench.terminal_view.osc99_notifications.len(), 1);
            let (_, _, key) = workbench.terminal_view.osc99_notifications[0];
            assert_eq!(workbench.notifications.model.item(key).unwrap().message.raw, "Hello World");
            workbench.terminal_data(id, b"y", window, cx);
            assert_eq!(workbench.terminal_view.osc99_notifications.len(), 1);
            assert_eq!(workbench.terminal_view.osc99_notifications[0].2, key);
        });
    }
}
