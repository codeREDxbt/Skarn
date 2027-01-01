#[cfg(test)]
mod cases {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use skarn_protocol::{
        FrontendEvent, PlaneAuthState, PlaneId, PlaneLoginFlowState, PlaneModelOptionDto,
        PlaneUpdateInfoDto,
    };

    use crate::state::EventLog;

    use super::super::version::concise_error_line;
    use super::super::*;

    #[test]
    fn semver_extraction_handles_all_four_cli_formats_and_malformed_text() {
        assert_eq!(
            parse_semver_triple("2.1.358 (Claude Code)"),
            Some((2, 1, 358))
        );
        assert_eq!(
            extract_semver_string("2.1.358 (Claude Code)"),
            Some("2.1.358".into())
        );
        assert_eq!(parse_semver_triple("codex-cli 0.172.0"), Some((0, 172, 0)));
        assert_eq!(
            extract_semver_string("codex-cli 0.172.0"),
            Some("0.172.0".into())
        );
        assert_eq!(parse_semver_triple("v1.6.4"), Some((1, 6, 4)));
        assert_eq!(extract_semver_string("v1.6.4"), Some("1.6.4".into()));
        assert_eq!(parse_semver_triple("0.74.0"), Some((0, 74, 0)));
        assert_eq!(
            extract_semver_string("v2.0.0-rc.1+build.42"),
            Some("2.0.0-rc.1".into())
        );
        assert_eq!(parse_semver_triple("unknown version"), None);
        assert_eq!(parse_semver_triple("1.2"), None);
        assert_eq!(parse_semver_triple("1.2.3.4"), None);
        assert_eq!(parse_semver_triple("127.0.0.1"), None);
        assert_eq!(parse_semver_triple(""), None);
    }

    #[test]
    fn semver_comparison_handles_prereleases_and_upgrades() {
        assert!(is_newer_version("1.6.3", "1.6.4"));
        assert!(is_newer_version("0.74.0", "0.75.0"));
        assert!(is_newer_version("2.1.358 (Claude Code)", "2.2.0"));
        assert!(is_newer_version("codex-cli 0.172.0", "0.173.1"));
        assert!(!is_newer_version("1.6.4", "1.6.4"));
        assert!(!is_newer_version("1.6.5", "1.6.4"));
        assert!(is_newer_version("1.6.4-beta.1", "1.6.4"));
        assert!(!is_newer_version("1.6.4", "1.6.4-beta.1"));
        assert!(is_newer_version("1.6.4-alpha.1", "1.6.4-alpha.2"));
        assert!(is_newer_version("1.6.4-alpha.1", "1.6.4-beta.1"));
        assert!(is_newer_version("1.6.4-1", "1.6.4-alpha"));
        assert!(!is_newer_version("not-a-version", "1.6.4"));
        assert!(!is_newer_version("1.6.4", "nightly"));
    }

