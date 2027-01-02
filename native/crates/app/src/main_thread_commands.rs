//! The main-thread side of `vscode.commands`: workbench/api/browser/mainThreadCommands.ts, and `route`, the one place
//! that says who serves a MainThread* call the workbench answers and how.

use exthost::main_thread::{Path, serialized_error};
use exthost::session::ForwardedRequest;
use futures::channel::oneshot;
use gpui::{ClipboardItem, Context, Window};
use serde_json::{Value, json};

use crate::commands::{Outcome, error_value};
use crate::host_sync::Activation;
use crate::workbench::Workbench;
use crate::workbench::host_requests::uri_parts;

type Handler = fn(&mut Workbench, ForwardedRequest, &mut Window, &mut Context<Workbench>) -> Outcome;

/// Who serves a host call; `None` leaves it to the session. `Session::forward` reads it on the session thread.
pub fn path(proxy: &str, method: &str) -> Option<Path> {
    route(proxy, method).map(|(path, _)| path)
}

impl Workbench {
    /// Answers one host request, forwarded or blocking; the reply goes back to the host once the outcome is ready.
    pub fn handle_host_request(&mut self, request: ForwardedRequest, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some((path, handle)) = route(request.proxy, &request.method) else { return unknown_method(self, request, window, cx) };
        let outcome = handle(self, request, window, cx);
        // After the call, as `BoundModelReferenceCollection.add` cleans up after it adds a reference.
        if path == Path::Blocking {
            self.release_host_models(cx);
        }
        outcome
    }
}

fn arg(request: &ForwardedRequest, index: usize) -> Value {
    request.args.get(index).cloned().unwrap_or(Value::Null)
}

/// rpcProtocol.ts `_doInvokeHandler`: a method the actor does not have.
fn unknown_method(_: &mut Workbench, request: ForwardedRequest, _: &mut Window, _: &mut Context<Workbench>) -> Outcome {
    Outcome::Ready(Err(serialized_error(&format!("Unknown method {} on actor {}", request.method, request.proxy))))
}

/// The upstream methods the port answers with `undefined` and nothing else; each is a gap of its ledger row.
fn not_ported(_: &mut Workbench, _: ForwardedRequest, _: &mut Window, _: &mut Context<Workbench>) -> Outcome {
    Outcome::done()
}

