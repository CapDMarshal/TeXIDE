use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;

use lsp_types::{
    ClientCapabilities, CompletionClientCapabilities, CompletionItemCapability, CompletionParams,
    CompletionResponse, DidChangeTextDocumentParams, DidOpenTextDocumentParams, InitializeParams,
    InitializedParams, Position, PublishDiagnosticsParams, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, Uri,
    VersionedTextDocumentIdentifier, WorkspaceFolder,
};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

use crate::app::events::AppEvent;
use crate::compiler::log_parser::{Diagnostic, DiagnosticSeverity};

/// Lightweight completion item forwarded from `texlab` to the GTK4 editor popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    pub label: String,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
}

/// Errors raised by the headless `texlab` JSON-RPC client.
#[derive(Debug, Error)]
pub enum LspError {
    #[error("'texlab' binary was not found in PATH")]
    MissingBinary,
    #[error("LSP protocol error: {0}")]
    Protocol(String),
    #[error("LSP I/O error: {0}")]
    Io(#[from] std::io::Error),
}

enum LspOutMsg {
    Send(String),
    Shutdown,
}

/// Asynchronous JSON-RPC stdio client for `texlab`.
pub struct TexLabClient {
    out_tx: mpsc::UnboundedSender<LspOutMsg>,
    pending_completions: std::sync::Arc<tokio::sync::Mutex<HashMap<u64, ()>>>,
    next_rpc_id: u64,
    _child_guard: ChildProcessGuard,
}

struct ChildProcessGuard {
    _child: Child,
}

impl TexLabClient {
    /// Spawns `texlab` in `root_dir`, performs the LSP `initialize`/`initialized` handshake,
    /// and pumps incoming diagnostics & completions onto `evt_tx`.
    pub async fn start(
        root_dir: &Path,
        evt_tx: async_channel::Sender<AppEvent>,
    ) -> Result<Self, LspError> {
        let mut cmd = Command::new("texlab");
        crate::compiler::runner::configure_background_command(&mut cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if root_dir.is_dir() {
            cmd.current_dir(root_dir);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(LspError::MissingBinary);
            }
            Err(err) => return Err(LspError::Io(err)),
        };

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Protocol("missing texlab stdin pipe".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Protocol("missing texlab stdout pipe".to_string()))?;

        let (out_tx, out_rx) = mpsc::unbounded_channel::<LspOutMsg>();
        let pending_completions =
            std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::<u64, ()>::new()));

        tokio::spawn(writer_loop(stdin, out_rx));
        tokio::spawn(reader_loop(
            stdout,
            evt_tx,
            std::sync::Arc::clone(&pending_completions),
        ));

        let mut client = Self {
            out_tx,
            pending_completions,
            next_rpc_id: 1,
            _child_guard: ChildProcessGuard { _child: child },
        };

