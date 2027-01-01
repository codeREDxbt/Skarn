#[cfg(test)]
mod cases {
    use super::super::*;
    use skarn_protocol::{PlaneAuthState, PlaneId, PlaneSlashCommand};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    #[test]
    fn parse_agy_models_output_handles_gemini_4_claude_5_5_and_orchestrator() {
        let raw = "\
    \x1b[1mMODEL ID                      DISPLAY NAME                 TIER\x1b[0m
    ------------------------------------------------------------------
    * gemini-4-hydrogen-low         Gemini 4 Hydrogen (Low)      Fast
      gemini-4-hydrogen-medium      Gemini 4 Hydrogen (Medium)   Balanced
      gemini-4-hydrogen-high        Gemini 4 Hydrogen (High)     Deep
      gemini-4-hydrogen-xhigh       Gemini 4 Hydrogen (XHigh)    Max
      gemini-4-neon-high
      gemini-4-carbon-medium
      gemini-pro-orchestrator       Gemini Pro Orchestrator
      claude-sonnet-5-5-high        Claude Sonnet 5.5
      claude-opus-5-5-xhigh         Claude Opus 5.5
    ";
        let models = parse_agy_models_output(raw);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-4-hydrogen-low",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-neon-high",
                "gemini-4-carbon-medium",
                "gemini-pro-orchestrator",
                "claude-sonnet-5-5-high",
                "claude-opus-5-5-xhigh",
            ]
        );
        let h_xhigh = models
            .iter()
            .find(|m| m.id == "gemini-4-hydrogen-xhigh")
            .unwrap();
        assert_eq!(h_xhigh.base_id.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(h_xhigh.effort.as_deref(), Some("xhigh"));

        let orch = models
            .iter()
            .find(|m| m.id == "gemini-pro-orchestrator")
            .unwrap();
        assert_eq!(orch.base_id, None);
        assert_eq!(orch.effort, None);
        assert_eq!(orch.display_name, "Gemini Pro Orchestrator");

        let opus = models
            .iter()
            .find(|m| m.id == "claude-opus-5-5-xhigh")
            .unwrap();
        assert_eq!(opus.base_id.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(opus.effort.as_deref(), Some("xhigh"));
    }

    #[test]
    fn parse_agy_models_output_handles_json_and_deduplicates() {
        let json = r#"{
            "models": [
                {"modelId": "gemini-4-hydrogen-high", "name": "Gemini 4 Hydrogen"},
                {"modelId": "gemini-4-hydrogen-high", "name": "Duplicate"},
                {"modelId": "claude-sonnet-5-5-medium", "name": "Claude Sonnet 5.5"}
            ]
        }"#;
        let models = parse_agy_models_output(json);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-4-hydrogen-high");
        assert_eq!(models[1].id, "claude-sonnet-5-5-medium");
        assert_eq!(models[1].base_id.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(models[1].effort.as_deref(), Some("medium"));
    }

    #[test]
    fn auth_probe_classifiers_never_mark_non_zero_as_authenticated() {
        assert_eq!(
            classify_agy_auth_probe(Some(0), false),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_agy_auth_probe(Some(1), false),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(
            classify_agy_auth_probe(Some(2), false),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(classify_agy_auth_probe(None, true), PlaneAuthState::Unknown);
        assert_eq!(
            classify_agy_auth_probe(None, false),
            PlaneAuthState::Unknown
        );

        assert_eq!(
            classify_claude_auth_probe(Some(0), false, r#"{"loggedIn":true}"#, ""),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_claude_auth_probe(Some(0), false, r#"{"loggedIn":false}"#, ""),
            PlaneAuthState::AuthRequired
        );
        assert_eq!(
            classify_claude_auth_probe(Some(1), false, "", "Not logged in"),
            PlaneAuthState::AuthRequired
        );

        assert_eq!(
            classify_codex_auth_probe(Some(0), false, "Logged in using ChatGPT", ""),
            PlaneAuthState::Authenticated
        );
        assert_eq!(
            classify_codex_auth_probe(Some(1), false, "", "Not logged in"),
            PlaneAuthState::AuthRequired
        );
    }

    #[test]
    fn parse_agy_models_output_handles_captured_live_tab_separated_models() {
        let raw = "Fetching available models...\n\
    gemini-helium-high\tGemini Helium (High)\n\
    gemini-helium-xhigh\tGemini Helium (XHigh)\n\
    gemini-helium-medium\tGemini Helium (Medium)\n\
    gemini-helium-low\tGemini Helium (Low)\n\
    gemini-4-hydrogen-high\tGemini Hydrogen (High)\n\
    gemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)\n\
    gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)\n\
    gemini-4-hydrogen-low\tGemini Hydrogen (Low)\n";
        let models = parse_agy_models_output(raw);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-helium-high",
                "gemini-helium-xhigh",
                "gemini-helium-medium",
                "gemini-helium-low",
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-low",
            ]
        );
        assert_eq!(models[0].base_id.as_deref(), Some("gemini-helium"));
        assert_eq!(models[0].effort.as_deref(), Some("high"));
        assert_eq!(models[0].display_name, "Gemini Helium (High)");
        assert_eq!(models[4].base_id.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(models[4].effort.as_deref(), Some("high"));
        assert_eq!(models[4].display_name, "Gemini Hydrogen (High)");
    }

    #[test]
    fn discovery_timeouts_are_split_for_auth_and_live_models() {
        assert_eq!(AUTH_PROBE_TIMEOUT, Duration::from_secs(5));
        assert_eq!(MODEL_DISCOVERY_TIMEOUT, Duration::from_secs(20));
        assert!(MODEL_DISCOVERY_TIMEOUT > AUTH_PROBE_TIMEOUT);
    }

    #[test]
    fn account_label_extraction_is_accurate_and_never_leaks_secrets() {
        // Real captured `agy login --status` format.
        assert_eq!(
            extract_agy_account_label("Signed in as alice@example.com (Google OAuth).\n", ""),
            Some("alice@example.com (Google OAuth)".to_owned())
        );
        assert_eq!(
            extract_agy_account_label("", "Error: not signed in; run 'agy.exe login' to sign in"),
            None
        );

        // Real captured `claude auth status` JSON without email/org.
        let claude_real = r#"{
            "loggedIn": true,
            "authMethod": "oauth_token",
            "apiProvider": "firstParty",
            "apiKeySource": "ANTHROPIC_API_KEY"
        }"#;
        assert_eq!(
            extract_claude_account_label(claude_real, ""),
            Some("OAuth".to_owned())
        );
        // JSON with email + org + subscriptionType.
        let claude_rich = r#"{
            "loggedIn": true,
            "email": "bob@acme.io",
            "orgName": "Acme",
            "subscriptionType": "max"
        }"#;
        assert_eq!(
            extract_claude_account_label(claude_rich, ""),
            Some("bob@acme.io · Acme · max".to_owned())
        );
        assert_eq!(
            extract_claude_account_label(r#"{"loggedIn":false,"email":"bob@acme.io"}"#, ""),
            None
        );

        // Simulated `codex login status` with masked API key — NEVER echo the key fragment!
        let codex_key = "API key configured - sk-test-***redacted\nAuthentication is checked when you send a request.";
        let codex_label = extract_codex_account_label(codex_key, "").expect("codex label");
        assert_eq!(codex_label, "API key configured");
        assert!(!codex_label.contains("sk-"));
        assert!(!codex_label.contains("redacted"));
        assert_eq!(
            extract_codex_account_label("Logged in using ChatGPT", ""),
            Some("ChatGPT".to_owned())
        );
        assert_eq!(
            extract_codex_account_label("Logged in using ChatGPT (dev@example.com)", ""),
            Some("dev@example.com (ChatGPT)".to_owned())
        );

        // Secret tokens are always rejected by sanitize_account_label.
        assert_eq!(sanitize_account_label("sk-1234567890abcdef"), None);
        assert_eq!(sanitize_account_label("Bearer secret_token"), None);
        assert_eq!(sanitize_account_label("ya29.a0AfH6SM"), None);
        assert_eq!(sanitize_account_label("eyJhbGciOiJIUzI1NiJ9"), None);
    }

    #[test]
    fn antigravity_isolated_profile_helper_sets_required_env_and_args() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = antigravity_profile_paths(tmp.path());
        assert!(paths
            .gemini_home
            .ends_with(Path::new("profiles").join("antigravity").join("gemini")));
        assert!(paths
            .app_data_dir
            .ends_with(Path::new("profiles").join("antigravity").join("app-data")));
        assert!(paths
            .usage_home
            .ends_with(Path::new("profiles").join("antigravity").join("usage-home")));
        ensure_antigravity_profile_dirs(&paths).expect("create isolated profile dirs");
        assert!(paths.gemini_home.is_dir());
        assert!(paths.app_data_dir.is_dir());
        assert!(paths.usage_home.is_dir());

        let env = antigravity_isolated_env(&paths);
        assert!(env.contains(&(
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(), "1".to_owned())));
        assert!(env.contains(&(
            GEMINI_HOME_ENV.to_owned(),
            skarn_fs::display_path(&paths.gemini_home)
        )));

        let usage_env = antigravity_usage_home_env(&paths);
        let usage_home_str = skarn_fs::display_path(&paths.usage_home);
        assert!(usage_env.contains(&(
            AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(usage_env.contains(&(
            AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(usage_env.contains(&(
            AGY_CLI_DISABLE_AUTO_UPDATE_ENV.to_owned(),
            "true".to_owned()
        )));
        assert!(usage_env.contains(&(HOME_ENV.to_owned(), usage_home_str.clone())));
        assert!(usage_env.contains(&(USERPROFILE_ENV.to_owned(), usage_home_str)));

        let args = antigravity_acp_profile_args(&paths);
        assert_eq!(args[0], "--gemini-dir");
        assert_eq!(args[1], skarn_fs::display_path(&paths.root));
        assert_eq!(args[2], "--app-data-dir");
        assert_eq!(args[3], AGY_ACP_APP_DATA_SUBDIR);
        assert_eq!(paths.root.join(&args[3]), paths.app_data_dir);
    }

    #[test]
    fn antigravity_profile_paths_strip_windows_verbatim_prefix() {
        let input = Path::new(r"\\?\C:\Users\dev\AppData\Roaming\skarn");
        let paths = antigravity_profile_paths(input);
        assert!(!paths.root.to_string_lossy().starts_with(r"\\?\"));
        assert!(!paths.gemini_home.to_string_lossy().starts_with(r"\\?\"));
        assert!(!paths.app_data_dir.to_string_lossy().starts_with(r"\\?\"));
        assert!(!paths.usage_home.to_string_lossy().starts_with(r"\\?\"));
        let args = antigravity_acp_profile_args(&paths);
        assert!(!args[1].starts_with(r"\\?\"));
        assert_eq!(args[3], AGY_ACP_APP_DATA_SUBDIR);
    }

    #[test]
    fn sync_antigravity_usage_home_copies_on_change_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = antigravity_profile_paths(tmp.path());
        ensure_antigravity_profile_dirs(&paths).unwrap();

        let source = antigravity_source_token_path(&paths);
        let target = antigravity_usage_home_token_path(&paths);
        let stamp = antigravity_usage_home_stamp_path(&paths);

        // Pre-seed stale usage-home token + stamp while source is absent.
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"stale-opaque-bytes").unwrap();
        std::fs::write(&stamp, "12:34\n").unwrap();
        assert!(!sync_antigravity_usage_home(&paths, false).unwrap());
        assert!(!target.exists());
        assert!(!stamp.exists());

        // Write source v1 -> copies bytes and records metadata stamp.
        std::fs::write(&source, b"opaque-fixture-v1").unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"opaque-fixture-v1");
        assert!(stamp.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            let dir_mode = std::fs::metadata(&paths.usage_home)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
        }

        // Unchanged source skips overwrite (sentinel remains untouched).
        std::fs::write(&target, b"skip-overwrite-sentinel").unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"skip-overwrite-sentinel");

        // force_resync=true overwrites even when source fingerprint matches.
        assert!(sync_antigravity_usage_home(&paths, true).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"opaque-fixture-v1");

        // Changed source length triggers re-copy without force_resync.
        std::fs::write(&target, b"stale-before-v2").unwrap();
        std::fs::write(&source, b"opaque-fixture-v2-changed-len").unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"opaque-fixture-v2-changed-len"
        );

        // Missing target triggers re-copy even when stamp still exists.
        std::fs::remove_file(&target).unwrap();
        assert!(sync_antigravity_usage_home(&paths, false).unwrap());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"opaque-fixture-v2-changed-len"
        );

        // Removing source removes stale target and stamp and returns Ok(false).
        std::fs::remove_file(&source).unwrap();
        assert!(!sync_antigravity_usage_home(&paths, false).unwrap());
        assert!(!target.exists());
        assert!(!stamp.exists());

        // clear_antigravity_usage_home removes usage_home and is idempotent.
        clear_antigravity_usage_home(&paths).unwrap();
        assert!(!paths.usage_home.exists());
        clear_antigravity_usage_home(&paths).unwrap();
    }

    #[test]
    fn extract_acp_account_label_uses_tier_name_and_strips_secrets() {
        let val = serde_json::json!({
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Example Pro Plan"
                    }
                }
            }
        });
        assert_eq!(
            extract_acp_account_label(&val),
            Some("Example Pro Plan".to_owned())
        );
        let leaky = serde_json::json!({
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Bearer secret_token"
                    }
                }
            }
        });
        assert_eq!(
            extract_acp_account_label(&leaky),
            Some("Google OAuth (isolated)".to_owned())
        );
        assert_eq!(
            extract_acp_account_label(&serde_json::json!({})),
            Some("Google OAuth (isolated)".to_owned())
        );
    }

    #[test]
    fn truncate_utf8_chars_handles_multibyte_text_without_panicking() {
        let s = "héllo 🌍世界 — error";
        let cut = truncate_utf8_chars(s, 8);
        assert!(cut.chars().count() <= 8);
        assert!(cut.ends_with('…'));
        assert_eq!(truncate_utf8_chars("ok", 10), "ok");
        assert_eq!(truncate_utf8_chars("ok", 0), "");
    }

    #[test]
    fn evergreen_aliases_contain_zero_legacy_versions() {
        let claude = evergreen_plane_model_aliases(&PlaneId::claude_agent_cli());
        assert_eq!(claude.len(), 5);
        for m in claude {
            assert!(!m.id.contains("4-6"));
            assert!(!m.id.contains("4-5"));
            assert_eq!(
                m.supported_efforts,
                vec!["low", "medium", "high", "xhigh", "max"]
            );
            assert_eq!(m.default_effort.as_deref(), Some("medium"));
        }
        assert!(evergreen_plane_model_aliases(&PlaneId::antigravity_acp()).is_empty());
        assert!(evergreen_plane_model_aliases(&PlaneId::gemini_cli_acp()).is_empty());
    }

    #[test]
    fn parse_codex_models_response_supports_data_and_models_shapes() {
        let val = serde_json::json!({
            "id": 2,
            "result": {
                "data": [
                    {
                        "id": "gpt-6.3-astra",
                        "displayName": "GPT-6.3-Astra",
                        "description": "Default",
                        "supportedReasoningEfforts": [
                            { "reasoningEffort": "low", "description": "Fast" },
                            { "reasoningEffort": "medium", "description": "Balanced" },
                            { "reasoningEffort": "high", "description": "Deep" },
                            { "reasoningEffort": "xhigh", "description": "Extra" },
                            { "reasoningEffort": "max", "description": "Max" },
                            { "reasoningEffort": "ultra", "description": "Delegated" },
                            { "reasoningEffort": "persistent", "description": "Long" },
                            { "reasoningEffort": "low", "description": "Duplicate" },
                            { "reasoningEffort": "--bad-flag", "description": "Rejected" }
                        ],
                        "defaultReasoningEffort": "low"
                    },
                    {
                        "id": "o3-mini-high",
                        "name": "o3 Mini High",
                        "supportedReasoningEfforts": ["low", "medium", "high"],
                        "defaultReasoningEffort": "ultra"
                    },
                    { "id": "hidden-model", "hidden": true }
                ]
            }
        });
        let parsed = parse_codex_models_response(&val);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "gpt-6.3-astra");
        assert_eq!(parsed[0].display_name, "GPT-6.3-Astra");
        assert_eq!(
            parsed[0].supported_efforts,
            vec![
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent"
            ]
        );
        assert_eq!(parsed[0].default_effort.as_deref(), Some("low"));
        assert_eq!(parsed[1].id, "o3-mini-high");
        assert_eq!(parsed[1].base_id.as_deref(), Some("o3-mini"));
        assert_eq!(parsed[1].effort.as_deref(), Some("high"));
        assert_eq!(parsed[1].supported_efforts, vec!["low", "medium", "high"]);
        assert_eq!(
            parsed[1].default_effort, None,
            "defaultReasoningEffort outside supportedReasoningEfforts must be dropped"
        );

        let alt = serde_json::json!({
            "result": {
                "models": [
                    { "model": "codex-mini", "display_name": "Codex Mini" }
                ]
            }
        });
        let parsed_alt = parse_codex_models_response(&alt);
        assert_eq!(parsed_alt.len(), 1);
        assert_eq!(parsed_alt[0].id, "codex-mini");
        assert_eq!(parsed_alt[0].display_name, "Codex Mini");
        assert!(parsed_alt[0].supported_efforts.is_empty());
        assert_eq!(parsed_alt[0].default_effort, None);
    }

    #[test]
    fn probe_and_login_diagnostics_redact_emails_tokens_and_code() {
        let dirty = "auth failed for alice@example.com with Bearer secret_tok_98765 and code=abc_secret_code\nsecond line";
        let clean = sanitize_login_diagnostic(dirty, Some("abc_secret_code"));
        assert!(!clean.contains("alice@example.com"));
        assert!(!clean.contains("secret_tok_98765"));
        assert!(!clean.contains("abc_secret_code"));
        assert!(clean.contains("<email>"));
        assert!(clean.contains("***"));
        assert!(!clean.contains("second line"));

        // Preserve URL userinfo redaction without mangling `https://***@host`.
        let url_dirty = "connect https://bob:pass@example.com/api failed (bob@example.org).";
        let url_clean = sanitize_probe_diagnostic(url_dirty);
        assert!(!url_clean.contains("pass"));
        assert!(!url_clean.contains("bob@example.org"));
        assert!(url_clean.contains("https://***@example.com/api"));
        assert!(url_clean.contains("<email>"));
    }

    #[cfg(unix)]
    fn write_unix_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write unix test script");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod unix test script");
        path
    }

    #[cfg(windows)]
    fn write_windows_ps_shim(dir: &Path, name: &str, ps_body: &str) -> PathBuf {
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

    #[test]
    fn codex_model_probe_drains_stderr_before_handshake() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let exe = write_unix_script(
            dir.path(),
            "noisy-codex",
            r#"#!/bin/sh
IFS= read -r init || exit 2
head -c 1048576 /dev/zero >&2
echo '{"id":1,"result":{}}'
IFS= read -r ready || exit 3
IFS= read -r list || exit 4
echo '{"id":2,"result":{"data":[{"model":"test-model"}]}}'
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            dir.path(),
            "noisy-codex",
            r#"
$null = [Console]::In.ReadLine()
[Console]::Error.WriteLine('x' * 1048576)
[Console]::Out.WriteLine('{"id":1,"result":{}}')
$null = [Console]::In.ReadLine()
$null = [Console]::In.ReadLine()
[Console]::Out.WriteLine('{"id":2,"result":{"data":[{"model":"test-model"}]}}')
"#,
        );
        let result = crate::async_rt::block_on(probe_plane_models_detailed(
            &PlaneId::codex_app_server(),
            &exe,
            &[],
            Duration::from_secs(10),
        ));
        assert!(matches!(result, ModelProbeOutcome::Loaded(models) if models.len() == 1));
    }

    #[test]
    fn probe_antigravity_acp_pipes_stdin_and_parses_authenticated_models() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script(
            tmp.path(),
            "fake-agy-ok",
            r#"#!/bin/sh
    IFS= read -r _init || exit 2
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    IFS= read -r _new || exit 3
    printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-low","name":"Gemini Helium (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}'
    IFS= read -r _close || true
    exit 0
    "#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            tmp.path(),
            "fake-agy-ok",
            r#"
    $null = [Console]::In.ReadLine()
    if ($null -eq $_) { }
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
    [Console]::Out.Flush()
    $newLine = [Console]::In.ReadLine()
    if ([string]::IsNullOrEmpty($newLine)) { exit 3 }
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},{"modelId":"gemini-helium-low","name":"Gemini Helium (Low)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}')
    [Console]::Out.Flush()
    $null = [Console]::In.ReadLine()
    exit 0
    "#,
        );

        let profile = antigravity_profile_paths(tmp.path());
        ensure_antigravity_profile_dirs(&profile).unwrap();
        let args = antigravity_acp_profile_args(&profile);
        let env = antigravity_isolated_env(&profile);
        let env_refs: Vec<(&str, &str)> =
            env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

        let res = crate::async_rt::block_on(probe_antigravity_acp(
            &exe,
            &args,
            &env_refs,
            Duration::from_secs(10),
        ));
        match res {
            AgyAcpProbeResult::Authenticated {
                account_label,
                models,
                slash_commands,
            } => {
                assert_eq!(account_label.as_deref(), Some("Example Pro Tier"));
                assert_eq!(models.len(), 2);
                assert_eq!(models[0].id, "gemini-4-hydrogen-high");
                assert_eq!(models[1].id, "gemini-helium-low");
                assert!(slash_commands.is_empty());
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }
    }

    #[test]
    fn parse_available_commands_update_supports_v1_v2_dedup_and_ignores_custom_types() {
        let payload = serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [
                    { "name": "/swarm", "description": "Run a swarm" },
                    { "name": "SWARM", "description": "Duplicate case-insensitive" },
                    { "name": "teamwork", "description": "Team run", "type": "command", "input": { "hint": "goal" } },
                    { "name": "boost", "description": "Boost run", "type": "COMMAND" },
                    { "name": "widget", "description": "Skip custom type", "type": "custom_ui_widget" },
                    { "name": "///", "description": "Skip empty after stripping slashes" },
                    { "name": "plan", "description": "Plan mode", "input": { "hint": "   " } }
                ]
            }
        });
        let cmds = parse_available_commands_update(&payload).expect("commands parsed");
        assert_eq!(
            cmds,
            vec![
                PlaneSlashCommand {
                    name: "swarm".to_owned(),
                    description: "Run a swarm".to_owned(),
                    input_hint: None,
                },
                PlaneSlashCommand {
                    name: "teamwork".to_owned(),
                    description: "Team run".to_owned(),
                    input_hint: Some("goal".to_owned()),
                },
                PlaneSlashCommand {
                    name: "boost".to_owned(),
                    description: "Boost run".to_owned(),
                    input_hint: None,
                },
                PlaneSlashCommand {
                    name: "plan".to_owned(),
                    description: "Plan mode".to_owned(),
                    input_hint: None,
                },
            ]
        );

        // Non-command updates return None.
        assert!(parse_available_commands_update(&serde_json::json!({
            "update": { "sessionUpdate": "usage_update", "used": 0, "size": 1048576 }
        }))
        .is_none());

        // Discovery cache retains non-empty commands across empty refresh and clears on auth loss.
        let cache = PlaneDiscoveryCache::new();
        let pid = PlaneId::antigravity_acp();
        cache.replace_with_slash_commands(
            &pid,
            PlaneAuthState::Authenticated,
            Some("Example Pro".to_owned()),
            Vec::new(),
            cmds.clone(),
            None,
        );
        cache.set_slash_commands(&pid, Vec::new());
        assert_eq!(cache.get(&pid).unwrap().slash_commands, cmds);

        // Full snapshot replacement when new non-empty list arrives.
        let replacement = vec![PlaneSlashCommand {
            name: "goal".to_owned(),
            description: "Goal mode".to_owned(),
            input_hint: None,
        }];
        cache.set_slash_commands(&pid, replacement.clone());
        assert_eq!(cache.get(&pid).unwrap().slash_commands, replacement);

        // Empty replace() preserves cached non-empty commands while Authenticated.
        cache.replace(&pid, PlaneAuthState::Authenticated, None, Vec::new(), None);
        assert_eq!(cache.get(&pid).unwrap().slash_commands, replacement);

        // AuthRequired and NotInstalled clear cached slash commands.
        cache.set_auth_state(&pid, PlaneAuthState::AuthRequired);
        assert!(cache.get(&pid).unwrap().slash_commands.is_empty());

        cache.set_slash_commands(&pid, replacement);
        cache.set_auth_state(&pid, PlaneAuthState::NotInstalled);
        assert!(cache.get(&pid).unwrap().slash_commands.is_empty());
    }

    #[test]
    fn probe_antigravity_acp_drains_delayed_available_commands_update() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script(
            tmp.path(),
            "fake-agy-cmds",
            r#"#!/bin/sh
    IFS= read -r _init || exit 2
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    IFS= read -r _new || exit 3
    printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}'
    sleep 0.05
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","used":0,"size":1048576}}}'
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"swarm","description":"Run a swarm"},{"name":"teamwork","description":"Run teamwork","input":{"hint":"task"}},{"name":"boost","description":"Boost"}]}}}'
    IFS= read -r _close || true
    exit 0
    "#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            tmp.path(),
            "fake-agy-cmds",
            r#"
    $null = [Console]::In.ReadLine()
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
    [Console]::Out.Flush()
    $newLine = [Console]::In.ReadLine()
    if ([string]::IsNullOrEmpty($newLine)) { exit 3 }
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example Pro Tier"}}}}}')
    [Console]::Out.Flush()
    Start-Sleep -Milliseconds 50
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","used":0,"size":1048576}}}')
    [Console]::Out.WriteLine('{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"swarm","description":"Run a swarm"},{"name":"teamwork","description":"Run teamwork","input":{"hint":"task"}},{"name":"boost","description":"Boost"}]}}}')
    [Console]::Out.Flush()
    $null = [Console]::In.ReadLine()
    exit 0
    "#,
        );

        let ws_dir = tempfile::tempdir().expect("ws tempdir");
        let res = crate::async_rt::block_on(probe_antigravity_acp_in_cwd(
            &exe,
            &[],
            &[],
            Some(ws_dir.path()),
            Duration::from_secs(10),
        ));
        match res {
            AgyAcpProbeResult::Authenticated {
                slash_commands,
                models,
                ..
            } => {
                assert_eq!(models.len(), 1);
                let names: Vec<&str> = slash_commands.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(names, vec!["swarm", "teamwork", "boost"]);
                assert_eq!(slash_commands[1].input_hint.as_deref(), Some("task"));
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }
    }

    #[test]
    fn probe_antigravity_acp_captures_sanitized_stderr_on_protocol_unavailable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script(
            tmp.path(),
            "fake-agy-err",
            r#"#!/bin/sh
    echo "boom for user@example.com Bearer secret_token_12345" >&2
    exit 1
    "#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim(
            tmp.path(),
            "fake-agy-err",
            r#"
    [Console]::Error.WriteLine('boom for user@example.com Bearer secret_token_12345')
    exit 1
    "#,
        );

        let res = crate::async_rt::block_on(probe_antigravity_acp(
            &exe,
            &[],
            &[],
            Duration::from_secs(10),
        ));
        match res {
            AgyAcpProbeResult::ProtocolUnavailable { reason } => {
                let msg = reason.expect("expected sanitized stderr reason");
                assert!(msg.contains("boom"), "got {msg}");
                assert!(msg.contains("<email>"), "got {msg}");
                assert!(!msg.contains("user@example.com"), "got {msg}");
                assert!(!msg.contains("secret_token_12345"), "got {msg}");
            }
            other => panic!("expected ProtocolUnavailable, got {other:?}"),
        }
    }
}
