use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::app::events::{AppCommand, AppEvent};
use crate::compiler::runner::{CompilerError, export_pdf, run_build};
use crate::lsp::texlab::TexLabClient;
use crate::synctex::bridge::{forward_search, inverse_search};

const FILE_WATCH_DEBOUNCE_MS: u64 = 500;
const MAX_FINGERPRINT_SCAN_DEPTH: usize = 6;

type FileFingerprint = Option<(SystemTime, u64)>;

/// Runs the background compiler, SyncTeX, export, and file-watcher worker loop on Tokio.
///
/// Cancels and reaps any active `latexmk` child process before starting a new build so
/// `.build/` artifacts are never written concurrently and zero zombie processes remain.
pub async fn run_worker(
    cmd_rx: async_channel::Receiver<AppCommand>,
    evt_tx: async_channel::Sender<AppEvent>,
) {
    let mut active_cancel: Option<CancellationToken> = None;
    let mut active_task: Option<JoinHandle<()>> = None;
    let mut active_watcher: Option<(PathBuf, RecommendedWatcher)> = None;
    let mut active_lsp: Option<(PathBuf, TexLabClient)> = None;
    let (watch_tx, mut watch_rx) = mpsc::unbounded_channel::<Vec<PathBuf>>();
    let mut pending_watch_paths: HashSet<PathBuf> = HashSet::new();
    let mut debounce_deadline: Option<tokio::time::Instant> = None;
    let mut file_fingerprints: HashMap<PathBuf, FileFingerprint> = HashMap::new();

    loop {
        let sleep_fut = async {
            match debounce_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            cmd_res = cmd_rx.recv() => {
                let Ok(cmd) = cmd_res else {
                    break;
                };
                match cmd {
                    AppCommand::StartBuild(request) => {
                        cancel_and_wait(&mut active_cancel, &mut active_task).await;

                        // Refresh fingerprint for the root tex before compiling so our own
                        // compile reads never trigger spurious rebuilds.
                        if is_compilable_project_file(&request.root_tex) {
                            let fp = disk_fingerprint(&request.root_tex).await;
                            file_fingerprints.insert(request.root_tex.clone(), fp);
                        }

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
                                Err(CompilerError::MissingBinary(bin)) => {
                                    let _ = tx
                                        .send(AppEvent::BuildFailedToSpawn {
                                            build_id,
                                            reason: format!("{bin} not found"),
                                            missing_binary: Some(bin),
                                        })
                                        .await;
                                }
                                Err(err) => {
                                    let _ = tx
                                        .send(AppEvent::BuildFailedToSpawn {
                                            build_id,
                                            reason: err.to_string(),
                                            missing_binary: None,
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
                    AppCommand::ForwardSync(request) => {
                        let tx = evt_tx.clone();
                        tokio::spawn(async move {
                            match forward_search(&request).await {
                                Ok(result) => {
                                    let _ = tx.send(AppEvent::ForwardSyncResolved(result)).await;
                                }
                                Err(err) => {
                                    let _ = tx.send(AppEvent::SyncTexError(err.to_string())).await;
                                }
                            }
                        });
                    }
                    AppCommand::InverseSync(request) => {
                        let tx = evt_tx.clone();
                        tokio::spawn(async move {
                            match inverse_search(&request).await {
                                Ok(target) => {
                                    let _ = tx.send(AppEvent::InverseSyncResolved(target)).await;
                                }
                                Err(err) => {
                                    let _ = tx.send(AppEvent::SyncTexError(err.to_string())).await;
                                }
                            }
                        });
                    }
                    AppCommand::WatchProject { root_dir } => {
                        let already_watching = active_watcher
                            .as_ref()
                            .is_some_and(|(watched, _)| watched == &root_dir);
                        if already_watching {
                            continue;
                        }
                        active_watcher = None;
                        pending_watch_paths.clear();
                        debounce_deadline = None;
                        file_fingerprints.clear();

                        if root_dir.is_dir()
                            && let Ok(watcher) = start_project_watcher(&root_dir, watch_tx.clone())
                        {
                            seed_project_fingerprints(&root_dir, 0, &mut file_fingerprints);
                            active_watcher = Some((root_dir, watcher));
                        }
                    }
                    AppCommand::StopWatcher => {
                        active_watcher = None;
                        pending_watch_paths.clear();
                        debounce_deadline = None;
                        file_fingerprints.clear();
                    }
                    AppCommand::LspStart { root_dir } => {
                        let already_running = active_lsp
                            .as_ref()
                            .is_some_and(|(dir, _)| dir == &root_dir);
                        if already_running {
                            continue;
                        }
                        if let Some((_, old_client)) = active_lsp.take() {
                            old_client.shutdown();
                        }
                        match TexLabClient::start(&root_dir, evt_tx.clone()).await {
                            Ok(client) => {
                                active_lsp = Some((root_dir, client));
                                let _ = evt_tx
                                    .send(AppEvent::LspStatusChanged {
                                        connected: true,
                                        message: Some("texlab connected".to_string()),
                                    })
                                    .await;
                            }
                            Err(err) => {
                                let _ = evt_tx
                                    .send(AppEvent::LspStatusChanged {
                                        connected: false,
                                        message: Some(err.to_string()),
                                    })
                                    .await;
                            }
                        }
                    }
                    AppCommand::LspDidOpen {
                        path,
                        text,
                        version,
                    } => {
                        if let Some((_, ref client)) = active_lsp
                            && let Err(err) = client.did_open(&path, text, version)
                        {
                            let _ = evt_tx
                                .send(AppEvent::LspStatusChanged {
                                    connected: false,
                                    message: Some(err.to_string()),
                                })
                                .await;
                        }
                    }
                    AppCommand::LspDidChange {
                        path,
                        text,
                        version,
                    } => {
                        if let Some((_, ref client)) = active_lsp
                            && let Err(err) = client.did_change(&path, text, version)
                        {
                            let _ = evt_tx
                                .send(AppEvent::LspStatusChanged {
                                    connected: false,
                                    message: Some(err.to_string()),
                                })
                                .await;
                        }
                    }
                    AppCommand::LspRequestCompletion {
                        request_id,
                        path,
                        line,
                        character,
                    } => {
                        if let Some((_, ref mut client)) = active_lsp
                            && let Err(err) =
                                client.request_completion(request_id, &path, line, character).await
                        {
                            let _ = evt_tx
                                .send(AppEvent::LspStatusChanged {
                                    connected: false,
                                    message: Some(err.to_string()),
                                })
                                .await;
                        }
                    }
                    AppCommand::LspShutdown => {
                        if let Some((_, client)) = active_lsp.take() {
                            client.shutdown();
                        }
                    }
                    AppCommand::Shutdown => {
                        active_watcher = None;
                        pending_watch_paths.clear();
                        if let Some((_, client)) = active_lsp.take() {
                            client.shutdown();
                        }
                        cancel_and_wait(&mut active_cancel, &mut active_task).await;
                        break;
                    }
                }
            }
            Some(paths) = watch_rx.recv() => {
                for path in paths {
                    pending_watch_paths.insert(path);
                }
                if !pending_watch_paths.is_empty() {
                    debounce_deadline = Some(
                        tokio::time::Instant::now()
                            + Duration::from_millis(FILE_WATCH_DEBOUNCE_MS),
                    );
                }
            }
            () = sleep_fut, if debounce_deadline.is_some() => {
                debounce_deadline = None;
                let candidates: Vec<PathBuf> = pending_watch_paths.drain().collect();
                let mut changed = Vec::new();

                for path in candidates {
                    if is_compilable_project_file(&path) {
                        let current_fp = disk_fingerprint(&path).await;
                        let unchanged = file_fingerprints
                            .get(&path)
                            .is_some_and(|prev| prev == &current_fp);
                        if unchanged {
                            continue;
                        }
                        file_fingerprints.insert(path.clone(), current_fp);
                    }
                    changed.push(path);
                }

                if !changed.is_empty() {
                    let _ = evt_tx
                        .send(AppEvent::ProjectFilesChanged { paths: changed })
                        .await;
                }
            }
        }
    }

    drop(active_watcher);
    cancel_and_wait(&mut active_cancel, &mut active_task).await;
}

fn start_project_watcher(
    root_dir: &Path,
    watch_tx: mpsc::UnboundedSender<Vec<PathBuf>>,
) -> notify::Result<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else {
            return;
        };
        if !is_mutating_fs_event(&event.kind) {
            return;
        }
        let paths: Vec<PathBuf> = event
            .paths
            .into_iter()
            .filter(|p| !should_ignore_watch_path(p))
            .collect();
        if !paths.is_empty() {
            let _ = watch_tx.send(paths);
        }
    })?;

    watcher.watch(root_dir, RecursiveMode::Recursive)?;
    Ok(watcher)
}

/// Accepts only filesystem events that create, remove, rename, or modify file data.
///
/// Explicitly rejects `EventKind::Access(_)` (such as `inotify` read/close-nowrite emitted
/// when `latexmk`/`pdflatex` reads `.tex` files) and `ModifyKind::Metadata(_)` so compilation
/// never triggers a self-sustaining auto-compile feedback loop.
pub fn is_mutating_fs_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    )
}