        client.send_initialize(root_dir)?;
        Ok(client)
    }

    fn send_initialize(&mut self, root_dir: &Path) -> Result<(), LspError> {
        let root_uri = path_to_lsp_uri(root_dir)?;
        let folder_name = root_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace")
            .to_string();

        let params = InitializeParams {
            process_id: Some(std::process::id()),
            workspace_folders: Some(vec![WorkspaceFolder {
                uri: root_uri,
                name: folder_name,
            }]),
            capabilities: ClientCapabilities {
                text_document: Some(lsp_types::TextDocumentClientCapabilities {
                    completion: Some(CompletionClientCapabilities {
                        completion_item: Some(CompletionItemCapability {
                            snippet_support: Some(false),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };

        let init_id = self.alloc_id();
        self.send_request(
            init_id,
            "initialize",
            serde_json::to_value(params).unwrap_or(Value::Null),
        )?;
        self.send_notification(
            "initialized",
            serde_json::to_value(InitializedParams {}).unwrap_or(Value::Null),
        )?;
        Ok(())
    }

    /// Sends `textDocument/didOpen` for a LaTeX source file.
    pub fn did_open(&self, path: &Path, text: String, version: i32) -> Result<(), LspError> {
        let uri = path_to_lsp_uri(path)?;
        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri,
                language_id: "latex".to_string(),
                version,
                text,
            },
        };
        self.send_notification(
            "textDocument/didOpen",
            serde_json::to_value(params).unwrap_or(Value::Null),
        )
    }

    /// Sends full-document `textDocument/didChange` update for an open LaTeX source file.
    pub fn did_change(&self, path: &Path, text: String, version: i32) -> Result<(), LspError> {
        let uri = path_to_lsp_uri(path)?;
        let params = DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri, version },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text,
            }],
        };
        self.send_notification(
            "textDocument/didChange",
            serde_json::to_value(params).unwrap_or(Value::Null),
        )
    }

    /// Requests completion candidates at 0-based `(line, character)` for `path`.
    pub async fn request_completion(
        &mut self,
        request_id: u64,
        path: &Path,
        line: u32,
        character: u32,
    ) -> Result<(), LspError> {
        let uri = path_to_lsp_uri(path)?;
        let params = CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position: Position { line, character },
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        };
        self.pending_completions.lock().await.insert(request_id, ());
        self.send_request(
            request_id,
            "textDocument/completion",
            serde_json::to_value(params).unwrap_or(Value::Null),
        )
    }

    /// Requests clean LSP shutdown before dropping the child process.
    pub fn shutdown(mut self) {
        let id = self.alloc_id();
        let _ = self.send_request(id, "shutdown", Value::Null);
        let _ = self.send_notification("exit", Value::Null);
        let _ = self.out_tx.send(LspOutMsg::Shutdown);
    }

    fn alloc_id(&mut self) -> u64 {
        // Reserve IDs >= 1_000_000 for internal lifecycle requests so UI request IDs never collide.
        let id = 1_000_000 + self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    fn send_request(&self, id: u64, method: &str, params: Value) -> Result<(), LspError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let encoded = encode_lsp_message(&payload);
        self.out_tx
            .send(LspOutMsg::Send(encoded))
            .map_err(|_| LspError::Protocol("texlab writer channel closed".to_string()))
    }

    fn send_notification(&self, method: &str, params: Value) -> Result<(), LspError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let encoded = encode_lsp_message(&payload);
        self.out_tx
            .send(LspOutMsg::Send(encoded))
            .map_err(|_| LspError::Protocol("texlab writer channel closed".to_string()))
    }
}

/// Encodes a JSON-RPC payload with standard `Content-Length` framing.
pub fn encode_lsp_message(payload: &Value) -> String {
    let body = payload.to_string();
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
}

/// Reads a single JSON-RPC message framed with `Content-Length` from an async buffered reader.
pub async fn read_lsp_message<R>(reader: &mut R) -> Result<Option<Value>, LspError>
where
    R: AsyncBufRead + Unpin,
{
    let mut content_length: Option<usize> = None;

    loop {
        let mut header_line = String::new();
        let bytes_read = reader.read_line(&mut header_line).await?;
        if bytes_read == 0 {
            return Ok(None);
        }
        let trimmed = header_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            let parsed = val
                .trim()
                .parse::<usize>()
                .map_err(|err| LspError::Protocol(format!("invalid Content-Length: {err}")))?;
            content_length = Some(parsed);
        }
    }

    let len = content_length
        .ok_or_else(|| LspError::Protocol("missing Content-Length header".to_string()))?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;

    let val: Value = serde_json::from_slice(&body)
        .map_err(|err| LspError::Protocol(format!("invalid JSON-RPC body: {err}")))?;
    Ok(Some(val))
}

