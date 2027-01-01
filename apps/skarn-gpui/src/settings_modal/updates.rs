use super::*;

impl SettingsModalView {
    fn render_release_notes_box(
        id: &'static str,
        notes: &str,
        max_h_px: f32,
        t: StudioTheme,
    ) -> gpui::AnyElement {
        div()
            .id(id)
            .w_full()
            .min_w_0()
            .max_h(px(max_h_px))
            .overflow_y_scroll()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(t.well)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .children(notes.lines().map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return div().h(px(SPACE_1)).flex_shrink_0().into_any_element();
                }
                let is_bullet = trimmed.starts_with("• ");
                let is_heading = !is_bullet
                    && matches!(
                        trimmed,
                        "Added" | "Fixed" | "Changed" | "Removed" | "Security"
                    );
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .when(is_bullet, |el| el.pl(px(SPACE_2)))
                    .text_size(px(if is_heading { TYPE_BADGE } else { TYPE_META }))
                    .font_weight(if is_heading {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_heading {
                        t.ink_bright
                    } else {
                        t.ink_secondary
                    })
                    .child(trimmed.to_string())
                    .into_any_element()
            }))
            .into_any_element()
    }

    pub(super) fn render_updates_tab(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (local_only, auto_check, status) = self.bridge.read_with(cx, |b, _| {
            (
                b.local_only,
                b.check_updates_on_startup,
                b.update_status.clone(),
            )
        });

        let is_busy = matches!(
            status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installing
        );

        let status_callout = match &status {
            UpdateStatus::Idle => None,
            UpdateStatus::Checking => Some((
                CalloutTone::Info,
                "Checking for updates…".to_string(),
                Some(UPDATES_CHECKING_DETAIL.into()),
            )),
            UpdateStatus::UpToDate { checked_version } => Some((
                CalloutTone::Ok,
                "You are up to date".to_string(),
                Some(format!("Skarn v{checked_version} is up to date.")),
            )),
            UpdateStatus::UpdateAvailable(info) => Some((
                CalloutTone::Info,
                format!("Update available: {}", info.latest_tag),
                Some(if info.installer_available {
                    "Signed release is ready. Download & Install verifies the Ed25519 Minisign signature and SHA-256 before installing."
                        .to_string()
                } else {
                    format!(
                        "Release found at {}, but a signed package + SHA256SUMS.txt.minisig pair is not attached.",
                        info.release_url
                    )
                }),
            )),
            UpdateStatus::Downloading { downloaded, total } => {
                let detail = if *total > 0 {
                    let pct = (*downloaded as f64 / *total as f64 * 100.0).min(100.0);
                    format!("{pct:.0}% downloaded ({downloaded} / {total} bytes)")
                } else {
                    format!("{downloaded} bytes downloaded")
                };
                Some((
                    CalloutTone::Info,
                    "Downloading & verifying signature…".to_string(),
                    Some(detail),
                ))
            }
            UpdateStatus::Installing => Some((
                CalloutTone::Ok,
                "Launching installer…".to_string(),
                Some("Skarn will reopen automatically after the upgrade completes.".into()),
            )),
            UpdateStatus::RestartRequired { tag } => Some((
                CalloutTone::Ok,
                "Restart to finish update".to_string(),
                Some(format!(
                    "Skarn {tag} has been verified and staged. Restart to apply it."
                )),
            )),
            UpdateStatus::ManualInstall { path, command, .. } => Some((
                CalloutTone::Info,
                "Verified update downloaded".to_string(),
                Some(format!("Verified at {}. Run: {command}", path.display())),
            )),
            UpdateStatus::BlockedLocalOnly => Some((
                CalloutTone::Warn,
                "Blocked by Local-only privacy mode".to_string(),
                Some("Zero outbound update checks occur while Local-only mode is enabled.".into()),
            )),
            UpdateStatus::Disabled(msg) => Some((
                CalloutTone::Info,
                UPDATES_PAUSED_TITLE.to_string(),
                Some(msg.clone()),
            )),
            UpdateStatus::Failed(msg) => Some((
                CalloutTone::Error,
                "Update error".to_string(),
                Some(msg.clone()),
            )),
            UpdateStatus::FailedWithReleaseUrl { message, .. } => Some((
                CalloutTone::Error,
                "Update error".to_string(),
                Some(message.clone()),
            )),
        };

        let installable_release = match &status {
            UpdateStatus::UpdateAvailable(info) if info.newer && info.installer_available => {
                Some(info.latest_tag.clone())
            }
            _ => None,
        };
        let restart_ready = matches!(&status, UpdateStatus::RestartRequired { .. });
        let copy_manual_cmd = match &status {
            UpdateStatus::ManualInstall { command, .. } => Some(command.clone()),
            _ => None,
        };
        let fallback_release_url = match &status {
            UpdateStatus::FailedWithReleaseUrl { release_url, .. }
            | UpdateStatus::ManualInstall { release_url, .. } => Some(release_url.clone()),
            UpdateStatus::UpdateAvailable(info) if !info.installer_available => {
                Some(info.release_url.clone())
            }
            _ => None,
        };
        let downloading_progress = match &status {
            UpdateStatus::Downloading { downloaded, total } => Some((*downloaded, *total)),
            _ => None,
        };
        let available_release_notes = match &status {
            UpdateStatus::UpdateAvailable(info) => Some((
                info.latest_tag.clone(),
                info.release_notes.clone().unwrap_or_else(|| {
                    "No release notes provided for this release. Open GitHub Releases for details."
                        .to_string()
                }),
            )),
            _ => None,
        };
        let current_highlights = self.highlights_expanded.then(current_version_highlights);

        let version_card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("CURRENT VERSION"),
                    )
                    .child(
                        mono_label(TYPE_BODY, t.ink_bright)
                            .w_full()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("v{CURRENT_VERSION}")),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(REPOSITORY_URL),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_2))
                    .when(restart_ready, |row| {
                        row.child(
                            StudioButton::new(
                                "settings-restart-update-btn",
                                "Restart to finish update",
                                t,
                                ButtonVariant::Accent,
                                Some(StudioIcon::Refresh),
                                false,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let spawn_res = std::env::current_exe().and_then(|exe| {
                                    std::process::Command::new(exe)
                                        .stdin(std::process::Stdio::null())
                                        .stdout(std::process::Stdio::null())
                                        .stderr(std::process::Stdio::null())
                                        .spawn()
                                });
                                match spawn_res {
                                    Ok(_) => cx.quit(),
                                    Err(err) => {
                                        this.bridge.update(cx, |b, cx| {
                                            b.push_toast(
                                                crate::toasts::ToastTone::Error,
                                                "Restart failed",
                                                Some(format!(
                                                    "Could not relaunch Skarn automatically: {err}"
                                                )),
                                                Some(crate::sound::SoundCue::Error),
                                                cx,
                                            );
                                        });
                                    }
                                }
                            })),
                        )
                    })
                    .when_some(copy_manual_cmd, |row, cmd| {
                        row.child(
                            StudioButton::new(
                                "settings-copy-update-cmd-btn",
                                "Copy install command",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Copy),
                                false,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        cmd.clone(),
                                    ));
                                    this.bridge.update(cx, |b, cx| {
                                        b.push_toast(
                                            crate::toasts::ToastTone::Ok,
                                            "Install command copied",
                                            None,
                                            None,
                                            cx,
                                        );
                                    });
                                },
                            )),
                        )
                    })
                    .when_some(fallback_release_url, |row, url| {
                        row.child(
                            StudioButton::new(
                                "settings-open-release-url-btn",
                                "Open Release Page",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Globe),
                                false,
                            )
                            .on_click(move |_, _, _| {
                                crate::ui::context_menu::open_url_externally(&url);
                            }),
                        )
                    })
                    .when_some(installable_release, |row, tag| {
                        row.child(
                            StudioButton::new(
                                "settings-download-install-btn",
                                format!("Download & Install {tag}"),
                                t,
                                ButtonVariant::Accent,
                                Some(StudioIcon::Refresh),
                                local_only || is_busy,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.download_and_install_update(cx);
                                });
                            })),
                        )
                    })
                    .child(
                        StudioButton::new(
                            "settings-check-updates-btn",
                            if matches!(status, UpdateStatus::Checking) {
                                "Checking…"
                            } else {
                                "Check for updates"
                            },
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Refresh),
                            local_only || is_busy,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.check_for_updates(cx);
                            });
                        })),
                    ),
            );
        #[cfg(test)]
        let version_card = version_card.child(probe_card(
            self.bounds_capture.clone(),
            "updates.version_card",
        ));

        let auto_update_card = StudioToggleRow::render(
            t,
            StudioIcon::Shield,
            if auto_check && !local_only {
                t.pyrite
            } else {
                t.ink_muted
            },
            if auto_check && !local_only {
                t.pyrite
            } else {
                t.grid_minor
            },
            "Check automatically on startup",
            UPDATES_AUTO_CHECK_DESC,
            StudioButton::new(
                "settings-auto-update-toggle",
                if auto_check && local_only {
                    "Paused (Local-only)"
                } else if auto_check {
                    "Enabled"
                } else {
                    "Off"
                },
                t,
                if auto_check && !local_only {
                    ButtonVariant::Accent
                } else {
                    ButtonVariant::Hairline
                },
                None,
                false,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bridge.update(cx, |b, cx| {
                    b.set_check_updates_on_startup(!auto_check, cx);
                });
            }))
            .into_any_element(),
        );
        #[cfg(test)]
        let auto_update_card = auto_update_card.child(probe_card(
            self.bounds_capture.clone(),
            "updates.auto_update_card",
        ));

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(TYPE_HEADING))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_bright)
                            .child("Updates"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(UPDATES_SUBTITLE),
                    ),
            )
            // Current version card
            .child(version_card)
            // Status callout
            .when_some(status_callout, |col, (tone, title, detail)| {
                let callout =
                    StudioCallout::render(t, tone, title, detail.map(SharedString::from), None)
                        .font_features(tabular_nums());
                #[cfg(test)]
                let callout = callout.child(probe_card(
                    self.bounds_capture.clone(),
                    "updates.status_callout",
                ));
                col.child(callout)
            })
            .when_some(downloading_progress, |col, (downloaded, total)| {
                let pct = if total > 0 {
                    (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                col.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .w_full()
                                .h(px(4.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.well)
                                .overflow_hidden()
                                .child(div().w(gpui::relative(pct)).h_full().bg(t.info)),
                        )
                        .child(mono_metric(TYPE_META, t.ink_muted).child(if total > 0 {
                            format!("{:.0}% · {downloaded} / {total} bytes", pct * 100.0)
                        } else {
                            format!("{downloaded} bytes")
                        })),
                )
            })
            .when_some(available_release_notes, |col, (tag, notes)| {
                col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_muted)
                                .child(format!("WHAT'S NEW IN {tag}")),
                        )
                        .child(Self::render_release_notes_box(
                            "settings-update-whats-new",
                            &notes,
                            180.0,
                            t,
                        )),
                )
            })
            // Automatic startup check toggle
            .child(auto_update_card)
            // Collapsible current-version highlights
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("settings-current-highlights-toggle")
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(t.surface)
                            .border_1()
                            .border_color(t.grid_minor)
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.highlights_expanded = !this.highlights_expanded;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_primary)
                                    .child(format!(
                                        "Current version (v{CURRENT_VERSION}) highlights"
                                    )),
                            )
                            .child(icon(
                                if self.highlights_expanded {
                                    StudioIcon::ChevronDown
                                } else {
                                    StudioIcon::ChevronRight
                                },
                                ICON_SM,
                                t.ink_muted,
                            )),
                    )
                    .when_some(current_highlights, |sec, notes| {
                        sec.child(Self::render_release_notes_box(
                            "settings-current-highlights-body",
                            &notes,
                            200.0,
                            t,
                        ))
                    }),
            )
            // Coding Plane CLIs (PR #35 updater controls)
            .child(div().w_full().h(px(1.0)).flex_shrink_0().bg(t.grid_minor))
            .child(self.render_cli_updates_section(t, local_only, cx))
    }
}
