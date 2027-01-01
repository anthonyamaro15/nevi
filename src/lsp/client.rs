//! LSP client implementation using JSON-RPC over stdio

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use lsp_types::request::{GotoDeclarationParams, GotoImplementationParams};
use lsp_types::{
    ClientCapabilities, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DocumentChanges, GotoDefinitionParams, HoverParams,
    InitializeParams, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentPositionParams, VersionedTextDocumentIdentifier, WorkspaceFolder,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::types::{
    CodeActionItem, CompletionItem, CompletionKind, Diagnostic, DiagnosticSeverity, JsonRpcId,
    Location, LspNavigationTargetKind, LspNotification, ParameterInfo, PrepareRenameOutcome,
    RequestKind, RunningCommand, ServerCommand, ServerEdit, SignatureHelpResult, SignatureInfo,
    TextEdit,
};
#[cfg(test)]
use super::watched_files::WATCHED_FILES_METHOD;
use super::watched_files::{
    WatcherCommand, WatcherRequestError, parse_register_params, parse_unregister_params,
};

/// Shared pending requests map - maps request ID to request kind
/// This is shared between the request sender and response reader threads
pub type PendingRequests = Arc<Mutex<HashMap<u64, RequestKind>>>;
pub type SharedStdin = Arc<Mutex<ChildStdin>>;

#[cfg(not(test))]
const WATCHER_COMMAND_REPLY_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(test)]
const WATCHER_COMMAND_REPLY_TIMEOUT: Duration = Duration::from_millis(50);

/// JSON-RPC request message
#[derive(Debug, Serialize)]
struct JsonRpcRequest {
    jsonrpc: &'static str,
    id: u64,
    method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
}

/// JSON-RPC notification (no id, no response expected)
#[derive(Debug, Serialize)]
struct JsonRpcNotification {
    jsonrpc: &'static str,
    method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
}

/// JSON-RPC response
#[derive(Debug, Deserialize)]
struct JsonRpcResponse {
    #[allow(dead_code)]
    jsonrpc: String,
    id: Option<JsonRpcId>,
    result: Option<Value>,
    error: Option<JsonRpcError>,
    method: Option<String>,
    params: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct JsonRpcError {
    code: i64,
    message: String,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponseOut {
    jsonrpc: &'static str,
    id: JsonRpcId,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcErrorOut>,
}

#[derive(Debug, Serialize)]
struct JsonRpcErrorOut {
    code: i64,
    message: String,
}

/// LSP client that communicates with a language server
pub struct LspClient {
    process: Child,
    stdin: SharedStdin,
    command: String,
    request_id: AtomicU64,
    /// Shared pending requests map - also used by the response reader thread
    pending_requests: PendingRequests,
}

fn client_capabilities() -> ClientCapabilities {
    ClientCapabilities {
        text_document: Some(lsp_types::TextDocumentClientCapabilities {
            synchronization: Some(lsp_types::TextDocumentSyncClientCapabilities {
                did_save: Some(true),
                ..Default::default()
            }),
            completion: Some(lsp_types::CompletionClientCapabilities {
                completion_item: Some(lsp_types::CompletionItemCapability {
                    snippet_support: Some(false),
                    documentation_format: Some(vec![
                        lsp_types::MarkupKind::PlainText,
                        lsp_types::MarkupKind::Markdown,
                    ]),
                    // Tell server we support resolving documentation and detail lazily.
                    resolve_support: Some(lsp_types::CompletionItemCapabilityResolveSupport {
                        properties: vec![
                            "documentation".to_string(),
                            "detail".to_string(),
                            "additionalTextEdits".to_string(),
                        ],
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            hover: Some(lsp_types::HoverClientCapabilities {
                // The hover popup renders markdown: fenced code becomes the
                // title and gets highlighted, and links show their label.
                content_format: Some(vec![
                    lsp_types::MarkupKind::Markdown,
                    lsp_types::MarkupKind::PlainText,
                ]),
                ..Default::default()
            }),
            signature_help: Some(lsp_types::SignatureHelpClientCapabilities {
                signature_information: Some(lsp_types::SignatureInformationSettings {
                    documentation_format: Some(vec![lsp_types::MarkupKind::PlainText]),
                    parameter_information: Some(lsp_types::ParameterInformationSettings {
                        label_offset_support: Some(true),
                    }),
                    active_parameter_support: Some(true),
                }),
                ..Default::default()
            }),
            definition: Some(lsp_types::GotoCapability {
                link_support: Some(false),
                ..Default::default()
            }),
            declaration: Some(lsp_types::GotoCapability {
                link_support: Some(false),
                ..Default::default()
            }),
            implementation: Some(lsp_types::GotoCapability {
                link_support: Some(false),
                ..Default::default()
            }),
            publish_diagnostics: Some(lsp_types::PublishDiagnosticsClientCapabilities {
                related_information: Some(true),
                // Without this, some servers never send `tags`.
                tag_support: Some(lsp_types::TagSupport {
                    value_set: vec![
                        lsp_types::DiagnosticTag::UNNECESSARY,
                        lsp_types::DiagnosticTag::DEPRECATED,
                    ],
                }),
                version_support: Some(true),
                ..Default::default()
            }),
            code_action: Some(lsp_types::CodeActionClientCapabilities {
                code_action_literal_support: Some(lsp_types::CodeActionLiteralSupport {
                    code_action_kind: lsp_types::CodeActionKindLiteralSupport {
                        value_set: vec![
                            lsp_types::CodeActionKind::QUICKFIX.as_str().to_string(),
                            lsp_types::CodeActionKind::REFACTOR.as_str().to_string(),
                            lsp_types::CodeActionKind::REFACTOR_EXTRACT
                                .as_str()
                                .to_string(),
                            lsp_types::CodeActionKind::REFACTOR_INLINE
                                .as_str()
                                .to_string(),
                            lsp_types::CodeActionKind::REFACTOR_REWRITE
                                .as_str()
                                .to_string(),
                            lsp_types::CodeActionKind::SOURCE.as_str().to_string(),
                            lsp_types::CodeActionKind::SOURCE_ORGANIZE_IMPORTS
                                .as_str()
                                .to_string(),
                            lsp_types::CodeActionKind::SOURCE_FIX_ALL
                                .as_str()
                                .to_string(),
                        ],
                    },
                }),
                ..Default::default()
            }),
            rename: Some(lsp_types::RenameClientCapabilities {
                prepare_support: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }),
        workspace: Some(lsp_types::WorkspaceClientCapabilities {
            apply_edit: Some(true),
            execute_command: Some(Default::default()),
            did_change_watched_files: Some(lsp_types::DidChangeWatchedFilesClientCapabilities {
                dynamic_registration: Some(true),
                relative_pattern_support: Some(true),
            }),
            ..Default::default()
        }),
        window: Some(lsp_types::WindowClientCapabilities {
            work_done_progress: Some(true),
            ..Default::default()
        }),
        // Opt in to rust-analyzer's experimental/serverStatus notification so we
        // know when analysis is actually quiescent (vs. just initialized).
        experimental: Some(serde_json::json!({
            "serverStatusNotification": true,
        })),
        ..Default::default()
    }
}

impl LspClient {
    /// Spawn a new LSP server process
    pub fn spawn(command: &str, args: &[String]) -> Result<(Self, PendingRequests, SharedStdin)> {
        let resolved_command = crate::command_resolver::resolve_command(command);
        let mut process = Command::new(&resolved_command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| anyhow!("Failed to spawn LSP server '{}': {}", command, e))?;

        let stdin = process
            .stdin
            .take()
            .ok_or_else(|| anyhow!("Failed to get stdin"))?;
        let stdin = Arc::new(Mutex::new(stdin));
        let stdin_clone = stdin.clone();

        // Create the shared pending requests map
        let pending_requests = Arc::new(Mutex::new(HashMap::new()));
        let pending_clone = pending_requests.clone();

        Ok((
            Self {
                process,
                stdin,
                command: resolved_command,
                request_id: AtomicU64::new(1),
                pending_requests,
            },
            pending_clone,
            stdin_clone,
        ))
    }

    /// Get stdout for reading responses
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.process.stdout.take()
    }

    /// Get stderr for reading error output
    pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.process.stderr.take()
    }

    /// Send initialize request
    pub fn initialize(&mut self, root_path: &std::path::Path) -> Result<u64> {
        let root_uri = lsp_types::Url::from_file_path(root_path).map_err(|_| {
            anyhow!(
                "Failed to convert root path to URI: {}",
                root_path.display()
            )
        })?;

        let params = InitializeParams {
            process_id: Some(std::process::id()),
            root_path: Some(root_path.to_string_lossy().to_string()),
            root_uri: Some(root_uri.clone()),
            initialization_options: initialization_options_for_command(&self.command),
            capabilities: client_capabilities(),
            trace: None,
            workspace_folders: Some(vec![WorkspaceFolder {
                uri: root_uri.clone(),
                name: root_path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "workspace".to_string()),
            }]),
            client_info: Some(lsp_types::ClientInfo {
                name: "nevi".to_string(),
                version: Some("0.1.0".to_string()),
            }),
            locale: None,
            work_done_progress_params: Default::default(),
        };

        self.send_request(
            "initialize",
            serde_json::to_value(params)?,
            RequestKind::Initialize,
        )
    }

    /// Send initialized notification (after initialize response)
    pub fn initialized(&mut self) -> Result<()> {
        self.send_notification("initialized", json!({}))
    }

    /// Send shutdown request
    pub fn shutdown(&mut self) -> Result<u64> {
        self.send_request("shutdown", Value::Null, RequestKind::Shutdown)
    }

    /// Send exit notification
    pub fn exit(&mut self) -> Result<()> {
        self.send_notification("exit", Value::Null)
    }

    /// Notify server that a document was opened
    pub fn did_open(
        &mut self,
        uri: &str,
        language_id: &str,
        version: i32,
        text: &str,
    ) -> Result<()> {
        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: lsp_types::Url::parse(uri)?,
                language_id: language_id.to_string(),
                version,
                text: text.to_string(),
            },
        };
        self.send_notification("textDocument/didOpen", serde_json::to_value(params)?)
    }

    /// Notify server that a document changed
    pub fn did_change(&mut self, uri: &str, version: i32, text: &str) -> Result<()> {
        let params = DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: lsp_types::Url::parse(uri)?,
                version,
            },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: text.to_string(),
            }],
        };
        self.send_notification("textDocument/didChange", serde_json::to_value(params)?)
    }

    /// Notify server that a document was written to disk. rust-analyzer only
    /// reruns `cargo check` on this, so without it compiler diagnostics freeze.
    pub fn did_save(&mut self, uri: &str) -> Result<()> {
        // Never sends `text`: honouring a server's `save.includeText` needs the
        // server capabilities, which the client does not store yet.
        let params = lsp_types::DidSaveTextDocumentParams {
            text_document: TextDocumentIdentifier {
                uri: lsp_types::Url::parse(uri)?,
            },
            text: None,
        };
        self.send_notification("textDocument/didSave", serde_json::to_value(params)?)
    }

    /// Notify server that a document was closed
    pub fn did_close(&mut self, uri: &str) -> Result<()> {
        let params = DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier {
                uri: lsp_types::Url::parse(uri)?,
            },
        };
        self.send_notification("textDocument/didClose", serde_json::to_value(params)?)
    }