/// The path and the handler of every MainThread* call the workbench serves. A proxy's `_` arm forwards the rest of
/// its methods to `unknown_method`; a proxy without one leaves them to the session.
fn route(proxy: &str, method: &str) -> Option<(Path, Handler)> {
    use Path::{Blocking, Forwarded, Observed};
    let route: (Path, Handler) = match (proxy, method) {
        ("", "$cancel") => (Forwarded, |workbench, request, window, cx| {
            workbench.cancel_tool_call(request.req);
            workbench.handle_quick_open_request(request, window, cx)
        }),
        ("MainThreadQuickOpen", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_quick_open_request(request, window, cx)),
        ("MainThreadLanguageModels", method) if !method.contains("IgnoreProvider") && method != "$fileIsIgnored" => (Forwarded, |workbench, request, window, cx| workbench.handle_language_models_request(request, window, cx)),
        ("MainThreadLanguageModelTools", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_language_model_tools_request(request, window, cx)),
        ("MainThreadAuthentication", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_authentication_request(request, window, cx)),
        ("MainThreadMessageService", "$showMessage") => (Forwarded, |workbench, request, window, cx| workbench.show_extension_message(&request.args, window, cx)),
        ("MainThreadMessageService", _) => (Forwarded, unknown_method),
        ("MainThreadProgress", "$startProgress") => (Forwarded, |workbench, request, window, cx| workbench.start_progress(&request.args, window, cx)),
        ("MainThreadProgress", "$progressReport") => (Forwarded, |workbench, request, window, cx| workbench.report_progress(&request.args, window, cx)),
        ("MainThreadProgress", "$progressEnd") => (Forwarded, |workbench, request, window, cx| workbench.end_progress(&request.args, window, cx)),
        ("MainThreadProgress", _) => (Forwarded, unknown_method),
        ("MainThreadEditorInsets", _) => (Forwarded, |workbench, request, _, cx| workbench.handle_editor_insets_request(&request.method, &request.args, cx)),
        ("MainThreadWebviews" | "MainThreadWebviewPanels", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_webview_request(&request.method, &request.args, window, cx)),
        ("MainThreadDecorations", _) => (Forwarded, |workbench, request, _, cx| workbench.handle_decorations_request(&request.method, &request.args, cx)),
        ("MainThreadExtensionService", "$acquireExtensionLock" | "$releaseExtensionLock") => (Forwarded, |workbench, request, _, cx| workbench.handle_extension_lock(&request.method, &request.args, cx)),
        ("MainThreadTreeViews", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_tree_view_request(&request.method, &request.args, window, cx)),
        ("MainThreadSCM", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_scm_request(&request.method, &request.args, window, cx)),
        ("MainThreadNotebook" | "MainThreadNotebookDocuments" | "MainThreadNotebookEditors" | "MainThreadNotebookKernels" | "MainThreadNotebookRenderers", _) => {
            (Forwarded, |workbench, request, window, cx| workbench.handle_notebook_request(request.proxy, &request.method, &request.args, window, cx))
        }
        ("MainThreadQuickDiff", _) => (Forwarded, |workbench, request, _, cx| workbench.handle_quick_diff_request(&request.method, &request.args, cx)),
        ("MainThreadTimeline", _) => (Forwarded, |workbench, request, _, cx| workbench.handle_timeline_request(&request.method, &request.args, cx)),
        ("MainThreadComments", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_comments_request(&request.method, &request.args, window, cx)),
        ("MainThreadGitHub", _) => (Forwarded, |workbench, request, _, cx| workbench.handle_github_request(&request.method, &request.args, cx)),
        ("MainThreadWebviewViews", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_webview_views_request(&request.method, &request.args, window, cx)),
        ("MainThreadCustomEditors", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_custom_editors_request(&request.method, &request.args, window, cx)),
        ("MainThreadStatusBar", "$setEntry") => (Forwarded, |workbench, request, _, cx| workbench.set_extension_status_entry(&request.args, cx)),
        ("MainThreadStatusBar", "$disposeEntry") => (Forwarded, |workbench, request, _, cx| workbench.dispose_extension_status_entry(&request.args, cx)),
        ("MainThreadStatusBar", _) => (Forwarded, unknown_method),
        ("MainThreadLanguages", "$setLanguageStatus") => (Forwarded, |workbench, request, _, cx| {
            workbench.set_language_status(arg(&request, 0).as_u64().unwrap_or_default(), arg(&request, 1), cx);
            Outcome::done()
        }),
        ("MainThreadLanguages", "$removeLanguageStatus") => (Forwarded, |workbench, request, _, cx| {
            workbench.remove_language_status(arg(&request, 0).as_u64().unwrap_or_default(), cx);
            Outcome::done()
        }),
        ("MainThreadLanguages", "$changeLanguage") => (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.change_host_language(&arg(&request, 0), &arg(&request, 1), cx))),
        ("MainThreadLanguages", "$tokensAtPosition") => {
            (Blocking, |workbench, request, _, _| Outcome::Ready(uri_parts(&arg(&request, 0)).map(|(scheme, path)| workbench.tokens_at_position(scheme, &path, &arg(&request, 1)))))
        }
        ("MainThreadLanguages", "$computeFullSyntaxHighlighting") => (Blocking, |workbench, request, _, _| {
            Outcome::Ready(Ok(workbench.full_syntax_highlighting(arg(&request, 0).as_str().unwrap_or_default(), arg(&request, 1).as_str().unwrap_or_default())))
        }),
        ("MainThreadOutputService" | "MainThreadLogger", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_output_request(request, window, cx)),
        ("MainThreadConsole", "$logExtensionHostMessage") | ("MainThreadErrors", "$onUnexpectedError") | ("MainThreadExtensionService", "$onExtensionActivationError") => {
            (Observed, |workbench, request, _, cx| workbench.handle_observed_request(&request, cx))
        }
        ("MainThreadDebugService", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_debug_request(request, window, cx)),
        ("MainThreadTesting", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_testing_request(request, window, cx)),
        ("MainThreadTerminalService" | "MainThreadTerminalShellIntegration", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_terminal_request(request, window, cx)),
        ("MainThreadTask", _) => (Forwarded, |workbench, request, window, cx| workbench.handle_task_request(request, window, cx)),
        ("MainThreadCommands", "$registerCommand") => (Forwarded, |workbench, request, _, _| {
            let id = arg(&request, 0).as_str().unwrap_or_default().to_owned();
            let handler_id = id.clone();
            let registration = workbench.commands.register(id.clone(), move |workbench, args, _, cx| {
                let mut call_args = vec![json!(handler_id)];
                call_args.extend(args);
                let answer = workbench.host.call("ExtHostCommands", "$executeContributedCommand", call_args);
                let run = workbench.extension_command_runs.clone();
                let (sender, receiver) = oneshot::channel();
                cx.spawn(async move |_, _| {
                    let answer = answer.await;
                    drop(run);
                    // A host that is gone answers nothing, and neither does this.
                    if let Ok(answer) = answer {
                        let _ = sender.send(answer);
                    }
                })
                .detach();
                Outcome::Pending(receiver)
            });
            // DisposableMap.set disposes the registration it replaces.
            if let Some(replaced) = workbench.extension_commands.insert(id.clone(), registration) {
                workbench.commands.dispose(&id, replaced);
            }
            Outcome::done()
        }),
        ("MainThreadCommands", "$unregisterCommand") => (Forwarded, |workbench, request, _, _| {
            let id = arg(&request, 0).as_str().unwrap_or_default().to_owned();
            if let Some(registration) = workbench.extension_commands.remove(&id) {
                workbench.commands.dispose(&id, registration);
            }
            Outcome::done()
        }),
        ("MainThreadCommands", "$fireCommandActivationEvent") => (Forwarded, |workbench, request, _, _| {
            // Not awaited: drive-by activation for commands the host already knows.
            drop(workbench.host.activate_by_event(&format!("onCommand:{}", arg(&request, 0).as_str().unwrap_or_default())));
            Outcome::done()
        }),
        ("MainThreadCommands", "$executeCommand") => (Forwarded, |workbench, request, window, cx| {
            let id = arg(&request, 0).as_str().unwrap_or_default().to_owned();
            let args = arg(&request, 1).as_array().cloned().unwrap_or_default();
            let retry = arg(&request, 2).as_bool().unwrap_or(false);
            if retry && !args.is_empty() && workbench.commands.get(&id).is_none() {
                return retry_after_activation(workbench.host.activate_by_event(&format!("onCommand:{id}")), cx);
            }
            workbench.execute_command(&id, args, window, cx)
        }),
        ("MainThreadCommands", "$getCommands") => (Forwarded, |workbench, _, _, _| Outcome::Ready(Ok(json!(workbench.commands.ids().collect::<Vec<_>>())))),
        ("MainThreadCommands", _) => (Forwarded, unknown_method),
        ("MainThreadFileSystemEventService", "$confirmParticipantEdits") => (Forwarded, |workbench, request, window, cx| {
            let names = arg(&request, 1).as_array().cloned().unwrap_or_default();
            workbench.confirm_participant_edits(arg(&request, 0).as_u64().unwrap_or_default(), &names, arg(&request, 2) == true, window, cx)
        }),
        ("MainThreadDownloadService", "$download") => (Forwarded, |workbench, request, _, cx| workbench.download_resource(&arg(&request, 0), &arg(&request, 1), cx)),
        ("MainThreadDownloadService", _) => (Forwarded, unknown_method),
        ("MainThreadWorkspace", "$save") => (Forwarded, |workbench, request, _, cx| workbench.save_resource(&arg(&request, 0), cx)),
        ("MainThreadWorkspace", "$saveAll") => (Forwarded, |workbench, request, _, cx| workbench.save_all(arg(&request, 0) == true, cx)),
        ("MainThreadWorkspace", "$updateWorkspaceFolders") => (Forwarded, |workbench, request, window, cx| workbench.api_update_workspace_folders(&request.args, window, cx)),
        ("MainThreadWorkspace", "$requestWorkspaceTrust") => (Forwarded, |workbench, request, window, cx| workbench.request_workspace_trust(&arg(&request, 0), window, cx)),
        ("MainThreadWorkspace", "$isResourceTrusted") => (Forwarded, |workbench, request, _, _| workbench.is_resource_trusted(&arg(&request, 0))),
        ("MainThreadWorkspace", "$resolveDecoding" | "$validateDetectedEncoding" | "$resolveEncoding") => {
            (Forwarded, |workbench, request, _, _| Outcome::Ready(Ok(workbench.resolve_text_file_encoding(&request.method, &arg(&request, 0), &arg(&request, 1), &arg(&request, 2)))))
        }
        ("MainThreadWorkspace", "$loadCertificates") => (Forwarded, |workbench, _, _, cx| workbench.load_certificates(cx)),
        ("MainThreadWorkspace", "$lookupAuthorization") => (Forwarded, |workbench, request, window, cx| workbench.lookup_authorization(&arg(&request, 0), window, cx)),
        ("MainThreadWorkspace", "$getWorkspaceFolderLocations") => (Forwarded, |workbench, _, _, _| {
            let workspace = workbench.workspace().cloned();
            workbench.host.request_workspace_folder_locations(workspace.as_ref());
            Outcome::done()
        }),
        ("MainThreadWorkspace", "$resolveProxy") => (Forwarded, |workbench, request, _, cx| workbench.resolve_proxy(&arg(&request, 0), cx)),
        ("MainThreadWorkspace", "$lookupKerberosAuthorization") => (Forwarded, |workbench, request, _, cx| workbench.lookup_kerberos_authorization(&arg(&request, 0), cx)),
        (
            "MainThreadWorkspace",
            "$registerCanonicalUriProvider"
            | "$unregisterCanonicalUriProvider"
            | "$registerEditSessionIdentityProvider"
            | "$unregisterEditSessionIdentityProvider",
        ) => (Forwarded, not_ported),
        // The session's MainThreadWorkspace serves these when the window has a workspace; without one they answer null.
        ("MainThreadWorkspace", "$startFileSearch" | "$startTextSearch" | "$checkExists" | "$requestResourceTrust") => (Forwarded, |_, _, _, _| Outcome::done()),
        ("MainThreadWorkspace", _) => (Forwarded, unknown_method),
        ("MainThreadEditorTabs", "$moveTab") => (Forwarded, |workbench, request, _, cx| {
            workbench.move_tab(arg(&request, 0).as_str().unwrap_or_default(), arg(&request, 1).as_i64().unwrap_or(-1), arg(&request, 2).as_i64().unwrap_or(-1), cx)
        }),
        ("MainThreadEditorTabs", "$closeTab") => (Forwarded, |workbench, request, window, cx| workbench.close_tabs(arg(&request, 0).as_array().map_or(&[], Vec::as_slice), window, cx)),
        ("MainThreadEditorTabs", "$closeGroup") => (Forwarded, |workbench, request, window, cx| workbench.close_groups(arg(&request, 0).as_array().map_or(&[], Vec::as_slice), window, cx)),
        ("MainThreadEditorTabs", _) => (Forwarded, unknown_method),
        ("MainThreadDialogs", "$showOpenDialog") => (Forwarded, |workbench, request, _, cx| workbench.api_show_open_dialog(&arg(&request, 0), cx)),
        ("MainThreadDialogs", "$showSaveDialog") => (Forwarded, |workbench, request, _, cx| workbench.api_show_save_dialog(&arg(&request, 0), cx)),
        ("MainThreadDialogs", _) => (Forwarded, unknown_method),
        ("MainThreadWindow", "$openUri") => (Forwarded, |workbench, request, window, cx| workbench.api_open_uri(&request.args, window, cx)),
        ("MainThreadWindow", "$getInitialState") => (Blocking, |workbench, _, window, _| Outcome::Ready(Ok(workbench.window_initial_state(window)))),
        ("MainThreadUrls", "$registerUriHandler") => (Forwarded, |workbench, request, _, _| {
            // ExtensionIdentifier serializes as `{ value, _lower }`.
            let extension = arg(&request, 1)["value"].as_str().unwrap_or_default().to_owned();
            workbench.register_uri_handler(arg(&request, 0).as_u64().unwrap_or_default(), &extension, arg(&request, 2).as_str().unwrap_or_default());
            Outcome::done()
        }),
        ("MainThreadUrls", "$unregisterUriHandler") => (Forwarded, |workbench, request, _, _| {
            workbench.unregister_uri_handler(arg(&request, 0).as_u64().unwrap_or_default());
            Outcome::done()
        }),
        ("MainThreadUrls", "$createAppUri") => (Forwarded, |_, request, _, _| Outcome::Ready(Ok(exthost::session::app_uri(&arg(&request, 0))))),
        ("MainThreadUrls", _) => (Forwarded, unknown_method),
        ("MainThreadUriOpeners", "$registerUriOpener") => (Forwarded, |workbench, request, _, _| workbench.register_uri_opener(&request.args)),
        ("MainThreadUriOpeners", "$unregisterUriOpener") => (Forwarded, |workbench, request, _, _| {
            workbench.urls.openers.retain(|opener| Some(opener.id.as_str()) != arg(&request, 0).as_str());
            Outcome::done()
        }),
        ("MainThreadUriOpeners", _) => (Forwarded, unknown_method),
        ("MainThreadDiagnostics", "$changeMany") => (Forwarded, |workbench, request, _, cx| {
            workbench.change_many_markers(arg(&request, 0).as_str().unwrap_or_default(), &arg(&request, 1), cx);
            Outcome::done()
        }),
        ("MainThreadDiagnostics", "$clear") => (Forwarded, |workbench, request, _, cx| {
            workbench.clear_markers(arg(&request, 0).as_str().unwrap_or_default(), cx);
            Outcome::done()
        }),
        ("MainThreadDiagnostics", _) => (Forwarded, unknown_method),
        // codelensController.ts: `codeLensProvider.onDidChange` asks for the lenses again.
        ("MainThreadLanguageFeatures", "$unregister") => (Forwarded, |workbench, request, _, cx| {
            let handle = arg(&request, 0).as_u64().unwrap_or_default();
            if let Some(method) = workbench.language_features.unregister(handle) {
                workbench.language_providers_changed(&method, cx);
            }
            if let Some(language) = workbench.languages.remove_extension_configuration(handle) {
                workbench.language_configuration_changed(&language, cx);
            }
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$setLanguageConfiguration") => (Forwarded, |workbench, request, _, cx| {
            let language = arg(&request, 1).as_str().unwrap_or_default().to_owned();
            if workbench.languages.set_extension_configuration(arg(&request, 0).as_u64().unwrap_or_default(), &language, &arg(&request, 2)) {
                workbench.language_configuration_changed(&language, cx);
            }
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$emitFoldingRangeEvent") => (Forwarded, |workbench, request, _, cx| {
            workbench.folding_range_event(&arg(&request, 0), cx);
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$emitDocumentSemanticTokensEvent" | "$emitDocumentRangeSemanticTokensEvent") => (Forwarded, |workbench, request, _, cx| {
            workbench.semantic_tokens_event(arg(&request, 0).as_u64().unwrap_or_default(), cx);
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$emitInlayHintsEvent") => (Forwarded, |workbench, request, _, cx| {
            workbench.inlay_hints_provider_changed(arg(&request, 0).as_u64().unwrap_or_default(), cx);
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$emitCodeLensEvent") => (Forwarded, |workbench, request, _, cx| {
            workbench.code_lens_provider_changed(arg(&request, 0).as_u64().unwrap_or_default(), cx);
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$emitInlineCompletionsChange") => (Forwarded, |workbench, request, _, cx| {
            workbench.inline_completions_provider_changed(arg(&request, 0).as_u64().unwrap_or_default(), arg(&request, 1), cx);
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", "$emitInlineCompletionModelInfoChange" | "$emitInlineCompletionProviderOptionsChange" | "$emitInlineValuesEvent") => (Forwarded, not_ported),
        // `DataTransferFileCache.resolveFileData`: main_thread.rs reads the bytes of the file the workbench names.
        ("MainThreadLanguageFeatures", "$resolvePasteFileData" | "$resolveDocumentOnDropFileData") => {
            (Blocking, |workbench, request, _, _| Outcome::Ready(workbench.transfer_file_path(arg(&request, 1).as_u64().unwrap_or_default(), arg(&request, 2).as_str().unwrap_or_default())))
        }
        ("MainThreadLanguageFeatures", method) if method.starts_with("$register") => (Forwarded, |workbench, request, _, cx| {
            workbench.language_features.register(&request.method, request.args.clone());
            workbench.language_providers_changed(&request.method, cx);
            Outcome::done()
        }),
        ("MainThreadLanguageFeatures", _) => (Forwarded, unknown_method),
        ("MainThreadClipboard", "$readText") => (Blocking, |_, _, _, cx| Outcome::Ready(Ok(json!(cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default())))),
        ("MainThreadClipboard", "$writeText") => (Blocking, |_, request, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(arg(&request, 0).as_str().unwrap_or_default().to_string()));
            Outcome::done()
        }),
        ("MainThreadPower", _) => (Blocking, |_, request, _, _| Outcome::Ready(crate::power::request(&request.method, &request.args).map_err(|error| serialized_error(&error)))),
        ("MainThreadDocuments", "$tryOpenDocument") => {
            (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.try_open_text_document(&arg(&request, 0), &arg(&request, 1), &arg(&request, 2), arg(&request, 3) == true, cx)))
        }
        ("MainThreadDocuments", "$tryCreateDocument") => (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.try_create_document(&arg(&request, 0), cx))),
        ("MainThreadDocuments", "$trySaveDocument") => (Blocking, |workbench, request, _, cx| match workbench.try_save_document(&arg(&request, 0), cx) {
            Ok(saved) => answer_saved(saved, cx),
            Err(error) => Outcome::Ready(Err(error)),
        }),
        ("MainThreadDocumentContentProviders", "$onVirtualDocumentChange") => {
            (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.virtual_document_change(&arg(&request, 0), &arg(&request, 1), cx)))
        }
        ("MainThreadDocumentDiff", "$computeDocumentDiff") => (Blocking, |workbench, request, _, _| {
            Outcome::Ready(Ok(workbench.compute_document_diff(&arg(&request, 0), &arg(&request, 1), arg(&request, 2) == true, arg(&request, 3).as_u64().unwrap_or(0), arg(&request, 4) == true)))
        }),
        ("MainThreadTextEditors", "$tryShowTextDocument") => (Blocking, |workbench, request, window, cx| Outcome::Ready(workbench.try_show_text_document(&arg(&request, 0), &arg(&request, 1), window, cx))),
        ("MainThreadTextEditors", "$registerTextEditorDecorationType") => (Blocking, |workbench, request, _, cx| {
            let order = workbench.editors.decoration_types.values().map(|decoration_type| decoration_type.order + 1).max().unwrap_or(0);
            let decoration_type = crate::editor::decoration_types::DecorationType::new(&arg(&request, 2), order);
            workbench.editors.decoration_types.insert(arg(&request, 1).as_str().unwrap_or_default().to_string(), decoration_type);
            cx.notify();
            Outcome::done()
        }),
        ("MainThreadTextEditors", "$removeTextEditorDecorationType") => (Blocking, |workbench, request, _, cx| {
            workbench.remove_decoration_type(arg(&request, 0).as_str().unwrap_or_default(), cx);
            Outcome::done()
        }),
        ("MainThreadTextEditors", "$tryShowEditor") => (Blocking, |workbench, request, window, cx| Outcome::Ready(workbench.show_host_editor(&request.args, window, cx))),
        ("MainThreadTextEditors", "$tryHideEditor") => (Blocking, |workbench, request, window, cx| Outcome::Ready(workbench.hide_host_editor(&request.args, window, cx))),
        ("MainThreadTextEditors", "$getDiffInformation") => (Blocking, |workbench, request, _, _| Outcome::Ready(workbench.editor_line_changes(arg(&request, 0).as_str().unwrap_or_default()))),
        ("MainThreadTextEditors", "$trySetSelections") => {
            (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.set_host_selections(&arg(&request, 1), cx))))
        }
        ("MainThreadTextEditors", "$tryRevealRange") => {
            (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.reveal_host_range(&arg(&request, 1), &arg(&request, 2), cx))))
        }
        ("MainThreadTextEditors", "$trySetOptions") => {
            (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.set_host_options(&arg(&request, 1), cx))))
        }
        ("MainThreadTextEditors", "$tryApplyEdits") => (Blocking, |workbench, request, _, cx| {
            Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.apply_host_edits(&arg(&request, 1), &arg(&request, 2), &arg(&request, 3), cx)))
        }),
        ("MainThreadTextEditors", "$tryInsertSnippet") => (Blocking, |workbench, request, window, cx| {
            Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.insert_host_snippet(&arg(&request, 1), &arg(&request, 2), &arg(&request, 3), &arg(&request, 4), window, cx)))
        }),
        ("MainThreadTextEditors", "$trySetDecorations") => (Blocking, |workbench, request, _, cx| {
            let key = arg(&request, 1).as_str().unwrap_or_default().to_owned();
            let decorations = crate::editor::decoration_types::decorations_from_options(&key, &arg(&request, 2));
            Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.set_host_decorations(&key, decorations, cx)))
        }),
        ("MainThreadTextEditors", "$trySetDecorationsFast") => (Blocking, |workbench, request, _, cx| {
            let key = arg(&request, 1).as_str().unwrap_or_default().to_owned();
            let decorations = crate::editor::decoration_types::decorations_from_numbers(&key, &arg(&request, 2));
            Outcome::Ready(workbench.with_host_editor(&request.args, |workbench| workbench.set_host_decorations(&key, decorations, cx)))
        }),
        // The workbench's own calls: main_thread.rs blocks on the first four, the session asks the rest (`Session::ask_workbench`).
        ("workbench", "isDirty") => (Blocking, |workbench, request, _, _| {
            Outcome::Ready(uri_parts(&arg(&request, 0)).map(|(scheme, path)| json!(workbench.editors.model(scheme, &path).is_some_and(|model| model.is_dirty()))))
        }),
        ("workbench", "hasModel") => (Blocking, |workbench, request, _, _| Outcome::Ready(uri_parts(&arg(&request, 0)).map(|(scheme, path)| json!(workbench.editors.model(scheme, &path).is_some())))),
        ("workbench", "providerSaveText") => (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.provider_save_bytes(&arg(&request, 0), cx))),
        ("workbench", "providerSaved") => (Blocking, |workbench, request, _, cx| Outcome::Ready(workbench.provider_saved(&arg(&request, 0), cx))),
        ("workbench", "debugMemory") => (Forwarded, |workbench, request, _, cx| workbench.debug_memory_request(&request.args, cx)),
        ("workbench", "defaultSettingsContent") => (Forwarded, |workbench, request, _, _| Outcome::Ready(Ok(workbench.default_settings_content(&arg(&request, 0))))),
        ("workbench", "previewWorkspaceEdit") => (Forwarded, |workbench, request, window, cx| workbench.preview_workspace_edit(&arg(&request, 0), window, cx)),
        ("workbench", "applyTextEdits") => (Forwarded, |workbench, request, _, cx| {
            let group = arg(&request, 2).as_u64().unwrap_or_else(files::operations::new_undo_group);
            let stops = exthost::main_thread_bulk_edits::UndoStops { before: arg(&request, 3).as_bool().unwrap_or(true), after: arg(&request, 4).as_bool().unwrap_or(true) };
            Outcome::Ready(workbench.apply_text_edits_with_undo_stops(&arg(&request, 0), &arg(&request, 1), group, None, stops, cx).map(Value::from))
        }),
        ("workbench", "applyTextEditSequence") => (Forwarded, |workbench, request, _, cx| Outcome::Ready(workbench.apply_workspace_text_edit_sequence(&arg(&request, 0), &arg(&request, 1), cx))),
        ("workbench", "applyCellEdits") => (Forwarded, |workbench, request, _, cx| {
            Outcome::Ready(workbench.apply_workspace_cell_edits(arg(&request, 0).as_array().map_or(&[], Vec::as_slice), arg(&request, 1).as_u64().unwrap_or_else(files::operations::new_undo_group), cx))
        }),
        ("workbench", "pushFileUndo") => (Forwarded, |workbench, request, _, _| {
            workbench.push_file_undo(serde_json::from_value(arg(&request, 0)).expect("main_thread_bulk_edits.rs sends a FileUndo"));
            Outcome::done()
        }),
        ("workbench", "fileSystemProviderChanged") => (Forwarded, |workbench, request, _, cx| {
            let scheme = arg(&request, 0).as_str().unwrap_or_default().to_owned();
            if arg(&request, 1) == true {
                workbench.file_system_providers.insert(scheme.clone(), arg(&request, 2) == true);
            } else {
                workbench.file_system_providers.remove(&scheme);
            }
            workbench.send_readonly_states();
            workbench.provider_files_changed(&scheme, None, cx);
            Outcome::done()
        }),
        // `FileService.onDidFilesChange` of an extension provider's changes.
        ("workbench", "providerFilesChanged") => (Forwarded, |workbench, request, _, cx| {
            let changes = arg(&request, 0);
            for change in changes.as_array().into_iter().flatten() {
                let resource = &change["resource"];
                let scheme = resource["scheme"].as_str().unwrap_or_default().to_owned();
                if matches!(change["type"].as_u64(), Some(0 | 1)) {
                    workbench.reload_provider_model(resource, cx);
                }
                workbench.provider_files_changed(&scheme, resource["path"].as_str(), cx);
            }
            Outcome::done()
        }),
        // mainThreadConfiguration.ts `$updateConfigurationOption` and `$removeConfigurationOption`.
        ("workbench", "updateConfiguration") => (Forwarded, |workbench, request, _, cx| {
            match workbench.update_configuration(&arg(&request, 0), cx) {
                Ok(()) => Outcome::done(),
                Err(message) => Outcome::Ready(Err(serialized_error(&message))),
            }
        }),
        ("workbench", "didRunFileOperation") => (Forwarded, |workbench, request, _, cx| {
            workbench.models_after_file_operation(arg(&request, 0).as_u64().unwrap_or_default(), &arg(&request, 1), cx);
            Outcome::done()
        }),
        _ => return None,
    };
    Some(route)
}