    #[test]
    fn response_parsers_handle_github_npm_and_claude_plain_text() {
        assert_eq!(
            parse_github_release_version(r#"{"tag_name":"v1.6.4","html_url":"https://x"}"#),
            Some("1.6.4".into())
        );
        assert_eq!(parse_github_release_version(r#"{"name":"oops"}"#), None);
        assert_eq!(
            parse_npm_registry_version(r#"{"name":"@openai/codex","version":"0.173.0"}"#),
            Some("0.173.0".into())
        );
        assert_eq!(parse_npm_registry_version(r#"{"error":"not found"}"#), None);
        assert_eq!(
            parse_plain_text_version("2.1.359\n"),
            Some("2.1.359".into())
        );
        assert_eq!(
            parse_plain_text_version("  v2.1.359  "),
            Some("2.1.359".into())
        );
        assert_eq!(
            parse_plain_text_version("<!doctype html>\n<html>2.1.359</html>"),
            None
        );
        assert_eq!(parse_plain_text_version("bad"), None);
    }

    #[test]
    fn gemini_npm_prefix_detection_accepts_npm_layouts_and_rejects_standalone() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp
            .path()
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&pkg, r#"{"name":"@google/gemini-cli"}"#).unwrap();
        let shim = tmp.path().join("gemini.cmd");
        std::fs::write(&shim, "@echo off\r\n").unwrap();
        assert!(is_npm_managed_gemini_binary(&shim));

        let unix_tmp = tempfile::tempdir().unwrap();
        let unix_pkg = unix_tmp
            .path()
            .join("lib")
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("package.json");
        std::fs::create_dir_all(unix_pkg.parent().unwrap()).unwrap();
        std::fs::write(&unix_pkg, r#"{"name":"@google/gemini-cli"}"#).unwrap();
        let unix_bin = unix_tmp.path().join("bin").join("gemini");
        std::fs::create_dir_all(unix_bin.parent().unwrap()).unwrap();
        std::fs::write(&unix_bin, "#!/bin/sh\n").unwrap();
        assert!(is_npm_managed_gemini_binary(&unix_bin));

        let standalone = tempfile::tempdir().unwrap();
        let bin = standalone.path().join("gemini");
        std::fs::write(&bin, "binary").unwrap();
        assert!(!is_npm_managed_gemini_binary(&bin));
    }

    #[test]
    fn busy_plane_is_rejected_and_concurrent_update_is_deduplicated() {
        let registry = crate::plane::PlaneRegistry::with_native_skarn();
        let plane_id = PlaneId::codex_app_server();
        let req_id = skarn_protocol::RequestId::new("req-busy").unwrap();

        registry
            .try_record_active_request(req_id.clone(), plane_id.clone())
            .unwrap();
        let err = registry
            .try_claim_plane_update(&plane_id)
            .expect_err("active request must block update");
        assert_eq!(err.code, "session_busy");

        registry.clear_active_request(&req_id);
        assert!(registry.try_claim_plane_update(&plane_id).unwrap());
        assert!(
            !registry.try_claim_plane_update(&plane_id).unwrap(),
            "second concurrent claim must deduplicate cleanly"
        );
        let busy_during_update = registry
            .try_record_active_request(
                skarn_protocol::RequestId::new("req-during-upd").unwrap(),
                plane_id.clone(),
            )
            .expect_err("turn starting during update must be rejected");
        assert_eq!(busy_during_update.code, "plane_updating");

        registry.finish_plane_update(&plane_id);
        assert!(registry
            .try_record_active_request(
                skarn_protocol::RequestId::new("req-after-upd").unwrap(),
                plane_id,
            )
            .is_ok());
    }

    #[test]
    fn branding_sanitizer_preserves_claude_agent_name() {
        let msg = concise_error_line("Claude Agent", Some(1), "Claude Code update error: failed");
        assert!(!msg.contains("Claude Code"));
        assert!(msg.contains("Claude Agent"));
    }

    #[test]
    fn location_aware_update_targets_custom_npm_prefix_in_place() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_npm = tmp.path().join("npm");
        std::fs::write(&fake_npm, "#!/bin/sh\n").unwrap();

        let cfg = PlaneUpdaterConfig {
            npm_override: Some(fake_npm.clone()),
            only_overridden_planes: true,
            ..Default::default()
        };

        for (plane_id, pkg, bin) in [
            (
                PlaneId::codex_app_server(),
                crate::plane_installer::CODEX_NPM_PACKAGE,
                "codex",
            ),
            (
                PlaneId::gemini_cli_acp(),
                crate::plane_installer::GEMINI_NPM_PACKAGE,
                "gemini",
            ),
            (
                PlaneId::claude_agent_cli(),
                crate::plane_installer::CLAUDE_NPM_PACKAGE,
                "claude",
            ),
        ] {
            let prefix = tmp.path().join(bin);
            let pkg_json = prefix
                .join("node_modules")
                .join(pkg.split('/').next().unwrap())
                .join(pkg.split('/').nth(1).unwrap())
                .join("package.json");
            std::fs::create_dir_all(pkg_json.parent().unwrap()).unwrap();
            std::fs::write(&pkg_json, "{}").unwrap();
            let shim = prefix.join("node_modules").join(".bin").join(bin);
            std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
            std::fs::write(&shim, "#!/bin/sh\n").unwrap();

            let (prog, args) = cfg
                .update_command_with_install_root(&plane_id, &shim, Some(tmp.path()))
                .expect("in-place update command");
            assert_eq!(prog, fake_npm);
            assert_eq!(args[0], "install");
            assert_eq!(args[1], "--prefix");
            assert_eq!(args[2], prefix.to_string_lossy().as_ref());
            assert!(args.contains(&format!("{pkg}@latest")));
            assert!(!args.contains(&"-g".to_owned()));
        }
    }

    #[test]
    fn local_only_blocks_plane_update_immediately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = crate::SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let core_id = rt.bootstrap().core_instance_id;
        let make_env = |payload| skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: Some(core_id.clone()),
            request_id: skarn_protocol::RequestId::new("req-local-only").unwrap(),
            session_id: None,
            payload,
        };
        rt.dispatch_result(make_env(skarn_protocol::FrontendCommand::SettingsUpdate {
            patch: skarn_protocol::SettingsPatchDto {
                local_only: Some(true),
                ..Default::default()
            },
        }))
        .expect("enable local_only");

        let err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::UpdatePlaneCli {
                plane_id: PlaneId::codex_app_server(),
            }))
            .expect_err("local_only must block update");
        assert_eq!(err.code, "local_only_mode");

        let install_err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::InstallPlaneCli {
                plane_id: PlaneId::codex_app_server(),
                target_dir: Some(dir.path().to_string_lossy().into_owned()),
            }))
            .expect_err("local_only must block install");
        assert_eq!(install_err.code, "local_only_mode");