    /// Request completions at position
    pub fn completion(
        &mut self,
        uri: &str,
        line: u32,
        character: u32,
        buffer_version: u64,
    ) -> Result<u64> {
        let params = lsp_types::CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        };
        self.send_request(
            "textDocument/completion",
            serde_json::to_value(params)?,
            RequestKind::Completion {
                uri: uri.to_string(),
                line,
                character,
                buffer_version,
            },
        )
    }

    /// Request go-to-definition
    pub fn goto_definition(&mut self, uri: &str, line: u32, character: u32) -> Result<u64> {
        let params = GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        self.send_request(
            "textDocument/definition",
            serde_json::to_value(params)?,
            RequestKind::Definition {
                uri: uri.to_string(),
                line,
                character,
            },
        )
    }

    /// Request go-to-declaration
    pub fn goto_declaration(&mut self, uri: &str, line: u32, character: u32) -> Result<u64> {
        let params = GotoDeclarationParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        self.send_request(
            "textDocument/declaration",
            serde_json::to_value(params)?,
            RequestKind::Declaration {
                uri: uri.to_string(),
                line,
                character,
            },
        )
    }

    /// Request go-to-implementation
    pub fn goto_implementation(&mut self, uri: &str, line: u32, character: u32) -> Result<u64> {
        let params = GotoImplementationParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        self.send_request(
            "textDocument/implementation",
            serde_json::to_value(params)?,
            RequestKind::Implementation {
                uri: uri.to_string(),
                line,
                character,
            },
        )
    }

    /// Request hover information
    pub fn hover(
        &mut self,
        uri: &str,
        line: u32,
        character: u32,
        buffer_version: u64,
    ) -> Result<u64> {
        let params = HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
        };
        self.send_request(
            "textDocument/hover",
            serde_json::to_value(params)?,
            RequestKind::Hover {
                uri: uri.to_string(),
                line,
                character,
                buffer_version,
            },
        )
    }

    /// Request signature help at the given position
    pub fn signature_help(&mut self, uri: &str, line: u32, character: u32) -> Result<u64> {
        let params = lsp_types::SignatureHelpParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
            context: None,
        };
        self.send_request(
            "textDocument/signatureHelp",
            serde_json::to_value(params)?,
            RequestKind::SignatureHelp {
                uri: uri.to_string(),
                line,
                character,
            },
        )
    }

    /// Request document formatting
    pub fn formatting(
        &mut self,
        uri: &str,
        tab_size: u32,
        buffer_version: u64,
        token: u64,
    ) -> Result<u64> {
        let params = lsp_types::DocumentFormattingParams {
            text_document: TextDocumentIdentifier {
                uri: lsp_types::Url::parse(uri)?,
            },
            options: lsp_types::FormattingOptions {
                tab_size,
                insert_spaces: true,
                ..Default::default()
            },
            work_done_progress_params: Default::default(),
        };
        self.send_request(
            "textDocument/formatting",
            serde_json::to_value(params)?,
            RequestKind::Formatting {
                token,
                uri: uri.to_string(),
                buffer_version,
            },
        )
    }

    /// Request find references
    pub fn references(&mut self, uri: &str, line: u32, character: u32) -> Result<u64> {
        let params = lsp_types::ReferenceParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: lsp_types::ReferenceContext {
                include_declaration: true,
            },
        };
        self.send_request(
            "textDocument/references",
            serde_json::to_value(params)?,
            RequestKind::References {
                uri: uri.to_string(),
                line,
                character,
            },
        )
    }

    /// Request code actions
    pub fn code_action(
        &mut self,
        uri: &str,
        start_line: u32,
        start_character: u32,
        end_line: u32,
        end_character: u32,
        buffer_version: u64,
        diagnostics: &[Diagnostic],
    ) -> Result<u64> {
        // Convert our diagnostics to LSP diagnostics
        let lsp_diagnostics: Vec<lsp_types::Diagnostic> = diagnostics
            .iter()
            .map(diagnostic_to_lsp_diagnostic)
            .collect();

        let params = lsp_types::CodeActionParams {
            text_document: TextDocumentIdentifier {
                uri: lsp_types::Url::parse(uri)?,
            },
            range: lsp_types::Range {
                start: lsp_types::Position {
                    line: start_line,
                    character: start_character,
                },
                end: lsp_types::Position {
                    line: end_line,
                    character: end_character,
                },
            },
            context: lsp_types::CodeActionContext {
                diagnostics: lsp_diagnostics,
                only: None,
                trigger_kind: Some(lsp_types::CodeActionTriggerKind::INVOKED),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        self.send_request(
            "textDocument/codeAction",
            serde_json::to_value(params)?,
            RequestKind::CodeAction {
                uri: uri.to_string(),
                start_line,
                start_character,
                end_line,
                end_character,
                buffer_version,
            },
        )
    }

    /// Ask what the rename prompt should start with
    pub fn prepare_rename(
        &mut self,
        uri: &str,
        line: u32,
        character: u32,
        buffer_version: u64,
    ) -> Result<u64> {
        let params = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: lsp_types::Url::parse(uri)?,
            },
            position: lsp_types::Position { line, character },
        };
        self.send_request(
            "textDocument/prepareRename",
            serde_json::to_value(params)?,
            RequestKind::PrepareRename {
                uri: uri.to_string(),
                line,
                character,
                buffer_version,
            },
        )
    }

    /// Request rename symbol
    pub fn rename(
        &mut self,
        uri: &str,
        line: u32,
        character: u32,
        new_name: &str,
        buffer_version: u64,
    ) -> Result<u64> {
        let params = lsp_types::RenameParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: lsp_types::Url::parse(uri)?,
                },
                position: lsp_types::Position { line, character },
            },
            new_name: new_name.to_string(),
            work_done_progress_params: Default::default(),
        };
        self.send_request(
            "textDocument/rename",
            serde_json::to_value(params)?,
            RequestKind::Rename {
                uri: uri.to_string(),
                line,
                character,
                new_name: new_name.to_string(),
                buffer_version,
            },
        )
    }

    /// Resolve a completion item to get full documentation
    /// Takes the raw LSP completion item data and the label for tracking
    pub fn completion_resolve(&mut self, item: Value, item_id: u64, label: String) -> Result<u64> {
        self.send_request(
            "completionItem/resolve",
            item,
            RequestKind::CompletionResolve { item_id, label },
        )
    }

    /// Run a command on the server
    pub fn execute_command(
        &mut self,
        command: ServerCommand,
        buffer_id: u64,
        buffer_version: u64,
    ) -> Result<u64> {
        let mut params = json!({ "command": command.name });
        if let Some(arguments) = command.arguments {
            params["arguments"] = arguments;
        }
        self.send_request(
            "workspace/executeCommand",
            params,
            RequestKind::ExecuteCommand(RunningCommand {
                title: command.title,
                uri: command.uri,
                buffer_id,
                buffer_version,
                edited: command.after_edit,
                edit_open: false,
            }),
        )
    }

    /// Answer the server's `workspace/applyEdit` request
    pub fn apply_edit_result(
        &mut self,
        id: JsonRpcId,
        request_uri: &str,
        applied_version: Option<u64>,
        failure: Option<String>,
    ) -> Result<()> {
        // Before the answer goes out: the next edit may follow it at once.
        if let Ok(mut pending) = self.pending_requests.lock() {
            for kind in pending.values_mut() {
                let RequestKind::ExecuteCommand(command) = kind else {
                    continue;
                };
                if let Some(version) = applied_version {
                    command.edited |= command.edit_open;
                    if command.uri == request_uri {
                        command.buffer_version = version;
                    }
                }
                command.edit_open = false;
            }
        }
        let answer = apply_edit_response(id, failure);
        self.send_message(&serde_json::to_string(&answer)?)
    }

    /// Send a JSON-RPC request and track it in the pending map
    fn send_request(&mut self, method: &str, params: Value, kind: RequestKind) -> Result<u64> {
        let id = self.request_id.fetch_add(1, Ordering::SeqCst);

        // Insert into pending map BEFORE sending the request
        // This ensures the response handler will find the request kind
        // even if the response arrives immediately
        if let Ok(mut pending) = self.pending_requests.lock() {
            pending.insert(id, kind);
        }

        let request = JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method: method.to_string(),
            params: if params.is_null() { None } else { Some(params) },
        };

        if let Err(err) = self.send_message(&serde_json::to_string(&request)?) {
            if let Ok(mut pending) = self.pending_requests.lock() {
                pending.remove(&id);
            }
            return Err(err);
        }
        Ok(id)
    }

    /// Send a JSON-RPC notification
    fn send_notification(&mut self, method: &str, params: Value) -> Result<()> {
        let notification = JsonRpcNotification {
            jsonrpc: "2.0",
            method: method.to_string(),
            params: if params.is_null() { None } else { Some(params) },
        };

        self.send_message(&serde_json::to_string(&notification)?)
    }

    /// Send a raw message with Content-Length header
    fn send_message(&mut self, content: &str) -> Result<()> {
        let message = format!("Content-Length: {}\r\n\r\n{}", content.len(), content);
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| anyhow!("Failed to lock stdin"))?;
        stdin.write_all(message.as_bytes())?;
        stdin.flush()?;
        Ok(())
    }
}

fn initialization_options_for_command(command: &str) -> Option<Value> {
    let command_name = std::path::Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command);
    // On Windows the command is the resolved path, extension included, and
    // the server may be a `.cmd` shim (npm) or an `.exe` one (Volta, Scoop).
    #[cfg(windows)]
    let command_name = std::path::Path::new(command_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(command_name);

    if command_name != "typescript-language-server"
        && command_name != "typescript-language-server.cmd"
    {
        return None;
    }

    Some(json!({
        "preferences": {
            "includeCompletionsForModuleExports": true,
            "includeCompletionsForImportStatements": true,
            "includeCompletionsWithSnippetText": false,
            "includeAutomaticOptionalChainCompletions": true
        }
    }))
}

fn diagnostic_to_lsp_diagnostic(diagnostic: &Diagnostic) -> lsp_types::Diagnostic {
    lsp_types::Diagnostic {
        range: lsp_types::Range {
            start: lsp_types::Position {
                line: diagnostic.line as u32,
                character: diagnostic.col_start as u32,
            },
            end: lsp_types::Position {
                line: diagnostic.end_line as u32,
                character: diagnostic.col_end as u32,
            },
        },
        severity: Some(match diagnostic.severity {
            super::types::DiagnosticSeverity::Error => lsp_types::DiagnosticSeverity::ERROR,
            super::types::DiagnosticSeverity::Warning => lsp_types::DiagnosticSeverity::WARNING,
            super::types::DiagnosticSeverity::Information => {
                lsp_types::DiagnosticSeverity::INFORMATION
            }
            super::types::DiagnosticSeverity::Hint => lsp_types::DiagnosticSeverity::HINT,
        }),
        code: diagnostic.code.as_ref().map(|code| match code {
            super::types::DiagnosticCode::Number(n) => lsp_types::NumberOrString::Number(*n as i32),
            super::types::DiagnosticCode::String(s) => lsp_types::NumberOrString::String(s.clone()),
        }),
        message: diagnostic.message.clone(),
        source: diagnostic.source.clone(),
        tags: lsp_diagnostic_tags(diagnostic.tags),
        ..Default::default()
    }
}

fn lsp_diagnostic_tags(
    tags: super::types::DiagnosticTags,
) -> Option<Vec<lsp_types::DiagnosticTag>> {
    let list: Vec<_> = [
        (tags.unnecessary, lsp_types::DiagnosticTag::UNNECESSARY),
        (tags.deprecated, lsp_types::DiagnosticTag::DEPRECATED),
    ]
    .into_iter()
    .filter_map(|(set, tag)| set.then_some(tag))
    .collect();
    (!list.is_empty()).then_some(list)
}

/// Read a diagnostic's `tags` array; numbers other than 1 and 2 are ignored,
/// as the spec asks of clients.
fn parse_diagnostic_tags(diagnostic: &Value) -> super::types::DiagnosticTags {
    let mut tags = super::types::DiagnosticTags::default();
    let numbers = diagnostic.get("tags").and_then(Value::as_array);
    for tag in numbers.into_iter().flatten().filter_map(Value::as_u64) {
        match tag {
            1 => tags.unnecessary = true,
            2 => tags.deprecated = true,
            _ => {}
        }
    }
    tags
}

impl Drop for LspClient {
    fn drop(&mut self) {
        // Try to gracefully shutdown, but don't block if stdin is locked
        // This prevents deadlock if another thread holds the lock
        if let Ok(mut stdin) = self.stdin.try_lock() {
            let notification = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "exit",
                "params": null
            });
            if let Ok(content) = serde_json::to_string(&notification) {
                let message = format!("Content-Length: {}\r\n\r\n{}", content.len(), content);
                let _ = stdin.write_all(message.as_bytes());
                let _ = stdin.flush();
            }
        }
        let _ = self.process.kill();
    }
}

/// Send initialized notification using shared stdin
/// This is called from the reader thread immediately after receiving initialize response
fn send_initialized_notification(stdin: &SharedStdin) -> Result<()> {
    let notification = json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {}
    });
    let content = serde_json::to_string(&notification)?;
    let message = format!("Content-Length: {}\r\n\r\n{}", content.len(), content);
    let mut stdin = stdin.lock().map_err(|_| anyhow!("Failed to lock stdin"))?;
    stdin.write_all(message.as_bytes())?;
    stdin.flush()?;
    Ok(())
}

/// The server's stdout closed: it exited or crashed. Report it as a fatal
/// transport error ("channel closed" is in `MultiLspManager::is_fatal_error`)
/// so the statusline stops showing a spinner for a server that is gone. On a
/// normal shutdown the manager has already dropped the receiver and this
/// send goes nowhere.
fn server_exited(tx: &Sender<LspNotification>) {
    let _ = tx.send(LspNotification::Error {
        message: "LSP server exited: channel closed".to_string(),
    });
}

