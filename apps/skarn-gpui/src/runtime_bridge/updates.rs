use super::*;

impl RuntimeBridge {
    // -----------------------------------------------------------------------
    // Stage G6: Native GPUI auto-updater
    // -----------------------------------------------------------------------

    pub fn set_check_updates_on_startup(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.check_updates_on_startup = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.local_only {
            self._update_task = Task::ready(());
            self.update_status = UpdateStatus::BlockedLocalOnly;
            self.push_toast(
                ToastTone::Warn,
                "Update check blocked",
                Some("Disable Local-only privacy mode to check for updates.".into()),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        if !crate::updates::UPDATES_ENABLED {
            self.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Checking;
        cx.notify();
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let outcome = skarn_runtime::async_rt::spawn(check_for_update(false)).await;
            let _ = this.update(cx, |bridge, cx| {
                if bridge.local_only {
                    bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    cx.notify();
                    return;
                }
                match outcome {
                    Ok(Ok(info)) => {
                        if info.newer {
                            let tag = info.latest_tag.clone();
                            bridge.update_status = UpdateStatus::UpdateAvailable(Box::new(info));
                            bridge.push_toast(
                                ToastTone::Info,
                                format!("Update available: {tag}"),
                                Some("Ready to download & verify signature in Settings.".into()),
                                None,
                                cx,
                            );
                        } else {
                            bridge.update_status = UpdateStatus::UpToDate {
                                checked_version: crate::updates::CURRENT_VERSION.to_string(),
                            };
                        }
                    }
                    Ok(Err(UpdateError::LocalOnly)) => {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    }
                    Ok(Err(UpdateError::Disabled(msg))) => {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                    }
                    Ok(Err(UpdateError::LaunchBlocked {
                        message,
                        release_url,
                    })) => {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: message.clone(),
                            release_url,
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(message),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Ok(Err(UpdateError::Failed(msg))) => {
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Err(join_err) => {
                        let msg = format!("Update task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    pub fn download_and_install_update(&mut self, cx: &mut Context<Self>) {
        if self.local_only {
            self.update_status = UpdateStatus::BlockedLocalOnly;
            cx.notify();
            return;
        }
        let release: UpdateCheckResult = match &self.update_status {
            UpdateStatus::UpdateAvailable(info) if info.newer && info.installer_available => {
                info.as_ref().clone()
            }
            _ => return,
        };
        if !crate::updates::UPDATES_ENABLED {
            self.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Downloading {
            downloaded: 0,
            total: release.installer.as_ref().map(|a| a.size).unwrap_or(0),
        };
        cx.notify();

        let local_only = self.local_only;
        let release_tag = release.latest_tag.clone();
        let release_url = release.release_url.clone();
        let init_total = release.installer.as_ref().map(|a| a.size).unwrap_or(0);
        let progress_state = Arc::new(UpdateDownloadProgress::new(init_total));
        let progress_for_worker = Arc::clone(&progress_state);
        let progress_for_ui = Arc::clone(&progress_state);
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let worker = skarn_runtime::async_rt::spawn(async move {
                let cb = progress_for_worker.callback();
                let res = download_and_verify_update(&release, local_only, &cb).await;
                progress_for_worker.mark_done();
                res
            });
            let mut last_reported = (0u64, init_total);
            while !progress_for_ui.is_done() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let snap = progress_for_ui.snapshot();
                if snap != last_reported {
                    last_reported = snap;
                    let _ = this.update(cx, |bridge, cx| {
                        if matches!(bridge.update_status, UpdateStatus::Downloading { .. }) {
                            bridge.update_status = UpdateStatus::Downloading {
                                downloaded: snap.0,
                                total: snap.1,
                            };
                            cx.notify();
                        }
                    });
                }
            }
            let outcome = worker.await;
            let install_path = match outcome {
                Ok(Ok(setup_path)) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::Installing;
                        cx.notify();
                    });
                    Some(setup_path)
                }
                Ok(Err(UpdateError::LocalOnly)) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::Disabled(msg))) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::LaunchBlocked {
                    message,
                    release_url,
                })) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: message.clone(),
                            release_url,
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update launch blocked",
                            Some(message),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::Failed(msg))) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: msg.clone(),
                            release_url: release_url.clone(),
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update verification failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
                Err(join_err) => {
                    let _ = this.update(cx, |bridge, cx| {
                        let msg = format!("Update download task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update download failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
            };
            let mut exit_after_installing = false;
            if let Some(setup_path) = install_path {
                let release_url_for_worker = release_url.clone();
                let install_res =
                    cx.background_executor()
                        .spawn(async move {
                            install_verified_update(&setup_path, &release_url_for_worker)
                        })
                        .await;
                let _ = this.update(cx, |bridge, cx| {
                    match install_res {
                        Ok(InstallOutcome::ExitToComplete) => {
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Installer started",
                                Some("Skarn will restart once the upgrade finishes.".into()),
                                None,
                                cx,
                            );
                            exit_after_installing = true;
                        }
                        Ok(InstallOutcome::RestartRequired) => {
                            bridge.update_status = UpdateStatus::RestartRequired {
                                tag: release_tag.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Update ready",
                                Some("Restart Skarn to finish updating.".into()),
                                None,
                                cx,
                            );
                        }
                        Ok(InstallOutcome::ManualInstall { path, command }) => {
                            bridge.update_status = UpdateStatus::ManualInstall {
                                path,
                                command,
                                release_url: release_url.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Info,
                                "Verified update downloaded",
                                Some(
                                    "Run the install command shown in Settings -> Updates.".into(),
                                ),
                                None,
                                cx,
                            );
                        }
                        Err(UpdateError::LaunchBlocked {
                            message,
                            release_url,
                        }) => {
                            bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                                message: message.clone(),
                                release_url,
                            };
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch blocked",
                                Some(message),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                        Err(err) => {
                            let msg = err.message().to_string();
                            bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                                message: msg.clone(),
                                release_url: release_url.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch failed",
                                Some(msg),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            }
            if exit_after_installing {
                // Allow the Installing callout + toast one brief paint cycle before quitting.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                cx.update(|cx| cx.quit());
            }
        });
    }
}