/// The host awaits a save through its dialogs and format on save; main_thread.rs pumps the session meanwhile.
fn answer_saved(saved: oneshot::Receiver<bool>, cx: &mut Context<Workbench>) -> Outcome {
    let (sender, receiver) = oneshot::channel();
    cx.background_executor()
        .spawn(async move {
            let _ = sender.send(Ok(json!(saved.await == Ok(true))));
        })
        .detach();
    Outcome::Pending(receiver)
}

#[cfg(test)]
impl Workbench {
    /// `handle_host_request` of a call answered at once, as the blocking ones are.
    pub(crate) fn answer_host_request(&mut self, proxy: &'static str, method: &str, args: &[Value], window: &mut Window, cx: &mut Context<Self>) -> Result<Value, Value> {
        match self.handle_host_request(ForwardedRequest { req: 1, proxy, method: method.to_owned(), args: args.to_vec() }, window, cx) {
            Outcome::Ready(result) => result,
            Outcome::Pending(_) => panic!("{proxy}.{method} answers later"),
        }
    }
}

impl Workbench {
    /// `LanguageConfigurationService.onDidChange`: the open models of the language read its configuration again.
    fn language_configuration_changed(&mut self, language: &str, cx: &mut Context<Self>) {
        for editor in self.editors.all_editors() {
            let document = &mut editor.model.borrow_mut().document;
            if document.language_id == language {
                document.read_language_configuration(&self.languages);
            }
        }
        cx.notify();
    }
}

