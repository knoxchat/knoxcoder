//! Quick access (platform/quickinput/browser/quickAccess.ts): one quick pick whose value prefix picks the
//! provider. `>` is the Command Palette (commandsQuickAccess.ts over pickerQuickAccess.ts), no prefix Quick Open
//! (anythingQuickAccess.ts), `:` and `::` Go to Line/Column and Go to Offset (gotoLineQuickAccess.ts), `?` the
//! providers (helpQuickAccess.ts).

use config::configuration::Overrides;
use gpui::{Context, PromptLevel, Window};
use serde_json::Value;

use super::Workbench;
use super::quick_open::{self, FilePickState};
use super::editor_quick_access;
use super::terminal_quick_access;
use crate::command_palette::{self, CommandsHistory, MenuItem, PaletteEntry};
use crate::commands::Outcome;
use crate::editor::Position;
use crate::editor_history::{EditorHistory, Recent};
use crate::main_thread_quick_open::Owner;
use crate::quick_input::{Button, Entry, Event, Item, Kind, QuickInput};

const COMMANDS_PREFIX: &str = ">";
const HELP_PREFIX: &str = "?";
/// `CommandsHistory.PREF_KEY_CACHE` and `PREF_KEY_COUNTER`, in StorageScope.PROFILE.
const HISTORY_CACHE_KEY: &str = "commandPalette.mru.cache";
const HISTORY_COUNTER_KEY: &str = "commandPalette.mru.counter";

/// The providers' state that outlives a picker.
pub struct QuickAccess {
    /// `MenuId.CommandPalette` of the workbench and the extensions.
    pub menu: Vec<MenuItem>,
    pub(super) history: CommandsHistory,
    pub editor_history: EditorHistory,
    /// The state of the shown Quick Open picker.
    pub files: Option<FilePickState>,
    /// The picker opened with `includeHelp` (the command center's), whose empty filter lists the help picks.
    help_input: Option<i64>,
    /// The editor the shown Go to Line or Go to Symbol picker previews in.
    pub goto_line: Option<goto_line::GotoLineState>,
    pub symbols: Option<goto_symbol::SymbolPickState>,
    pub workspace_symbols: Option<workspace_symbols::WorkspaceSymbolState>,
    /// `$registerNavigateTypeSupport`'s `lastResultId` per provider handle.
    pub workspace_symbol_results: std::collections::HashMap<u64, u64>,
    /// `quickAccess.pick` of Compare Active File With: the picker and the active editor's resource it compares.
    pub compare_with: Option<(i64, crate::diff_editor::Side)>,
    tf_idf: command_palette::CommandsTfIdf,
}

impl Default for QuickAccess {
    fn default() -> Self {
        QuickAccess { menu: command_palette::menu(&[]), history: CommandsHistory::new(command_palette::DEFAULT_HISTORY_LENGTH), editor_history: EditorHistory::default(), files: None, help_input: None, goto_line: None, symbols: None, workspace_symbols: None, workspace_symbol_results: Default::default(), compare_with: None, tf_idf: Default::default() }
    }
}

