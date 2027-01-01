#[cfg(test)]
mod cases {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use skarn_protocol::{PlaneId, PlaneLoginFlowState};

    use crate::state::EventLog;

    use super::super::paths::ensure_executable_mode;
    use super::super::*;

    #[test]
    fn custom_target_dir_plans_for_all_four_planes() {
        let root = if cfg!(windows) {
            PathBuf::from(r"X:\skarn-tools")
        } else {
            PathBuf::from("/opt/skarn-tools")
        };
        let fake_npm = if cfg!(windows) {
            PathBuf::from(r"C:\Program Files\nodejs\npm.cmd")
        } else {
            PathBuf::from("/usr/bin/npm")
        };

        // Antigravity: official script + atomic relocate into <root>/agy/agy[.exe]
        let agy = build_install_plan(
            &PlaneId::antigravity_acp(),
            &root,
            true,
            Some(fake_npm.clone()),
        )
        .expect("agy plan");
        assert!(agy.npm_prefix_dir.is_none());
        let expected_agy = if cfg!(windows) {
            root.join("agy").join("agy.exe")
        } else {
            root.join("agy").join("agy")
        };
        assert_eq!(agy.relocate_to, Some(expected_agy));

        // Claude Agent with npm + custom root: npm --prefix <root>/claude @anthropic-ai/claude-code
        let claude = build_install_plan(
            &PlaneId::claude_agent_cli(),
            &root,
            true,
            Some(fake_npm.clone()),
        )
        .expect("claude npm plan");
        assert_eq!(claude.npm_prefix_dir, Some(root.join("claude")));
        assert!(claude.args.contains(&"--prefix".to_owned()));
        assert!(claude.args.contains(&CLAUDE_NPM_PACKAGE.to_owned()));

        // Claude Agent without npm + custom root: falls back to official installer + relocate
        let claude_no_npm = build_install_plan(&PlaneId::claude_agent_cli(), &root, true, None)
            .expect("claude fallback plan");
        assert!(claude_no_npm.npm_prefix_dir.is_none());
        assert!(claude_no_npm.relocate_to.is_some());

        // Codex with npm: npm --prefix <root>/codex @openai/codex
        let codex = build_install_plan(
            &PlaneId::codex_app_server(),
            &root,
            true,
            Some(fake_npm.clone()),
        )
        .expect("codex plan");
        assert_eq!(codex.npm_prefix_dir, Some(root.join("codex")));
        assert!(codex.args.contains(&CODEX_NPM_PACKAGE.to_owned()));

        // Codex without npm: honest missing_npm error
        let err = build_install_plan(&PlaneId::codex_app_server(), &root, true, None)
            .expect_err("codex without npm must fail");
        assert_eq!(err.code, "missing_npm");

        // Gemini CLI with npm: npm --prefix <root>/gemini @google/gemini-cli
        let gemini = build_install_plan(&PlaneId::gemini_cli_acp(), &root, true, Some(fake_npm))
            .expect("gemini plan");
        assert_eq!(gemini.npm_prefix_dir, Some(root.join("gemini")));
        assert!(gemini.args.contains(&GEMINI_NPM_PACKAGE.to_owned()));

        // Gemini without npm: honest missing_npm error
        let err = build_install_plan(&PlaneId::gemini_cli_acp(), &root, true, None)
            .expect_err("gemini without npm must fail");
        assert_eq!(err.code, "missing_npm");
    }

    #[test]
    fn npm_prefix_detection_and_resolution_handle_custom_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let prefix = tmp.path().join("codex");
        let pkg = prefix
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&pkg, r#"{"name":"@openai/codex"}"#).unwrap();

        let bin_dir = prefix.join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        #[cfg(windows)]
        let shim = bin_dir.join("codex.cmd");
        #[cfg(not(windows))]
        let shim = bin_dir.join("codex");
        std::fs::write(&shim, "#!/bin/sh\necho ok\n").unwrap();
        #[cfg(unix)]
        ensure_executable_mode(&shim);

