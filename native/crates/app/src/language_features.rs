//! The providers extensions register through `MainThreadLanguageFeatures` (mainThreadLanguageFeatures.ts) and the
//! registry that orders them for a model (languageFeatureRegistry.ts, languageSelector.ts).

use serde_json::Value;

#[cfg(test)]
mod tests;

/// One `$register*` call decoded once by `register`, its fields named as in extHost.protocol.ts
/// `MainThreadLanguageFeaturesShape`. A field the method does not carry keeps its default.
#[derive(Default)]
pub struct Registration {
    pub handle: u64,
    pub method: String,
    /// The document selector; null for `$registerNavigateTypeSupport`, which has none.
    pub selector: Value,
    /// The method's DTO after the selector: the metadata of code actions, paste, drop and signature help, the
    /// legend of semantic tokens, the status of `$setLanguageStatus`.
    pub metadata: Value,
    /// `supportsResolve`, `supportsResolveDetails` (completions), `supportsResolveInitialValues` (rename).
    pub supports_resolve: bool,
    pub event_handle: Option<u64>,
    /// `ExtensionIdentifier.value`, or the plain string of inline completions.
    pub extension_id: String,
    /// `displayName` of a formatter or a document symbol provider.
    pub display_name: Option<String>,
    /// Completion trigger characters, or the `autoFormatTriggerCharacters` of on-type formatting.
    pub trigger_characters: Vec<String>,
    /// `supportRanges` of `$registerRangeFormattingSupport`.
    pub supports_ranges: bool,
    /// `groupId` and `debounceDelayMs` of `$registerInlineCompletionsSupport`.
    pub group_id: Option<String>,
    pub debounce_delay_ms: Option<u64>,
    time: u64,
}

impl Registration {
    /// Reads `args` at the positions extHost.protocol.ts gives `method`.
    fn decode(method: &str, handle: u64, args: &[Value]) -> Self {
        let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
        let flag = |index: usize| args.get(index) == Some(&Value::Bool(true));
        let number = |index: usize| args.get(index).and_then(Value::as_u64);
        let string = |index: usize| args.get(index).and_then(Value::as_str).map(str::to_owned);
        let extension_id = |index: usize| args.get(index).and_then(|id| id["value"].as_str().or(id.as_str())).unwrap_or_default().to_owned();
        let strings = |index: usize| args.get(index).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        let mut registration = Registration { handle, method: method.to_owned(), selector: arg(1), ..Registration::default() };
        match method {
            "$registerNavigateTypeSupport" => {
                registration.selector = Value::Null;
                registration.supports_resolve = flag(1);
            }
            "$registerCompletionsProvider" => {
                registration.trigger_characters = strings(2);
                registration.supports_resolve = flag(3);
            }
            "$registerCodeActionSupport" => {
                registration.metadata = arg(2);
                registration.supports_resolve = flag(5);
            }
            "$registerPasteEditProvider" | "$registerDocumentOnDropEditProvider" | "$registerSignatureHelpProvider" | "$setLanguageStatus" => registration.metadata = arg(2),
            "$registerDocumentSemanticTokensProvider" | "$registerDocumentRangeSemanticTokensProvider" => {
                registration.metadata = arg(2);
                registration.event_handle = number(3);
            }
            "$registerDocumentFormattingSupport" | "$registerRangeFormattingSupport" => {
                registration.extension_id = extension_id(2);
                registration.display_name = string(3);
                registration.supports_ranges = method == "$registerRangeFormattingSupport" && flag(4);
            }
            "$registerOnTypeFormattingSupport" => {
                registration.trigger_characters = strings(2);
                registration.extension_id = extension_id(3);
            }
            "$registerRenameSupport" | "$registerDocumentLinkProvider" => registration.supports_resolve = flag(2),
            "$registerInlayHintsProvider" => {
                registration.supports_resolve = flag(2);
                registration.event_handle = number(3);
            }
            "$registerCodeLensSupport" => registration.event_handle = number(2),
            "$registerFoldingRangeProvider" => {
                registration.extension_id = extension_id(2);
                registration.event_handle = number(3);
            }
            "$registerDocumentSymbolProvider" => registration.display_name = string(2),
            "$registerInlineCompletionsSupport" => {
                registration.extension_id = extension_id(3);
                registration.group_id = string(5);
                registration.debounce_delay_ms = number(8);
            }
            _ => {}
        }
        registration
    }
}