/// Returns `true` for build/VCS directories and temporary/swap files that must not trigger rebuilds.
pub fn should_ignore_watch_path(path: &Path) -> bool {
    for component in path.components() {
        if let Component::Normal(part) = component
            && let Some(name) = part.to_str()
            && matches!(name, ".build" | ".git" | "target")
        {
            return true;
        }
    }

    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };

    file_name.starts_with(".#")
        || file_name.starts_with(".texide-export-")
        || file_name.ends_with('~')
        || file_name.ends_with(".swp")
        || file_name.ends_with(".swo")
        || file_name.ends_with(".swx")
        || file_name.ends_with(".tmp")
        || file_name.ends_with(".bak")
}

/// Returns `true` when `path` is a LaTeX/bibliography source file whose external edit warrants rebuild.
pub fn is_compilable_project_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "tex" | "bib" | "cls" | "sty"
    )
}

async fn disk_fingerprint(path: &Path) -> FileFingerprint {
    let meta = tokio::fs::metadata(path).await.ok()?;
    let modified = meta.modified().ok()?;
    Some((modified, meta.len()))
}

fn seed_project_fingerprints(
    dir: &Path,
    depth: usize,
    fingerprints: &mut HashMap<PathBuf, FileFingerprint>,
) {
    if depth >= MAX_FINGERPRINT_SCAN_DEPTH {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for item in read_dir.flatten() {
        let path = item.path();
        if should_ignore_watch_path(&path) {
            continue;
        }
        let Ok(ft) = item.file_type() else {
            continue;
        };
        if ft.is_dir() {
            seed_project_fingerprints(&path, depth + 1, fingerprints);
        } else if ft.is_file()
            && is_compilable_project_file(&path)
            && let Ok(meta) = item.metadata()
            && let Ok(modified) = meta.modified()
        {
            fingerprints.insert(path, Some((modified, meta.len())));
        }
    }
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
    use notify::event::{
        AccessKind, AccessMode, CreateKind, DataChange, MetadataKind, RemoveKind, RenameMode,
    };

    #[test]
    fn filters_notify_event_kinds_to_reject_access_and_metadata() {
        assert!(!is_mutating_fs_event(&EventKind::Access(AccessKind::Open(
            AccessMode::Read
        ))));
        assert!(!is_mutating_fs_event(&EventKind::Access(
            AccessKind::Close(AccessMode::Read)
        )));
        assert!(!is_mutating_fs_event(&EventKind::Access(AccessKind::Read)));
        assert!(!is_mutating_fs_event(&EventKind::Modify(
            ModifyKind::Metadata(MetadataKind::Any)
        )));
        assert!(!is_mutating_fs_event(&EventKind::Other));
        assert!(!is_mutating_fs_event(&EventKind::Any));

        assert!(is_mutating_fs_event(&EventKind::Create(CreateKind::File)));
        assert!(is_mutating_fs_event(&EventKind::Remove(RemoveKind::File)));
        assert!(is_mutating_fs_event(&EventKind::Modify(ModifyKind::Data(
            DataChange::Content
        ))));
        assert!(is_mutating_fs_event(&EventKind::Modify(ModifyKind::Name(
            RenameMode::Both
        ))));
        assert!(is_mutating_fs_event(&EventKind::Modify(ModifyKind::Any)));
    }

    #[test]
    fn filters_build_git_and_swap_paths_from_file_watcher() {
        assert!(should_ignore_watch_path(Path::new("/proj/.build/main.aux")));
        assert!(should_ignore_watch_path(Path::new("/proj/.git/index")));
        assert!(should_ignore_watch_path(Path::new(
            "/proj/chapters/.intro.tex.swp"
        )));
        assert!(should_ignore_watch_path(Path::new("/proj/main.tex~")));
        assert!(should_ignore_watch_path(Path::new(
            "/proj/.texide-export-123-0.tmp"
        )));

        assert!(!should_ignore_watch_path(Path::new(
            "/proj/chapters/intro.tex"
        )));
        assert!(!should_ignore_watch_path(Path::new("/proj/refs.bib")));

        assert!(is_compilable_project_file(Path::new("/proj/refs.bib")));
        assert!(is_compilable_project_file(Path::new(
            "/proj/chapters/intro.TEX"
        )));
        assert!(!is_compilable_project_file(Path::new("/proj/fig.png")));
    }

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
        tokio::time::sleep(Duration::from_millis(100)).await;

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

    #[tokio::test]
    async fn watcher_emits_zero_spurious_events_during_real_latexmk_build() {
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
            "texide_watch_loop_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let chapters_dir = dir.join("chapters");
        std::fs::create_dir_all(&chapters_dir).expect("mkdir chapters");

        let main_tex = dir.join("main.tex");
        let sub_tex = chapters_dir.join("intro.tex");
        std::fs::write(
            &main_tex,
            "\\documentclass{article}\n\\begin{document}\n\\input{chapters/intro.tex}\n\\end{document}\n",
        )
        .expect("write main.tex");
        std::fs::write(&sub_tex, "Initial paragraph.\n").expect("write intro.tex");

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (evt_tx, evt_rx) = async_channel::unbounded();
        let worker_handle = tokio::spawn(run_worker(cmd_rx, evt_tx));

        cmd_tx
            .send(AppCommand::WatchProject {
                root_dir: dir.clone(),
            })
            .await
            .expect("start watch");

        tokio::time::sleep(Duration::from_millis(100)).await;

        cmd_tx
            .send(AppCommand::StartBuild(BuildRequest::new(
                1,
                main_tex.clone(),
                CompilerEngine::PdfLatex,
            )))
            .await
            .expect("start build");

        let mut build_finished = false;
        while !build_finished {
            match evt_rx.recv().await.expect("receive event") {
                AppEvent::BuildFinished(res) => {
                    assert!(res.success);
                    build_finished = true;
                }
                AppEvent::ProjectFilesChanged { paths } => {
                    panic!("unexpected ProjectFilesChanged during latexmk build: {paths:?}");
                }
                _ => {}
            }
        }

        // Wait past the 500 ms debounce window to ensure compiler read-access events
        // never surface as ProjectFilesChanged.
        let window_res = tokio::time::timeout(Duration::from_millis(750), async {
            loop {
                match evt_rx.recv().await {
                    Ok(AppEvent::ProjectFilesChanged { paths }) => {
                        panic!("spurious ProjectFilesChanged after build: {paths:?}");
                    }
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
        })
        .await;
        assert!(window_res.is_err());

        // Now perform a genuine external modification and verify it IS detected.
        std::fs::write(&sub_tex, "Updated external paragraph with extra text.\n")
            .expect("modify intro.tex externally");

        let changed_evt = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(AppEvent::ProjectFilesChanged { paths }) = evt_rx.recv().await {
                    return paths;
                }
            }
        })
        .await
        .expect("external edit triggers ProjectFilesChanged");

        assert!(changed_evt.iter().any(|p| p == &sub_tex));

        cmd_tx.send(AppCommand::Shutdown).await.expect("shutdown");
        worker_handle.await.expect("worker exits cleanly");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