        assert_eq!(
            resolve_npm_prefix_executable(&prefix, "codex"),
            Some(shim.clone())
        );
        assert_eq!(
            detect_npm_prefix_root(&shim, CODEX_NPM_PACKAGE),
            Some(prefix)
        );
    }

    #[test]
    fn relocate_binary_atomic_moves_when_requested_and_preserves_when_false() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("default").join("agy");
        let dest = tmp.path().join("custom").join("agy").join("agy");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"fake-agy-binary").unwrap();

        // Keep source when remove_src == false (preexisting default binary).
        relocate_binary_atomic(&src, &dest, false).expect("copy relocate");
        assert!(src.is_file());
        assert!(dest.is_file());
        assert_eq!(std::fs::read(&dest).unwrap(), b"fake-agy-binary");

        // Remove source when remove_src == true (we created it during this install).
        let dest2 = tmp.path().join("custom2").join("agy").join("agy");
        relocate_binary_atomic(&src, &dest2, true).expect("move relocate");
        assert!(!src.exists());
        assert!(dest2.is_file());
        assert_eq!(std::fs::read(&dest2).unwrap(), b"fake-agy-binary");
    }

    #[test]
    fn login_command_quotes_paths_with_spaces_and_uses_isolated_antigravity_profile() {
        let path = if cfg!(windows) {
            PathBuf::from(r"X:\My Tools\agy\agy.exe")
        } else {
            PathBuf::from("/opt/my tools/agy/agy")
        };
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());

        let agy_ps = format_login_command_powershell(
            &PlaneId::antigravity_acp(),
            &path,
            Some(&profile),
            false,
        )
        .unwrap();
        assert!(agy_ps.contains("$env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(agy_ps.contains("$env:AGY_ACP_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(agy_ps.contains("$env:AGY_ACP_FORCE_FILE_STORAGE='1'"));
        assert!(agy_ps.contains("$env:GEMINI_HOME="));
        assert!(agy_ps.contains("acp --gemini-dir"));
        assert!(agy_ps.contains("--app-data-dir app-data"));
        assert!(agy_ps.ends_with("--login"));

        let agy_ps_fallback = format_login_command_powershell(
            &PlaneId::antigravity_acp(),
            &path,
            Some(&profile),
            true,
        )
        .unwrap();
        assert!(agy_ps_fallback.contains("$env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(agy_ps_fallback.contains("$env:GEMINI_HOME="));
        assert!(agy_ps_fallback.ends_with("login --no-browser"));

        let agy_posix =
            format_login_command_posix(&PlaneId::antigravity_acp(), &path, Some(&profile), false)
                .unwrap();
        assert!(agy_posix.starts_with(
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 AGY_ACP_FORCE_FILE_TOKEN_STORAGE=1 AGY_ACP_FORCE_FILE_STORAGE=1 GEMINI_HOME="
        ));
        assert!(agy_posix.contains("acp --gemini-dir"));
        assert!(agy_posix.contains("--app-data-dir app-data"));
        assert!(agy_posix.ends_with("--login"));

        let agy_posix_fallback =
            format_login_command_posix(&PlaneId::antigravity_acp(), &path, Some(&profile), true)
                .unwrap();
        assert!(agy_posix_fallback.contains("AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1"));
        assert!(agy_posix_fallback.ends_with("login --no-browser"));

        let claude = build_plane_login_command(&PlaneId::claude_agent_cli(), &path).unwrap();
        assert!(claude.contains("auth login"));

        let codex = build_plane_login_command(&PlaneId::codex_app_server(), &path).unwrap();
        assert!(codex.contains("login"));

        let gemini = build_plane_login_command(&PlaneId::gemini_cli_acp(), &path).unwrap();
        assert!(!gemini.contains("login"));
    }

    #[test]
    fn uninstall_guardrails_refuse_protected_roots_and_remove_dedicated_targets() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // Protected roots must always be refused.
        for bad in [
            if cfg!(windows) {
                PathBuf::from(r"C:\")
            } else {
                PathBuf::from("/")
            },
            if cfg!(windows) {
                PathBuf::from(r"X:\")
            } else {
                PathBuf::from("/usr")
            },
            if cfg!(windows) {
                PathBuf::from(r"C:\Windows")
            } else {
                PathBuf::from("/usr/local")
            },
            if cfg!(windows) {
                PathBuf::from(r"C:\Program Files")
            } else {
                PathBuf::from("/bin")
            },
            tmp.path().join("bin"),
            tmp.path().join("tools"),
            tmp.path().join("skarn-tools"),
        ] {
            assert!(
                validate_safe_uninstall_dir(&bad).is_err(),
                "expected protected dir refusal for {}",
                bad.display()
            );
        }
        if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
            let home = PathBuf::from(home);
            assert!(validate_safe_uninstall_dir(&home).is_err());
            assert!(validate_safe_uninstall_dir(&home.join(".local").join("bin")).is_err());
        }

        // Dedicated custom install root folder for Antigravity is removed recursively.
        let custom_root = tmp.path().join("custom-root");
        let agy_dir = custom_root.join("agy");
        let agy_exe = agy_dir.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::create_dir_all(&agy_dir).unwrap();
        std::fs::write(&agy_exe, b"bin").unwrap();
        let target = plan_plane_uninstall(
            &PlaneId::antigravity_acp(),
            &agy_exe,
            Some(&custom_root),
            None,
        )
        .expect("plan custom dir uninstall");
        assert!(matches!(target, UninstallTarget::RemoveDirectory(ref p) if p.ends_with("agy")));

        // Standalone vendor binary under shared `bin/` removes ONLY the executable, never `bin/`.
        let shared_bin = tmp.path().join("agy-vendor").join("bin");
        let vendor_exe = shared_bin.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::create_dir_all(&shared_bin).unwrap();
        std::fs::write(&vendor_exe, b"bin").unwrap();
        let target =
            plan_plane_uninstall(&PlaneId::antigravity_acp(), &vendor_exe, None, None).unwrap();
        assert_eq!(
            target,
            UninstallTarget::RemoveExecutable {
                exe: vendor_exe,
                prune_empty_parent: None,
            }
        );

        // Dedicated local npm `--prefix` folder removes the plane prefix directory.
        let codex_prefix = tmp.path().join("codex");
        let pkg = codex_prefix
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("package.json");
        std::fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        std::fs::write(&pkg, r#"{"name":"@openai/codex"}"#).unwrap();
        let shim_dir = codex_prefix.join("node_modules").join(".bin");
        std::fs::create_dir_all(&shim_dir).unwrap();
        let shim = shim_dir.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        std::fs::write(&shim, "echo ok").unwrap();
        let target = plan_plane_uninstall(&PlaneId::codex_app_server(), &shim, None, None).unwrap();
        assert!(matches!(target, UninstallTarget::RemoveDirectory(ref p) if p.ends_with("codex")));

        // Shared global npm prefix uses `npm uninstall -g`.
        let shared_npm = tmp.path().join("npm");
        let global_pkg = shared_npm
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("package.json");
        std::fs::create_dir_all(global_pkg.parent().unwrap()).unwrap();
        std::fs::write(&global_pkg, r#"{"name":"@google/gemini-cli"}"#).unwrap();
        let global_shim = shared_npm.join(if cfg!(windows) {
            "gemini.cmd"
        } else {
            "gemini"
        });
        std::fs::write(&global_shim, "echo ok").unwrap();
        let fake_npm = tmp.path().join("npm-bin");
        std::fs::write(&fake_npm, "npm").unwrap();
        let target = plan_plane_uninstall(
            &PlaneId::gemini_cli_acp(),
            &global_shim,
            None,
            Some(fake_npm.clone()),
        )
        .unwrap();
        assert_eq!(
            target,
            UninstallTarget::GlobalNpmPackage {
                npm: fake_npm,
                package_name: GEMINI_NPM_PACKAGE.to_owned(),
            }
        );
    }

    #[test]
    fn local_only_mode_refuses_install_immediately() {
        let installer = Arc::new(PlaneInstaller::new());
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-core").unwrap(),
        ));
        let tmp = tempfile::tempdir().expect("tempdir");
        let err = installer
            .start_install(
                log,
                &PlaneId::codex_app_server(),
                tmp.path().to_path_buf(),
                true,
                true,
                |_, _| {},
            )
            .expect_err("local_only must refuse install");
        assert_eq!(err.code, "local_only_mode");
    }

    #[test]
    fn uninstall_command_removes_custom_dir_even_in_local_only_and_clears_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = crate::SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let core_id = rt.bootstrap().core_instance_id;
        let custom_root = dir.path().join("skarn-tools");
        let agy_dir = custom_root.join("agy");
        let agy_exe = agy_dir.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::create_dir_all(&agy_dir).unwrap();
        std::fs::write(&agy_exe, b"fake-agy").unwrap();
        ensure_executable_mode(&agy_exe);

        let make_env = |id: &str, payload| skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: Some(core_id.clone()),
            request_id: skarn_protocol::RequestId::new(id).unwrap(),
            session_id: None,
            payload,
        };

        rt.dispatch_result(make_env(
            "req-setup-uninstall",
            skarn_protocol::FrontendCommand::SettingsUpdate {
                patch: skarn_protocol::SettingsPatchDto {
                    local_only: Some(true),
                    plane_install_root: Some(skarn_fs::display_path(&custom_root)),
                    plane_binaries: Some(skarn_protocol::PlaneBinaryOverridesDto {
                        antigravity: Some(skarn_fs::display_path(&agy_exe)),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
        ))
        .expect("configure local_only + custom agy");

        // Seed discovery cache to prove uninstall clears it.
        rt.plane_updater().discovery_cache().replace(
            &PlaneId::antigravity_acp(),
            skarn_protocol::PlaneAuthState::Authenticated,
            Some("alice@example.com".to_owned()),
            Vec::new(),
            Some("Loaded 8 models".to_owned()),
        );

        let mut rx = rt.subscribe();
        rt.dispatch_result(make_env(
            "req-uninstall-agy",
            skarn_protocol::FrontendCommand::UninstallPlaneCli {
                plane_id: PlaneId::antigravity_acp(),
            },
        ))
        .expect("uninstall must be allowed in local_only mode");

        // Wait for directory removal, discovery cache clearing, override clearing,
        // and install-state removal (the callback clears discovery before updating
        // `settings_view`, and `installer.states.remove` runs right after).
        crate::async_rt::block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if !agy_dir.exists()
                        && rt
                            .plane_updater()
                            .cached_discovery(&PlaneId::antigravity_acp())
                            .is_none()
                        && rt.bootstrap().settings.plane_binaries.antigravity.is_none()
                        && !rt
                            .plane_installs_map()
                            .contains_key(&PlaneId::antigravity_acp())
                    {
                        break;
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await;
                }
            })
            .await
            .expect(
                "uninstall should remove custom dir, clear discovery cache, clear override, and clear install state",
            );
        });

        assert!(
            rt.bootstrap().settings.plane_binaries.antigravity.is_none(),
            "uninstall must clear plane_binaries override"
        );
        assert!(!rt
            .plane_installs_map()
            .contains_key(&PlaneId::antigravity_acp()));
    }

    #[test]
    fn oauth_url_extraction_handles_ansi_indent_prompt_hint_and_rejects_bad_urls() {
        // Exact format observed from live `agy acp --login`.
        let observed = "  https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=abc&code_challenge=xyz&state=s1";
        assert_eq!(
            extract_oauth_url_from_line(observed, false),
            Some(observed.trim().to_owned())
        );

        // Prompt line followed by non-google HTTPS URL.
        assert!(line_hints_oauth_prompt(
            "\x1b[1mOpen this link in a browser to log in with Google:\x1b[0m"
        ));
        assert_eq!(
            extract_oauth_url_from_line(
                "  \x1b[34mhttps://example.test/oauth?state=123\x1b[0m",
                true
            ),
            Some("https://example.test/oauth?state=123".to_owned())
        );

        // Same-line prompt hint + URL with trailing punctuation.
        assert_eq!(
            extract_oauth_url_from_line("Open this link: (https://example.test/login).", false),
            Some("https://example.test/login".to_owned())
        );

        // Reject HTTP (non-HTTPS) and unrelated HTTPS without prompt hint.
        assert_eq!(
            extract_oauth_url_from_line("http://accounts.google.com/o/oauth2/auth", true),
            None
        );
        assert_eq!(
            extract_oauth_url_from_line("https://example.test/unrelated", false),
            None
        );
    }

    fn wait_for_login_flow<F>(
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        mut pred: F,
        timeout: Duration,
    ) -> PlaneLoginFlowState
    where
        F: FnMut(&PlaneLoginFlowState) -> bool,
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let flow = updater
                .snapshot()
                .get(&PlaneId::antigravity_acp())
                .and_then(|u| u.login_flow.clone())
                .unwrap_or_default();
            if pred(&flow) {
                return flow;
            }
            if std::time::Instant::now() >= deadline {
                panic!("timed out waiting for login_flow transition; last state={flow:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn write_fake_login_binary(dir: &Path, name: &str, mode: &str) -> PathBuf {
        #[cfg(unix)]
        {
            let path = dir.join(name);
            let script = match mode {
                "ok" => {
                    r#"#!/bin/sh
if [ "$1" = "acp" ] && [ "$6" = "--login" ]; then
  echo "Open this link in a browser to log in with Google:"
  echo ""
  echo "  https://accounts.google.com/o/oauth2/auth?client_id=test&state=abc123"
  echo ""
  echo "Then paste the authorization code:"
  IFS= read -r code || exit 2
  if [ "$code" != "VALID_CODE_42" ]; then
    echo "invalid code $code for user@example.com Bearer tok_secret_99999" >&2
    exit 1
  fi
  exit 0
fi
if [ "$1" = "acp" ]; then
  IFS= read -r _init || exit 2
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
  IFS= read -r _new || exit 3
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-medium","name":"Gemini Helium (Medium)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}'
  IFS= read -r _close || true
  exit 0
fi
exit 1
"#
                }
                "auto_ok" => {
                    r#"#!/bin/sh
if [ "$1" = "acp" ] && [ "$6" = "--login" ]; then
  exit 0
fi
if [ "$1" = "acp" ]; then
  IFS= read -r _init || exit 2
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
  IFS= read -r _new || exit 3
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-low","name":"Gemini Hydrogen (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}'
  IFS= read -r _close || true
  exit 0
fi
exit 1
"#
                }
                "no_url" => {
                    r#"#!/bin/sh
exec 1>&- 2>&-
IFS= read -r unused
exit 1
"#
                }
                "hang_after_url" => {
                    r#"#!/bin/sh
echo "Open this link in a browser to log in with Google:"
echo "  https://accounts.google.com/o/oauth2/auth?client_id=test&state=hang"
sleep 10
exit 0
"#
                }
                _ => panic!("unknown mode"),
            };
            std::fs::write(&path, script).expect("write unix fake login script");
            ensure_executable_mode(&path);
            path
        }
        #[cfg(windows)]
        {
            let ps_path = dir.join(format!("{name}.ps1"));
            let cmd_path = dir.join(format!("{name}.cmd"));
            let ps_body = match mode {
                "ok" => {
                    r#"
if ($args.Count -ge 6 -and $args[0] -eq 'acp' -and $args[5] -eq '--login') {
  [Console]::Out.WriteLine('Open this link in a browser to log in with Google:')
  [Console]::Out.WriteLine('')
  [Console]::Out.WriteLine('  https://accounts.google.com/o/oauth2/auth?client_id=test&state=abc123')
  [Console]::Out.WriteLine('')
  [Console]::Out.WriteLine('Then paste the authorization code:')
  [Console]::Out.Flush()
  $code = [Console]::In.ReadLine()
  if ($code -ne 'VALID_CODE_42') {
    [Console]::Error.WriteLine("invalid code $code for user@example.com Bearer tok_secret_99999")
    exit 1
  }
  exit 0
}
if ($args.Count -ge 1 -and $args[0] -eq 'acp') {
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-medium","name":"Gemini Helium (Medium)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  exit 0
}
exit 1
"#
                }
                "auto_ok" => {
                    r#"
if ($args.Count -ge 6 -and $args[0] -eq 'acp' -and $args[5] -eq '--login') {
  exit 0
}
if ($args.Count -ge 1 -and $args[0] -eq 'acp') {
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-low","name":"Gemini Hydrogen (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Plan"}}}}}')
  [Console]::Out.Flush()
  $null = [Console]::In.ReadLine()
  exit 0
}
exit 1
"#
                }
                "no_url" => {
                    r#"
Start-Sleep -Seconds 10
exit 1
"#
                }
                "hang_after_url" => {
                    r#"
[Console]::Out.WriteLine('Open this link in a browser to log in with Google:')
[Console]::Out.WriteLine('  https://accounts.google.com/o/oauth2/auth?client_id=test&state=hang')
[Console]::Out.Flush()
Start-Sleep -Seconds 10
exit 0
"#
                }
                _ => panic!("unknown mode"),
            };
            std::fs::write(&ps_path, ps_body).expect("write ps1 fake login script");
            let cmd_body = format!(
                "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                ps_path.display()
            );
            std::fs::write(&cmd_path, cmd_body).expect("write cmd shim");
            cmd_path
        }
    }

    #[test]
    fn piped_oauth_controller_lifecycle_empty_submit_complete_cancel_error_and_timeout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        let updater = Arc::new(crate::plane_updater::PlaneUpdater::new());
        updater.set_app_data_dir(tmp.path().to_path_buf());
        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("test-login").unwrap(),
        ));
        let controller = Arc::new(PlaneLoginController::with_timeouts(PlaneLoginTimeouts {
            url_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            verify_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
        }));
        let pid = PlaneId::antigravity_acp();
        let fake_ok = write_fake_login_binary(tmp.path(), "agy-ok", "ok");

        // 1. Happy path: Starting -> AwaitingCode -> empty rejected keeping AwaitingCode -> valid code -> Idle + probe.
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_ok.clone(),
                profile.clone(),
                false,
            )
            .expect("start login");
        let flow = wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        let auth_url = match flow {
            PlaneLoginFlowState::AwaitingCode { auth_url, .. } => auth_url,
            other => panic!("expected AwaitingCode, got {other:?}"),
        };
        assert!(auth_url.starts_with("https://accounts.google.com/o/oauth2/auth"));

        let err = controller
            .submit_code(&updater, &log, &pid, "   \t ")
            .expect_err("empty code must be rejected");
        assert_eq!(err.code, "empty_login_code");
        let still_awaiting = updater
            .snapshot()
            .get(&pid)
            .and_then(|u| u.login_flow.clone())
            .expect("login_flow present");
        match still_awaiting {
            PlaneLoginFlowState::AwaitingCode {
                auth_url: kept,
                message,
            } => {
                assert_eq!(kept, auth_url);
                assert!(!message.is_empty());
            }
            other => panic!("expected AwaitingCode kept open, got {other:?}"),
        }

        controller
            .submit_code(&updater, &log, &pid, "  VALID_CODE_42  ")
            .expect("submit valid code");
        wait_for_login_flow(
            &updater,
            |f| *f == PlaneLoginFlowState::Idle,
            Duration::from_secs(8),
        );
        let info = updater.snapshot().get(&pid).cloned().expect("dto");
        assert_eq!(
            info.auth_state,
            skarn_protocol::PlaneAuthState::Authenticated
        );
        assert_eq!(info.account_label.as_deref(), Some("Example Pro Plan"));
        assert_eq!(info.available_models.len(), 2);
        assert_eq!(info.last_refresh_status.as_deref(), Some("Loaded 2 models"));

        // 2. Non-zero exit after invalid code: Failed with sanitized message (no code, email, or token).
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_ok.clone(),
                profile.clone(),
                false,
            )
            .expect("start second login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        controller
            .submit_code(&updater, &log, &pid, "BAD_SECRET_999")
            .expect("submit invalid code");
        let failed = wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::Failed { .. }),
            Duration::from_secs(5),
        );
        match failed {
            PlaneLoginFlowState::Failed { message } => {
                assert!(
                    !message.contains("BAD_SECRET_999"),
                    "leaked code: {message}"
                );
                assert!(
                    !message.contains("user@example.com"),
                    "leaked email: {message}"
                );
                assert!(
                    !message.contains("tok_secret_99999"),
                    "leaked token: {message}"
                );
                assert!(
                    message.contains("<email>"),
                    "expected email redaction: {message}"
                );
            }
            other => panic!("expected Failed, got {other:?}"),
        }

        // 3. Cancel resets to Idle cleanly.
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_ok,
                profile.clone(),
                false,
            )
            .expect("start cancelable login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        controller.cancel_login(&updater, &log, &pid);
        let after_cancel = updater
            .snapshot()
            .get(&pid)
            .and_then(|u| u.login_flow.clone());
        assert_eq!(after_cancel, Some(PlaneLoginFlowState::Idle));

        // 4. Exit 0 without needing a code still runs probe and resets to Idle.
        let fake_auto = write_fake_login_binary(tmp.path(), "agy-auto", "auto_ok");
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_auto,
                profile.clone(),
                false,
            )
            .expect("start auto login");
        wait_for_login_flow(
            &updater,
            |f| *f == PlaneLoginFlowState::Idle,
            Duration::from_secs(8),
        );
        let auto_info = updater.snapshot().get(&pid).cloned().expect("auto dto");
        assert_eq!(
            auto_info.last_refresh_status.as_deref(),
            Some("Loaded 1 model")
        );

        // 5. URL timeout transitions to Failed.
        controller.set_timeouts(PlaneLoginTimeouts {
            url_timeout: Duration::from_millis(350),
            idle_timeout: Duration::from_millis(350),
            verify_timeout: Duration::from_millis(350),
            probe_timeout: Duration::from_secs(5),
        });
        let fake_no_url = write_fake_login_binary(tmp.path(), "agy-nourl", "no_url");
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_no_url,
                profile.clone(),
                false,
            )
            .expect("start timeout login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::Failed { .. }),
            Duration::from_secs(5),
        );

        // 6. Idle timeout after AwaitingCode transitions to Failed.
        controller.set_timeouts(PlaneLoginTimeouts {
            url_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_millis(350),
            verify_timeout: Duration::from_secs(5),
            probe_timeout: Duration::from_secs(5),
        });
        let fake_hang = write_fake_login_binary(tmp.path(), "agy-hang", "hang_after_url");
        controller
            .start_antigravity_login(
                Arc::clone(&updater),
                Arc::clone(&log),
                fake_hang,
                profile,
                false,
            )
            .expect("start idle timeout login");
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::AwaitingCode { .. }),
            Duration::from_secs(5),
        );
        wait_for_login_flow(
            &updater,
            |f| matches!(f, PlaneLoginFlowState::Failed { .. }),
            Duration::from_secs(5),
        );
    }
}