#[derive(Default)]
pub struct LanguageFeatures {
    registrations: Vec<Registration>,
    clock: u64,
}

/// The model a registry orders providers for: `ITextModel.uri` as `UriComponents`, its language and whether it
/// is synchronized with the extension host (`shouldSynchronizeModel`).
pub struct Candidate<'a> {
    pub uri: &'a Value,
    pub language: &'a str,
}

impl LanguageFeatures {
    pub fn register(&mut self, method: &str, args: Vec<Value>) {
        let Some(handle) = args.first().and_then(Value::as_u64) else { return };
        self.clock += 1;
        self.registrations.push(Registration { time: self.clock, ..Registration::decode(method, handle, &args) });
    }

    /// Drops the providers of an extension host that stops.
    pub fn retain_native(&mut self) {
        self.registrations.retain(|registration| crate::native_providers::is_native(registration.handle));
    }

    /// Removes the registration of `handle`; answers its method.
    pub fn unregister(&mut self, handle: u64) -> Option<String> {
        let index = self.registrations.iter().position(|registration| registration.handle == handle)?;
        Some(self.registrations.remove(index).method)
    }

    pub fn registration(&self, handle: u64) -> Option<&Registration> {
        self.registrations.iter().find(|registration| registration.handle == handle)
    }

    /// The providers registered with `method` in registration order, for registries without a selector
    /// (`WorkspaceSymbolProviderRegistry`).
    pub fn all<'a>(&'a self, method: &'a str) -> impl Iterator<Item = &'a Registration> {
        self.registrations.iter().filter(move |registration| registration.method == method)
    }

    /// `LanguageFeatureRegistry.ordered`: the providers registered with `method` whose selector matches, best score
    /// first, then extension providers before built-in ones, then the newest; an exclusive selector that matches
    /// takes the model alone.
    pub fn ordered(&self, method: &str, candidate: &Candidate) -> Vec<&Registration> {
        self.scored(method, candidate, false).into_iter().map(|(_, registration)| registration).collect()
    }

    /// `ordered(model, true)`: `ordered` with every exclusive selector left out, for a provider that asks the
    /// others.
    pub fn ordered_recursive(&self, method: &str, candidate: &Candidate) -> Vec<&Registration> {
        self.scored(method, candidate, true).into_iter().map(|(_, registration)| registration).collect()
    }

    /// `orderedGroups`: `ordered` split into runs of equal score.
    pub fn ordered_groups(&self, method: &str, candidate: &Candidate) -> Vec<Vec<&Registration>> {
        let mut groups: Vec<(u32, Vec<&Registration>)> = Vec::new();
        for (value, registration) in self.scored(method, candidate, false) {
            match groups.last_mut() {
                Some((last, group)) if *last == value => group.push(registration),
                _ => groups.push((value, vec![registration])),
            }
        }
        groups.into_iter().map(|(_, group)| group).collect()
    }