/// Read JSON-RPC messages from the server stdout
///
/// Uses a shared pending requests map that is populated by the client thread
/// BEFORE sending requests. This eliminates the race condition where a response
/// could arrive before tracking info was sent through a channel.
pub fn read_messages(
    stdout: ChildStdout,
    tx: Sender<LspNotification>,
    pending: PendingRequests,
    stdin: SharedStdin,
    watcher_tx: Sender<WatcherCommand>,
) {
    let mut reader = BufReader::new(stdout);

    loop {
        // A refused frame leaves the stream position unknown, so it ends the
        // connection the same way EOF does.
        let Ok(content) = super::frame::read_frame(&mut reader) else {
            return server_exited(&tx);
        };

        // Parse JSON
        let content_str = match String::from_utf8(content) {
            Ok(s) => s,
            Err(_) => continue,
        };

        let response: JsonRpcResponse = match serde_json::from_str(&content_str) {
            Ok(r) => r,
            Err(_) => continue,
        };

        // Handle the message using the shared pending map
        let (notification, response_to_server) =
            handle_message(response, &pending, Some(&watcher_tx));

        // Send response to server if needed (for server-initiated requests)
        if let Some(response_msg) = response_to_server {
            if let Ok(mut stdin_lock) = stdin.lock() {
                let _ = stdin_lock.write_all(response_msg.as_bytes());
                let _ = stdin_lock.flush();
            }
        }

        // If this is the Initialize response, send 'initialized' notification immediately
        // This must happen before any other requests are sent to the server
        if let Some(LspNotification::Initialized) = &notification {
            if let Err(e) = send_initialized_notification(&stdin) {
                let _ = tx.send(LspNotification::Error {
                    message: format!("Failed to send initialized: {}", e),
                });
            }
        }

        // Send notification to editor if we have one
        if let Some(notif) = notification {
            if tx.send(notif).is_err() {
                return;
            }
        }
    }
}

/// Handle an incoming JSON-RPC message using proper ID-based dispatch
/// Returns (notification_to_send, optional_response_to_server)
fn handle_message(
    msg: JsonRpcResponse,
    pending: &PendingRequests,
    watcher_tx: Option<&Sender<WatcherCommand>>,
) -> (Option<LspNotification>, Option<String>) {
    // Check if it's a notification (no id) - these are server-initiated notifications
    if msg.id.is_none() {
        if let Some(method) = &msg.method {
            return (handle_notification(method, msg.params), None);
        }
        return (None, None);
    }

    let id = msg.id.unwrap();

    // Check if it's a server-initiated REQUEST (has both id AND method)
    // These require us to send a response back
    if let Some(method) = &msg.method {
        if method == "workspace/applyEdit" {
            return match accept_server_edit(&id, msg.params, pending) {
                // Only the editor can apply it, so it also sends the answer.
                Ok(edit) => (Some(LspNotification::ApplyEdit(edit)), None),
                Err(reason) => {
                    let answer = build_response(apply_edit_response(id, Some(reason.clone())));
                    (Some(LspNotification::ServerEditRefused { reason }), answer)
                }
            };
        }
        let response = handle_server_request(id, method, msg.params, watcher_tx);
        return (None, response);
    }

    // It's a response to one of our requests - look up the request kind by ID
    let id_num = match id {
        JsonRpcId::Num(value) => value,
        JsonRpcId::Str(_) => {
            // Unexpected string ID for our requests; ignore.
            return (None, None);
        }
    };

    // Handle JSON-RPC errors - remove from pending map
    if let Some(error) = msg.error {
        let kind = match pending.lock() {
            Ok(mut pending_map) => pending_map.remove(&id_num),
            Err(_) => None,
        };
        match kind {
            // A server without prepareRename answers MethodNotFound. Open the
            // prompt with the word under the cursor instead of failing the rename.
            Some(RequestKind::PrepareRename {
                uri,
                line,
                character,
                buffer_version,
            }) => {
                return (
                    Some(LspNotification::PrepareRenameResult {
                        outcome: PrepareRenameOutcome::WordUnderCursor,
                        request_uri: uri,
                        request_version: buffer_version,
                        request_line: line,
                        request_character: character,
                    }),
                    None,
                );
            }
            // A failed format must reach the save that is waiting on it, so the
            // write can fall back to the unformatted text.
            Some(RequestKind::Formatting {
                token,
                uri,
                buffer_version,
            }) => {
                return (
                    Some(LspNotification::Formatting {
                        token,
                        request_uri: uri,
                        request_version: buffer_version,
                        result: Err(format!("LSP error ({}): {}", error.code, error.message)),
                    }),
                    None,
                );
            }
            // The user picked this action, so its failure is shown to them.
            Some(RequestKind::ExecuteCommand(command)) => {
                return (
                    Some(LspNotification::CommandFailed {
                        title: command.title,
                        edited: command.edited,
                        message: error.message,
                    }),
                    None,
                );
            }
            _ => {}
        }
        return (
            Some(LspNotification::Error {
                message: format!("LSP error ({}): {}", error.code, error.message),
            }),
            None,
        );
    }

    // Look up what kind of request this was (and remove it from pending)
    let kind = match pending.lock() {
        Ok(mut pending_map) => pending_map.remove(&id_num),
        Err(_) => None,
    };

    let kind = match kind {
        Some(k) => k,
        None => {
            // Unknown response ID - could be a server request we didn't handle
            // or a timing issue. Log and ignore.
            return (None, None);
        }
    };

    // Dispatch based on request kind
    let notification = match kind {
        RequestKind::Initialize => Some(LspNotification::Initialized),
        RequestKind::Shutdown => {
            // Shutdown response - nothing to notify
            None
        }
        RequestKind::Completion {
            uri,
            line,
            character,
            buffer_version,
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_completion_response(result, uri, line, character, buffer_version)
            }
            _ => Some(LspNotification::Completions {
                items: vec![],
                is_incomplete: false,
                request_uri: uri,
                request_line: line,
                request_character: character,
                request_version: buffer_version,
            }),
        },
        RequestKind::Definition {
            uri,
            line: _,
            character: _,
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_definition_response(result, uri, LspNavigationTargetKind::Definition)
            }
            _ => Some(LspNotification::Definition {
                locations: vec![],
                target_kind: LspNavigationTargetKind::Definition,
                request_uri: uri,
            }),
        },
        RequestKind::Declaration {
            uri,
            line: _,
            character: _,
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_definition_response(result, uri, LspNavigationTargetKind::Declaration)
            }
            _ => Some(LspNotification::Definition {
                locations: vec![],
                target_kind: LspNavigationTargetKind::Declaration,
                request_uri: uri,
            }),
        },
        RequestKind::Implementation {
            uri,
            line: _,
            character: _,
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_definition_response(result, uri, LspNavigationTargetKind::Implementation)
            }
            _ => Some(LspNotification::Definition {
                locations: vec![],
                target_kind: LspNavigationTargetKind::Implementation,
                request_uri: uri,
            }),
        },
        RequestKind::Hover {
            uri,
            line,
            character,
            buffer_version,
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_hover_response(result, uri, line, character, buffer_version)
            }
            _ => Some(LspNotification::Hover {
                contents: None,
                request_uri: uri,
                request_line: line,
                request_character: character,
                request_version: buffer_version,
            }),
        },
        RequestKind::SignatureHelp {
            uri,
            line,
            character,
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_signature_help_response(result, uri, line, character)
            }
            _ => Some(LspNotification::SignatureHelp {
                help: None,
                request_uri: uri,
                request_line: line,
                request_character: character,
            }),
        },
        RequestKind::Formatting {
            token,
            uri,
            buffer_version,
        } => handle_formatting_response(
            msg.result.unwrap_or(Value::Null),
            uri,
            buffer_version,
            token,
        ),
        RequestKind::References {
            uri,
            line: _,
            character: _,
        } => match msg.result {
            Some(result) if !result.is_null() => handle_references_response(result, uri),
            _ => Some(LspNotification::References {
                locations: vec![],
                request_uri: uri,
            }),
        },
        RequestKind::CodeAction {
            uri,
            buffer_version,
            ..
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_code_action_response(result, uri, buffer_version)
            }
            _ => Some(LspNotification::CodeActions {
                actions: vec![],
                request_uri: uri,
                request_version: buffer_version,
            }),
        },
        RequestKind::PrepareRename {
            uri,
            line,
            character,
            buffer_version,
        } => Some(LspNotification::PrepareRenameResult {
            outcome: parse_prepare_rename_result(msg.result.as_ref()),
            request_uri: uri,
            request_version: buffer_version,
            request_line: line,
            request_character: character,
        }),
        RequestKind::Rename {
            uri,
            buffer_version,
            ..
        } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_rename_response(result, uri, buffer_version)
            }
            _ => Some(LspNotification::RenameResult {
                edits: vec![],
                request_uri: uri,
                request_version: buffer_version,
            }),
        },
        // Its edits came through workspace/applyEdit.
        RequestKind::ExecuteCommand(_) => None,
        RequestKind::CompletionResolve { item_id, label } => match msg.result {
            Some(result) if !result.is_null() => {
                handle_completion_resolve_response(result, item_id, label)
            }
            _ => Some(LspNotification::CompletionResolved {
                item_id,
                label,
                documentation: None,
                detail: None,
                text_edit: None,
                additional_text_edits: Vec::new(),
            }),
        },
    };

    (notification, None)
}

/// Handle a server-initiated request (server is asking us something)
/// Returns a JSON-RPC response string to send back
fn success_response(id: JsonRpcId) -> Option<String> {
    build_response(JsonRpcResponseOut {
        jsonrpc: "2.0",
        id,
        result: Some(Value::Null),
        error: None,
    })
}

fn error_response(id: JsonRpcId, code: i64, message: impl Into<String>) -> Option<String> {
    build_response(JsonRpcResponseOut {
        jsonrpc: "2.0",
        id,
        result: None,
        error: Some(JsonRpcErrorOut {
            code,
            message: message.into(),
        }),
    })
}

fn apply_edit_response(id: JsonRpcId, failure: Option<String>) -> JsonRpcResponseOut {
    let result = match failure {
        None => json!({ "applied": true }),
        Some(reason) => json!({ "applied": false, "failureReason": reason }),
    };
    JsonRpcResponseOut {
        jsonrpc: "2.0",
        id,
        result: Some(result),
        error: None,
    }
}

