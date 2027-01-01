use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skarn_protocol::{FrontendEvent, PlaneId, PlaneInstallState, ProtocolErrorDto};

use crate::cli_process::{find_executable, is_runnable_file, run_bounded_cli_probe};
use crate::state::EventLog;

use super::paths::{
    managed_plane_display_name, relocate_binary_atomic, resolve_npm_prefix_executable,
    INSTALL_COMMAND_TIMEOUT, MAX_INSTALL_OUTPUT_BYTES,
};
use super::plan::{build_install_plan, concise_install_error, sanitize_output_snippet};
use super::uninstall::{
    plan_plane_uninstall, validate_safe_uninstall_dir, validate_safe_uninstall_file,
    UninstallTarget,
};

/// Manages explicit user-triggered one-click CLI installs for external coding planes.
pub struct PlaneInstaller {
    states: Mutex<BTreeMap<PlaneId, PlaneInstallState>>,
    in_flight: Arc<Mutex<BTreeSet<PlaneId>>>,
    timeout: Duration,
}

impl Default for PlaneInstaller {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaneInstaller {
    pub fn new() -> Self {
        Self {
            states: Mutex::new(BTreeMap::new()),
            in_flight: Arc::new(Mutex::new(BTreeSet::new())),
            timeout: INSTALL_COMMAND_TIMEOUT,
        }
    }