    fn scored(&self, method: &str, candidate: &Candidate, skip_exclusive: bool) -> Vec<(u32, &Registration)> {
        // `_matchScore` scores with `shouldSynchronizeModel`. The Welcome page and the Editor Playground are no model
        // of the host (`host_sync.rs` `is_entry`), so only a provider with `hasAccessToAllModels` matches them: an
        // extension's would fail with "Unable to retrieve document".
        let synchronized = candidate.uri["scheme"] != crate::workbench::welcome_page::WALKTHROUGH_SCHEME;
        let mut scored: Vec<(u32, &Registration)> = Vec::new();
        for registration in self.registrations.iter().filter(|registration| registration.method == method) {
            let value = score(&registration.selector, candidate.uri, candidate.language, synchronized);
            if value > 0 && is_exclusive(&registration.selector) {
                if skip_exclusive {
                    continue;
                }
                return vec![(value, registration)];
            }
            if value > 0 {
                scored.push((value, registration));
            }
        }
        scored.sort_by(|(a_score, a), (b_score, b)| {
            b_score.cmp(a_score).then(is_builtin(&a.selector).cmp(&is_builtin(&b.selector))).then(b.time.cmp(&a.time))
        });
        scored
    }
}

/// languageSelector.ts `score` without notebooks: the port opens no notebook documents, so a filter with a
/// `notebookType` never matches.
pub fn score(selector: &Value, uri: &Value, language: &str, is_synchronized: bool) -> u32 {
    match selector {
        Value::Array(filters) => {
            let mut best = 0;
            for filter in filters {
                let value = score(filter, uri, language, is_synchronized);
                if value == 10 {
                    return value;
                }
                best = best.max(value);
            }
            best
        }
        Value::String(_) if !is_synchronized => 0,
        Value::String(selector) if selector == "*" => 5,
        Value::String(selector) if selector == language => 10,
        Value::String(_) => 0,
        Value::Object(filter) => {
            if !is_synchronized && filter.get("hasAccessToAllModels") != Some(&Value::Bool(true)) {
                return 0;
            }
            let mut value = 0;
            if let Some(scheme) = filter.get("scheme").and_then(Value::as_str).filter(|scheme| !scheme.is_empty()) {
                value = match scheme {
                    _ if scheme == uri["scheme"] => 10,
                    "*" => 5,
                    _ => return 0,
                };
            }
            if let Some(filter_language) = filter.get("language").and_then(Value::as_str).filter(|language| !language.is_empty()) {
                value = match filter_language {
                    _ if filter_language == language => 10,
                    "*" => value.max(5),
                    _ => return 0,
                };
            }
            if filter.get("notebookType").and_then(Value::as_str).is_some_and(|notebook_type| !notebook_type.is_empty()) {
                return 0;
            }
            if let Some(pattern) = filter.get("pattern").filter(|pattern| pattern.is_object() || pattern.as_str().is_some_and(|pattern| !pattern.is_empty())) {
                if !matches_pattern(pattern, &crate::uri::json_fs_path(uri)) {
                    return 0;
                }
                value = 10;
            }
            value
        }
        _ => 0,
    }
}

/// glob.ts `match` of a pattern string or an `IRelativePattern` against a file system path.
fn matches_pattern(pattern: &Value, path: &str) -> bool {
    let options = files::glob::Options::default();
    if let Some(pattern) = pattern.as_str() {
        return pattern == path || files::glob::match_pattern(pattern, path, options);
    }
    let base = pattern["baseUri"].as_object().map(|_| crate::uri::json_fs_path(&pattern["baseUri"])).or_else(|| pattern["base"].as_str().map(String::from)).unwrap_or_default();
    let base = base.trim_end_matches(std::path::is_separator);
    let Some(relative) = path.strip_prefix(base).and_then(|rest| rest.strip_prefix(std::path::is_separator)) else { return false };
    files::glob::match_pattern(pattern["pattern"].as_str().unwrap_or_default(), relative, options)
}

fn is_exclusive(selector: &Value) -> bool {
    match selector {
        Value::Array(filters) => filters.iter().all(is_exclusive),
        Value::Object(filter) => filter.get("exclusive") == Some(&Value::Bool(true)),
        _ => false,
    }
}

fn is_builtin(selector: &Value) -> bool {
    match selector {
        Value::Array(filters) => filters.iter().any(is_builtin),
        Value::Object(filter) => filter.get("isBuiltin") == Some(&Value::Bool(true)),
        _ => false,
    }
}
