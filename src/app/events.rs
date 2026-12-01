use std::path::PathBuf;

use crate::compiler::log_parser::Diagnostic;
use crate::compiler::runner::{BuildRequest, BuildResult};
use crate::lsp::texlab::CompletionCandidate;
use crate::synctex::bridge::{
    SyncTexForwardRequest, SyncTexForwardResult, SyncTexInverseRequest, SyncTexTarget,
};

/// Typed commands sent from the GTK4 main thread to the background Tokio worker.
#[derive(Debug, Clone)]
pub enum AppCommand {
    /// Start compiling a LaTeX project, cancelling any in-flight build first.
    StartBuild(BuildRequest),
    /// Cancel any active build without starting a new one.
    #[expect(dead_code, reason = "Exposed for explicit cancel action / tests")]
    CancelBuild,
    /// Atomically export a compiled `.build/<stem>.pdf` to a user-chosen destination path.
    ExportPdf {
        source_pdf: PathBuf,
        destination_pdf: PathBuf,
    },
    /// Run `synctex view` for source line -> PDF coordinates.
    ForwardSync(SyncTexForwardRequest),
    /// Run `synctex edit` for PDF click coordinates -> source file/line.
    InverseSync(SyncTexInverseRequest),
    /// Start or switch recursive debounced project file watching.
    WatchProject { root_dir: PathBuf },
    /// Stop watching project files.
    #[expect(dead_code, reason = "Used when closing active project folder")]
    StopWatcher,
    /// Start or restart the `texlab` LSP server for `root_dir`.
    LspStart { root_dir: PathBuf },
    /// Notify `texlab` that a `.tex` document was opened.
    LspDidOpen {
        path: PathBuf,
        text: String,
        version: i32,
    },
    /// Notify `texlab` of full-document edits.
    LspDidChange {
        path: PathBuf,
        text: String,
        version: i32,
    },
    /// Request autocomplete items at 0-based `(line, character)` for `path`.
    LspRequestCompletion {
        request_id: u64,
        path: PathBuf,
        line: u32,
        character: u32,
    },
    /// Gracefully stop the active `texlab` LSP server.
    LspShutdown,
    /// Terminate background workers cleanly on application exit.
    Shutdown,
}

/// Typed events sent from the background Tokio worker to the GTK4 main thread.
#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub enum AppEvent {
    /// Signals that a build process has been spawned.
    BuildStarted { build_id: u64 },
    /// Signals that a build completed (with success flag and parsed diagnostics).
    BuildFinished(BuildResult),
    /// Signals that an in-flight build was cancelled before completion.
    BuildCancelled { build_id: u64 },
    /// Signals that a build exceeded its configured timeout and was terminated.
    BuildTimedOut { build_id: u64, timeout_secs: u64 },
    /// Signals that spawning or configuring `latexmk` failed.
    BuildFailedToSpawn {
        build_id: u64,
        reason: String,
        missing_binary: Option<String>,
    },
    /// Signals that an asynchronous PDF export completed cleanly.
    ExportFinished { destination_pdf: PathBuf },
    /// Signals that an asynchronous PDF export failed.
    ExportFailed {
        destination_pdf: PathBuf,
        reason: String,
    },
    /// Signals that `synctex view` resolved target PDF boxes.
    ForwardSyncResolved(SyncTexForwardResult),
    /// Signals that `synctex edit` resolved a source file and line.
    InverseSyncResolved(SyncTexTarget),
    /// Signals a SyncTeX invocation or lookup error.
    SyncTexError(String),
    /// Signals debounced external filesystem changes in the active project directory.
    ProjectFilesChanged { paths: Vec<PathBuf> },
    /// Real-time diagnostics published by `texlab`.
    LspDiagnostics {
        file: PathBuf,
        diagnostics: Vec<Diagnostic>,
    },
    /// Completion candidates returned by `texlab`.
    LspCompletions {
        request_id: u64,
        items: Vec<CompletionCandidate>,
    },
    /// Connection status notification for `texlab` LSP.
    LspStatusChanged {
        connected: bool,
        message: Option<String>,
    },
}