    /// Return the current cached install state map (secret-free).
    pub fn snapshot(&self) -> BTreeMap<PlaneId, PlaneInstallState> {
        self.states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn emit_snapshot(&self, log: &EventLog) {
        let installs = self.snapshot();
        log.record(FrontendEvent::PlaneInstallsChanged { installs }, None);
    }

    /// Start an explicit user-triggered one-click CLI install for `plane_id`.
    ///
    /// Strictly refuses execution when `local_only` is `true` and deduplicates
    /// concurrent clicks for the same `plane_id`.
    pub fn start_install<F>(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        target_root: PathBuf,
        use_custom_root: bool,
        local_only: bool,
        on_installed: F,
    ) -> Result<(), ProtocolErrorDto>
    where
        F: FnOnce(PlaneId, PathBuf) + Send + 'static,
    {
        if local_only {
            return Err(ProtocolErrorDto::new(
                "local_only_mode",
                "One-click CLI install is disabled in Local-only privacy mode.",
                false,
            ));
        }

        if !target_root.is_absolute() {
            return Err(ProtocolErrorDto::new(
                "invalid_install_dir",
                "Install directory must be an absolute path.",
                false,
            ));
        }

        let npm_path = find_executable(&["npm"], &[]);
        let plan = build_install_plan(plane_id, &target_root, use_custom_root, npm_path)?;

        {
            let mut active = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
            if !active.insert(plane_id.clone()) {
                return Ok(());
            }
        }

        // Snapshot which default binary paths existed *before* running the official script
        // so we only delete a leftover default copy if this install created it cleanly.
        let preexisting_defaults: BTreeSet<PathBuf> = plan
            .default_candidates
            .iter()
            .filter(|p| p.exists())
            .cloned()
            .collect();

        {
            let mut map = self.states.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                plane_id.clone(),
                PlaneInstallState::Installing {
                    message: format!("Installing {}…", plan.display_name),
                },
            );
        }
        self.emit_snapshot(&log);

        let installer = Arc::clone(self);
        let in_flight = Arc::clone(&self.in_flight);
        let timeout = self.timeout;
        let pid = plane_id.clone();

        crate::async_rt::spawn(async move {
            struct ClaimGuard {
                in_flight: Arc<Mutex<BTreeSet<PlaneId>>>,
                pid: PlaneId,
            }
            impl Drop for ClaimGuard {
                fn drop(&mut self) {
                    self.in_flight
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&self.pid);
                }
            }
            let _guard = ClaimGuard {
                in_flight,
                pid: pid.clone(),
            };

            if let Err(err) = std::fs::create_dir_all(&plan.target_dir) {
                let mut map = installer.states.lock().unwrap_or_else(|p| p.into_inner());
                map.insert(
                    pid,
                    PlaneInstallState::Failed {
                        error: format!(
                            "Could not create install directory {}: {err}",
                            plan.target_dir.display()
                        ),
                        output_snippet: None,
                    },
                );
                drop(map);
                installer.emit_snapshot(&log);
                return;
            }

            let cwd = plan.target_dir.clone();
            let result = run_bounded_cli_probe(
                &plan.program,
                &plan.args,
                &cwd,
                &[],
                timeout,
                MAX_INSTALL_OUTPUT_BYTES,
            )
            .await;

            let next_state = match result {
                Ok(out) if out.timed_out => PlaneInstallState::Failed {
                    error: format!(
                        "{} install timed out after {}s.",
                        plan.display_name,
                        timeout.as_secs()
                    ),
                    output_snippet: sanitize_output_snippet(&out.stdout, &out.stderr),
                },
                Ok(out) if out.success => {
                    let snippet = sanitize_output_snippet(&out.stdout, &out.stderr);
                    if let Some(ref prefix) = plan.npm_prefix_dir {
                        match resolve_npm_prefix_executable(prefix, &plan.bin_name) {
                            Some(exe) => {
                                let clean = skarn_fs::strip_verbatim_path(&exe);
                                on_installed(pid.clone(), clean.clone());
                                PlaneInstallState::Installed {
                                    resolved_path: clean.to_string_lossy().into_owned(),
                                }
                            }
                            None => PlaneInstallState::Failed {
                                error: format!(
                                    "{} install finished, but the executable was not found in {}.",
                                    plan.display_name,
                                    prefix.display()
                                ),
                                output_snippet: snippet,
                            },
                        }
                    } else {
                        let located = plan
                            .default_candidates
                            .iter()
                            .find(|p| is_runnable_file(p))
                            .cloned()
                            .or_else(|| find_executable(&[plan.bin_name.as_str()], &[]));
                        match (located, plan.relocate_to) {
                            (Some(src), Some(dest)) if src != dest => {
                                let remove_src = !preexisting_defaults.contains(&src);
                                match relocate_binary_atomic(&src, &dest, remove_src) {
                                    Ok(()) => {
                                        let clean = skarn_fs::strip_verbatim_path(&dest);
                                        on_installed(pid.clone(), clean.clone());
                                        PlaneInstallState::Installed {
                                            resolved_path: clean.to_string_lossy().into_owned(),
                                        }
                                    }
                                    Err(err) => PlaneInstallState::Failed {
                                        error: format!(
                                            "{} installed to {} but failed to move into {}: {err}",
                                            plan.display_name,
                                            src.display(),
                                            dest.display()
                                        ),
                                        output_snippet: snippet,
                                    },
                                }
                            }
                            (Some(exe), _) => {
                                let clean = skarn_fs::strip_verbatim_path(&exe);
                                on_installed(pid.clone(), clean.clone());
                                PlaneInstallState::Installed {
                                    resolved_path: clean.to_string_lossy().into_owned(),
                                }
                            }
                            (None, _) => {
                                let hint = if pid.as_str() == skarn_protocol::CLAUDE_AGENT_PLANE_ID
                                {
                                    " Install Node.js/npm to install into a custom folder, or run the manual installer."
                                } else {
                                    ""
                                };
                                PlaneInstallState::Failed {
                                    error: format!(
                                        "{} installer finished, but `{}` was not detected.{hint}",
                                        plan.display_name, plan.bin_name
                                    ),
                                    output_snippet: snippet,
                                }
                            }
                        }
                    }
                }
                Ok(out) => {
                    let snippet = sanitize_output_snippet(&out.stdout, &out.stderr);
                    let error =
                        concise_install_error(plan.display_name, out.exit_code, snippet.as_deref());
                    PlaneInstallState::Failed {
                        error,
                        output_snippet: snippet,
                    }
                }
                Err(err) => PlaneInstallState::Failed {
                    error: format!("{} install failed to start: {err}", plan.display_name),
                    output_snippet: None,
                },
            };

            installer
                .states
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(pid, next_state);
            installer.emit_snapshot(&log);
        });

        Ok(())
    }

    /// Remove an installed external plane CLI strictly according to [`plan_plane_uninstall`].
    ///
    /// Allowed even when `local_only == true` (deleting local files is completely offline).
    /// Rejects planes with an active streaming turn (`session_busy`) and closes idle
    /// subprocesses before deleting so Windows releases executable file locks.
    #[allow(clippy::too_many_arguments)]
    pub fn start_uninstall<F>(
        self: &Arc<Self>,
        engine: &Arc<crate::sessions::SessionEngine>,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        resolved_exe: &Path,
        custom_install_root: Option<PathBuf>,
        on_uninstalled: F,
    ) -> Result<(), ProtocolErrorDto>
    where
        F: FnOnce(PlaneId) + Send + 'static,
    {
        let display_name = managed_plane_display_name(plane_id);
        let npm_path = find_executable(&["npm"], &[]);
        let target = plan_plane_uninstall(
            plane_id,
            resolved_exe,
            custom_install_root.as_deref(),
            npm_path,
        )
        .map_err(|msg| ProtocolErrorDto::new("unsafe_uninstall_target", msg, false))?;

        let claimed = engine.try_claim_plane_update(plane_id)?;
        if !claimed {
            return Err(ProtocolErrorDto::new(
                "plane_busy",
                format!("{display_name} is busy. Wait for the current operation to finish."),
                false,
            ));
        }

        {
            let mut active = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
            if !active.insert(plane_id.clone()) {
                engine.planes().finish_plane_update(plane_id);
                return Ok(());
            }
        }

        {
            let mut map = self.states.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                plane_id.clone(),
                PlaneInstallState::Uninstalling {
                    message: format!("Uninstalling {display_name}…"),
                },
            );
        }
        self.emit_snapshot(&log);