fn send_watcher_command(
    watcher_tx: Option<&Sender<WatcherCommand>>,
    build: impl FnOnce(SyncSender<std::result::Result<(), WatcherRequestError>>) -> WatcherCommand,
) -> std::result::Result<(), WatcherRequestError> {
    let watcher_tx = watcher_tx
        .ok_or_else(|| WatcherRequestError::Setup("watched-file worker unavailable".to_string()))?;
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    watcher_tx.send(build(reply_tx)).map_err(|error| {
        WatcherRequestError::Setup(format!("failed to send watched-file command: {error}"))
    })?;
    match reply_rx.recv_timeout(WATCHER_COMMAND_REPLY_TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(WatcherRequestError::Setup(
            "watched-file worker reply timed out".to_string(),
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(WatcherRequestError::Setup(
            "watched-file worker reply channel closed".to_string(),
        )),
    }
}

fn handle_server_request(
    id: JsonRpcId,
    method: &str,
    params: Option<Value>,
    watcher_tx: Option<&Sender<WatcherCommand>>,
) -> Option<String> {
    match method {
        "workspace/configuration" => {
            // Server is asking for configuration
            // Return empty configs for each requested item
            let items_count = params
                .as_ref()
                .and_then(|p| p.get("items"))
                .and_then(|items| items.as_array())
                .map(|arr| arr.len())
                .unwrap_or(1);

            // Return an array of empty objects (one per requested item)
            let result: Vec<Value> = (0..items_count).map(|_| serde_json::json!({})).collect();

            build_response(JsonRpcResponseOut {
                jsonrpc: "2.0",
                id,
                result: Some(Value::Array(result)),
                error: None,
            })
        }
        "client/registerCapability" => {
            let registrations = match parse_register_params(params) {
                Ok(registrations) => registrations,
                Err(WatcherRequestError::InvalidParams(message)) => {
                    return error_response(id, -32602, message);
                }
                Err(WatcherRequestError::Setup(message)) => {
                    return error_response(id, -32603, message);
                }
            };
            if registrations.is_empty() {
                return success_response(id);
            }

            match send_watcher_command(watcher_tx, |reply| WatcherCommand::Register {
                registrations,
                reply,
            }) {
                Ok(()) => success_response(id),
                Err(WatcherRequestError::InvalidParams(message)) => {
                    error_response(id, -32602, message)
                }
                Err(WatcherRequestError::Setup(message)) => error_response(id, -32603, message),
            }
        }
        "window/workDoneProgress/create" => {
            // Server wants to create a progress indicator
            // Acknowledge with null result
            build_response(JsonRpcResponseOut {
                jsonrpc: "2.0",
                id,
                result: Some(Value::Null),
                error: None,
            })
        }
        "workspace/workspaceFolders" => {
            // Server wants the list of workspace folders
            build_response(JsonRpcResponseOut {
                jsonrpc: "2.0",
                id,
                result: Some(Value::Array(vec![])),
                error: None,
            })
        }
        "window/showMessageRequest" => {
            // We don't support interactive choices; return null.
            build_response(JsonRpcResponseOut {
                jsonrpc: "2.0",
                id,
                result: Some(Value::Null),
                error: None,
            })
        }
        "client/unregisterCapability" => {
            let registration_ids = match parse_unregister_params(params) {
                Ok(registration_ids) => registration_ids,
                Err(WatcherRequestError::InvalidParams(message)) => {
                    return error_response(id, -32602, message);
                }
                Err(WatcherRequestError::Setup(message)) => {
                    return error_response(id, -32603, message);
                }
            };
            if registration_ids.is_empty() {
                return success_response(id);
            }

            match send_watcher_command(watcher_tx, |reply| WatcherCommand::Unregister {
                registration_ids,
                reply,
            }) {
                Ok(()) => success_response(id),
                Err(WatcherRequestError::InvalidParams(message)) => {
                    error_response(id, -32602, message)
                }
                Err(WatcherRequestError::Setup(message)) => error_response(id, -32603, message),
            }
        }
        _ => {
            // Unknown server request - return method not found error
            build_response(JsonRpcResponseOut {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(JsonRpcErrorOut {
                    code: -32601,
                    message: format!("Method not found: {}", method),
                }),
            })
        }
    }
}

fn build_response(response: JsonRpcResponseOut) -> Option<String> {
    let body = serde_json::to_string(&response).ok()?;
    Some(format!("Content-Length: {}\r\n\r\n{}", body.len(), body))
}

/// Handle a server notification
fn handle_notification(method: &str, params: Option<Value>) -> Option<LspNotification> {
    match method {
        "textDocument/publishDiagnostics" => {
            let params = params?;
            let uri = params.get("uri")?.as_str()?.to_string();
            let version = params
                .get("version")
                .and_then(|v| v.as_i64())
                .and_then(|v| i32::try_from(v).ok());
            let diagnostics_json = params.get("diagnostics")?.as_array()?;

            let diagnostics: Vec<Diagnostic> = diagnostics_json
                .iter()
                .filter_map(|d| {
                    let range = d.get("range")?;
                    let start = range.get("start")?;
                    let end = range.get("end")?;

                    // Extract diagnostic code for severity override
                    let code = d.get("code").and_then(|c| {
                        c.as_u64()
                            .or_else(|| c.as_i64().map(|n| n as u64))
                            .or_else(|| c.as_str().and_then(|s| s.parse().ok()))
                    });

                    // TypeScript codes that should be hints (unused vars/imports)
                    let is_hint_code = matches!(
                        code,
                        Some(6133)  // Variable declared but never used
                            | Some(6138)  // Property declared but never used
                            | Some(6192)  // All destructured elements are unused
                            | Some(6196)  // All imports in import declaration are unused
                            | Some(6198)  // All variables are unused
                            | Some(6199)  // All imports only used as types
                            | Some(6205)  // All type parameters are unused
                            | Some(80001) // Suggestion: requires await
                            | Some(80005) // Suggestion: require -> import
                    );

                    let mut severity = d
                        .get("severity")
                        .and_then(|s| {
                            s.as_u64()
                                .or_else(|| s.as_i64().map(|n| n as u64))
                                .or_else(|| s.as_f64().map(|n| n as u64))
                        })
                        .map(|s| match s {
                            1 => DiagnosticSeverity::Error,
                            2 => DiagnosticSeverity::Warning,
                            3 => DiagnosticSeverity::Information,
                            4 => DiagnosticSeverity::Hint,
                            _ => DiagnosticSeverity::Hint,
                        })
                        .unwrap_or(DiagnosticSeverity::Warning);

                    // Override: TypeScript sends hint-level diagnostics as errors
                    // when noUnusedLocals/noUnusedParameters is enabled in tsconfig
                    if is_hint_code {
                        severity = DiagnosticSeverity::Hint;
                    }

                    // Extract code as DiagnosticCode for code actions
                    let diagnostic_code = d.get("code").and_then(|c| {
                        if let Some(n) = c.as_i64() {
                            Some(super::types::DiagnosticCode::Number(n))
                        } else if let Some(s) = c.as_str() {
                            Some(super::types::DiagnosticCode::String(s.to_string()))
                        } else {
                            None
                        }
                    });

                    Some(Diagnostic {
                        line: start.get("line")?.as_u64()? as usize,
                        end_line: end.get("line")?.as_u64()? as usize,
                        col_start: start.get("character")?.as_u64()? as usize,
                        col_end: end.get("character")?.as_u64()? as usize,
                        severity,
                        message: d.get("message")?.as_str()?.to_string(),
                        source: d
                            .get("source")
                            .and_then(|s| s.as_str())
                            .map(|s| s.to_string()),
                        code: diagnostic_code,
                        tags: parse_diagnostic_tags(d),
                    })
                })
                .collect();

            Some(LspNotification::Diagnostics {
                uri,
                diagnostics,
                version,
            })
        }
        "window/showMessage" | "window/logMessage" => {
            let params = params?;
            let message = params.get("message")?.as_str()?.to_string();
            Some(LspNotification::Status { message })
        }
        "$/progress" => {
            let params = params?;
            let value = params.get("value")?;
            let kind = value.get("kind")?.as_str()?;
            let title = value
                .get("title")
                .and_then(|title| title.as_str())
                .unwrap_or("loading")
                .to_string();
            let message = value
                .get("message")
                .and_then(|message| message.as_str())
                .map(|message| message.to_string());
            let percentage = value.get("percentage").and_then(|percentage| {
                percentage
                    .as_u64()
                    .or_else(|| percentage.as_f64().map(|value| value as u64))
            });

            Some(LspNotification::Progress {
                title,
                message,
                percentage,
                done: kind == "end",
            })
        }
        "experimental/serverStatus" => {
            let params = params?;
            let quiescent = params
                .get("quiescent")
                .and_then(|quiescent| quiescent.as_bool())
                .unwrap_or(false);
            let message = params
                .get("message")
                .and_then(|message| message.as_str())
                .map(|message| message.to_string());
            Some(LspNotification::ServerStatus { quiescent, message })
        }
        _ => None,
    }
}

fn parse_lsp_text_edit(edit: &Value) -> Option<TextEdit> {
    let range = edit
        .get("range")
        .or_else(|| edit.get("replace"))
        .or_else(|| edit.get("insert"))?;
    let start = range.get("start")?;
    let end = range.get("end")?;

    Some(TextEdit {
        start_line: start.get("line")?.as_u64()? as usize,
        start_col: start.get("character")?.as_u64()? as usize,
        end_line: end.get("line")?.as_u64()? as usize,
        end_col: end.get("character")?.as_u64()? as usize,
        new_text: edit.get("newText")?.as_str()?.to_string(),
    })
}

fn parse_lsp_text_edits(value: Option<&Value>) -> Vec<TextEdit> {
    value
        .and_then(Value::as_array)
        .map(|edits| edits.iter().filter_map(parse_lsp_text_edit).collect())
        .unwrap_or_default()
}

fn completion_item_id(
    request_uri: &str,
    request_line: u32,
    request_character: u32,
    request_version: u64,
    index: usize,
    label: &str,
    sort_text: Option<&str>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    request_uri.hash(&mut hasher);
    request_line.hash(&mut hasher);
    request_character.hash(&mut hasher);
    request_version.hash(&mut hasher);
    index.hash(&mut hasher);
    label.hash(&mut hasher);
    sort_text.hash(&mut hasher);
    hasher.finish()
}

/// Handle completion response
fn handle_completion_response(
    result: Value,
    request_uri: String,
    request_line: u32,
    request_character: u32,
    request_version: u64,
) -> Option<LspNotification> {
    // Parse isIncomplete flag (defaults to false for array format)
    let is_incomplete = if result.is_object() {
        result
            .get("isIncomplete")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    } else {
        false
    };

    let items_json = if result.is_array() {
        result.as_array()?.clone()
    } else {
        result.get("items")?.as_array()?.clone()
    };

    let items: Vec<CompletionItem> = items_json
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let label = item.get("label")?.as_str()?.to_string();

            let kind = item
                .get("kind")
                .and_then(|k| k.as_u64())
                .map(|k| match k {
                    1 => CompletionKind::Text,
                    2 => CompletionKind::Method,
                    3 => CompletionKind::Function,
                    4 => CompletionKind::Constructor,
                    5 => CompletionKind::Field,
                    6 => CompletionKind::Variable,
                    7 => CompletionKind::Class,
                    8 => CompletionKind::Interface,
                    9 => CompletionKind::Module,
                    10 => CompletionKind::Property,
                    11 => CompletionKind::Unit,
                    12 => CompletionKind::Value,
                    13 => CompletionKind::Enum,
                    14 => CompletionKind::Keyword,
                    15 => CompletionKind::Snippet,
                    16 => CompletionKind::Color,
                    17 => CompletionKind::File,
                    18 => CompletionKind::Reference,
                    19 => CompletionKind::Folder,
                    20 => CompletionKind::EnumMember,
                    21 => CompletionKind::Constant,
                    22 => CompletionKind::Struct,
                    23 => CompletionKind::Event,
                    24 => CompletionKind::Operator,
                    25 => CompletionKind::TypeParameter,
                    _ => CompletionKind::Text,
                })
                .unwrap_or(CompletionKind::Text);

            let detail = item
                .get("detail")
                .and_then(|d| d.as_str())
                .map(|s| s.to_string());

            let documentation = item.get("documentation").and_then(|d| {
                if d.is_string() {
                    d.as_str().map(|s| s.to_string())
                } else {
                    d.get("value")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                }
            });

            let insert_text = item
                .get("insertText")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string());

            let filter_text = item
                .get("filterText")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string());

            let sort_text = item
                .get("sortText")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string());

            let text_edit = item.get("textEdit").and_then(parse_lsp_text_edit);
            let additional_text_edits = parse_lsp_text_edits(item.get("additionalTextEdits"));
            let item_id = completion_item_id(
                &request_uri,
                request_line,
                request_character,
                request_version,
                index,
                &label,
                sort_text.as_deref(),
            );

            Some(CompletionItem {
                item_id,
                label,
                kind,
                detail,
                documentation,
                insert_text,
                filter_text,
                sort_text,
                text_edit,
                additional_text_edits,
                raw_data: Some(item.clone()),
            })
        })
        .collect();

    Some(LspNotification::Completions {
        items,
        is_incomplete,
        request_uri,
        request_line,
        request_character,
        request_version,
    })
}

/// Handle definition response - returns all locations for multi-definition support
fn handle_definition_response(
    result: Value,
    request_uri: String,
    target_kind: LspNavigationTargetKind,
) -> Option<LspNotification> {
    // Can be a single Location, array of Locations, or array of LocationLinks
    let locations_json = if result.is_array() {
        result.as_array()?.clone()
    } else {
        vec![result]
    };

    let locations: Vec<Location> = locations_json
        .iter()
        .filter_map(|loc| {
            // Handle both Location and LocationLink formats
            let uri = loc
                .get("uri")
                .or_else(|| loc.get("targetUri"))
                .and_then(|u| u.as_str())?
                .to_string();

            let range = loc.get("range").or_else(|| loc.get("targetRange"))?;
            let start = range.get("start")?;
            let line = start.get("line")?.as_u64()? as usize;
            let col = start.get("character")?.as_u64()? as usize;

            Some(Location { uri, line, col })
        })
        .collect();

    Some(LspNotification::Definition {
        locations,
        target_kind,
        request_uri,
    })
}

