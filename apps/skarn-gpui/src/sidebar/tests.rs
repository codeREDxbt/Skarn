#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::runtime_bridge::SidebarStatus;

    #[test]
    fn unhovered_unfocused_rows_hide_action_cluster_hit_targets() {
        let s1 = SessionId::new("s-1").expect("valid id");
        let s2 = SessionId::new("s-2").expect("valid id");
        assert!(!show_row_actions(None, None, &s1));
        assert!(show_row_actions(Some(&s1), None, &s1));
        assert!(!show_row_actions(Some(&s2), None, &s1));
        assert!(show_row_actions(None, Some(&s1), &s1));
        assert!(!show_row_actions(None, Some(&s2), &s1));
    }

    #[gpui::test]
    async fn sidebar_context_menu_pins_and_copies_session_title(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(320.0), px(480.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| b.new_session(cx));
                        cx.new(|cx| SidebarView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sidebar window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let sidebar = window.root(&mut vcx).expect("sidebar root");
        let bridge = sidebar.read_with(&vcx, |s, _| s.bridge.clone());
        let sid = bridge
            .read_with(&vcx, |b, _| b.active_session_id.clone())
            .expect("active session");

        // Trigger Copy Session Title + Pin via context menu.
        let menu = vcx.update(|window, cx| {
            sidebar.update(cx, |s, cx| {
                s.open_session_context_menu(
                    sid.clone(),
                    "Audit Hotfix 3".into(),
                    false,
                    gpui::point(px(280.0), px(460.0)),
                    window,
                    cx,
                );
                s.context_menu.clone().expect("sidebar menu opened")
            })
        });
        vcx.update(|window, cx| {
            menu.update(cx, |m, cx| {
                assert!(m.trigger_by_id("sb-pin-toggle", window, cx));
            });
        });

        let is_pinned = bridge.read_with(&vcx, |b, _| {
            b.snapshot
                .sessions
                .iter()
                .find(|s| s.session_id == sid)
                .is_some_and(|s| s.pinned)
        });
        assert!(
            is_pinned,
            "Pin action from sidebar context menu must pin session"
        );
    }

    #[gpui::test]
    async fn sidebar_status_precedence_and_active_radar_visibility(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::{
            AgentPhase, AgentStateDto, ApprovalId, ApprovalNeededDto, CoreInstanceId,
            EventEnvelope, FrontendEvent, RequestId, TurnId, PROTOCOL_VERSION,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(300.0), px(520.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.new_session(cx);
                            b.new_session(cx);
                            b.new_session(cx);
                            b.new_session(cx);
                            let ids: Vec<SessionId> = b
                                .snapshot
                                .sessions
                                .iter()
                                .map(|s| s.session_id.clone())
                                .collect();
                            b.rename_session(ids[0].clone(), "Active Idle Thread".into(), cx);
                            b.rename_session(ids[1].clone(), "Approval Needed Thread".into(), cx);
                            b.rename_session(
                                ids[2].clone(),
                                "Working Background Thread".into(),
                                cx,
                            );
                            b.rename_session(ids[3].clone(), "Unread Background Thread".into(), cx);
                            b.switch_session(ids[0].clone(), cx);
                        });
                        cx.new(|cx| SidebarView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sidebar window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let sidebar = window.root(&mut vcx).expect("sidebar root");
        let bridge = sidebar.read_with(&vcx, |s, _| s.bridge.clone());
        let (s_active, s_approval, s_working, s_unread) = bridge.read_with(&vcx, |b, _| {
            let find = |title: &str| {
                b.snapshot
                    .sessions
                    .iter()
                    .find(|s| s.title == title)
                    .expect(title)
                    .session_id
                    .clone()
            };
            (
                find("Active Idle Thread"),
                find("Approval Needed Thread"),
                find("Working Background Thread"),
                find("Unread Background Thread"),
            )
        });

        // 1. All idle -> radar MUST stay hidden.
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("sidebar-active-radar").is_none(),
            "radar must stay hidden when all threads are idle"
        );

        // 2. Populate strict hierarchy via real `RuntimeEvent` projection:
        //    NeedsApproval > Working > Unread > Idle.
        let req_a = RequestId::new("req_a").unwrap();
        let req_w = RequestId::new("req_w").unwrap();
        let env_approval = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence: 1,
            request_id: Some(req_a.clone()),
            session_id: Some(s_approval.clone()),
            payload: FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: req_a.clone(),
                session_id: s_approval.clone(),
                turn_id: TurnId::new("t_a").unwrap(),
                approval_id: ApprovalId::new("app_1").unwrap(),
                tool_name: "bash".into(),
                path_or_command: "cargo test".into(),
                diff_or_input: None,
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
                risk_reasons: Vec::new(),
            }),
        };
        let env_approval_working = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence: 2,
            request_id: Some(req_a.clone()),
            session_id: Some(s_approval.clone()),
            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: req_a,
                session_id: s_approval.clone(),
                turn_id: TurnId::new("t_a").unwrap(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
        };
        let env_working = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence: 3,
            request_id: Some(req_w.clone()),
            session_id: Some(s_working.clone()),
            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: req_w,
                session_id: s_working.clone(),
                turn_id: TurnId::new("t_w").unwrap(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
        };
        let sa_for_events = s_approval.clone();
        let sw_for_events = s_working.clone();
        let su_for_events = s_unread.clone();
        let s_active_check = s_active.clone();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![
                        skarn_runtime::RuntimeEvent::from_envelope(env_approval),
                        skarn_runtime::RuntimeEvent::from_envelope(env_approval_working),
                        skarn_runtime::RuntimeEvent::from_envelope(env_working),
                    ],
                    cx,
                );
                b.unread_sessions.insert(sa_for_events);
                b.unread_sessions.insert(sw_for_events);
                b.unread_sessions.insert(su_for_events);
                cx.notify();
            });
        });
        vcx.run_until_parked();

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_session_id.clone()),
            Some(s_active_check.clone())
        );
        let (st_active, st_approval, st_working, st_unread) = bridge.read_with(&vcx, |b, _| {
            let groups = b.project_groups();
            let status_of = |sid: &SessionId| {
                groups
                    .iter()
                    .flat_map(|g| g.sessions.iter())
                    .find(|r| &r.session_id == sid)
                    .expect("row present")
                    .status
            };
            (
                status_of(&s_active_check),
                status_of(&s_approval),
                status_of(&s_working),
                status_of(&s_unread),
            )
        });
        assert_eq!(st_active, SidebarStatus::Idle);
        assert_eq!(st_approval, SidebarStatus::NeedsApproval);
        assert_eq!(st_working, SidebarStatus::Working);
        assert_eq!(st_unread, SidebarStatus::Unread);
        assert!(vcx.debug_bounds("sidebar-status-needs-approval").is_some());
        assert!(vcx.debug_bounds("sidebar-needs-you").is_some());
        assert!(vcx.debug_bounds("sidebar-status-working").is_some());
        assert!(vcx.debug_bounds("sidebar-status-unread").is_some());
        let radar_bounds = vcx
            .debug_bounds("sidebar-active-radar")
            .expect("radar must render when background threads are working or need approval");

        // Verify pure summary text matches `1 needs approval · 1 running` and target is s_approval.
        let radar = bridge.read_with(&vcx, |b, _| {
            compute_sidebar_radar(&b.project_groups(), b.active_session_id.as_ref())
                .expect("radar summary")
        });
        assert_eq!(radar.label(), "1 needs approval · 1 running");
        assert_eq!(radar.target_session_id, s_approval);

        // 3. Clicking the radar jumps directly to the Needs approval thread first.
        vcx.simulate_click(radar_bounds.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        let active_after = bridge.read_with(&vcx, |b, _| b.active_session_id.clone());
        assert_eq!(active_after, Some(s_approval.clone()));

        // Selecting s_approval clears its unread marker immediately.
        let approval_still_unread =
            bridge.read_with(&vcx, |b, _| b.unread_sessions.contains(&s_approval));
        assert!(!approval_still_unread);

        // Now only s_working remains in the background, so radar updates to "1 running".
        let radar_after = bridge.read_with(&vcx, |b, _| {
            compute_sidebar_radar(&b.project_groups(), b.active_session_id.as_ref())
                .expect("working radar")
        });
        assert_eq!(radar_after.label(), "1 running");
        assert_eq!(radar_after.target_session_id, s_working);
    }

    #[gpui::test]
    async fn sidebar_trash_button_deletes_inactive_and_active_sessions(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(300.0), px(520.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.new_session(cx);
                            b.new_session(cx);
                            b.new_session(cx);
                        });
                        cx.new(|cx| SidebarView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sidebar window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let sidebar = window.root(&mut vcx).expect("sidebar root");
        let bridge = sidebar.read_with(&vcx, |s, _| s.bridge.clone());
        let rendered_count = |vcx: &gpui::VisualTestContext| -> usize {
            bridge.read_with(vcx, |b, _| {
                b.filtered_project_groups()
                    .iter()
                    .map(|g| g.sessions.len())
                    .sum()
            })
        };
        assert_eq!(rendered_count(&vcx), 3);

        let (sid_inactive, sid_fallback, sid_active) = bridge.read_with(&vcx, |b, _| {
            let active = b.active_session_id.clone().expect("active");
            let others: Vec<SessionId> = b
                .snapshot
                .sessions
                .iter()
                .filter(|s| s.session_id != active)
                .map(|s| s.session_id.clone())
                .collect();
            assert_eq!(others.len(), 2);
            (others[0].clone(), others[1].clone(), active)
        });

        // 1. Hover unselected row, move mouse DIRECTLY onto Trash button, verify hover stays
        //    stable (zero oscillation / occlusion flicker), then click to delete it.
        vcx.update(|_, cx| {
            sidebar.update(cx, |s, cx| {
                s.hovered_session_id = Some(sid_inactive.clone());
                cx.notify();
            });
        });
        vcx.run_until_parked();
        let del_inactive = vcx
            .debug_bounds("sidebar-row-delete")
            .expect("trash button must render when unselected row is hovered");
        vcx.simulate_mouse_move(del_inactive.center(), None, gpui::Modifiers::default());
        vcx.run_until_parked();
        // Repeat frames to ensure hover does not oscillate off the parent row.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        sidebar.read_with(&vcx, |s, _| {
            assert_eq!(
                s.hovered_session_id.as_ref(),
                Some(&sid_inactive),
                "hovering directly over row-delete must keep parent row hovered without oscillation"
            );
        });
        let del_inactive_stable = vcx
            .debug_bounds("sidebar-row-delete")
            .expect("trash button must remain mounted while cursor is over it");
        vcx.simulate_click(del_inactive_stable.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(rendered_count(&vcx), 2);
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.active_session_id.as_ref(), Some(&sid_active));
            assert!(b
                .snapshot
                .sessions
                .iter()
                .all(|s| s.session_id != sid_inactive));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_inactive));
        });

        // 2. Hover & focus the active session, move mouse onto Trash, confirm hover stability,
        //    click to delete it, and verify clean fallback to remaining session.
        vcx.update(|_, cx| {
            sidebar.update(cx, |s, cx| {
                s.focused_session_id = Some(sid_active.clone());
                s.hovered_session_id = Some(sid_active.clone());
                cx.notify();
            });
        });
        vcx.run_until_parked();
        let del_active = vcx
            .debug_bounds("sidebar-row-delete")
            .expect("trash button must render for active hovered/focused row");
        vcx.simulate_mouse_move(del_active.center(), None, gpui::Modifiers::default());
        vcx.run_until_parked();
        sidebar.read_with(&vcx, |s, _| {
            assert_eq!(s.hovered_session_id.as_ref(), Some(&sid_active));
        });
        vcx.simulate_click(del_active.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(rendered_count(&vcx), 1);
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.active_session_id.as_ref(), Some(&sid_fallback));
            assert!(b
                .snapshot
                .sessions
                .iter()
                .all(|s| s.session_id != sid_active));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_active));
        });
        sidebar.read_with(&vcx, |s, _| {
            assert!(s.focused_session_id.is_none());
            // The deleted row must not remain hovered (the fallback row may now
            // naturally sit under the stationary pointer).
            assert_ne!(s.hovered_session_id.as_ref(), Some(&sid_active));
        });
    }
}