        let installer = Arc::clone(self);
        let in_flight = Arc::clone(&self.in_flight);
        let engine_for_task = Arc::clone(engine);
        let timeout = self.timeout;
        let pid = plane_id.clone();

        crate::async_rt::spawn(async move {
            struct ClaimGuard {
                in_flight: Arc<Mutex<BTreeSet<PlaneId>>>,
                engine: Arc<crate::sessions::SessionEngine>,
                pid: PlaneId,
            }
            impl Drop for ClaimGuard {
                fn drop(&mut self) {
                    self.in_flight
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&self.pid);
                    self.engine.planes().finish_plane_update(&self.pid);
                }
            }
            let _guard = ClaimGuard {
                in_flight,
                engine: Arc::clone(&engine_for_task),
                pid: pid.clone(),
            };

            // Release any Windows file locks held by idle persistent subprocesses.
            engine_for_task.planes().close_all_sessions_for(&pid).await;

            let removal_res: Result<(), (String, Option<String>)> = match target {
                UninstallTarget::RemoveDirectory(dir) => match validate_safe_uninstall_dir(&dir) {
                    Ok(safe_dir) => tokio::task::spawn_blocking(move || {
                        if safe_dir.exists() {
                            std::fs::remove_dir_all(&safe_dir).map_err(|err| {
                                (
                                    format!(
                                        "Could not remove {}: {err}",
                                        skarn_fs::display_path(&safe_dir)
                                    ),
                                    None,
                                )
                            })
                        } else {
                            Ok(())
                        }
                    })
                    .await
                    .unwrap_or_else(|err| Err((format!("Uninstall task failed: {err}"), None))),
                    Err(msg) => Err((msg, None)),
                },
                UninstallTarget::RemoveExecutable {
                    exe,
                    prune_empty_parent,
                } => match validate_safe_uninstall_file(&exe) {
                    Ok(safe_exe) => tokio::task::spawn_blocking(move || {
                        if safe_exe.exists() {
                            std::fs::remove_file(&safe_exe).map_err(|err| {
                                (
                                    format!(
                                        "Could not remove {}: {err}",
                                        skarn_fs::display_path(&safe_exe)
                                    ),
                                    None,
                                )
                            })?;
                        }
                        if let Some(parent) = prune_empty_parent {
                            if validate_safe_uninstall_dir(&parent).is_ok() {
                                let _ = std::fs::remove_dir(&parent);
                            }
                        }
                        Ok(())
                    })
                    .await
                    .unwrap_or_else(|err| Err((format!("Uninstall task failed: {err}"), None))),
                    Err(msg) => Err((msg, None)),
                },
                UninstallTarget::GlobalNpmPackage { npm, package_name } => {
                    let args = vec![
                        "uninstall".to_owned(),
                        "-g".to_owned(),
                        package_name.clone(),
                    ];
                    let cwd = std::env::temp_dir();
                    match run_bounded_cli_probe(
                        &npm,
                        &args,
                        &cwd,
                        &[],
                        timeout,
                        MAX_INSTALL_OUTPUT_BYTES,
                    )
                    .await
                    {
                        Ok(out) if out.timed_out => Err((
                            format!(
                                "{display_name} uninstall timed out after {}s.",
                                timeout.as_secs()
                            ),
                            sanitize_output_snippet(&out.stdout, &out.stderr),
                        )),
                        Ok(out) if out.success => Ok(()),
                        Ok(out) => {
                            let snippet = sanitize_output_snippet(&out.stdout, &out.stderr);
                            let err = concise_install_error(
                                display_name,
                                out.exit_code,
                                snippet.as_deref(),
                            )
                            .replace("install failed", "uninstall failed");
                            Err((err, snippet))
                        }
                        Err(err) => Err((
                            format!("{display_name} uninstall failed to start: {err}"),
                            None,
                        )),
                    }
                }
            };

            match removal_res {
                Ok(()) => {
                    on_uninstalled(pid.clone());
                    installer
                        .states
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&pid);
                }
                Err((error, output_snippet)) => {
                    installer
                        .states
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(
                            pid,
                            PlaneInstallState::Failed {
                                error,
                                output_snippet,
                            },
                        );
                }
            }
            installer.emit_snapshot(&log);
        });

        Ok(())
    }
}