async fn writer_loop(mut stdin: ChildStdin, mut out_rx: mpsc::UnboundedReceiver<LspOutMsg>) {
    while let Some(msg) = out_rx.recv().await {
        match msg {
            LspOutMsg::Send(frame) => {
                if stdin.write_all(frame.as_bytes()).await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
            LspOutMsg::Shutdown => break,
        }
    }
}

async fn reader_loop(
    stdout: tokio::process::ChildStdout,
    evt_tx: async_channel::Sender<AppEvent>,
    pending_completions: std::sync::Arc<tokio::sync::Mutex<HashMap<u64, ()>>>,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_lsp_message(&mut reader).await {
            Ok(Some(msg)) => {
                dispatch_incoming_message(msg, &evt_tx, &pending_completions).await;
            }
            Ok(None) => {
                let _ = evt_tx
                    .send(AppEvent::LspStatusChanged {
                        connected: false,
                        message: Some("texlab exited".to_string()),
                    })
                    .await;
                break;
            }
            Err(err) => {
                let _ = evt_tx
                    .send(AppEvent::LspStatusChanged {
                        connected: false,
                        message: Some(format!("texlab stream stopped: {err}")),
                    })
                    .await;
                break;
            }
        }
    }
}

async fn dispatch_incoming_message(
    msg: Value,
    evt_tx: &async_channel::Sender<AppEvent>,
    pending_completions: &std::sync::Arc<tokio::sync::Mutex<HashMap<u64, ()>>>,
) {
    // Handle `textDocument/publishDiagnostics` notification.
    if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
        && let Some(params_val) = msg.get("params")
        && let Ok(params) = serde_json::from_value::<PublishDiagnosticsParams>(params_val.clone())
    {
        let (file, diagnostics) = convert_publish_diagnostics(params);
        let _ = evt_tx
            .send(AppEvent::LspDiagnostics { file, diagnostics })
            .await;
        return;
    }

    // Handle completion response matched by request ID.
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let is_completion = pending_completions.lock().await.remove(&id).is_some();
        if is_completion {
            let items = msg
                .get("result")
                .and_then(|res| serde_json::from_value::<CompletionResponse>(res.clone()).ok())
                .map(extract_completion_candidates)
                .unwrap_or_default();
            let _ = evt_tx
                .send(AppEvent::LspCompletions {
                    request_id: id,
                    items,
                })
                .await;
        }
    }
}

/// Converts an LSP `PublishDiagnosticsParams` notification into domain `Diagnostic` records.
pub fn convert_publish_diagnostics(params: PublishDiagnosticsParams) -> (PathBuf, Vec<Diagnostic>) {
    let file = lsp_uri_to_path(&params.uri);
    let diagnostics = params
        .diagnostics
        .into_iter()
        .map(|d| {
            let severity = match d.severity {
                Some(lsp_types::DiagnosticSeverity::ERROR) => DiagnosticSeverity::Error,
                Some(lsp_types::DiagnosticSeverity::WARNING) => DiagnosticSeverity::Warning,
                _ => DiagnosticSeverity::Info,
            };
            Diagnostic {
                file: file.clone(),
                line: d.range.start.line.saturating_add(1),
                severity,
                message: d.message,
            }
        })
        .collect();
    (file, diagnostics)
}

fn extract_completion_candidates(resp: CompletionResponse) -> Vec<CompletionCandidate> {
    let raw_items = match resp {
        CompletionResponse::Array(items) => items,
        CompletionResponse::List(list) => list.items,
    };

    raw_items
        .into_iter()
        .take(250)
        .map(|item| {
            let insert_text = item.insert_text.or(match item.text_edit {
                Some(lsp_types::CompletionTextEdit::Edit(edit)) => Some(edit.new_text),
                Some(lsp_types::CompletionTextEdit::InsertAndReplace(edit)) => Some(edit.new_text),
                None => None,
            });
            CompletionCandidate {
                label: item.label,
                detail: item.detail,
                insert_text,
            }
        })
        .collect()
}

/// Converts a filesystem path into an `lsp_types::Uri`.
pub fn path_to_lsp_uri(path: &Path) -> Result<Uri, LspError> {
    let uri_str = crate::pdf::document::path_to_file_uri(path)
        .map_err(|err| LspError::Protocol(err.to_string()))?;
    Uri::from_str(&uri_str).map_err(|err| LspError::Protocol(format!("invalid LSP URI: {err}")))
}