/// The host runs the command again once `onCommand:<id>` activated the extension that registers it.
fn retry_after_activation(activation: Activation, cx: &mut Context<Workbench>) -> Outcome {
    let (sender, receiver) = oneshot::channel();
    cx.background_executor()
        .spawn(async move {
            let _ = activation.await;
            let _ = sender.send(Err(error_value("$executeCommand:retry")));
        })
        .detach();
    Outcome::Pending(receiver)
}

/// `_generateCommandsDocumentation`: the markdown of every command with metadata, printed to the log.
pub fn register_commands_documentation(workbench: &mut Workbench) {
    workbench.commands.register("_generateCommandsDocumentation", |workbench, _, _, cx| {
        let metadata = workbench.host.call("ExtHostCommands", "$getContributedCommandMetadata", vec![]);
        let (sender, receiver) = oneshot::channel();
        cx.background_executor()
            .spawn(async move {
            let result = metadata.await;
            if let Ok(Ok(Value::Object(commands))) = &result {
                let lines: Vec<String> = commands.iter().map(|(id, description)| format!("`{id}` - {}", command_markdown(description))).collect();
                println!("{}", lines.join("\n"));
            }
            let _ = sender.send(Ok(Value::Null));
        })
        .detach();
        Outcome::Pending(receiver)
    });
}

/// `_generateMarkdown` of mainThreadCommands.ts.
fn command_markdown(description: &Value) -> String {
    if let Some(text) = description.as_str() {
        return text.to_owned();
    }
    let text = description["description"].as_str().or(description["description"]["original"].as_str()).unwrap_or_default();
    let mut parts = vec![text.to_owned(), "\n\n".into()];
    for arg in description["args"].as_array().into_iter().flatten() {
        parts.push(format!("* _{}_ - {}\n", arg["name"].as_str().unwrap_or_default(), arg["description"].as_str().unwrap_or_default()));
    }
    if let Some(returns) = description["returns"].as_str() {
        parts.push(format!("* _(returns)_ - {returns}"));
    }
    parts.push("\n\n".into());
    parts.concat()
}

#[cfg(test)]
mod tests;
