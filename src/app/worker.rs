use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::app::events::{AppCommand, AppEvent};
use crate::compiler::runner::{CompilerError, export_pdf, run_build};

/// Runs the background compiler worker loop on the Tokio runtime.
///
/// Cancels and reaps any active `latexmk` child process before starting a new build so
/// `.build/` artifacts are never written concurrently and zero zombie processes remain.
pub async fn run_worker(
    cmd_rx: async_channel::Receiver<AppCommand>,
    evt_tx: async_channel::Sender<AppEvent>,
) {
    let mut active_cancel: Option<CancellationToken> = None;
    let mut active_task: Option<JoinHandle<()>> = None;

    while let Ok(cmd) = cmd_rx.recv().await {
        match cmd {
            AppCommand::StartBuild(request) => {
                cancel_and_wait(&mut active_cancel, &mut active_task).await;

                let token = CancellationToken::new();
                let build_id = request.build_id;
                let timeout_secs = request.timeout_secs;
                let child_token = token.clone();
                let tx = evt_tx.clone();

                let _ = tx.send(AppEvent::BuildStarted { build_id }).await;

                let handle = tokio::spawn(async move {
                    match run_build(&request, child_token).await {
                        Ok(result) => {
                            let _ = tx.send(AppEvent::BuildFinished(result)).await;
                        }
                        Err(CompilerError::Cancelled) => {
                            let _ = tx.send(AppEvent::BuildCancelled { build_id }).await;
                        }
                        Err(CompilerError::TimedOut(_)) => {
                            let _ = tx
                                .send(AppEvent::BuildTimedOut {
                                    build_id,
                                    timeout_secs,
                                })
                                .await;
                        }
                        Err(err) => {
                            let _ = tx
                                .send(AppEvent::BuildFailedToSpawn {
                                    build_id,
                                    reason: err.to_string(),
                                })
                                .await;
                        }
                    }
                });

                active_cancel = Some(token);
                active_task = Some(handle);
            }
            AppCommand::CancelBuild => {
                cancel_and_wait(&mut active_cancel, &mut active_task).await;
            }
            AppCommand::ExportPdf {
                source_pdf,
                destination_pdf,
            } => {
                let tx = evt_tx.clone();
                tokio::spawn(async move {
                    match export_pdf(&source_pdf, &destination_pdf).await {
                        Ok(()) => {
                            let _ = tx.send(AppEvent::ExportFinished { destination_pdf }).await;
                        }
                        Err(err) => {
                            let _ = tx
                                .send(AppEvent::ExportFailed {
                                    destination_pdf,
                                    reason: err.to_string(),
                                })
                                .await;
                        }
                    }
                });
            }
            AppCommand::Shutdown => {
                cancel_and_wait(&mut active_cancel, &mut active_task).await;
                break;
            }
        }
    }

    cancel_and_wait(&mut active_cancel, &mut active_task).await;
}

async fn cancel_and_wait(
    active_cancel: &mut Option<CancellationToken>,
    active_task: &mut Option<JoinHandle<()>>,
) {
    if let Some(token) = active_cancel.take() {
        token.cancel();
    }
    if let Some(handle) = active_task.take() {
        let _ = handle.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::state::CompilerEngine;
    use crate::compiler::runner::BuildRequest;
    use std::path::PathBuf;

    #[tokio::test]
    async fn worker_shuts_down_cleanly_on_shutdown_command() {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (evt_tx, evt_rx) = async_channel::unbounded();

        let worker_handle = tokio::spawn(run_worker(cmd_rx, evt_tx));

        cmd_tx
            .send(AppCommand::StartBuild(BuildRequest::new(
                1,
                PathBuf::from("/nonexistent_texide_path/missing.tex"),
                CompilerEngine::PdfLatex,
            )))
            .await
            .expect("send build");

        let first = evt_rx.recv().await.expect("started event");
        assert!(matches!(first, AppEvent::BuildStarted { build_id: 1 }));

        let second = evt_rx.recv().await.expect("failure event");
        assert!(matches!(
            second,
            AppEvent::BuildFailedToSpawn { build_id: 1, .. }
        ));

        cmd_tx.send(AppCommand::Shutdown).await.expect("shutdown");
        worker_handle.await.expect("worker exits cleanly");
    }

    #[tokio::test]
    async fn worker_cancels_inflight_build_when_new_build_starts() {
        let has_latexmk = std::process::Command::new("which")
            .arg("latexmk")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !has_latexmk {
            return;
        }

        let unique = format!(
            "texide_worker_cancel_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let slow_tex = dir.join("slow.tex");
        std::fs::write(
            &slow_tex,
            "\\documentclass{article}\n\\begin{document}\n\\newcount\\n\\loop\\ifnum\\n<1\\repeat\n\\end{document}\n",
        )
        .expect("write slow tex");

        let fast_tex = dir.join("fast.tex");
        std::fs::write(
            &fast_tex,
            "\\documentclass{article}\n\\begin{document}\nFast build.\n\\end{document}\n",
        )
        .expect("write fast tex");

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (evt_tx, evt_rx) = async_channel::unbounded();
        let worker_handle = tokio::spawn(run_worker(cmd_rx, evt_tx));

        cmd_tx
            .send(AppCommand::StartBuild(BuildRequest::new(
                1,
                slow_tex,
                CompilerEngine::PdfLatex,
            )))
            .await
            .expect("send build 1");

        // Allow build 1 to spawn before cancelling with build 2.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        cmd_tx
            .send(AppCommand::StartBuild(BuildRequest::new(
                2,
                fast_tex,
                CompilerEngine::PdfLatex,
            )))
            .await
            .expect("send build 2");

        let mut saw_cancelled_1 = false;
        let mut saw_finished_2 = false;
        while !saw_cancelled_1 || !saw_finished_2 {
            let evt = evt_rx.recv().await.expect("receive event");
            match evt {
                AppEvent::BuildCancelled { build_id: 1 } => saw_cancelled_1 = true,
                AppEvent::BuildFinished(res) if res.build_id == 2 => {
                    assert!(res.success);
                    saw_finished_2 = true;
                }
                _ => {}
            }
        }

        cmd_tx.send(AppCommand::Shutdown).await.expect("shutdown");
        worker_handle.await.expect("worker exits cleanly");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