        let login_err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::LoginPlaneCli {
                plane_id: PlaneId::codex_app_server(),
            }))
            .expect_err("local_only must block login");
        assert_eq!(login_err.code, "local_only_mode");

        let agy_login_err = rt
            .dispatch_result(make_env(skarn_protocol::FrontendCommand::LoginPlaneCli {
                plane_id: PlaneId::antigravity_acp(),
            }))
            .expect_err("local_only must block antigravity login");
        assert_eq!(agy_login_err.code, "local_only_mode");

        let submit_err = rt
            .dispatch_result(make_env(
                skarn_protocol::FrontendCommand::SubmitPlaneLoginCode {
                    plane_id: PlaneId::antigravity_acp(),
                    code: "dummy".to_owned(),
                },
            ))
            .expect_err("local_only must block submit code");
        assert_eq!(submit_err.code, "local_only_mode");
    }

    #[cfg(unix)]
    fn write_unix_exec(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write unix test binary");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod unix test binary");
        path
    }

    #[cfg(windows)]
    fn write_win_ps_shim(dir: &Path, name: &str, ps_body: &str) -> PathBuf {
        let ps_path = dir.join(format!("{name}.ps1"));
        let cmd_path = dir.join(format!("{name}.cmd"));
        std::fs::write(&ps_path, ps_body).expect("write ps1 script");
        let cmd_body = format!(
            "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
            ps_path.display()
        );
        std::fs::write(&cmd_path, cmd_body).expect("write cmd shim");
        cmd_path
    }

    fn wait_for_refresh_done(
        updater: &Arc<PlaneUpdater>,
        plane_id: &PlaneId,
        timeout: Duration,
    ) -> PlaneUpdateInfoDto {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(info) = updater.snapshot().get(plane_id).cloned() {
                if !info.models_refreshing
                    && info.last_refresh_status.as_deref() != Some("Refreshing…")
                {
                    return info;
                }
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting for plane refresh; snapshot={:?}",
                    updater.snapshot().get(plane_id)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn isolated_antigravity_never_falls_back_to_login_status_on_protocol_error_or_timeout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let marker = tmp.path().join("invocations.log");
        let marker_str = marker.to_string_lossy().into_owned();

        #[cfg(unix)]
        let fake_err = write_unix_exec(
            tmp.path(),
            "fake-agy-proto-err",
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\necho \"acp crash for alice@example.com Bearer secret_tok_54321\" >&2\nexit 1\n",
                marker_str.replace('\'', "'\\''")
            ),
        );
        #[cfg(windows)]
        let fake_err = write_win_ps_shim(
            tmp.path(),
            "fake-agy-proto-err",
            &format!(
                "Add-Content -LiteralPath '{}' -Value ($args -join ' ')\n[Console]::Error.WriteLine('acp crash for alice@example.com Bearer secret_tok_54321')\nexit 1\n",
                marker_str.replace('\'', "''")
            ),
        );

        let updater = Arc::new(PlaneUpdater::new());
        updater.set_app_data_dir(tmp.path().to_path_buf());
        let mut overrides = BTreeMap::new();
        overrides.insert(
            PlaneId::antigravity_acp(),
            PlaneCliOverride {
                executable: Some(fake_err),
                ..Default::default()
            },
        );
        updater.set_config(PlaneUpdaterConfig {
            overrides,
            only_overridden_planes: true,
            acp_probe_timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        });
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-no-fallback").unwrap(),
        ));

        // Seed an active login_flow to verify refresh preserves it untouched.
        let active_flow = PlaneLoginFlowState::AwaitingCode {
            auth_url: "https://accounts.google.com/o/oauth2/auth?state=keep".to_owned(),
            message: "Paste code".to_owned(),
        };
        updater.set_login_flow(&log, &PlaneId::antigravity_acp(), active_flow.clone());

        updater.refresh_plane_models(Arc::clone(&log), Some(PlaneId::antigravity_acp()));
        let info = wait_for_refresh_done(
            &updater,
            &PlaneId::antigravity_acp(),
            Duration::from_secs(8),
        );
        assert_eq!(info.auth_state, PlaneAuthState::Unknown);
        assert_eq!(info.login_flow, Some(active_flow));
        let status = info.last_refresh_status.expect("refresh status");
        assert!(
            status.starts_with("ACP probe failed:"),
            "expected honest ACP failure diagnostic, got {status}"
        );
        assert!(!status.contains("Sign-in required"), "got {status}");
        assert!(
            !status.contains("alice@example.com"),
            "leaked email: {status}"
        );
        assert!(
            !status.contains("secret_tok_54321"),
            "leaked token: {status}"
        );
        assert!(
            status.contains("<email>"),
            "expected redacted email: {status}"
        );

        let logged = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(
            !logged.contains("login --status"),
            "must NEVER fall back to `agy login --status`; invocations={logged}"
        );

        // TimedOut case: still NEVER falls back to `agy login --status`.
        let _ = std::fs::remove_file(&marker);
        #[cfg(unix)]
        let fake_hang = write_unix_exec(
            tmp.path(),
            "fake-agy-hang",
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nsleep 10\n",
                marker_str.replace('\'', "'\\''")
            ),
        );
        #[cfg(windows)]
        let fake_hang = write_win_ps_shim(
            tmp.path(),
            "fake-agy-hang",
            &format!(
                "Add-Content -LiteralPath '{}' -Value ($args -join ' ')\nStart-Sleep -Seconds 10\n",
                marker_str.replace('\'', "''")
            ),
        );
        let mut overrides = BTreeMap::new();
        overrides.insert(
            PlaneId::antigravity_acp(),
            PlaneCliOverride {
                executable: Some(fake_hang),
                ..Default::default()
            },
        );
        updater.set_config(PlaneUpdaterConfig {
            overrides,
            only_overridden_planes: true,
            acp_probe_timeout: Some(Duration::from_millis(350)),
            ..Default::default()
        });
        updater.refresh_plane_models(Arc::clone(&log), Some(PlaneId::antigravity_acp()));
        let timeout_info = wait_for_refresh_done(
            &updater,
            &PlaneId::antigravity_acp(),
            Duration::from_secs(8),
        );
        assert_eq!(timeout_info.auth_state, PlaneAuthState::Unknown);
        let t_status = timeout_info.last_refresh_status.expect("timeout status");
        assert!(
            t_status.starts_with("ACP probe timed out after"),
            "expected honest timeout diagnostic, got {t_status}"
        );
        let logged_after = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(
            !logged_after.contains("login --status"),
            "must NEVER fall back to `agy login --status` on timeout; invocations={logged_after}"
        );
    }

    #[test]
    fn discovery_cache_and_plane_updates_stay_in_lockstep_across_auth_and_uninstall() {
        let updater = Arc::new(PlaneUpdater::new());
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-sync-lockstep").unwrap(),
        ));
        let pid = PlaneId::antigravity_acp();
        let sample_model = PlaneModelOptionDto {
            id: "gemini-4-hydrogen-high".into(),
            display_name: "Gemini 4 Hydrogen (High)".into(),
            description: None,
            base_id: Some("gemini-4-hydrogen".into()),
            effort: Some("high".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        };

        // Transition to Authenticated populates both PlaneDiscoveryCache and PlaneUpdateInfoDto.
        updater.apply_antigravity_probe_result(
            &log,
            &pid,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Google AI Pro · Trial".into()),
                models: vec![sample_model.clone()],
                slash_commands: vec![skarn_protocol::PlaneSlashCommand {
                    name: "swarm".into(),
                    description: "Run parallel agents.".into(),
                    input_hint: Some("<goal>".into()),
                }],
            },
            Some(PlaneLoginFlowState::Idle),
        );
        let disc = updater.cached_discovery(&pid).expect("discovery populated");
        let dto = updater.update_for(&pid).expect("update dto populated");
        assert_eq!(disc.auth_state, PlaneAuthState::Authenticated);
        assert_eq!(dto.auth_state, PlaneAuthState::Authenticated);
        assert_eq!(disc.account_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(dto.account_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(disc.models, vec![sample_model.clone()]);
        assert_eq!(dto.available_models, vec![sample_model.clone()]);
        assert_eq!(disc.slash_commands.len(), 1);
        assert_eq!(dto.slash_commands.len(), 1);
        assert_eq!(dto.slash_commands[0].name, "swarm");

        // Empty slash_commands on an Authenticated refresh retain the cached non-empty list.
        updater.apply_antigravity_probe_result(
            &log,
            &pid,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Google AI Pro · Trial".into()),
                models: vec![sample_model.clone()],
                slash_commands: Vec::new(),
            },
            None,
        );
        assert_eq!(
            updater.update_for(&pid).unwrap().slash_commands[0].name,
            "swarm"
        );

        // Live listener emits PlaneUpdatesChanged when set_slash_commands changes the cached list.
        updater.bind_event_log(Arc::clone(&log));
        updater.discovery_cache().set_slash_commands(
            &pid,
            vec![
                skarn_protocol::PlaneSlashCommand {
                    name: "swarm".into(),
                    description: "Run parallel agents.".into(),
                    input_hint: Some("<goal>".into()),
                },
                skarn_protocol::PlaneSlashCommand {
                    name: "boost".into(),
                    description: "Multi-agent orchestrator.".into(),
                    input_hint: None,
                },
            ],
        );
        let emitted = log.events_after(0);
        assert!(matches!(
            emitted.last().map(|e| &e.payload),
            Some(FrontendEvent::PlaneUpdatesChanged { updates })
                if updates
                    .get(&pid)
                    .is_some_and(|u| u.slash_commands.len() == 2 && u.slash_commands[1].name == "boost")
        ));

        // Direct discovery_cache mutation (e.g. ACP session/new) reflects immediately in snapshot().
        let second_model = PlaneModelOptionDto {
            id: "gemini-helium-medium".into(),
            display_name: "Gemini Helium (Medium)".into(),
            description: None,
            base_id: Some("gemini-helium".into()),
            effort: Some("medium".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        };
        updater.discovery_cache().replace(
            &pid,
            PlaneAuthState::Authenticated,
            Some("Google AI Pro · Trial".into()),
            vec![sample_model, second_model.clone()],
            Some("Loaded 2 models".into()),
        );
        let snap = updater.snapshot();
        let synced = snap.get(&pid).expect("synced entry");
        assert_eq!(synced.available_models.len(), 2);
        assert_eq!(synced.available_models[1], second_model);
        assert_eq!(synced.slash_commands.len(), 2);

        // Transition back to AuthRequired clears stale account_label, models, and slash_commands in both stores.
        updater.apply_antigravity_probe_result(
            &log,
            &pid,
            crate::plane_discovery::AgyAcpProbeResult::AuthRequired {
                reason: Some("expired".into()),
            },
            None,
        );
        let disc_after = updater.cached_discovery(&pid).expect("discovery retained");
        let dto_after = updater.update_for(&pid).expect("update retained");
        assert_eq!(disc_after.auth_state, PlaneAuthState::AuthRequired);
        assert_eq!(dto_after.auth_state, PlaneAuthState::AuthRequired);
        assert_eq!(disc_after.account_label, None);
        assert_eq!(dto_after.account_label, None);
        assert!(disc_after.models.is_empty());
        assert!(dto_after.available_models.is_empty());
        assert!(disc_after.slash_commands.is_empty());
        assert!(dto_after.slash_commands.is_empty());

        // Single-plane refresh of an uninstalled plane sets NotInstalled and clears discovery.
        updater.set_config(PlaneUpdaterConfig {
            only_overridden_planes: true,
            ..Default::default()
        });
        updater.refresh_plane_models(Arc::clone(&log), Some(pid.clone()));
        let uninstalled = wait_for_refresh_done(&updater, &pid, Duration::from_secs(5));
        assert_eq!(uninstalled.auth_state, PlaneAuthState::NotInstalled);
        assert_eq!(uninstalled.account_label, None);
        assert!(uninstalled.available_models.is_empty());
        assert!(uninstalled.slash_commands.is_empty());
        assert!(updater.cached_discovery(&pid).is_none());
    }
}