/// Handle hover response
fn handle_hover_response(
    result: Value,
    request_uri: String,
    request_line: u32,
    request_character: u32,
    request_version: u64,
) -> Option<LspNotification> {
    let contents = result.get("contents")?;

    let text = if contents.is_string() {
        contents.as_str()?.to_string()
    } else if contents.is_array() {
        // Array of MarkedString
        let arr = contents.as_array()?;
        arr.iter()
            .filter_map(|c| {
                if c.is_string() {
                    c.as_str().map(|s| s.to_string())
                } else {
                    c.get("value")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    } else if contents.get("kind").is_some() {
        // MarkupContent
        contents.get("value")?.as_str()?.to_string()
    } else if contents.get("value").is_some() {
        // MarkedString object
        contents.get("value")?.as_str()?.to_string()
    } else {
        return None;
    };

    Some(LspNotification::Hover {
        contents: Some(text),
        request_uri,
        request_line,
        request_character,
        request_version,
    })
}

/// Handle signature help response
fn handle_signature_help_response(
    result: Value,
    request_uri: String,
    request_line: u32,
    request_character: u32,
) -> Option<LspNotification> {
    let signatures_json = result.get("signatures")?.as_array()?;

    if signatures_json.is_empty() {
        return Some(LspNotification::SignatureHelp {
            help: None,
            request_uri,
            request_line,
            request_character,
        });
    }

    let active_signature = result
        .get("activeSignature")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;

    let active_parameter = result
        .get("activeParameter")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);

    let signatures: Vec<SignatureInfo> = signatures_json
        .iter()
        .filter_map(|sig| {
            let label = sig.get("label")?.as_str()?.to_string();

            let documentation = sig.get("documentation").and_then(|d| {
                if d.is_string() {
                    d.as_str().map(|s| s.to_string())
                } else {
                    d.get("value")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                }
            });

            let parameters: Vec<ParameterInfo> = sig
                .get("parameters")
                .and_then(|p| p.as_array())
                .map(|params| {
                    params
                        .iter()
                        .filter_map(|param| {
                            let param_label = param.get("label")?;
                            let (label_offsets, label_text) = if param_label.is_array() {
                                // [start, end] counts UTF-16 code units of the label.
                                // Offsets past the end or inside a surrogate pair
                                // do not survive the round trip and give no range.
                                let arr = param_label.as_array()?;
                                let to_char = |utf16: u64| {
                                    let utf16 = u32::try_from(utf16).ok()?;
                                    let col = crate::copilot::utf16_to_utf8_col(&label, utf16);
                                    (crate::copilot::utf8_to_utf16_col(&label, col) == utf16)
                                        .then_some(col)
                                };
                                match (
                                    to_char(arr.first()?.as_u64()?),
                                    to_char(arr.get(1)?.as_u64()?),
                                ) {
                                    (Some(start), Some(end)) if start < end => (
                                        Some((start, end)),
                                        label.chars().skip(start).take(end - start).collect(),
                                    ),
                                    _ => (None, String::new()),
                                }
                            } else {
                                let text = param_label.as_str()?.to_string();
                                let offsets = label.find(&text).map(|byte| {
                                    let start = label[..byte].chars().count();
                                    (start, start + text.chars().count())
                                });
                                (offsets, text)
                            };

                            let doc = param.get("documentation").and_then(|d| {
                                if d.is_string() {
                                    d.as_str().map(|s| s.to_string())
                                } else {
                                    d.get("value")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string())
                                }
                            });

                            Some(ParameterInfo {
                                label_offsets,
                                label: label_text,
                                documentation: doc,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            Some(SignatureInfo {
                label,
                documentation,
                parameters,
            })
        })
        .collect();

    if signatures.is_empty() {
        return Some(LspNotification::SignatureHelp {
            help: None,
            request_uri,
            request_line,
            request_character,
        });
    }

    Some(LspNotification::SignatureHelp {
        help: Some(SignatureHelpResult {
            signatures,
            active_signature,
            active_parameter,
        }),
        request_uri,
        request_line,
        request_character,
    })
}

/// Handle formatting response
fn handle_formatting_response(
    result: Value,
    request_uri: String,
    request_version: u64,
    token: u64,
) -> Option<LspNotification> {
    let result = if result.is_null() {
        Ok(vec![])
    } else {
        serde_json::from_value::<Vec<lsp_types::TextEdit>>(result)
            .map(|edits| {
                edits
                    .into_iter()
                    .map(|e| TextEdit {
                        start_line: e.range.start.line as usize,
                        start_col: e.range.start.character as usize,
                        end_line: e.range.end.line as usize,
                        end_col: e.range.end.character as usize,
                        new_text: e.new_text,
                    })
                    .collect()
            })
            .map_err(|e| format!("Invalid formatting response: {e}"))
    };
    Some(LspNotification::Formatting {
        token,
        result,
        request_uri,
        request_version,
    })
}

/// Handle references response
fn handle_references_response(result: Value, request_uri: String) -> Option<LspNotification> {
    // Result is an array of Locations
    let locations_json = result.as_array()?;

    let locations: Vec<Location> = locations_json
        .iter()
        .filter_map(|loc| {
            let uri = loc.get("uri")?.as_str()?.to_string();
            let range = loc.get("range")?;
            let start = range.get("start")?;
            let line = start.get("line")?.as_u64()? as usize;
            let col = start.get("character")?.as_u64()? as usize;

            Some(Location { uri, line, col })
        })
        .collect();

    Some(LspNotification::References {
        locations,
        request_uri,
    })
}

/// Handle code action response
fn handle_code_action_response(
    result: Value,
    request_uri: String,
    request_version: u64,
) -> Option<LspNotification> {
    // Result is an array of CodeAction or Command
    let actions_json = result.as_array()?;

    let actions: Vec<CodeActionItem> = actions_json
        .iter()
        .filter_map(|action| {
            // Can be either a Command or a CodeAction
            let title = action.get("title")?.as_str()?.to_string();
            let kind = action
                .get("kind")
                .and_then(|k| k.as_str())
                .map(|s| s.to_string());
            let is_preferred = action
                .get("isPreferred")
                .and_then(|p| p.as_bool())
                .unwrap_or(false);

            let edits = action
                .get("edit")
                .map(parse_workspace_edit)
                .unwrap_or_default();

            // A plain Command carries `command` as a string; a CodeAction nests it in an object.
            let command = match action.get("command") {
                Some(Value::String(_)) => Some(action),
                nested => nested,
            }
            .and_then(|command| {
                Some(ServerCommand {
                    title: title.clone(),
                    name: command.get("command")?.as_str()?.to_string(),
                    arguments: command.get("arguments").filter(|a| !a.is_null()).cloned(),
                    uri: request_uri.clone(),
                    after_edit: !edits.is_empty(),
                })
            });

            Some(CodeActionItem {
                title,
                kind,
                is_preferred,
                edits,
                command,
            })
        })
        .collect();

    Some(LspNotification::CodeActions {
        actions,
        request_uri,
        request_version,
    })
}

/// Read a prepareRename result: `Range`, `{ range, placeholder }`,
/// `{ defaultBehavior }`, or null.
fn parse_prepare_rename_result(result: Option<&Value>) -> PrepareRenameOutcome {
    let Some(result) = result.filter(|result| !result.is_null()) else {
        return PrepareRenameOutcome::NotRenameable;
    };
    if let Some(placeholder) = result.get("placeholder").and_then(Value::as_str) {
        if !placeholder.is_empty() {
            return PrepareRenameOutcome::Placeholder(placeholder.to_string());
        }
    }
    let range = result.get("range").unwrap_or(result);
    let position = |key: &str| {
        let position = range.get(key)?;
        Some((
            position.get("line")?.as_u64()? as usize,
            position.get("character")?.as_u64()? as usize,
        ))
    };
    match (position("start"), position("end")) {
        // A multi-line range is a whole declaration (sourcekit-lsp sends one
        // next to its placeholder), not a name to prefill.
        (Some((line, start_col)), Some((end_line, end_col))) if line == end_line => {
            PrepareRenameOutcome::Range {
                line,
                start_col,
                end_col,
            }
        }
        _ => PrepareRenameOutcome::WordUnderCursor,
    }
}

/// Read the text edits of a WorkspaceEdit, one entry per file.
/// `documentChanges` wins when present, as the LSP spec asks, so a server that
/// sends both forms does not get its edits applied twice. Positions refer to
/// the original text, so edits for the same file are kept in one entry.
fn parse_workspace_edit(edit: &Value) -> Vec<(String, Vec<TextEdit>)> {
    let mut edits: Vec<(String, Vec<TextEdit>)> = Vec::new();

    if let Some(doc_changes) = edit.get("documentChanges").and_then(Value::as_array) {
        // Keep the first-seen file order while collecting edits for the same URI.
        let mut file_indices = HashMap::new();
        for change in doc_changes {
            let Some(uri) = change.pointer("/textDocument/uri").and_then(Value::as_str) else {
                continue;
            };
            let Some(file_edits) = change.get("edits").and_then(Value::as_array) else {
                continue;
            };
            for text_edit in file_edits.iter().filter_map(parse_lsp_text_edit) {
                let index = *file_indices.entry(uri).or_insert_with(|| {
                    edits.push((uri.to_owned(), Vec::new()));
                    edits.len() - 1
                });
                edits[index].1.push(text_edit);
            }
        }
    } else if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        for (uri, file_edits) in changes {
            if let Some(file_edits_arr) = file_edits.as_array() {
                let text_edits: Vec<TextEdit> = file_edits_arr
                    .iter()
                    .filter_map(parse_lsp_text_edit)
                    .collect();
                if !text_edits.is_empty() {
                    edits.push((uri.clone(), text_edits));
                }
            }
        }
    }

    edits
}

/// Read a `workspace/applyEdit` request and find the command it belongs to:
/// the oldest one running, whose text is the oldest the edit can be made for.
/// An error says why the edit is refused. One edit at a time: the server
/// cannot know the text a second one has to fit before the first is answered,
/// and a server that does not read the answers would fill the memory.
///
/// The server is told whether its edit was applied, so what a rename leaves
/// out (a malformed edit, or creating, renaming or deleting a file) refuses
/// the whole edit.
fn accept_server_edit(
    id: &JsonRpcId,
    params: Option<Value>,
    pending: &PendingRequests,
) -> std::result::Result<ServerEdit, String> {
    let mut pending = pending.lock().map_err(|error| error.to_string())?;
    let commands = pending.iter_mut().filter_map(|(id, kind)| match kind {
        RequestKind::ExecuteCommand(command) => Some((id, command)),
        _ => None,
    });
    let Some((_, command)) = commands.min_by_key(|(id, _)| **id) else {
        return Err("no command is running".to_string());
    };
    if command.edit_open {
        return Err("the one before is not answered yet".to_string());
    }

    let params = params.unwrap_or_default();
    let request = lsp_types::ApplyWorkspaceEditParams::deserialize(&params)
        .map_err(|error| format!("it is malformed ({error})"))?;
    let versions = match request.edit.document_changes {
        Some(DocumentChanges::Operations(_)) => {
            return Err("it creates, renames or deletes files".to_string());
        }
        Some(DocumentChanges::Edits(files)) => files
            .into_iter()
            .filter_map(|file| {
                // Nevi counts from 1; gopls sends 0 for a file that is not open.
                let version = file.text_document.version.filter(|v| *v > 0)?;
                Some((file.text_document.uri.to_file_path().ok()?, version))
            })
            .collect(),
        None => Vec::new(),
    };
    command.edit_open = true;
    Ok(ServerEdit {
        id: id.clone(),
        title: request.label.unwrap_or_else(|| command.title.clone()),
        edits: parse_workspace_edit(&params["edit"]),
        versions,
        command: command.clone(),
    })
}

/// Handle rename response
fn handle_rename_response(
    result: Value,
    request_uri: String,
    request_version: u64,
) -> Option<LspNotification> {
    Some(LspNotification::RenameResult {
        edits: parse_workspace_edit(&result),
        request_uri,
        request_version,
    })
}

/// Handle completionItem/resolve response
fn handle_completion_resolve_response(
    result: Value,
    item_id: u64,
    label: String,
) -> Option<LspNotification> {
    // Extract documentation from the resolved item
    let documentation = result.get("documentation").and_then(|d| {
        if d.is_string() {
            d.as_str().map(|s| s.to_string())
        } else {
            // MarkupContent format: { kind: "markdown"|"plaintext", value: "..." }
            d.get("value")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        }
    });

    // Also extract detail if it was updated
    let detail = result
        .get("detail")
        .and_then(|d| d.as_str())
        .map(|s| s.to_string());

    let text_edit = result.get("textEdit").and_then(parse_lsp_text_edit);
    let additional_text_edits = parse_lsp_text_edits(result.get("additionalTextEdits"));

    Some(LspNotification::CompletionResolved {
        item_id,
        label,
        documentation,
        detail,
        text_edit,
        additional_text_edits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::types::{DiagnosticCode, DiagnosticSeverity, DiagnosticTags};
    use lsp_types::Url;
    use std::io::{BufRead, Read};
    use std::path::Path;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn formatting_results_and_errors_preserve_request_context() {
        for payload in [
            json!({"result":null}),
            json!({"result":[]}),
            json!({"result":{"bad":"shape"}}),
            json!({"error":{"code":-32601,"message":"unsupported"}}),
        ] {
            let pending: PendingRequests = Arc::new(Mutex::new(HashMap::new()));
            pending.lock().unwrap().insert(
                7,
                RequestKind::Formatting {
                    token: 42,
                    uri: "file:///a.rs".into(),
                    buffer_version: 3,
                },
            );
            let mut response = payload.clone();
            response["id"] = json!(7);
            response["jsonrpc"] = json!("2.0");
            let (notification, _) =
                handle_message(serde_json::from_value(response).unwrap(), &pending, None);
            let Some(LspNotification::Formatting {
                token,
                request_uri,
                request_version,
                result,
            }) = notification
            else {
                panic!("formatting errors must retain their target")
            };
            assert_eq!(token, 42);
            assert_eq!(request_uri, "file:///a.rs");
            assert_eq!(request_version, 3);
            assert_eq!(
                result.is_err(),
                payload.get("error").is_some() || payload["result"].is_object()
            );
        }
    }

    /// Parses a one-signature response and returns each parameter's
    /// (offsets, text).
    fn signature_params(label: &str, params: Value) -> Vec<(Option<(usize, usize)>, String)> {
        let result = json!({"signatures": [{"label": label, "parameters": params}]});
        let Some(LspNotification::SignatureHelp {
            help: Some(help), ..
        }) = handle_signature_help_response(result, "file:///a.rs".into(), 0, 0)
        else {
            panic!("expected a signature");
        };
        help.signatures[0]
            .parameters
            .iter()
            .map(|p| (p.label_offsets, p.label.clone()))
            .collect()
    }

    #[test]
    fn signature_help_ascii_offsets_are_unchanged() {
        assert_eq!(
            signature_params(
                "fn add(a: i32, b: i32)",
                json!([{"label": [7, 13]}, {"label": [15, 21]}])
            ),
            vec![
                (Some((7, 13)), "a: i32".to_string()),
                (Some((15, 21)), "b: i32".to_string()),
            ]
        );
    }

    #[test]
    fn signature_help_offsets_count_utf16_units_not_bytes() {
        // 日 is one UTF-16 unit and three bytes, so `x: i32` is [5, 11] in
        // UTF-16 but bytes 7..13.
        assert_eq!(
            signature_params("fn 日(x: i32)", json!([{"label": [5, 11]}])),
            vec![(Some((5, 11)), "x: i32".to_string())]
        );
        // An emoji is two UTF-16 units, one character and four bytes.
        assert_eq!(
            signature_params("fn 😀(x: i32)", json!([{"label": [6, 12]}])),
            vec![(Some((5, 11)), "x: i32".to_string())]
        );
    }

    #[test]
    fn signature_help_bad_offsets_keep_the_parameter_without_a_range() {
        let label = "fn 😀(x: i32)";
        for offsets in [
            json!([5, 99]),            // past the end
            json!([12, 6]),            // reversed
            json!([4, 12]),            // inside the emoji's surrogate pair
            json!([6, 4294967302u64]), // wraps to 6 if truncated to u32
        ] {
            assert_eq!(
                signature_params(label, json!([{"label": offsets}, {"label": [6, 12]}])),
                vec![(None, String::new()), (Some((5, 11)), "x: i32".to_string())],
                "offsets {offsets}"
            );
        }
    }

    #[test]
    fn signature_help_string_labels_give_character_offsets() {
        assert_eq!(
            signature_params(
                "fn f(名前: &str, x: i32)",
                json!([{"label": "名前: &str"}, {"label": "x: i32"}])
            ),
            vec![
                (Some((5, 13)), "名前: &str".to_string()),
                (Some((15, 21)), "x: i32".to_string()),
            ]
        );
        assert_eq!(
            signature_params("fn f(x: i32)", json!([{"label": "名前"}])),
            vec![(None, "名前".to_string())]
        );
    }

    fn watched_file_register_params(root: &Path) -> Option<Value> {
        Some(json!({
            "registrations": [{
                "id": "rust-files",
                "method": WATCHED_FILES_METHOD,
                "registerOptions": {
                    "watchers": [{
                        "globPattern": {
                            "baseUri": Url::from_file_path(root).unwrap(),
                            "pattern": "**/*.rs"
                        }
                    }]
                }
            }]
        }))
    }

    fn watched_file_unregister_params() -> Option<Value> {
        Some(json!({
            "unregisterations": [{
                "id": "rust-files",
                "method": WATCHED_FILES_METHOD
            }]
        }))
    }

    #[test]
    fn code_action_diagnostic_conversion_preserves_multiline_end_line() {
        let diagnostic = Diagnostic {
            line: 2,
            end_line: 4,
            col_start: 1,
            col_end: 7,
            severity: DiagnosticSeverity::Error,
            message: "multi-line problem".to_string(),
            source: Some("test".to_string()),
            code: Some(DiagnosticCode::Number(123)),
            tags: Default::default(),
        };

        let converted = diagnostic_to_lsp_diagnostic(&diagnostic);

        assert_eq!(converted.range.start.line, 2);
        assert_eq!(converted.range.end.line, 4);
        assert_eq!(converted.range.end.character, 7);
    }

    #[test]
    fn typescript_server_gets_auto_import_completion_preferences() {
        let options =
            initialization_options_for_command("/usr/local/bin/typescript-language-server")
                .expect("typescript init options");

        let preferences = options
            .get("preferences")
            .and_then(|value| value.as_object())
            .expect("preferences object");

        assert_eq!(
            preferences
                .get("includeCompletionsForModuleExports")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert_eq!(
            preferences
                .get("includeCompletionsForImportStatements")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
    }

    #[cfg(windows)]
    #[test]
    fn typescript_server_is_recognised_by_its_resolved_windows_path() {
        for command in [
            r"C:\npm\typescript-language-server.cmd",
            r"C:\volta\bin\typescript-language-server.exe",
            "typescript-language-server",
        ] {
            assert!(
                initialization_options_for_command(command).is_some(),
                "{command}"
            );
        }
        assert!(initialization_options_for_command(r"C:\bin\rust-analyzer.exe").is_none());
    }

    #[test]
    fn non_typescript_servers_do_not_get_typescript_initialization_options() {
        assert!(initialization_options_for_command("rust-analyzer").is_none());
    }

    #[test]
    fn client_capabilities_advertise_work_done_progress() {
        let capabilities = client_capabilities();

        assert_eq!(
            capabilities
                .window
                .and_then(|window| window.work_done_progress),
            Some(true)
        );
    }

    #[test]
    fn client_capabilities_delegate_file_watching_to_the_client() {
        let capabilities = client_capabilities();

        let watched_files = capabilities
            .workspace
            .and_then(|workspace| workspace.did_change_watched_files)
            .expect("watched-file capabilities");

        assert_eq!(watched_files.dynamic_registration, Some(true));
        assert_eq!(watched_files.relative_pattern_support, Some(true));
    }

    #[test]
    fn watched_file_registration_is_forwarded_before_success_response() {
        let root = std::env::temp_dir();
        let (command_tx, command_rx) = mpsc::channel();
        let worker = thread::spawn(move || match command_rx.recv().expect("watcher command") {
            WatcherCommand::Register {
                registrations,
                reply,
            } => {
                assert_eq!(registrations.len(), 1);
                assert_eq!(registrations[0].id, "rust-files");
                reply.send(Ok(())).unwrap();
            }
            other => panic!("unexpected command: {other:?}"),
        });

        let response = handle_server_request(
            JsonRpcId::Num(7),
            "client/registerCapability",
            watched_file_register_params(&root),
            Some(&command_tx),
        )
        .expect("response");

        worker.join().unwrap();
        assert!(response.contains("\"result\":null"));
    }

    #[test]
    fn watched_file_unregistration_is_forwarded_before_success_response() {
        let (command_tx, command_rx) = mpsc::channel();
        let worker = thread::spawn(move || match command_rx.recv().expect("watcher command") {
            WatcherCommand::Unregister {
                registration_ids,
                reply,
            } => {
                assert_eq!(registration_ids, vec!["rust-files".to_string()]);
                reply.send(Ok(())).unwrap();
            }
            other => panic!("unexpected command: {other:?}"),
        });

        let response = handle_server_request(
            JsonRpcId::Num(9),
            "client/unregisterCapability",
            watched_file_unregister_params(),
            Some(&command_tx),
        )
        .expect("response");

        worker.join().unwrap();
        assert!(response.contains("\"result\":null"));
    }

    #[test]
    fn unrelated_dynamic_registration_requests_do_not_touch_watcher() {
        let (command_tx, command_rx) = mpsc::channel();

        let register_response = handle_server_request(
            JsonRpcId::Num(10),
            "client/registerCapability",
            Some(json!({
                "registrations": [{
                    "id": "configuration",
                    "method": "workspace/didChangeConfiguration"
                }]
            })),
            Some(&command_tx),
        )
        .expect("register response");

        let unregister_response = handle_server_request(
            JsonRpcId::Num(11),
            "client/unregisterCapability",
            Some(json!({
                "unregisterations": [{
                    "id": "configuration",
                    "method": "workspace/didChangeConfiguration"
                }]
            })),
            Some(&command_tx),
        )
        .expect("unregister response");

        assert!(register_response.contains("\"result\":null"));
        assert!(unregister_response.contains("\"result\":null"));
        assert!(command_rx.try_recv().is_err());
    }

    #[test]
    fn declaration_response_notification_preserves_navigation_kind() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        pending.lock().unwrap().insert(
            42,
            RequestKind::Declaration {
                uri: "file:///tmp/source.rs".to_string(),
                line: 3,
                character: 7,
            },
        );

        let response = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(JsonRpcId::Num(42)),
            result: Some(json!({
                "uri": "file:///tmp/target.rs",
                "range": {
                    "start": {"line": 1, "character": 2},
                    "end": {"line": 1, "character": 6}
                }
            })),
            error: None,
            method: None,
            params: None,
        };

        let (notification, server_response) = handle_message(response, &pending, None);

        assert!(server_response.is_none());
        let notification = notification.expect("declaration notification");
        assert!(
            format!("{notification:?}").contains("Declaration"),
            "expected declaration kind in notification, got {notification:?}"
        );
    }

    #[test]
    fn implementation_response_notification_preserves_navigation_kind() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        pending.lock().unwrap().insert(
            42,
            RequestKind::Implementation {
                uri: "file:///tmp/source.rs".to_string(),
                line: 3,
                character: 7,
            },
        );

        let response = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(JsonRpcId::Num(42)),
            result: Some(json!({
                "uri": "file:///tmp/target.rs",
                "range": {
                    "start": {"line": 1, "character": 2},
                    "end": {"line": 1, "character": 6}
                }
            })),
            error: None,
            method: None,
            params: None,
        };

        let (notification, server_response) = handle_message(response, &pending, None);

        assert!(server_response.is_none());
        let notification = notification.expect("implementation notification");
        assert!(
            format!("{notification:?}").contains("Implementation"),
            "expected implementation kind in notification, got {notification:?}"
        );
    }

    #[test]
    fn watcher_setup_error_returns_internal_error() {
        let root = std::env::temp_dir();
        let (command_tx, command_rx) = mpsc::channel();
        let worker = thread::spawn(move || match command_rx.recv().expect("watcher command") {
            WatcherCommand::Register { reply, .. } => {
                reply
                    .send(Err(WatcherRequestError::Setup(
                        "watch setup failed".to_string(),
                    )))
                    .unwrap();
            }
            other => panic!("unexpected command: {other:?}"),
        });

        let response = handle_server_request(
            JsonRpcId::Num(12),
            "client/registerCapability",
            watched_file_register_params(&root),
            Some(&command_tx),
        )
        .expect("response");

        worker.join().unwrap();
        assert!(response.contains("\"code\":-32603"));
    }

    #[test]
    fn missing_or_closed_watcher_sender_returns_internal_error() {
        let root = std::env::temp_dir();
        let missing_response = handle_server_request(
            JsonRpcId::Num(13),
            "client/registerCapability",
            watched_file_register_params(&root),
            None,
        )
        .expect("missing watcher response");

        let (command_tx, command_rx) = mpsc::channel();
        drop(command_rx);
        let closed_response = handle_server_request(
            JsonRpcId::Num(14),
            "client/registerCapability",
            watched_file_register_params(&root),
            Some(&command_tx),
        )
        .expect("closed watcher response");

        assert!(missing_response.contains("\"code\":-32603"));
        assert!(closed_response.contains("\"code\":-32603"));
    }

    #[test]
    fn watcher_reply_timeout_returns_internal_error() {
        let root = std::env::temp_dir();
        let (command_tx, command_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = thread::spawn(move || match command_rx.recv().expect("watcher command") {
            WatcherCommand::Register { reply, .. } => {
                let _reply = reply;
                let _ = release_rx.recv();
            }
            other => panic!("unexpected command: {other:?}"),
        });
        let (done_tx, done_rx) = mpsc::channel();
        let request_tx = command_tx.clone();
        let requester = thread::spawn(move || {
            let response = handle_server_request(
                JsonRpcId::Num(15),
                "client/registerCapability",
                watched_file_register_params(&root),
                Some(&request_tx),
            )
            .expect("response");
            done_tx.send(response).unwrap();
        });

        let result = done_rx.recv_timeout(Duration::from_millis(200));
        let _ = release_tx.send(());
        worker.join().unwrap();
        requester.join().unwrap();
        let response = result.expect("watcher routing should time out");

        assert!(response.contains("\"code\":-32603"));
    }

    #[test]
    fn malformed_watched_file_registration_returns_invalid_params() {
        let (command_tx, _command_rx) = mpsc::channel();
        let response = handle_server_request(
            JsonRpcId::Num(8),
            "client/registerCapability",
            Some(json!({
                "registrations": [{
                    "id": "broken",
                    "method": WATCHED_FILES_METHOD,
                    "registerOptions": { "watchers": "not-an-array" }
                }]
            })),
            Some(&command_tx),
        )
        .expect("response");

        assert!(response.contains("\"code\":-32602"));
    }

    #[test]
    fn progress_notifications_are_parsed_for_status_display() {
        let notification = handle_notification(
            "$/progress",
            Some(json!({
                "token": "rustAnalyzer/Indexing",
                "value": {
                    "kind": "report",
                    "title": "rust-analyzer",
                    "message": "indexing",
                    "percentage": 42
                }
            })),
        )
        .expect("progress notification");

        match notification {
            LspNotification::Progress {
                title,
                message,
                percentage,
                done,
            } => {
                assert_eq!(title, "rust-analyzer");
                assert_eq!(message.as_deref(), Some("indexing"));
                assert_eq!(percentage, Some(42));
                assert!(!done);
            }
            other => panic!("expected progress notification, got {other:?}"),
        }
    }

    #[test]
    fn client_capabilities_advertise_server_status_notification() {
        let capabilities = client_capabilities();

        let experimental = capabilities
            .experimental
            .expect("experimental capabilities");
        assert_eq!(
            experimental
                .get("serverStatusNotification")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn server_status_notifications_are_parsed() {
        let quiescent = handle_notification(
            "experimental/serverStatus",
            Some(json!({ "quiescent": true, "health": "ok" })),
        )
        .expect("server status notification");
        match quiescent {
            LspNotification::ServerStatus { quiescent, .. } => assert!(quiescent),
            other => panic!("expected server status notification, got {other:?}"),
        }

        let indexing = handle_notification(
            "experimental/serverStatus",
            Some(json!({ "quiescent": false })),
        )
        .expect("server status notification");
        match indexing {
            LspNotification::ServerStatus { quiescent, .. } => assert!(!quiescent),
            other => panic!("expected server status notification, got {other:?}"),
        }
    }

    #[test]
    fn client_capabilities_advertise_prepare_rename() {
        let capabilities = client_capabilities();

        assert_eq!(
            capabilities
                .text_document
                .and_then(|text_document| text_document.rename)
                .and_then(|rename| rename.prepare_support),
            Some(true)
        );
    }

    #[test]
    fn client_capabilities_advertise_commands_and_server_edits() {
        let capabilities = serde_json::to_value(client_capabilities()).unwrap();

        assert_eq!(capabilities["workspace"]["applyEdit"], json!(true));
        assert!(capabilities["workspace"]["executeCommand"].is_object());
    }

    #[test]
    fn client_capabilities_advertise_did_save() {
        let capabilities = client_capabilities();

        assert_eq!(
            capabilities
                .text_document
                .and_then(|text_document| text_document.synchronization)
                .and_then(|sync| sync.did_save),
            Some(true)
        );
    }

    #[test]
    fn client_capabilities_advertise_diagnostic_tags() {
        let tags = client_capabilities()
            .text_document
            .and_then(|text_document| text_document.publish_diagnostics)
            .and_then(|diagnostics| diagnostics.tag_support)
            .map(|support| support.value_set);

        assert_eq!(
            tags,
            Some(vec![
                lsp_types::DiagnosticTag::UNNECESSARY,
                lsp_types::DiagnosticTag::DEPRECATED,
            ])
        );
    }

    #[test]
    fn publish_diagnostics_reads_tags_and_ignores_unknown_ones() {
        let range = json!({
            "start": { "line": 0, "character": 0 },
            "end": { "line": 0, "character": 3 }
        });
        let notification = handle_notification(
            "textDocument/publishDiagnostics",
            Some(json!({
                "uri": "file:///tmp/main.rs",
                "version": 7,
                "diagnostics": [
                    { "range": range, "severity": 4, "message": "both", "tags": [1, 2] },
                    { "range": range, "severity": 2, "message": "unknown", "tags": [7] },
                    { "range": range, "severity": 2, "message": "none" }
                ]
            })),
        )
        .expect("diagnostics notification");

        let LspNotification::Diagnostics {
            diagnostics,
            version,
            ..
        } = notification
        else {
            panic!("expected diagnostics, got {notification:?}");
        };
        assert_eq!(version, Some(7));
        let tags: Vec<_> = diagnostics.iter().map(|d| d.tags).collect();
        assert_eq!(
            tags,
            vec![
                DiagnosticTags {
                    unnecessary: true,
                    deprecated: true,
                },
                DiagnosticTags::default(),
                DiagnosticTags::default(),
            ]
        );
    }

    #[test]
    fn code_action_diagnostic_conversion_round_trips_tags() {
        let mut diagnostic = Diagnostic {
            line: 0,
            end_line: 0,
            col_start: 0,
            col_end: 3,
            severity: DiagnosticSeverity::Hint,
            message: "unused".to_string(),
            source: None,
            code: None,
            tags: DiagnosticTags {
                unnecessary: true,
                deprecated: true,
            },
        };
        assert_eq!(
            diagnostic_to_lsp_diagnostic(&diagnostic).tags,
            Some(vec![
                lsp_types::DiagnosticTag::UNNECESSARY,
                lsp_types::DiagnosticTag::DEPRECATED,
            ])
        );

        diagnostic.tags = DiagnosticTags::default();
        assert_eq!(diagnostic_to_lsp_diagnostic(&diagnostic).tags, None);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "stand-in formatter or server is a Unix tool (sh, sed, cat, false); see WINDOWS.md"
    )]
    fn did_save_sends_a_text_free_notification_for_the_uri() {
        // `cat` echoes the framed message back, so this reads the exact bytes
        // a server would receive.
        let (mut client, _, _) = LspClient::spawn("cat", &[]).expect("spawn cat");
        let mut stdout = BufReader::new(client.take_stdout().expect("stdout"));
        client
            .did_save("file:///tmp/main.rs")
            .expect("send didSave");

        let mut header = String::new();
        stdout.read_line(&mut header).expect("header");
        let length: usize = header
            .trim()
            .strip_prefix("Content-Length: ")
            .expect("content length")
            .parse()
            .unwrap();
        stdout.read_line(&mut String::new()).expect("blank line");
        let mut body = vec![0; length];
        stdout.read_exact(&mut body).expect("body");
        let _ = client.process.kill();

        let message: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            message,
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didSave",
                "params": {"textDocument": {"uri": "file:///tmp/main.rs"}}
            })
        );
    }

    /// npm installs a server as `name` (a `#!/bin/sh` script Windows cannot
    /// run), `name.cmd` and `name.ps1` side by side.
    #[cfg(windows)]
    #[test]
    fn server_installed_as_an_npm_cmd_shim_starts_on_windows() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("nevi-lsp-cmd-shim-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::write(dir.join("server"), "#!/bin/sh\n").expect("write sh script");
        std::fs::write(dir.join("server.ps1"), "").expect("write ps1");
        std::fs::write(dir.join("server.cmd"), "@echo off\r\necho started %~1\r\n")
            .expect("write cmd shim");

        let spawned = LspClient::spawn(
            &dir.join("server").to_string_lossy(),
            &["--stdio".to_string()],
        );
        let output = spawned.map(|(mut client, _, _)| {
            let mut output = String::new();
            client
                .take_stdout()
                .expect("stdout")
                .read_to_string(&mut output)
                .expect("read stdout");
            output
        });

        let _ = std::fs::remove_dir_all(&dir);
        let output = output.expect("the .cmd shim starts");
        assert_eq!(output.trim(), "started --stdio");
    }

    #[test]
    fn rename_response_prefers_document_changes_and_groups_each_file() {
        let uri = "file:///main.rs";
        let other = "file:///other.rs";
        let edit = |line| {
            json!({
                "range": {
                    "start": {"line": line, "character": 0},
                    "end": {"line": line, "character": 3}
                },
                "newText": "renamed"
            })
        };
        let legacy = json!({uri: [edit(4)]});
        let document_edits = json!([
            {"textDocument": {"uri": uri}, "edits": [edit(0)]},
            {"textDocument": {"uri": other}, "edits": [edit(1)]},
            {"textDocument": {"uri": uri}, "edits": [edit(2)]}
        ]);
        let parse = |result| {
            let Some(LspNotification::RenameResult { edits, .. }) =
                handle_rename_response(result, uri.into(), 7)
            else {
                panic!("expected a rename result")
            };
            edits
                .into_iter()
                .map(|(file, edits)| {
                    (
                        file,
                        edits.iter().map(|edit| edit.start_line).collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        };

        let expected = vec![(uri.to_string(), vec![0, 2]), (other.to_string(), vec![1])];
        assert_eq!(
            parse(json!({"changes": legacy, "documentChanges": document_edits})),
            expected
        );
        assert_eq!(parse(json!({"documentChanges": document_edits})), expected);
        assert_eq!(
            parse(json!({"changes": legacy})),
            vec![(uri.to_string(), vec![4])]
        );
        assert!(parse(json!({"changes": legacy, "documentChanges": []})).is_empty());
    }

    fn code_action_edit_lines(edit: Value) -> Vec<(String, Vec<usize>)> {
        let result = json!([{"title": "Fix it", "edit": edit}]);
        let Some(LspNotification::CodeActions { actions, .. }) =
            handle_code_action_response(result, "file:///main.rs".into(), 3)
        else {
            panic!("expected code actions")
        };
        assert_eq!(actions.len(), 1, "the action should be kept");
        actions[0]
            .edits
            .iter()
            .map(|(file, edits)| {
                (
                    file.clone(),
                    edits.iter().map(|edit| edit.start_line).collect(),
                )
            })
            .collect()
    }

    fn line_edit(line: usize) -> Value {
        json!({
            "range": {
                "start": {"line": line, "character": 0},
                "end": {"line": line, "character": 3}
            },
            "newText": "fixed"
        })
    }

    #[test]
    fn code_action_prefers_document_changes_over_changes() {
        let uri = "file:///main.rs";
        let edits = code_action_edit_lines(json!({
            "changes": {uri: [line_edit(0)]},
            "documentChanges": [{"textDocument": {"uri": uri}, "edits": [line_edit(0)]}]
        }));
        assert_eq!(edits, vec![(uri.to_string(), vec![0])]);
    }

    #[test]
    fn code_action_groups_document_changes_for_the_same_file() {
        let uri = "file:///main.rs";
        let other = "file:///other.rs";
        let edits = code_action_edit_lines(json!({
            "documentChanges": [
                {"textDocument": {"uri": uri}, "edits": [line_edit(0)]},
                {"textDocument": {"uri": other}, "edits": [line_edit(1)]},
                {"textDocument": {"uri": uri}, "edits": [line_edit(2)]}
            ]
        }));
        assert_eq!(
            edits,
            vec![(uri.to_string(), vec![0, 2]), (other.to_string(), vec![1])]
        );
    }

    #[test]
    fn code_action_skips_document_change_without_uri() {
        let uri = "file:///main.rs";
        let edits = code_action_edit_lines(json!({
            "documentChanges": [
                {"textDocument": {}, "edits": [line_edit(5)]},
                {"textDocument": {"uri": uri}, "edits": [line_edit(1)]}
            ]
        }));
        assert_eq!(edits, vec![(uri.to_string(), vec![1])]);
    }

    #[test]
    fn code_action_reads_changes_when_document_changes_is_missing() {
        let uri = "file:///main.rs";
        let edits = code_action_edit_lines(json!({
            "changes": {uri: [line_edit(4), line_edit(6)]}
        }));
        assert_eq!(edits, vec![(uri.to_string(), vec![4, 6])]);
    }

    #[test]
    fn code_action_reads_plain_command_and_nested_command() {
        let result = json!([
            {
                "title": "Organize imports",
                "command": "organize.imports",
                "arguments": [{"uri": "file:///main.rs"}, null, 2]
            },
            {
                "title": "Run check",
                "command": {
                    "title": "Run check",
                    "command": "check.run",
                    "arguments": null
                },
                "edit": {"changes": {"file:///main.rs": [line_edit(0)]}}
            }
        ]);
        let Some(LspNotification::CodeActions { actions, .. }) =
            handle_code_action_response(result, "file:///main.rs".into(), 3)
        else {
            panic!("expected code actions");
        };
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].title, "Organize imports");
        assert!(actions[0].edits.is_empty());
        assert_eq!(
            actions[0].command,
            Some(ServerCommand {
                title: "Organize imports".to_string(),
                name: "organize.imports".to_string(),
                arguments: Some(json!([{"uri": "file:///main.rs"}, null, 2])),
                uri: "file:///main.rs".to_string(),
                after_edit: false,
            })
        );
        assert_eq!(actions[1].title, "Run check");
        assert_eq!(actions[1].edits.len(), 1);
        assert_eq!(
            actions[1].command,
            Some(ServerCommand {
                title: "Run check".to_string(),
                name: "check.run".to_string(),
                arguments: None,
                uri: "file:///main.rs".to_string(),
                after_edit: true,
            })
        );
    }

    fn running_command() -> RunningCommand {
        RunningCommand {
            title: "Organize imports".to_string(),
            uri: "file:///main.rs".to_string(),
            buffer_id: 1,
            buffer_version: 7,
            edited: false,
            edit_open: false,
        }
    }

    fn pending(commands: Vec<(u64, RunningCommand)>) -> PendingRequests {
        let commands = commands.into_iter();
        Arc::new(Mutex::new(
            commands
                .map(|(id, command)| (id, RequestKind::ExecuteCommand(command)))
                .collect(),
        ))
    }

    /// What `workspace/applyEdit` brings the editor, or why it was refused
    /// and that the server was told so.
    fn server_edit(
        pending: &PendingRequests,
        params: Value,
    ) -> std::result::Result<ServerEdit, String> {
        let request = json!({
            "jsonrpc": "2.0", "id": "edit-1", "method": "workspace/applyEdit", "params": params
        });
        let message = serde_json::from_value(request).unwrap();
        match handle_message(message, pending, None) {
            (Some(LspNotification::ApplyEdit(edit)), None) => {
                assert!(matches!(&edit.id, JsonRpcId::Str(id) if id == "edit-1"));
                Ok(edit)
            }
            (Some(LspNotification::ServerEditRefused { reason }), Some(answer)) => {
                let result = json!({"applied": false, "failureReason": reason}).to_string();
                assert!(answer.contains(&result), "{answer}");
                Err(reason)
            }
            other => panic!("expected an edit or a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_server_edit_gets_the_context_of_the_oldest_running_command() {
        let path = |name: &str| std::env::temp_dir().join(name);
        let file = |name: &str, version: Value, line: usize| {
            let uri = crate::lsp::path_to_uri(&path(name));
            json!({"textDocument": {"uri": uri, "version": version}, "edits": [line_edit(line)]})
        };
        let later = RunningCommand {
            title: "Fix all".to_string(),
            buffer_version: 9,
            ..running_command()
        };
        let pending = pending(vec![(12, later), (11, running_command())]);
        let edit = server_edit(
            &pending,
            json!({"edit": {"documentChanges": [
                file("a.rs", json!(3), 1),
                file("b.rs", json!(null), 2),
                // gopls sends 0 for a file that is not open.
                file("c.rs", json!(0), 4),
            ]}}),
        )
        .expect("a valid edit");

        assert_eq!(edit.title, "Organize imports");
        assert_eq!(edit.command.uri, "file:///main.rs");
        assert_eq!(edit.command.buffer_version, 7);
        assert_eq!(edit.versions, vec![(path("a.rs"), 3)]);
        let lines: Vec<_> = edit
            .edits
            .iter()
            .map(|(uri, edits)| (uri.rsplit('/').next().unwrap(), edits[0].start_line))
            .collect();
        assert_eq!(lines, vec![("a.rs", 1), ("b.rs", 2), ("c.rs", 4)]);
    }

    // A rename skips the parts it cannot read. Here the server is told that
    // its edit was applied, so one bad part refuses all of it.
    #[test]
    fn a_server_edit_nevi_cannot_apply_whole_is_refused() {
        let document = json!({"uri": "file:///a.rs", "version": 1});
        let good = json!({"textDocument": document, "edits": [line_edit(0)]});
        for (bad, reason) in [
            (
                json!({"kind": "create", "uri": "file:///new.rs"}),
                "it creates, renames or deletes files",
            ),
            (
                json!({"textDocument": document, "edits": [{"newText": "no range"}]}),
                "it is malformed",
            ),
        ] {
            let pending = pending(vec![(11, running_command())]);
            let edit = json!({"documentChanges": [good, bad]});
            let error = server_edit(&pending, json!({"edit": edit})).expect_err("refused");
            assert!(error.starts_with(reason), "{error}");
            // A refused edit has its answer, so the next one is welcome.
            let edit = json!({"documentChanges": [good]});
            let edit = server_edit(&pending, json!({"label": "Again", "edit": edit}));
            assert_eq!(edit.expect("a valid edit").title, "Again");
        }
    }

    #[test]
    fn a_server_edit_without_a_running_command_is_refused() {
        let edit = json!({"edit": {"changes": {"file:///main.rs": [line_edit(0)]}}});

        let error = server_edit(&pending(vec![]), edit.clone()).expect_err("refused");
        assert_eq!(error, "no command is running");

        let pending = pending(vec![(11, running_command())]);
        let answer = json!({"jsonrpc": "2.0", "id": 11, "result": null});
        handle_message(serde_json::from_value(answer).unwrap(), &pending, None);
        let error = server_edit(&pending, edit).expect_err("refused");
        assert_eq!(error, "no command is running");
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "stand-in formatter or server is a Unix tool (sh, sed, cat, false); see WINDOWS.md"
    )]
    fn the_next_server_edit_waits_for_the_answer_and_gets_the_new_version() {
        let (mut client, pending, _) = LspClient::spawn("cat", &[]).expect("spawn cat");
        for (uri, after_edit) in [("file:///main.rs", false), ("file:///other.rs", true)] {
            let command = ServerCommand {
                title: "Organize imports".to_string(),
                name: "organize.imports".to_string(),
                arguments: None,
                uri: uri.to_string(),
                after_edit,
            };
            client.execute_command(command, 1, 7).expect("send it");
        }
        let params = json!({"edit": {"changes": {"file:///main.rs": [line_edit(0)]}}});

        let first = server_edit(&pending, params.clone()).expect("the first edit");
        let error = server_edit(&pending, params.clone()).expect_err("refused");
        assert_eq!(error, "the one before is not answered yet");

        client
            .apply_edit_result(first.id, &first.command.uri, Some(8), None)
            .expect("send the answer");
        let second = server_edit(&pending, params.clone()).expect("the second edit");
        assert_eq!(second.command.buffer_version, 8);
        let _ = client.process.kill();

        // The text was changed, so a failure now is not the whole story.
        let fail = |id: u64| {
            let error = json!({"code": -32603, "message": "no rename"});
            let answer = json!({"jsonrpc": "2.0", "id": id, "error": error});
            handle_message(serde_json::from_value(answer).unwrap(), &pending, None).0
        };
        assert!(matches!(
            fail(1),
            Some(LspNotification::CommandFailed { edited: true, .. })
        ));
        // The one picked in the other file still belongs to that text.
        let other = server_edit(&pending, params).expect("an edit of the other command");
        assert_eq!(other.command.buffer_version, 7);
        assert!(matches!(
            fail(2),
            Some(LspNotification::CommandFailed { edited: true, .. })
        ));
    }

    #[test]
    fn a_failed_command_is_reported_with_the_title_of_its_action() {
        let pending = pending(vec![(9, running_command())]);
        let response = json!({
            "jsonrpc": "2.0", "id": 9, "error": {"code": -32603, "message": "no such command"}
        });

        let message = serde_json::from_value(response).unwrap();
        let (notification, _) = handle_message(message, &pending, None);

        assert!(
            matches!(
                &notification,
                Some(LspNotification::CommandFailed { title, edited: false, message })
                    if title == "Organize imports" && message == "no such command"
            ),
            "{notification:?}"
        );
    }

    #[test]
    fn prepare_rename_result_shapes() {
        // sourcekit-lsp on a Swift argument label: the placeholder is the
        // compound name and the range spans the whole declaration.
        assert_eq!(
            parse_prepare_rename_result(Some(&json!({
                "placeholder": "makeSUT(preferredCountry:)",
                "range": {
                    "start": {"line": 0, "character": 5},
                    "end": {"line": 2, "character": 1}
                }
            }))),
            PrepareRenameOutcome::Placeholder("makeSUT(preferredCountry:)".to_string())
        );
        assert_eq!(
            parse_prepare_rename_result(Some(&json!({
                "start": {"line": 3, "character": 4},
                "end": {"line": 3, "character": 9}
            }))),
            PrepareRenameOutcome::Range {
                line: 3,
                start_col: 4,
                end_col: 9
            }
        );
        assert_eq!(
            parse_prepare_rename_result(Some(&json!({
                "range": {
                    "start": {"line": 3, "character": 4},
                    "end": {"line": 3, "character": 9}
                },
                "placeholder": ""
            }))),
            PrepareRenameOutcome::Range {
                line: 3,
                start_col: 4,
                end_col: 9
            }
        );
        assert_eq!(
            parse_prepare_rename_result(Some(&json!({
                "start": {"line": 0, "character": 5},
                "end": {"line": 2, "character": 1}
            }))),
            PrepareRenameOutcome::WordUnderCursor,
            "a multi-line range is not a name"
        );
        assert_eq!(
            parse_prepare_rename_result(Some(&json!({"defaultBehavior": true}))),
            PrepareRenameOutcome::WordUnderCursor
        );
        assert_eq!(
            parse_prepare_rename_result(Some(&Value::Null)),
            PrepareRenameOutcome::NotRenameable
        );
        assert_eq!(
            parse_prepare_rename_result(None),
            PrepareRenameOutcome::NotRenameable
        );
    }

    #[test]
    fn prepare_rename_answer_keeps_its_request_context() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        pending.lock().unwrap().insert(
            6,
            RequestKind::PrepareRename {
                uri: "file:///tmp/test.swift".to_string(),
                line: 1,
                character: 4,
                buffer_version: 3,
            },
        );
        // sourcekit-lsp's answer on the issue #385 snippet.
        let response = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(JsonRpcId::Num(6)),
            result: Some(json!({
                "placeholder": "makeSUT(preferredCountry:)",
                "range": {
                    "start": {"line": 0, "character": 5},
                    "end": {"line": 2, "character": 1}
                }
            })),
            error: None,
            method: None,
            params: None,
        };

        let (notification, server_response) = handle_message(response, &pending, None);

        assert!(server_response.is_none());
        match notification {
            Some(LspNotification::PrepareRenameResult {
                outcome,
                request_uri,
                request_version,
                request_line,
                request_character,
            }) => {
                assert_eq!(
                    outcome,
                    PrepareRenameOutcome::Placeholder("makeSUT(preferredCountry:)".to_string())
                );
                assert_eq!(request_uri, "file:///tmp/test.swift");
                assert_eq!(
                    (request_version, request_line, request_character),
                    (3, 1, 4)
                );
            }
            other => panic!("expected prepareRename result, got {other:?}"),
        }
    }

    #[test]
    fn prepare_rename_error_falls_back_to_word_under_cursor() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        pending.lock().unwrap().insert(
            7,
            RequestKind::PrepareRename {
                uri: "file:///tmp/test.swift".to_string(),
                line: 1,
                character: 4,
                buffer_version: 3,
            },
        );
        let response = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(JsonRpcId::Num(7)),
            result: None,
            error: Some(JsonRpcError {
                code: -32601,
                message: "Unhandled method textDocument/prepareRename".to_string(),
            }),
            method: None,
            params: None,
        };

        let (notification, server_response) = handle_message(response, &pending, None);

        assert!(server_response.is_none());
        assert!(pending.lock().unwrap().is_empty());
        match notification {
            Some(LspNotification::PrepareRenameResult {
                outcome,
                request_uri,
                request_version,
                request_line,
                request_character,
            }) => {
                assert_eq!(outcome, PrepareRenameOutcome::WordUnderCursor);
                assert_eq!(request_uri, "file:///tmp/test.swift");
                assert_eq!(
                    (request_version, request_line, request_character),
                    (3, 1, 4)
                );
            }
            other => panic!("expected prepareRename result, got {other:?}"),
        }
    }

    #[test]
    fn hover_replies_carry_the_requested_position_and_version() {
        for (result, expected) in [
            (serde_json::json!({ "contents": "docs" }), Some("docs")),
            (Value::Null, None),
        ] {
            let pending = Arc::new(Mutex::new(HashMap::new()));
            pending.lock().unwrap().insert(
                7,
                RequestKind::Hover {
                    uri: "file:///tmp/test.rs".to_string(),
                    line: 1,
                    character: 4,
                    buffer_version: 3,
                },
            );
            let response = JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: Some(JsonRpcId::Num(7)),
                result: Some(result),
                error: None,
                method: None,
                params: None,
            };

            match handle_message(response, &pending, None).0 {
                Some(LspNotification::Hover {
                    contents,
                    request_uri,
                    request_line,
                    request_character,
                    request_version,
                }) => {
                    assert_eq!(contents.as_deref(), expected);
                    assert_eq!(request_uri, "file:///tmp/test.rs");
                    assert_eq!(
                        (request_version, request_line, request_character),
                        (3, 1, 4)
                    );
                }
                other => panic!("expected a hover reply, got {other:?}"),
            }
        }
    }

    #[test]
    fn rename_error_still_reaches_the_status_line() {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        pending.lock().unwrap().insert(
            8,
            RequestKind::Rename {
                uri: "file:///tmp/test.swift".to_string(),
                line: 1,
                character: 4,
                new_name: "makeSUT(preferredCountry2)".to_string(),
                buffer_version: 3,
            },
        );
        let response = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(JsonRpcId::Num(8)),
            result: None,
            error: Some(JsonRpcError {
                code: -32602,
                message: "invalid name".to_string(),
            }),
            method: None,
            params: None,
        };

        let (notification, _) = handle_message(response, &pending, None);

        match notification {
            Some(LspNotification::Error { message }) => {
                assert!(message.contains("invalid name"), "{message}")
            }
            other => panic!("expected LSP error, got {other:?}"),
        }
    }
}