/// What accepting a pick of the shown picker does, by item handle.
#[derive(Clone, Debug)]
pub enum Accept {
    Command { id: String, label: String },
    File { path: std::path::PathBuf },
    /// A help pick: shows the provider of `prefix`.
    Show { prefix: &'static str, include_help: bool },
    Position(Position),
    /// A `term ` pick: the terminal instance to show.
    Terminal(u32),
    /// An `edt ` pick: the editor and its group.
    Editor { group: u32, model_id: u32 },
    /// A pick of the editor history that is an open editor and no file.
    RecentEditor { group: u32, model_id: u32 },
    Symbol(goto_symbol::SymbolTarget),
    /// A symbol of a custom editor's outline (customEditorOutline.ts).
    OutlineSymbol(super::custom_editor_outline::OutlineSymbolTarget),
    WorkspaceSymbol(workspace_symbols::WorkspaceSymbol),
    /// A `view ` pick.
    View(views::ViewTarget),
    Debug(start_debug::DebugPick),
    Nothing,
}

/// `getHelpPicks`: the help entries with a `commandCenterOrder`, by that order, of the providers the port has
/// (Search for Text, Go to Symbol and Run Task wait for theirs), with `commandCenterLabel`.
const HELP_ENTRIES: [(&str, &str, Provider, Option<&str>); 5] = [
    ("vs/workbench/contrib/search/browser/searchQuickAccess.contribution#anythingQuickAccess", "Go to File", Provider::Files, Some("workbench.action.quickOpen")),
    ("vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#commandsQuickAccess", "Show and Run Commands", Provider::Commands, Some("workbench.action.showCommands")),
    ("vs/workbench/contrib/codeEditor/browser/quickaccess/gotoSymbolQuickAccess#gotoSymbolQuickAccess", "Go to Symbol in Editor", Provider::Symbols, Some("workbench.action.gotoSymbol")),
    ("vs/workbench/contrib/debug/browser/debug.contribution#startDebuggingHelp", "Start Debugging", Provider::Debug, Some("workbench.action.debug.selectandstart")),
    ("vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#more", "More", Provider::Help, None),
];

/// The `helpEntries` of each provider the port has, as the `?` picker lists them: prefix, description, command.
const PROVIDER_HELP: [(&str, &str, &str, Option<&str>); 13] = [
    ("", "vs/workbench/contrib/search/browser/searchQuickAccess.contribution#anythingQuickAccess", "Go to File", Some("workbench.action.quickOpen")),
    (goto_line::GO_TO_LINE_PREFIX, "vs/workbench/contrib/codeEditor/browser/quickaccess/gotoLineQuickAccess#gotoLineQuickAccess", "Go to Line/Column", Some("workbench.action.gotoLine")),
    (goto_line::GO_TO_OFFSET_PREFIX, "vs/workbench/contrib/codeEditor/browser/quickaccess/gotoLineQuickAccess#gotoOffsetQuickAccess", "Go to Offset", Some("workbench.action.gotoOffset")),
    (COMMANDS_PREFIX, "vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#commandsQuickAccess", "Show and Run Commands", Some("workbench.action.showCommands")),
    (goto_symbol::PREFIX, "vs/workbench/contrib/codeEditor/browser/quickaccess/gotoSymbolQuickAccess#gotoSymbolQuickAccess", "Go to Symbol in Editor", Some("workbench.action.gotoSymbol")),
    (goto_symbol::PREFIX_BY_CATEGORY, "vs/workbench/contrib/codeEditor/browser/quickaccess/gotoSymbolQuickAccess#gotoSymbolByCategoryQuickAccess", "Go to Symbol in Editor by Category", None),
    (workspace_symbols::PREFIX, "vs/workbench/contrib/search/browser/searchQuickAccess.contribution#symbolsQuickAccess", "Go to Symbol in Workspace", Some("workbench.action.showAllSymbols")),
    (views::PREFIX, "vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#viewQuickAccess", "Open View", Some("workbench.action.openView")),
    (start_debug::PREFIX, "vs/workbench/contrib/debug/browser/debug.contribution#startDebuggingHelp", "Start Debugging", Some("workbench.action.debug.selectandstart")),
    (terminal_quick_access::TERMINAL_PREFIX, "vs/workbench/contrib/terminalContrib/quickAccess/browser/terminal.quickAccess.contribution#tasksQuickAccessHelp", "Show All Opened Terminals", Some("workbench.action.quickOpenTerm")),
    (editor_quick_access::ACTIVE_GROUP_PREFIX, "vs/workbench/browser/parts/editor/editor.contribution#activeGroupEditorsByMostRecentlyUsedQuickAccess", "Show Editors in Active Group by Most Recently Used", Some("workbench.action.showEditorsInActiveGroup")),
    (editor_quick_access::ALL_PREFIX, "vs/workbench/browser/parts/editor/editor.contribution#allEditorsByAppearanceQuickAccess", "Show All Opened Editors By Appearance", Some("workbench.action.showAllEditors")),
    (editor_quick_access::MRU_PREFIX, "vs/workbench/browser/parts/editor/editor.contribution#allEditorsByMostRecentlyUsedQuickAccess", "Show All Opened Editors By Most Recently Used", Some("workbench.action.showAllEditorsByMostRecentlyUsed")),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Provider {
    Commands,
    Files,
    GotoLine,
    GotoOffset,
    Help,
    Terminal,
    Symbols,
    WorkspaceSymbols,
    Views,
    Debug,
    /// The `edt` providers, by their prefix.
    Editors(&'static str),
}

impl Provider {
    /// `QuickAccessRegistry.getQuickAccessProvider`: the provider whose prefix starts the value.
    pub(super) fn for_value(value: &str) -> Provider {
        // The registry tries the longest prefix first.
        match value {
            _ if value.starts_with(goto_line::GO_TO_OFFSET_PREFIX) => Provider::GotoOffset,
            _ if value.starts_with(goto_line::GO_TO_LINE_PREFIX) => Provider::GotoLine,
            _ if value.starts_with(COMMANDS_PREFIX) => Provider::Commands,
            _ if value.starts_with(HELP_PREFIX) => Provider::Help,
            _ if value.starts_with(terminal_quick_access::TERMINAL_PREFIX) => Provider::Terminal,
            _ if value.starts_with(editor_quick_access::ACTIVE_GROUP_PREFIX) => Provider::Editors(editor_quick_access::ACTIVE_GROUP_PREFIX),
            _ if value.starts_with(editor_quick_access::MRU_PREFIX) => Provider::Editors(editor_quick_access::MRU_PREFIX),
            _ if value.starts_with(editor_quick_access::ALL_PREFIX) => Provider::Editors(editor_quick_access::ALL_PREFIX),
            _ if value.starts_with(goto_symbol::PREFIX) => Provider::Symbols,
            _ if value.starts_with(workspace_symbols::PREFIX) => Provider::WorkspaceSymbols,
            _ if value.starts_with(views::PREFIX) => Provider::Views,
            _ if value.starts_with(start_debug::PREFIX) => Provider::Debug,
            _ => Provider::Files,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Provider::Commands => COMMANDS_PREFIX,
            Provider::Files => "",
            Provider::GotoLine => goto_line::GO_TO_LINE_PREFIX,
            Provider::GotoOffset => goto_line::GO_TO_OFFSET_PREFIX,
            Provider::Help => HELP_PREFIX,
            Provider::Terminal => terminal_quick_access::TERMINAL_PREFIX,
            Provider::Editors(prefix) => prefix,
            Provider::Symbols => goto_symbol::PREFIX,
            Provider::WorkspaceSymbols => workspace_symbols::PREFIX,
            Provider::Views => views::PREFIX,
            Provider::Debug => start_debug::PREFIX,
        }
    }

    fn placeholder(self) -> Option<String> {
        match self {
            Provider::Commands => Some(crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#commandsQuickAccessPlaceholder"), "Type the name of a command to run.").into_owned()),
            Provider::Files => Some(crate::nls::localize_args("vs/workbench/contrib/search/browser/searchQuickAccess.contribution#anythingQuickAccessPlaceholder", quick_open::PLACEHOLDER, &[goto_line::GO_TO_LINE_PREFIX, goto_symbol::PREFIX])),
            Provider::GotoLine | Provider::GotoOffset => Some(crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/quickaccess/gotoLineQuickAccess#gotoLineQuickAccessPlaceholder"), goto_line::PLACEHOLDER).into_owned()),
            Provider::Help => Some(crate::nls::localize_args("vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#helpQuickAccessPlaceholder", "Type '{0}' to get help on the actions you can take from here.", &[HELP_PREFIX])),
            Provider::Terminal => Some(terminal_quick_access::placeholder()),
            Provider::Editors(_) => Some(crate::nls::localize_key(Some("vs/workbench/browser/parts/editor/editor.contribution#editorQuickAccessPlaceholder"), editor_quick_access::PLACEHOLDER).into_owned()),
            Provider::Symbols => Some(crate::nls::localize_key(Some("vs/workbench/contrib/codeEditor/browser/quickaccess/gotoSymbolQuickAccess#gotoSymbolQuickAccessPlaceholder"), goto_symbol::PLACEHOLDER).into_owned()),
            Provider::WorkspaceSymbols => Some(crate::nls::localize_key(Some("vs/workbench/contrib/search/browser/searchQuickAccess.contribution#symbolsQuickAccessPlaceholder"), workspace_symbols::PLACEHOLDER).into_owned()),
            Provider::Views => Some(crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/quickAccess.contribution#viewQuickAccessPlaceholder"), views::PLACEHOLDER).into_owned()),
            Provider::Debug => Some(start_debug::placeholder()),
        }
    }
}

impl Workbench {
    pub(super) fn register_quick_access_commands(&mut self) {
        self.commands.register("workbench.action.quickOpenTerm", |workbench, _, window, cx| {
            workbench.show_quick_access(terminal_quick_access::TERMINAL_PREFIX, false, false, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.showCommands", |workbench, _, window, cx| {
            workbench.show_quick_access(COMMANDS_PREFIX, false, false, window, cx);
            Outcome::done()
        });
        // quickAccessActions.ts: a string argument is the value to show, kept as given.
        self.commands.register("workbench.action.quickOpen", |workbench, args, window, cx| {
            match args.first().and_then(Value::as_str) {
                Some(prefix) => workbench.show_quick_access(prefix, true, false, window, cx),
                None => workbench.show_quick_access("", false, false, window, cx),
            }
            Outcome::done()
        });
        // `QuickAccessAction` with AI features off: Quick Open with the help picks, the command center's click.
        self.commands.register("workbench.action.quickOpenWithModes", |workbench, _, window, cx| {
            workbench.show_quick_access("", true, true, window, cx);
            Outcome::done()
        });
        // quickAccessActions.ts: Quick Open with the second pick active, so Enter opens the previous editor.
        self.commands.register("workbench.action.quickOpenPreviousEditor", |workbench, _, window, cx| {
            workbench.show_quick_access_activating("", false, false, crate::quick_input::ItemActivation::Second, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.gotoLine", |workbench, _, window, cx| {
            workbench.show_quick_access(goto_line::GO_TO_LINE_PREFIX, false, false, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.gotoSymbol", |workbench, _, window, cx| {
            workbench.show_quick_access_activating(goto_symbol::PREFIX, false, false, crate::quick_input::ItemActivation::None, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.showAllSymbols", |workbench, _, window, cx| {
            workbench.show_quick_access(workspace_symbols::PREFIX, false, false, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.gotoOffset", |workbench, _, window, cx| {
            workbench.show_quick_access(goto_line::GO_TO_OFFSET_PREFIX, false, false, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.openView", |workbench, _, window, cx| {
            workbench.show_quick_access(views::PREFIX, false, false, window, cx);
            Outcome::done()
        });
        // viewQuickAccess.ts `QuickAccessViewPickerAction` (Ctrl+Q): `quickNavigateConfiguration` with its keys and
        // `ItemActivation.FIRST`, so the picker shows without its input box unless one was showing.
        self.commands.register("workbench.action.quickOpenView", |workbench, _, window, cx| {
            workbench.show_quick_access_navigating(views::PREFIX, "workbench.action.quickOpenView", crate::quick_input::ItemActivation::First, window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.clearCommandHistory", |workbench, _, window, cx| workbench.clear_command_history(window, cx));
    }

    /// `CommandsHistory.load` from the profile storage.
    pub(super) fn load_command_history(&mut self) {
        let limit = self.configured_command_history_length();
        let storage = self.profile_storage.lock().unwrap();
        self.quick_access.history = CommandsHistory::load(storage.get(HISTORY_CACHE_KEY), storage.get(HISTORY_COUNTER_KEY), limit);
    }

    /// `CommandsHistory.saveState`. Upstream saves on shutdown only; the port saves on each change, since its
    /// storage writes synchronously and the app can exit without a shutdown phase.
    fn save_command_history(&self) {
        let (cache, counter) = self.quick_access.history.serialize();
        let mut storage = self.profile_storage.lock().unwrap();
        storage.set(HISTORY_CACHE_KEY, cache);
        storage.set(HISTORY_COUNTER_KEY, counter);
    }

    /// `getConfiguredCommandHistoryLength`: `workbench.commandPalette.history`, 0 keeps no history.
    fn configured_command_history_length(&self) -> usize {
        let value = self.settings.lock().unwrap().get_value(Some("workbench.commandPalette.history"), &Overrides::default());
        value.and_then(|value| value.as_u64()).map_or(command_palette::DEFAULT_HISTORY_LENGTH, |length| length as usize)
    }

    pub(super) fn show_quick_access(&mut self, value: &str, preserve_value: bool, include_help: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.show_quick_access_activating(value, preserve_value, include_help, crate::quick_input::ItemActivation::First, window, cx);
    }

    /// `quickAccess.show(prefix, { quickNavigateConfiguration: { keybindings }, itemActivation })` with `command`'s
    /// one-chord keybindings: releasing one of their modifiers accepts the active item, and the input is hidden when
    /// no picker was showing (quickAccess.ts `hideInput`). A visible picker of the same provider is kept as it is.
    pub(super) fn show_quick_access_navigating(&mut self, value: &str, command: &str, item_activation: crate::quick_input::ItemActivation, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.quick_inputs.current().filter(|input| matches!(self.quick_inputs.owner(input.id), Some(Owner::QuickAccess(_)))).map(|input| input.id);
        self.show_quick_access_activating(value, false, false, item_activation, window, cx);
        let keys = self.quick_navigate_keys(command);
        let Some(input) = self.quick_inputs.current_mut().filter(|input| Some(input.id) != visible) else { return };
        input.quick_navigate = keys;
        input.held_modifiers = window.modifiers();
        input.hide_input = visible.is_none();
        self.flush_quick_input_events(window, cx);
    }

    /// `keybindingService.lookupKeybindings(command)` as a quick navigation takes them: the one-chord ones.
    pub(super) fn quick_navigate_keys(&self, command: &str) -> Vec<crate::keybindings::Chord> {
        self.keybindings.resolver.lookup_keybindings(command).into_iter().filter(|item| item.keybinding.len() == 1).map(|item| item.keybinding[0]).collect()
    }

    /// `QuickAccessController.show`: reuses a visible picker of the same provider, else fills a new one, its first
    /// items activated as `item_activation` says.
    pub(super) fn show_quick_access_activating(&mut self, value: &str, preserve_value: bool, include_help: bool, item_activation: crate::quick_input::ItemActivation, window: &mut Window, cx: &mut Context<Self>) {
        // `updateConfiguration`: the configured length applies from the next pick list on.
        let limit = self.configured_command_history_length();
        self.quick_access.history.set_limit(limit);
        let provider = Provider::for_value(value);
        let mut value = value.to_owned();
        let visible = self.quick_inputs.current().filter(|input| matches!(self.quick_inputs.owner(input.id), Some(Owner::QuickAccess(_)))).map(|input| input.id);
        if let Some(id) = visible {
            let input = self.quick_inputs.get_mut(id).expect("the visible input");
            if Provider::for_value(&input.input_box.value) == provider {
                if value != provider.prefix() && !preserve_value {
                    input.set_value(value);
                }
                adjust_value_selection(input, provider, preserve_value);
                self.flush_quick_input_events(window, cx);
                return;
            }
            // Another provider's filter carries over under the new prefix.
            let filter = &input.input_box.value[Provider::for_value(&input.input_box.value).prefix().len()..];
            if !preserve_value && !filter.is_empty() {
                value = format!("{}{filter}", provider.prefix());
            }
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.input_box.value = value;
        adjust_value_selection(&mut input, provider, preserve_value);
        input.placeholder = provider.placeholder();
        // pickerQuickAccess.ts: the provider filters and sorts, the list does not.
        input.match_on_label = false;
        input.match_on_description = false;
        input.match_on_detail = false;
        input.sort_by_label = false;
        input.item_activation = item_activation;
        // Showing it hides the visible picker, whose Hide event then drops it.
        let id = self.quick_inputs.add(input, Owner::QuickAccess(Vec::new()));
        self.quick_access.help_input = include_help.then_some(id);
        self.show_quick_input(id, window, cx);
        self.update_quick_access_picks(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    /// `updatePickerItems`: the provider of the value fills the picker.
    pub(super) fn update_quick_access_picks(&mut self, id: i64, window: &Window, cx: &mut Context<Self>) {
        let Some(input) = self.quick_inputs.get(id) else { return };
        let value = input.input_box.value.clone();
        let provider = Provider::for_value(&value);
        let filter = value[provider.prefix().len()..].trim().to_owned();
        if !matches!(provider, Provider::GotoLine | Provider::GotoOffset | Provider::Symbols) {
            self.dispose_goto_line(cx);
        }
        if provider != Provider::Symbols {
            self.quick_access.symbols = None;
        }
        if provider != Provider::WorkspaceSymbols {
            self.quick_access.workspace_symbols = None;
        }
        let picks = match provider {
            // helpQuickAccess.ts: the exact prefix of another provider after `?` shows that provider.
            Provider::Help if Provider::for_value(&filter) != Provider::Files => {
                let prefix = Provider::for_value(&filter).prefix();
                cx.defer_in(window, move |workbench, window, cx| workbench.show_quick_access(prefix, true, false, window, cx));
                None
            }
            Provider::Help => {
                let (entries, accepts) = self.provider_help_picks(&filter, window);
                Some((entries, accepts, false))
            }
            Provider::Commands => {
                let (entries, accepts) = self.command_picks(&filter, window);
                Some((entries, accepts, false))
            }
            Provider::Files => self.file_picks(id, &filter, window, cx),
            Provider::Terminal => {
                let (entries, accepts) = self.terminal_picks(&filter);
                Some((entries, accepts, false))
            }
            Provider::Editors(prefix) => {
                let (entries, accepts) = self.editor_picks(prefix, &filter);
                Some((entries, accepts, false))
            }
            Provider::Symbols => self.symbol_picks(id, &value, window, cx),
            Provider::WorkspaceSymbols => self.workspace_symbol_picks(id, &value, window, cx),
            Provider::Views => {
                let (entries, accepts) = self.view_picks(&filter);
                Some((entries, accepts, false))
            }
            Provider::Debug => {
                let (entries, accepts) = self.debug_picks(&filter);
                Some((entries, accepts, false))
            }
            Provider::GotoLine | Provider::GotoOffset => Some((Vec::new(), self.goto_line_picks(id, &value, cx), false)),
        };
        let input = self.quick_inputs.get_mut(id).expect("checked above");
        input.placeholder = provider.placeholder();
        input.can_accept_in_background = provider != Provider::Commands;
        let Some((entries, accepts, busy)) = picks else { return };
        input.busy = busy;
        // The Go to Line provider sets its one pick and its buttons itself; an empty pending list leaves an empty
        // picker alone, so `ItemActivation::None` applies to the resolved picks.
        if !matches!(provider, Provider::GotoLine | Provider::GotoOffset) && !(busy && entries.is_empty() && input.rows.is_empty()) {
            input.set_items(entries);
        }
        if let Some(Owner::QuickAccess(picks)) = self.quick_inputs.owner_mut(id) {
            *picks = accepts;
        }
    }

    /// `getHelpPicks` for the picker `id`: each entry with its command's keybinding; the Go to File pick shows Quick
    /// Open without them.
    pub(super) fn help_picks(&self, id: i64, entries: &mut Vec<Entry>, accepts: &mut Vec<Accept>, window: &Window) {
        if self.quick_access.help_input != Some(id) {
            return;
        }
        let context = self.key_context(window);
        for (key, label, provider, command) in HELP_ENTRIES {
            let keybinding = command.and_then(|command| self.keybindings.resolver.lookup_primary_keybinding(command, &context));
            entries.push(Entry::Item(Item {
                handle: accepts.len() as i64,
                label: crate::nls::localize_key(Some(key), label).into_owned(),
                description: Some(provider.prefix().into()).filter(|prefix: &String| !prefix.is_empty()),
                keybinding: keybinding.map(|item| item.keybinding.iter().map(|chord| chord.key_caps()).collect()).unwrap_or_default(),
                ..Item::default()
            }));
            accepts.push(Accept::Show { prefix: provider.prefix(), include_help: provider != Provider::Files });
        }
    }

    /// `HelpQuickAccessProvider.getQuickAccessProviders`: the help entries by prefix, each labelled with its prefix
    /// (`…` for Quick Open's empty one) and showing that provider on accept. The list filters on the label.
    fn provider_help_picks(&self, filter: &str, window: &Window) -> (Vec<Entry>, Vec<Accept>) {
        let context = self.key_context(window);
        let mut providers = PROVIDER_HELP.to_vec();
        providers.sort_by(|a, b| command_palette::locale_compare(a.0, b.0));
        let (mut entries, mut accepts) = (Vec::new(), Vec::new());
        for (prefix, key, description, command) in providers {
            let label = if prefix.is_empty() { "\u{2026}" } else { prefix };
            if !label.contains(filter) {
                continue;
            }
            let keybinding = command.and_then(|command| self.keybindings.resolver.lookup_primary_keybinding(command, &context));
            entries.push(Entry::Item(Item {
                handle: accepts.len() as i64,
                label: label.into(),
                description: Some(crate::nls::localize_key(Some(key), description).into_owned()),
                keybinding: keybinding.map(|item| item.keybinding.iter().map(|chord| chord.key_caps()).collect()).unwrap_or_default(),
                ..Item::default()
            }));
            accepts.push(Accept::Show { prefix, include_help: false });
        }
        (entries, accepts)
    }

    /// `AbstractCommandsQuickAccessProvider._getPicks` and `toCommandPick`, with "No matching commands" for an empty result.
    fn command_picks(&mut self, filter: &str, window: &Window) -> (Vec<Entry>, Vec<Accept>) {
        let context = self.key_context(window);
        let mut commands = match self.editors.active() {
            Some(_) => command_palette::editor_action_picks(&context),
            None => Vec::new(),
        };
        commands.extend(command_palette::enabled_commands(&self.quick_access.menu, &context, &self.commands));
        let mut entries = Vec::new();
        let mut accepts = Vec::new();
        for entry in command_palette::command_picks(&commands, filter, &self.quick_access.history, &mut self.quick_access.tf_idf) {
            let pick = match entry {
                PaletteEntry::Separator(label) => {
                    entries.push(Entry::Separator(Some(label)));
                    continue;
                }
                PaletteEntry::Pick(pick) => pick,
            };
            let keybinding = self.keybindings.resolver.lookup_primary_keybinding(&pick.id, &context);
            let mut buttons = vec![Button { handle: 0, codicon: Some("gear".into()), tooltip: Some(crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#configure keybinding"), "Configure Keybinding").into_owned()), ..Button::default() }];
            if pick.recently_used {
                buttons.push(Button { handle: 1, codicon: Some("close".into()), tooltip: Some(crate::nls::localize_key(Some("vs/platform/quickinput/browser/commandsQuickAccess#removeFromRecentlyUsed"), "Remove from Recently Used").into_owned()), ..Button::default() });
            }
            entries.push(Entry::Item(Item {
                handle: accepts.len() as i64,
                label: pick.label.clone(),
                description: pick.description,
                buttons,
                keybinding: keybinding.map(|item| item.keybinding.iter().map(|chord| chord.key_caps()).collect()).unwrap_or_default(),
                label_highlights: pick.label_highlights,
                detail: pick.detail,
                detail_highlights: pick.detail_highlights,
                tooltip: pick.tooltip,
                ..Item::default()
            }));
            accepts.push(Accept::Command { id: pick.id, label: pick.label });
        }
        if accepts.is_empty() && !filter.is_empty() {
            entries = vec![Entry::Item(Item { handle: 0, label: crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#noCommandResults"), "No matching commands").into_owned(), ..Item::default() })];
            accepts = vec![Accept::Nothing];
        }
        (entries, accepts)
    }

    /// The picker's listeners: the provider follows the value, accept runs the pick, the close button forgets it.
    pub fn quick_access_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::ChangeValue(_) => self.update_quick_access_picks(id, window, cx),
            Event::Accept(in_background) => {
                let Some(input) = self.quick_inputs.get(id) else { return };
                let Some(&handle) = input.selected_handles().first() else { return };
                let Some(Owner::QuickAccess(picks)) = self.quick_inputs.owner(id) else { return };
                let accept = picks[handle as usize].clone();
                // The "No matching commands" pick has no `accept`: the picker stays.
                if matches!(accept, Accept::Nothing) {
                    return;
                }
                let compare_with = self.quick_access.compare_with.take_if(|(input, _)| *input == id).map(|(_, active)| active);
                if !in_background || compare_with.is_some() {
                    self.hide_quick_input_by_id(id, window, cx);
                }
                match (compare_with, accept) {
                    (Some(active), Accept::File { path }) => self.compare_resources(active, super::file_compare::file_side(path), None, window, cx),
                    (Some(_), _) => {}
                    (None, accept) => self.accept_quick_access_pick(accept, in_background, window, cx),
                }
            }
            Event::TriggerItemButton(handle, button, _) if matches!(self.quick_access_pick(id, handle), Some(Accept::File { .. })) => {
                let Some(Accept::File { path, .. }) = self.quick_access_pick(id, handle) else { return };
                if button == 0 {
                    // `forceOpenSideBySide`: SIDE_GROUP, then `TriggerAction.CLOSE_PICKER`.
                    self.hide_quick_input_by_id(id, window, cx);
                    self.activate_column(&Value::from(super::webview_panels::SIDE_GROUP), Some(("file", &path)));
                    self.open_file_pick(path, false, window, cx);
                    return;
                }
                // `TriggerAction.REMOVE_ITEM` of "Remove from Recently Opened".
                self.remove_from_editor_history(&Recent::File(path));
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.remove_item(handle);
                }
            }
            Event::TriggerItemButton(handle, button, _) if matches!(self.quick_access_pick(id, handle), Some(Accept::RecentEditor { .. })) => {
                let Some(Accept::RecentEditor { group, model_id }) = self.quick_access_pick(id, handle) else { return };
                if button == 0 {
                    self.hide_quick_input_by_id(id, window, cx);
                    self.accept_editor_pick(group, model_id, false, window, cx);
                    drop(self.execute_command("workbench.action.splitEditor", Vec::new(), window, cx));
                    return;
                }
                let editor = self.editors.group_tabs(group).0.iter().find(|editor| editor.model_id == model_id);
                if let Some(entry) = editor.map(|editor| Recent::Editor { scheme: editor.document().scheme.clone(), path: editor.document().path.clone() }) {
                    self.remove_from_editor_history(&entry);
                }
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.remove_item(handle);
                }
            }
            Event::TriggerItemButton(handle, _, _) if matches!(self.quick_access_pick(id, handle), Some(Accept::Symbol(_))) => {
                let Some(Accept::Symbol(target)) = self.quick_access_pick(id, handle) else { return };
                self.hide_quick_input_by_id(id, window, cx);
                self.go_to_symbol(&target, false, true, window, cx);
            }
            Event::TriggerItemButton(handle, _, _) if matches!(self.quick_access_pick(id, handle), Some(Accept::Editor { .. })) => {
                let Some(Accept::Editor { group, model_id }) = self.quick_access_pick(id, handle) else { return };
                // `TriggerAction.REMOVE_ITEM` once the editor closed.
                if self.trigger_editor_pick_close(group, model_id, window, cx)
                    && let Some(input) = self.quick_inputs.get_mut(id)
                {
                    input.remove_item(handle);
                }
            }
            Event::TriggerItemButton(handle, _, _) if matches!(self.quick_access_pick(id, handle), Some(Accept::Debug(_))) => {
                let Some(Accept::Debug(pick)) = self.quick_access_pick(id, handle) else { return };
                self.hide_quick_input_by_id(id, window, cx);
                self.trigger_debug_pick(pick, window, cx);
            }
            Event::TriggerItemButton(handle, button, _) if matches!(self.quick_access_pick(id, handle), Some(Accept::Terminal(_))) => {
                let Some(Accept::Terminal(terminal)) = self.quick_access_pick(id, handle) else { return };
                if self.trigger_terminal_pick_button(terminal, button, window, cx)
                    && let Some(input) = self.quick_inputs.get_mut(id)
                {
                    input.remove_item(handle);
                }
            }
            Event::TriggerItemButton(handle, button, _) => {
                let Some(Accept::Command { id: command, .. }) = self.quick_access_pick(id, handle) else { return };
                if button == 0 {
                    // commandsQuickAccess.ts: the Keyboard Shortcuts editor at `createKeybindingCommandQuery(commandId, commandWhen)`.
                    self.hide_quick_input_by_id(id, window, cx);
                    let when = self.quick_access.menu.iter().find(|item| item.id == command).and_then(|item| item.precondition.as_ref()).map(|when| format!(" +when:{}", when.serialize()));
                    let query = format!("@command:{command}{}", when.unwrap_or_default());
                    let outcome = self.execute_command(super::keybindings_editor_view::OPEN_COMMAND, vec![Value::String(query)], window, cx);
                    show_failure(crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferences.contribution#openGlobalKeybindings"), "Open Keyboard Shortcuts").into_owned(), outcome, window, cx);
                    return;
                }
                self.quick_access.history.remove(&command);
                self.save_command_history();
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.remove_item(handle);
                }
            }
            Event::TriggerButton(goto_line::OFFSET_BUTTON, checked) if matches!(self.quick_inputs.get(id).map(|input| Provider::for_value(&input.input_box.value)), Some(Provider::GotoLine | Provider::GotoOffset)) => {
                self.toggle_zero_based_offset(checked);
                self.update_quick_access_picks(id, window, cx);
            }
            Event::Hide => {
                self.quick_access.compare_with.take_if(|(input, _)| *input == id);
                self.dispose_goto_line(cx);
                self.quick_access.symbols = None;
                self.quick_inputs.remove(id);
                if self.quick_access.files.as_ref().is_some_and(|state| state.input == id) {
                    self.quick_access.files = None;
                }
            }
            Event::ChangeActive(handles) => {
                if let Some(Accept::Symbol(target)) = handles.first().and_then(|handle| self.quick_access_pick(id, *handle)) {
                    self.preview_symbol(&target, cx);
                }
            }
            Event::ChangeSelection(_) | Event::TriggerButton(..) | Event::Custom => {}
        }
    }

    fn quick_access_pick(&self, id: i64, handle: i64) -> Option<Accept> {
        let Some(Owner::QuickAccess(picks)) = self.quick_inputs.owner(id) else { return None };
        picks.get(handle as usize).cloned()
    }

    /// The command pick's `accept`: remembered in the history, then run; an error shows in a dialog.
    fn accept_quick_access_pick(&mut self, accept: Accept, in_background: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (id, label) = match accept {
            Accept::Command { id, label } => (id, label),
            Accept::File { path, .. } => return self.open_file_pick(path, in_background, window, cx),
            Accept::Show { prefix, include_help } => return self.show_quick_access(prefix, true, include_help, window, cx),
            Accept::Position(position) => return self.go_to_location(position, in_background, false, window, cx),
            Accept::Terminal(terminal) => return self.accept_terminal_pick(terminal, in_background, window, cx),
            Accept::Editor { group, model_id } | Accept::RecentEditor { group, model_id } => return self.accept_editor_pick(group, model_id, in_background, window, cx),
            Accept::Symbol(target) => return self.go_to_symbol(&target, in_background, false, window, cx),
            // `outline.reveal(element.element, {}, false, false)`.
            Accept::OutlineSymbol(target) => return self.reveal_custom_outline_symbol(&target, false, false, window, cx),
            Accept::WorkspaceSymbol(symbol) => return self.open_workspace_symbol(symbol, in_background, window, cx),
            Accept::View(target) => return self.accept_view_pick(target, window, cx),
            Accept::Debug(pick) => return self.accept_debug_pick(pick, window, cx),
            Accept::Nothing => return,
        };
        self.quick_access.history.push(&id);
        self.save_command_history();
        let outcome = self.execute_command(&id, Vec::new(), window, cx);
        show_failure(label, outcome, window, cx);
    }

    /// `ClearCommandHistoryAction`: asks first, then empties the history.
    fn clear_command_history(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let answer = crate::dialog::show_message_box(
            window,
            crate::dialog::InTests::Confirm,
            PromptLevel::Warning,
            &crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#confirmClearMessage"), "Do you want to clear the history of recently used commands?"),
            Some(&crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#confirmClearDetail"), "This action is irreversible!")),
            &[&crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/workbench/contrib/quickaccess/browser/commandsQuickAccess#clearButtonLabel"), "&&Clear")), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")],
            None,
            cx,
        );
        cx.spawn_in(window, async move |workbench, cx| {
            if matches!(answer.await, Ok((0, _))) {
                let _ = workbench.update(cx, |workbench, _| {
                    workbench.quick_access.history.clear();
                    workbench.save_command_history();
                });
            }
        })
        .detach();
        Outcome::done()
    }
}

/// The Quick Open picker's `contextKey`, `inFilesPicker`, holds while its provider fills it.
pub fn is_files_picker(value: &str) -> bool {
    Provider::for_value(value) == Provider::Files
}

pub fn is_views_picker(value: &str) -> bool {
    Provider::for_value(value) == Provider::Views
}

/// The `edt` providers' `contextKey`, `inEditorsPicker`.
pub fn is_editors_picker(value: &str) -> bool {
    matches!(Provider::for_value(value), Provider::Editors(_))
}

/// `adjustValueSelection`: the caret at the end when the value is kept, else everything after the prefix selected.
fn adjust_value_selection(input: &mut QuickInput, provider: Provider, preserve_value: bool) {
    let end = input.input_box.value.chars().count();
    let start = if preserve_value { end } else { provider.prefix().chars().count() };
    input.set_value_selection(Some((start, end)));
}

/// Shows the error the command ends with, now or once it finishes.
pub(super) fn show_failure(label: String, outcome: Outcome, window: &mut Window, cx: &mut Context<Workbench>) {
    let pending = match outcome {
        Outcome::Ready(Ok(_)) => return,
        Outcome::Ready(Err(error)) => {
            show_command_error(&label, &error, window, cx);
            return;
        }
        Outcome::Pending(pending) => pending,
    };
    cx.spawn_in(window, async move |_, cx| {
        if let Ok(Err(error)) = pending.await {
            let _ = cx.update(|window, cx| show_command_error(&label, &error, window, cx));
        }
    })
    .detach();
}

/// `dialogService.error(localize('canNotRun', ...), toErrorMessage(error))`.
fn show_command_error(label: &str, error: &Value, window: &mut Window, cx: &mut gpui::App) {
    let message = crate::nls::localize_args("vs/platform/quickinput/browser/commandsQuickAccess#canNotRun", "Command '{0}' resulted in an error", &[label]);
    let detail = error["message"].as_str().unwrap_or_default().to_owned();
    // The only button closes the dialog, so the answer is not needed.
    drop(crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Critical, &message, Some(&detail), &[&crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK"))], None, cx));
}

mod goto_line;
pub(super) mod goto_symbol;
pub(super) mod start_debug;
mod views;
pub(in crate::workbench) mod workspace_symbols;

#[cfg(test)]
mod tests;
