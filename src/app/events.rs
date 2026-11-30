use crate::compiler::runner::{BuildRequest, BuildResult};

/// Typed commands sent from the GTK4 main thread to the background Tokio worker.
#[derive(Debug, Clone)]
pub enum AppCommand {
    /// Start compiling a LaTeX project, cancelling any in-flight build first.
    StartBuild(BuildRequest),
    /// Cancel any active build without starting a new one.
    #[expect(dead_code, reason = "Exposed for explicit cancel action / tests")]
    CancelBuild,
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
    BuildFailedToSpawn { build_id: u64, reason: String },
}