fn lsp_uri_to_path(uri: &Uri) -> PathBuf {
    PathBuf::from(decode_lsp_file_uri_str(uri.as_str()))
}

fn decode_lsp_file_uri_str(raw: &str) -> String {
    let stripped = raw.strip_prefix("file://").unwrap_or(raw);
    let decoded = percent_decode(stripped);
    let bytes = decoded.as_bytes();
    // Strip leading slash before Windows drive letters (`file:///C:/...` -> `C:/...`).
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        decoded[1..].to_string()
    } else {
        decoded
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::AsyncRead;

    /// Async reader yielding fixed small chunks to verify streaming `Content-Length` framing.
    struct ChunkedReader {
        data: Vec<u8>,
        pos: usize,
        chunk_size: usize,
    }

    impl AsyncRead for ChunkedReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if self.pos >= self.data.len() {
                return Poll::Ready(Ok(()));
            }
            let end = (self.pos + self.chunk_size)
                .min(self.data.len())
                .min(self.pos + buf.remaining());
            buf.put_slice(&self.data[self.pos..end]);
            self.pos = end;
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn encodes_and_streams_multiple_lsp_frames_across_split_chunks() {
        let msg1 = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"});
        let msg2 = json!({"jsonrpc": "2.0", "method": "initialized", "params": {}});
        let wire = format!("{}{}", encode_lsp_message(&msg1), encode_lsp_message(&msg2));

        let chunked = ChunkedReader {
            data: wire.into_bytes(),
            pos: 0,
            chunk_size: 5,
        };
        let mut reader = BufReader::new(chunked);

        let parsed1 = read_lsp_message(&mut reader)
            .await
            .expect("read frame 1")
            .expect("frame 1 present");
        let parsed2 = read_lsp_message(&mut reader)
            .await
            .expect("read frame 2")
            .expect("frame 2 present");
        let eof = read_lsp_message(&mut reader).await.expect("eof");

        assert_eq!(parsed1, msg1);
        assert_eq!(parsed2, msg2);
        assert!(eof.is_none());
    }

    #[test]
    fn converts_publish_diagnostics_and_decodes_file_uris_with_spaces() {
        let uri = Uri::from_str("file:///tmp/My%20Project/main.tex").expect("valid uri");
        let params = PublishDiagnosticsParams {
            uri,
            diagnostics: vec![
                lsp_types::Diagnostic {
                    range: lsp_types::Range::new(Position::new(11, 0), Position::new(11, 5)),
                    severity: Some(lsp_types::DiagnosticSeverity::ERROR),
                    message: "Undefined control sequence".to_string(),
                    ..Default::default()
                },
                lsp_types::Diagnostic {
                    range: lsp_types::Range::new(Position::new(4, 2), Position::new(4, 10)),
                    severity: Some(lsp_types::DiagnosticSeverity::INFORMATION),
                    message: "Unused label".to_string(),
                    ..Default::default()
                },
            ],
            version: None,
        };

        let (file, diags) = convert_publish_diagnostics(params);
        assert_eq!(file, PathBuf::from("/tmp/My Project/main.tex"));
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].line, 12);
        assert_eq!(diags[0].severity, DiagnosticSeverity::Error);
        assert_eq!(diags[1].line, 5);
        assert_eq!(diags[1].severity, DiagnosticSeverity::Info);
    }

    #[test]
    fn decodes_windows_drive_letter_lsp_uris() {
        assert_eq!(
            decode_lsp_file_uri_str("file:///C:/Users/My%20Paper/main.tex"),
            "C:/Users/My Paper/main.tex"
        );
        assert_eq!(
            decode_lsp_file_uri_str("file:///home/user/main.tex"),
            "/home/user/main.tex"
        );
    }
}
