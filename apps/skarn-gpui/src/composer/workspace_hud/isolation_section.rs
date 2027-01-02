use super::*;

impl ComposerView {
    pub(super) fn append_usage_section(
        &self,
        body: gpui::Stateful<gpui::Div>,
        t: StudioTheme,
        active_plane: PlaneDescriptor,
        active_plane_usage: PlaneUsageSnapshotDto,
        active_usage_refreshing: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        body
            // 1px architectural hairline between Execution Plane & Usage
            .child(
                div()
                    .h(px(1.0))
                    .mx(px(SPACE_1))
                    .my(px(SPACE_1))
                    .bg(t.grid_minor),
            )
            // Sub-block: Active plane structured usage windows
            .child({
                let usage_plane_id = active_plane.id.clone();
                let usage_plane_authenticated = active_plane.available
                    && active_plane.auth_state == skarn_protocol::PlaneAuthState::Authenticated;
                let usage_has_windows = active_plane_usage.status == PlaneUsageStatus::Available
                    && !active_plane_usage.groups.is_empty();
                let fallback_tier_label = active_plane
                    .account_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty()
                            && !s.contains('@')
                            && active_plane.kind == PlaneKind::AntigravityAcp
                            && usage_plane_authenticated
                    });
                let usage_meta_suffix = match (
                    active_plane_usage
                        .plan_label
                        .as_deref()
                        .or(fallback_tier_label),
                    active_plane_usage.credits_label.as_deref(),
                ) {
                    (Some(plan), Some(cred)) => Some(format!("{plan} · {cred}")),
                    (Some(plan), None) => Some(plan.to_owned()),
                    (None, Some(cred)) => Some(format!("Credits: {cred}")),
                    (None, None) => None,
                };
                let usage_note = active_plane_usage
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty()
                            && !(usage_plane_authenticated && is_login_prompt_usage_note(s))
                    })
                    .map(str::to_owned);
                let usage_updated_str = active_plane_usage
                    .updated_at_epoch_secs
                    .map(|ts| format_usage_reset_time(UsageWindowKind::FiveHour, ts));
                let now_epoch_secs = current_epoch_secs();

                div()
                    .id("execution-plane-usage-section")
                    .debug_selector(|| "execution-plane-usage-section".to_string())
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_muted)
                                            .child("USAGE"),
                                    )
                                    .when_some(usage_meta_suffix, |hdr, meta| {
                                        hdr.child(
                                            mono_label(TYPE_BADGE, t.ink_muted)
                                                .debug_selector(|| {
                                                    "execution-plane-usage-meta".to_string()
                                                })
                                                .min_w_0()
                                                .truncate()
                                                .child(meta),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("execution-plane-usage-refresh")
                                    .debug_selector(|| "execution-plane-usage-refresh".to_string())
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .flex_shrink_0()
                                    .when(!active_usage_refreshing, |btn| {
                                        btn.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                                    })
                                    .when(active_usage_refreshing, |btn| btn.opacity(0.6))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if active_usage_refreshing {
                                            return;
                                        }
                                        let pid = usage_plane_id.clone();
                                        let _ = this.bridge.update(cx, |b, cx| {
                                            b.refresh_plane_usage_with_cx(pid, cx)
                                        });
                                        cx.notify();
                                    }))
                                    .child(icon(StudioIcon::Refresh, ICON_XS, t.ink_muted))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(if active_usage_refreshing {
                                                "Refreshing…"
                                            } else {
                                                "Refresh"
                                            }),
                                    ),
                            ),
                    )
                    .when(usage_has_windows, |sec| {
                        sec.children(active_plane_usage.groups.iter().enumerate().map(
                            |(group_idx, group)| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_1))
                                    .when_some(group.name.clone(), |g, name| {
                                        g.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_secondary)
                                                .child(name),
                                        )
                                    })
                                    .children(group.windows.iter().enumerate().map(
                                        |(win_idx, win)| {
                                            let pct = win.remaining_percent.clamp(0.0, 100.0);
                                            let bar_color = if pct.round() <= 0.0 {
                                                t.err
                                            } else if pct <= 20.0 {
                                                t.warn
                                            } else {
                                                t.ink_secondary
                                            };
                                            let row_id = group_idx
                                                .saturating_mul(64)
                                                .saturating_add(win_idx);
                                            div()
                                                .id(("composer-usage-win", row_id))
                                                .flex()
                                                .flex_col()
                                                .gap(px(SPACE_HALF))
                                                .when_some(win.resets_at_epoch_secs, |row, ts| {
                                                    row.tooltip(studio_tooltip(
                                                        t,
                                                        format!(
                                                            "Resets {}",
                                                            format_usage_reset_time(win.kind, ts)
                                                        ),
                                                    ))
                                                })
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(if pct <= 20.0 {
                                                            bar_color
                                                        } else {
                                                            t.ink_secondary
                                                        })
                                                        .font_features(tabular_nums())
                                                        .child(format_usage_window_row(
                                                            win,
                                                            now_epoch_secs,
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .h(px(2.5))
                                                        .rounded(px(RADIUS_1))
                                                        .bg(t.surface)
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .w(relative(pct / 100.0))
                                                                .h_full()
                                                                .bg(bar_color),
                                                        ),
                                                )
                                        },
                                    ))
                            },
                        ))
                        .when_some(usage_note, |s, note| {
                            let line = match usage_updated_str {
                                Some(ref ts) => format!("{note} · last {ts}"),
                                None => note,
                            };
                            s.child(
                                mono_label(TYPE_BADGE, t.ink_muted)
                                    .min_w_0()
                                    .truncate()
                                    .child(line),
                            )
                        })
                    })
                    .when(!usage_has_windows, |sec| {
                        sec.child(
                            div()
                                .debug_selector(|| "execution-plane-usage-fallback".to_string())
                                .w_full()
                                .min_w_0()
                                .font_family(FONT_UI)
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_muted)
                                .child(usage_fallback_message_for_plane(
                                    &active_plane_usage,
                                    usage_plane_authenticated,
                                )),
                        )
                    })
            })
    }

    pub(super) fn append_isolation_section(
        &self,
        body: gpui::Stateful<gpui::Div>,
        t: StudioTheme,
        state: IsolationSection,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let IsolationSection {
            effective_basename,
            isolation_mode_label,
            is_worktree,
            is_git_repo,
            confirm_dirty_for_active,
            active_sid_for_cleanup,
            active_sid_for_force,
            cleanup_err,
            is_scratch,
            diff_stats,
        } = state;

        body
            // 1px architectural hairline between Usage & Workspace
            .child(
                div()
                    .h(px(1.0))
                    .mx(px(SPACE_1))
                    .my(px(SPACE_1))
                    .bg(t.grid_minor),
            )
            // Section 2: Workspace
            .child(
                div()
                    .px(px(SPACE_2))
                    .pt(px(SPACE_HALF))
                    .pb(px(SPACE_1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("WORKSPACE"),
                    )
                    .when_some(effective_basename, |hdr, base| {
                        hdr.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_secondary)
                                .child(base),
                        )
                    }),
            )
            .child(
                div()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .w(px(BRAND_MD))
                            .h(px(BRAND_MD))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                if is_worktree {
                                    StudioIcon::GitBranch
                                } else {
                                    StudioIcon::Folder
                                },
                                ICON_SM,
                                if is_worktree { t.pyrite } else { t.ink_muted },
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_META))
                            .text_color(if is_worktree {
                                t.ink_bright
                            } else {
                                t.ink_primary
                            })
                            .child(isolation_mode_label),
                    ),
            )
            .child(
                div()
                    .id("composer-ws-new-worktree")
                    .h(px(26.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .when(is_git_repo, |row| {
                        row.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                    })
                    .when(!is_git_repo, |row| row.opacity(0.6))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !is_git_repo {
                            return;
                        }
                        this.set_active_popover(None, cx.reduce_motion());
                        this.bridge.update(cx, |b, cx| {
                            b.create_session_with_isolation(WorkspaceIsolation::Worktree, None, cx);
                        });
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .text_size(px(TYPE_META))
                            .text_color(if is_git_repo {
                                t.ink_primary
                            } else {
                                t.ink_muted
                            })
                            .child(
                                div()
                                    .w(px(BRAND_MD))
                                    .h(px(BRAND_MD))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(
                                        StudioIcon::GitBranch,
                                        ICON_SM,
                                        if is_git_repo {
                                            t.pyrite
                                        } else {
                                            t.ink_disabled
                                        },
                                    )),
                            )
                            .child(div().truncate().child("New Worktree Session")),
                    )
                    .when(!is_git_repo, |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child("Not a Git repo"),
                        )
                    }),
            )
            // Active worktree cleanup action with inline two-step dirty confirmation
            .when(is_worktree && !confirm_dirty_for_active, |col| {
                let sid = active_sid_for_cleanup.clone();
                col.child(
                    div()
                        .id("composer-ws-cleanup-worktree")
                        .h(px(26.0))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_secondary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(sid) = sid.clone() else {
                                return;
                            };
                            let res = this.bridge.update(cx, |b, cx| {
                                b.cleanup_session_worktree(sid.clone(), false, cx)
                            });
                            this.worktree_cleanup_state =
                                next_worktree_cleanup_state_after_result(&sid, &res);
                            this.worktree_cleanup_error = match res {
                                Err(err) if err.code != "dirty_worktree" => Some(err.message),
                                _ => None,
                            };
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(BRAND_MD))
                                .h(px(BRAND_MD))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(StudioIcon::Trash, ICON_SM, t.ink_muted)),
                        )
                        .child(div().min_w_0().truncate().child("Clean up worktree")),
                )
            })
            .when(is_worktree && confirm_dirty_for_active, |col| {
                let sid_force = active_sid_for_force.clone();
                col.child(
                    div()
                        .id("composer-ws-cleanup-dirty-confirm")
                        .mx(px(SPACE_1))
                        .my(px(SPACE_HALF))
                        .p(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(t.warn_well)
                        .border_1()
                        .border_color(t.warn.alpha(0.45))
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .gap(px(SPACE_1))
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.warn)
                                .child(div().flex_shrink_0().pt(px(1.0)).child(icon(
                                    StudioIcon::Warning,
                                    ICON_SM,
                                    t.warn,
                                )))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child("Uncommitted changes — Force remove?"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .id("composer-ws-cleanup-cancel")
                                        .h(px(22.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_secondary)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.worktree_cleanup_state =
                                                WorktreeCleanupState::Idle;
                                            this.worktree_cleanup_error = None;
                                            cx.notify();
                                        }))
                                        .child("Cancel"),
                                )
                                .child(
                                    div()
                                        .id("composer-ws-cleanup-force")
                                        .h(px(22.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.err_well)
                                        .border_1()
                                        .border_color(t.err.alpha(0.55))
                                        .hover(|s| s.bg(t.tint_err))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(TYPE_BADGE))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.err)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let Some(sid) = sid_force.clone() else {
                                                return;
                                            };
                                            let res = this.bridge.update(cx, |b, cx| {
                                                b.cleanup_session_worktree(sid, true, cx)
                                            });
                                            this.worktree_cleanup_state =
                                                WorktreeCleanupState::Idle;
                                            this.worktree_cleanup_error =
                                                res.err().map(|e| e.message);
                                            cx.notify();
                                        }))
                                        .child("Force remove"),
                                ),
                        ),
                )
            })
            .when_some(cleanup_err, |col, msg| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.err)
                        .child(msg),
                )
            })
            // Subtle live workspace quick-actions footer (Changes + Open/Switch Folder)
            .child(
                div()
                    .h(px(1.0))
                    .mx(px(SPACE_1))
                    .my(px(SPACE_1))
                    .bg(t.grid_minor),
            )
            .when(!is_scratch, |col| {
                col.child(
                    div()
                        .id("composer-ws-changes-row")
                        .debug_selector(|| "composer-ws-changes-row".into())
                        .h(px(CONTROL_H_SM))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_active_popover(None, cx.reduce_motion());
                            this.bridge.update(cx, |b, cx| {
                                b.set_inspector_tab(InspectorTab::Changes, cx);
                            });
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_primary)
                                .child(
                                    div()
                                        .w(px(BRAND_MD))
                                        .h(px(BRAND_MD))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(StudioIcon::Diff, ICON_SM, t.ink_secondary)),
                                )
                                .child("Changes"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .when(diff_stats.files > 0, |r| {
                                    r.child(
                                        div()
                                            .text_color(t.ink_muted)
                                            .child(format!("{}f", diff_stats.files)),
                                    )
                                })
                                .child(
                                    div()
                                        .text_color(if diff_stats.additions > 0 {
                                            t.ok
                                        } else {
                                            t.ink_disabled
                                        })
                                        .child(format!("+{}", diff_stats.additions)),
                                )
                                .child(
                                    div()
                                        .text_color(if diff_stats.deletions > 0 {
                                            t.err
                                        } else {
                                            t.ink_disabled
                                        })
                                        .child(format!("-{}", diff_stats.deletions)),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .id("composer-ws-no-project")
                    .debug_selector(|| "composer-ws-no-project".to_string())
                    .h(px(CONTROL_H_SM))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_active_popover(None, cx.reduce_motion());
                        if !this.bridge.read(cx).is_scratch_mode() {
                            this.bridge.update(cx, |b, cx| b.close_folder(cx));
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .text_color(if is_scratch {
                                t.ink_bright
                            } else {
                                t.ink_secondary
                            })
                            .child(
                                div()
                                    .w(px(BRAND_MD))
                                    .h(px(BRAND_MD))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(StudioIcon::Spark, ICON_SM, t.ink_muted)),
                            )
                            .child("No project"),
                    )
                    .when(is_scratch, |r| {
                        r.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                    }),
            )
            .child(
                div()
                    .id("composer-ws-open-folder")
                    .h(px(CONTROL_H_SM))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_active_popover(None, cx.reduce_motion());
                        this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_secondary)
                            .child(
                                div()
                                    .w(px(BRAND_MD))
                                    .h(px(BRAND_MD))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(StudioIcon::Folder, ICON_SM, t.ink_muted)),
                            )
                            .child(if is_scratch {
                                "Open Folder…"
                            } else {
                                "Switch Folder…"
                            }),
                    )
                    .child(StudioKeycap::render(t, "Ctrl+Shift+O")),
            )
    }
}
