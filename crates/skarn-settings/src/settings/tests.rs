#[cfg(test)]
/// A unique temp directory per test (tests run in parallel threads; env
/// vars are process-global, so the path-parameterized API is used
/// instead of mutating APPDATA).
pub(crate) fn temp_settings_dir(label: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "skarn-settings-test-{label}-{}-{}",
        std::process::id(),
        n
    ))
}
#[cfg(test)]
mod cases {
    use std::path::{Path, PathBuf};

    use skarn_core::SkarnError;

    use super::super::paths::{resolve_env_pair, settings_dir_from, settings_dir_from_xdg};
    use super::super::*;
    use super::temp_settings_dir;

    #[test]
    fn defaults_match_the_schema_doc() {
        let s = Settings::default();
        assert_eq!(s.version, 1);
        assert_eq!(s.editor.font_family, "JetBrains Mono");
        assert_eq!(s.editor.font_size, 14);
        assert_eq!(s.editor.tab_size, 4);
        assert!(s.editor.line_numbers);
        assert!(!s.editor.minimap);
        assert!(!s.editor.word_wrap);
        assert_eq!(s.ui.theme, "skarn-dark");
        assert_eq!(s.ui.sidebar_width, 240);
        assert_eq!(s.ui.chat_sidebar_width, 360);
        assert_eq!(s.lsp.rust_analyzer_path, None);
        assert_eq!(s.lsp.typescript_server_path, None);
        assert!(s.lsp.rust_analyzer_args.is_empty());
        assert!(s.lsp.typescript_server_args.is_empty());
        assert!(s.lsp.enabled, "language servers default on");
        assert_eq!(s.skarn.base_url, "");
        assert_eq!(s.skarn.active_model, None);
        assert!(s.skarn.disabled_providers.is_empty());
        assert_eq!(s.keybinds.command_palette, "Ctrl+Shift+P");
        assert_eq!(s.keybinds.fuzzy_find, "Ctrl+P");
        assert_eq!(s.keybinds.toggle_chat, "Ctrl+L");
        assert_eq!(s.keybinds.save, "Ctrl+S");
        assert!(!s.ui.reduce_motion);
        assert_eq!(s.agent.brave_search_api_key, None);
    }

    /// The UI theme is one persisted string shared by the egui app and the
    /// Tauri shell. The light theme is a real palette selection, not a
    /// display-only alias, so it must survive a save/load cycle verbatim.
    #[test]
    fn ui_theme_round_trips_light_and_every_accepted_spelling() {
        let dir = temp_settings_dir("ui-theme-round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);

        for theme in ["skarn-dark", "dark", "space-black", "light", "system"] {
            let mut settings = Settings::default();
            settings.ui.theme = theme.to_owned();
            settings.save_to(&path).expect("save theme");

            let loaded = Settings::load_from(&path).expect("load theme");
            assert_eq!(loaded.ui.theme, theme, "theme {theme} must round-trip");
            // The file keeps the exact Rust spelling, not a resolved alias.
            let text = std::fs::read_to_string(&path).expect("read settings");
            assert!(text.contains(&format!(r#""theme": "{theme}""#)));
        }

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trip_save_then_load_is_equal() {
        let dir = temp_settings_dir("round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);
        let mut settings = Settings::default();
        settings.editor.font_size = 18;
        settings.lsp.rust_analyzer_path = Some("C:/tools/rust-analyzer.exe".into());
        settings.lsp.rust_analyzer_args = vec!["--log-file".into(), "ra.log".into()];
        settings.lsp.typescript_server_args = vec!["--stdio".into()];
        settings.lsp.enabled = false;
        settings.skarn.active_model = Some("glm-5.3".into());
        // Phase 5d: the agent Brave key and the reduced-motion flag.
        settings.agent.brave_search_api_key = Some("brave-test-key".into());
        settings.ui.reduce_motion = true;

        settings.save_to(&path).expect("save");
        assert!(path.is_file(), "settings file must exist after save");
        // Atomic write: no temp file left behind.
        assert!(!dir.join("settings.json.tmp").is_file());

        let loaded = Settings::load_from(&path).expect("load");
        assert_eq!(loaded, settings);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// P1 settings slice: the editor preferences and all four keybinds
    /// round-trip through the real file, preserving every other section.
    #[test]
    fn editor_preferences_and_keybinds_round_trip() {
        let dir = temp_settings_dir("editor-keybinds");
        let path = dir.join(SETTINGS_FILE_NAME);
        let mut settings = Settings::default();
        settings.editor.font_size = 20;
        settings.editor.tab_size = 2;
        settings.editor.word_wrap = true;
        settings.keybinds.save = "Ctrl+Alt+S".into();
        settings.keybinds.fuzzy_find = "Ctrl+Shift+F".into();
        settings.keybinds.command_palette = "F2".into();
        settings.keybinds.toggle_chat = "Alt+L".into();
        settings.ui.reduce_motion = true;
        settings.ui.theme = "light".into();

        settings.save_to(&path).expect("save");
        let loaded = Settings::load_from(&path).expect("load");
        assert_eq!(loaded, settings);
        assert_eq!(loaded.editor.font_size, 20);
        assert_eq!(loaded.editor.tab_size, 2);
        assert!(loaded.editor.word_wrap);
        assert_eq!(loaded.keybinds.save, "Ctrl+Alt+S");
        assert_eq!(loaded.keybinds.fuzzy_find, "Ctrl+Shift+F");
        assert_eq!(loaded.keybinds.command_palette, "F2");
        assert_eq!(loaded.keybinds.toggle_chat, "Alt+L");
        // Unrelated sections survive the whole-file rewrite.
        assert_eq!(loaded.agent.max_iterations, 100);
        assert_eq!(loaded.layout, LayoutSettings::default());

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains(r#""font_size": 20"#));
        assert!(text.contains(r#""word_wrap": true"#));
        assert!(text.contains(r#""save": "Ctrl+Alt+S""#));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// The published validation ranges are the documented ones and do not
    /// overlap inverted (the desktop uses them for every patch).
    #[test]
    fn editor_range_constants_are_sane() {
        assert_eq!((EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX), (8, 32));
        assert_eq!((EDITOR_TAB_SIZE_MIN, EDITOR_TAB_SIZE_MAX), (1, 8));
        assert!((EDITOR_FONT_SIZE_MIN..=EDITOR_FONT_SIZE_MAX).contains(&14));
        assert!((EDITOR_TAB_SIZE_MIN..=EDITOR_TAB_SIZE_MAX).contains(&4));
    }

    #[test]
    fn atomic_write_replaces_existing_file() {
        let dir = temp_settings_dir("atomic-replace");
        let path = dir.join(SETTINGS_FILE_NAME);

        let mut first = Settings::default();
        first.editor.font_size = 20;
        first.save_to(&path).expect("first save");

        let mut second = Settings::default();
        second.editor.font_size = 12;
        second
            .save_to(&path)
            .expect("second save (rename over existing)");

        assert!(
            !dir.join("settings.json.tmp").is_file(),
            "no temp file left behind"
        );
        assert_eq!(
            Settings::load_from(&path).expect("load").editor.font_size,
            12
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_atomic_replaces_existing_file_repeatedly_and_cleans_up_on_failure() {
        let dir = temp_settings_dir("write-atomic-repeated");
        let path = dir.join("nested").join("prefs.json");

        for i in 0..10 {
            let payload = format!(r#"{{"revision":{i}}}"#);
            write_atomic(&path, payload.as_bytes()).expect("repeated atomic replace succeeds");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), payload);
        }

        // Failure case (destination is an existing directory): returns error and leaves no temp file.
        let dir_target = dir.join("is-a-dir");
        std::fs::create_dir_all(&dir_target).unwrap();
        assert!(write_atomic(&dir_target, b"{}").is_err());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".skarn-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files leaked: {leftovers:?}");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_creates_missing_directory() {
        let dir = temp_settings_dir("create-dir");
        let path = dir.join("nested").join("deeper").join(SETTINGS_FILE_NAME);
        Settings::default()
            .save_to(&path)
            .expect("save must create the directory");
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_file_loads_with_defaults() {
        let dir = temp_settings_dir("partial");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        // Old/partial file: `_v` present, most fields missing.
        std::fs::write(
            &path,
            br#"{"_v":1,"editor":{"font_size":18},"ui":{"theme":"skarn-dark"}}"#,
        )
        .expect("write partial file");

        let s = Settings::load_from(&path).expect("partial file must load");
        assert_eq!(s.version, 1);
        assert_eq!(s.editor.font_size, 18);
        // Everything else falls back to the documented defaults.
        assert_eq!(s.editor.font_family, "JetBrains Mono");
        assert_eq!(s.editor.tab_size, 4);
        assert!(s.editor.line_numbers);
        assert_eq!(s.ui.sidebar_width, 240);
        assert_eq!(s.skarn.base_url, "");
        assert_eq!(s.keybinds.save, "Ctrl+S");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// `skarn.disabled_providers` is additive: a pre-feature file (no key)
    /// loads with an empty list, and a file that sets it round-trips.
    #[test]
    fn disabled_providers_default_empty_and_round_trip() {
        assert!(Settings::default().skarn.disabled_providers.is_empty());

        let dir = temp_settings_dir("disabled-providers");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"skarn":{"base_url":"https://api.openai.com/v1"}}"#,
        )
        .expect("write pre-feature file");
        let s = Settings::load_from(&path).expect("pre-feature file must load");
        assert!(s.skarn.disabled_providers.is_empty());

        let mut s = s;
        s.skarn.disabled_providers = vec!["deepseek".into(), "ollama".into()];
        s.save_to(&path).expect("save");
        let reloaded = Settings::load_from(&path).expect("reload");
        assert_eq!(
            reloaded.skarn.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()]
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    /// The id list is the Connect modal's preset ids; a typo in either place
    /// must fail this guard rather than silently disabling nothing.
    #[test]
    fn known_provider_ids_match_the_connect_presets() {
        assert_eq!(
            KNOWN_PROVIDER_IDS,
            [
                "anthropic",
                "openai",
                "ollama",
                "custom",
                "deepseek",
                "openrouter",
                "glm"
            ]
        );
        assert!(!is_known_provider("skarn"));
        assert!(is_known_provider("anthropic"));
        assert!(is_known_provider("custom"));
        assert!(!is_known_provider(""));
        assert!(!is_known_provider("ANTHROPIC"), "ids are case-sensitive");
        assert!(!is_known_provider("not-a-provider"));
    }

    /// Phase 5d: a pre-5d settings.json (no `agent.brave_search_api_key`,
    /// no `ui.reduce_motion`) deserializes with `None` / `false`.
    #[test]
    fn pre_5d_file_loads_with_agent_and_motion_defaults() {
        let dir = temp_settings_dir("pre-5d");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"agent":{"max_iterations":3},"ui":{"theme":"skarn-dark"}}"#,
        )
        .expect("write pre-5d file");

        let s = Settings::load_from(&path).expect("pre-5d file must load");
        assert_eq!(s.agent.max_iterations, 3, "the present field survives");
        assert_eq!(s.agent.brave_search_api_key, None);
        assert!(!s.ui.reduce_motion);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Workspace trust is persisted like any other `agent.*` field: a file
    /// without it defaults to untrusted, and an explicit grant survives a
    /// save/load cycle (protocol -> settings.json -> next bootstrap).
    #[test]
    fn agent_workspace_trust_defaults_untrusted_and_round_trips() {
        let dir = temp_settings_dir("agent-workspace-trust");
        let path = dir.join(SETTINGS_FILE_NAME);

        let fresh = Settings::load_from(&path).expect("missing file is defaults");
        assert!(!fresh.agent.workspace_trusted, "first run is untrusted");

        let mut granted = fresh;
        granted.agent.workspace_trusted = true;
        granted.save_to(&path).expect("save trust");

        let reloaded = Settings::load_from(&path).expect("reload trust");
        assert!(reloaded.agent.workspace_trusted);

        let mut revoked = reloaded;
        revoked.agent.workspace_trusted = false;
        revoked.save_to(&path).expect("save revocation");
        assert!(!Settings::load_from(&path).unwrap().agent.workspace_trusted);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2 (§10): `LayoutSettings::default()` equals the protocol §1.1
    /// values exactly (240 / 360-closed / 200-closed) — the divergence guard
    /// between the serde defaults, the `Default` impl, and the §1.1 constants
    /// (tokens.css intentionally carries no region values).
    #[test]
    fn layout_settings_default_equals_the_protocol_constants() {
        let layout = LayoutSettings::default();
        assert_eq!(
            layout.primary_sidebar_width_px,
            skarn_protocol::PRIMARY_SIDEBAR_DEFAULT_PX
        );
        assert_eq!(
            layout.agent_dock_width_px,
            skarn_protocol::AGENT_DOCK_DEFAULT_PX
        );
        assert!(!layout.agent_dock_open, "agent dock closed first-run");
        assert_eq!(
            layout.bottom_dock_height_px,
            skarn_protocol::BOTTOM_DOCK_DEFAULT_PX
        );
        assert!(!layout.bottom_dock_open, "bottom dock closed first-run");
        assert_eq!(layout.bottom_view, skarn_protocol::SurfaceId::Terminal);
        assert_eq!(layout.editor_splits, skarn_protocol::EDITOR_SPLITS_MIN);
        assert_eq!(layout.activity_view, skarn_protocol::SurfaceId::Files);
        assert!(layout.primary_sidebar_open, "sidebar open first-run");
        // The table, verbatim, so a constant drift fails here too.
        assert_eq!(layout.primary_sidebar_width_px, 240.0);
        assert_eq!(layout.agent_dock_width_px, 360.0);
        assert_eq!(layout.bottom_dock_height_px, 200.0);
    }

    /// Phase Z2 (§10): the `layout` section round-trips through the file, and
    /// a save preserves all other sections.
    #[test]
    fn layout_section_round_trips_and_preserves_other_sections() {
        let dir = temp_settings_dir("z2-round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);

        let mut settings = Settings::default();
        settings.editor.font_size = 18;
        settings.agent.max_iterations = 7;
        settings.ui.reduce_motion = true;
        settings.layout = LayoutSettings {
            primary_sidebar_width_px: 411.5,
            agent_dock_width_px: 500.25,
            agent_dock_open: true,
            bottom_dock_height_px: 640.0,
            bottom_dock_open: true,
            bottom_view: skarn_protocol::SurfaceId::Problems,
            editor_splits: 2,
            activity_view: skarn_protocol::SurfaceId::Git,
            primary_sidebar_open: false,
        };

        settings.save_to(&path).expect("save");
        let loaded = Settings::load_from(&path).expect("load");
        assert_eq!(loaded.layout, settings.layout, "layout round-trips");
        assert_eq!(loaded.editor.font_size, 18, "editor section survives");
        assert_eq!(loaded.agent.max_iterations, 7, "agent section survives");
        assert!(loaded.ui.reduce_motion, "ui section survives");
        assert_eq!(loaded.keybinds.toggle_chat, "Ctrl+L", "keybinds survive");

        // The on-disk spellings are the protocol's wire names.
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains(r#""bottom_view": "problems""#));
        assert!(text.contains(r#""activity_view": "git""#));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2 (§10): the ARCHITECTURE.md §8.1 example file (no `layout`
    /// key) loads unchanged with the §1.1 layout defaults.
    #[test]
    fn pre_z2_architect_example_file_loads_with_layout_defaults() {
        let dir = temp_settings_dir("z2-pre-z2-file");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            concat!(
                r#"{
  "_v": 1,
  "editor": {
    "font_family": "JetBrains Mono",
    "font_size": 14,
    "tab_size": 4,
    "line_numbers": true,
    "minimap": false,
    "word_wrap": false
  },
  "ui": {
    "theme": "selora-dark","#, // skarn-v1-migration-compat
                r#"
    "sidebar_width": 240,
    "chat_sidebar_width": 360
  },
  "lsp": {
    "rust_analyzer_path": null,
    "typescript_server_path": null
  },
  "selora": {"#, // skarn-v1-migration-compat
                r#"
    "base_url": "https://api.openai.com/v1",
    "active_model": null
  },
  "keybinds": {
    "command_palette": "Ctrl+Shift+P",
    "fuzzy_find": "Ctrl+P",
    "toggle_chat": "Ctrl+L",
    "save": "Ctrl+S"
  }
}"#,
            ),
        )
        .expect("write pre-Z2 file");

        let s = Settings::load_from(&path).expect("pre-Z2 file must load");
        assert_eq!(s.layout, LayoutSettings::default());
        assert_eq!(s.ui.sidebar_width, 240, "legacy egui keys untouched");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2: a partial `layout` section fills the missing fields with the
    /// serde defaults (the additive-sections compatibility mechanism §4.2
    /// cites, settings.rs' own §6 header note).
    #[test]
    fn partial_layout_section_loads_with_defaults() {
        let dir = temp_settings_dir("z2-partial-layout");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"primary_sidebar_width_px":300.0,"agent_dock_open":true}}"#,
        )
        .expect("write partial layout file");

        let s = Settings::load_from(&path).expect("partial layout must load");
        assert_eq!(s.layout.primary_sidebar_width_px, 300.0);
        assert!(s.layout.agent_dock_open, "the present field survives");
        assert_eq!(s.layout.agent_dock_width_px, 360.0);
        assert_eq!(s.layout.bottom_dock_height_px, 200.0);
        assert!(!s.layout.bottom_dock_open);
        assert_eq!(s.layout.activity_view, skarn_protocol::SurfaceId::Files);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase Z2: the protocol conversions are field-for-field in both
    /// directions (the §4.5 `LayoutStore` seam's building blocks).
    #[test]
    fn layout_settings_and_layout_dto_convert_losslessly() {
        let settings = LayoutSettings {
            primary_sidebar_width_px: 411.5,
            agent_dock_width_px: 500.25,
            agent_dock_open: true,
            bottom_dock_height_px: 640.0,
            bottom_dock_open: true,
            bottom_view: skarn_protocol::SurfaceId::Terminal,
            editor_splits: 4,
            activity_view: skarn_protocol::SurfaceId::Search,
            primary_sidebar_open: false,
        };
        let dto: skarn_protocol::LayoutDto = settings.clone().into();
        let back: LayoutSettings = dto.into();
        assert_eq!(settings, back);
    }

    #[test]
    fn persisted_legacy_surfaces_normalize_on_load() {
        let dir = temp_settings_dir("z2-legacy-surfaces");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"problems","bottom_view":"output"}}"#,
        )
        .expect("write legacy layout");

        let s = Settings::load_from(&path).expect("legacy layout loads cleanly");
        assert_eq!(s.layout.activity_view, skarn_protocol::SurfaceId::Files);
        assert_eq!(s.layout.bottom_view, skarn_protocol::SurfaceId::Terminal);

        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"settings","bottom_view":"terminal_placeholder"}}"#,
        )
        .expect("write legacy placeholder layout");
        let s2 = Settings::load_from(&path).expect("legacy placeholder layout loads cleanly");
        assert_eq!(s2.layout.activity_view, skarn_protocol::SurfaceId::Files);
        assert_eq!(s2.layout.bottom_view, skarn_protocol::SurfaceId::Terminal);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_file_returns_defaults() {
        let dir = temp_settings_dir("missing");
        let path = dir.join(SETTINGS_FILE_NAME);
        let s = Settings::load_from(&path).expect("missing file = first run = defaults");
        assert_eq!(s, Settings::default());
        assert!(!path.exists(), "load must not create the file");
    }

    #[test]
    fn version_mismatch_wipes_and_errors() {
        let dir = temp_settings_dir("version-wipe");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, br#"{"_v":2,"editor":{"font_size":99}}"#).expect("write v2 file");

        let err = Settings::load_from(&path).expect_err("v2 must be rejected");
        assert!(
            matches!(&err, SkarnError::Config(m) if m.contains("wiped")),
            "expected a toast-able Config error, got: {err:?}"
        );

        // Wiped: the file on disk is now the defaults, with `_v: 1`.
        let reloaded = Settings::load_from(&path).expect("reload after wipe");
        assert_eq!(reloaded, Settings::default());
        let text = std::fs::read_to_string(&path).expect("file rewritten");
        assert!(text.contains("\"_v\": 1"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn file_without_version_is_wiped() {
        let dir = temp_settings_dir("no-version");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, br#"{"editor":{"font_size":99}}"#).expect("write versionless file");

        assert!(Settings::load_from(&path).is_err());
        assert_eq!(
            Settings::load_from(&path).expect("reload"),
            Settings::default()
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_json_errors_cleanly() {
        let dir = temp_settings_dir("bad-json");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, b"{ not json").expect("write garbage");

        let err = Settings::load_from(&path).expect_err("garbage must error");
        assert!(matches!(err, SkarnError::Config(_)), "got: {err:?}");
        // The garbage file is left in place (it is not a version mismatch).
        assert!(path.is_file());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pre_phase5_file_loads_with_agent_defaults() {
        // A Phase 4 settings.json has no `agent` key — it must load with
        // the §17.3/§17.5 defaults, not error.
        let dir = temp_settings_dir("pre-phase5");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let json = serde_json::json!({
            "_v": SCHEMA_VERSION,
            "editor": { "font_size": 15 },
            "skarn": { "base_url": "https://api.openai.com/v1" }
        });
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).expect("write");

        let settings = Settings::load_from(&path).expect("load");
        assert_eq!(settings.editor.font_size, 15);
        assert_eq!(settings.agent.max_iterations, 100);
        assert_eq!(settings.agent.max_turn_secs, 600);
        assert!((settings.agent.max_cost_usd - 1.0).abs() < f64::EPSILON);
        #[cfg(windows)]
        assert_eq!(settings.agent.shell, "powershell");
        #[cfg(not(windows))]
        assert_eq!(settings.agent.shell, "");
        assert!(settings
            .agent
            .auto_approve_commands
            .contains(&"cargo check".to_owned()));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_appdata_errors_cleanly() {
        // The pure resolver: no override, no APPDATA → a Config error, not a
        // panic and not a silently-wrong path.
        let err = settings_dir_from(None, None).expect_err("no APPDATA must error");
        assert!(
            matches!(err, SkarnError::Config(ref m) if m.contains("APPDATA")),
            "got: {err:?}"
        );
        // ...and with APPDATA set, the documented directory resolves.
        let dir =
            settings_dir_from(None, Some(r"C:\Users\x\AppData\Roaming".into())).expect("resolves");
        assert_eq!(
            dir,
            PathBuf::from(r"C:\Users\x\AppData\Roaming").join(CONFIG_DIR)
        );
        // The override wins over APPDATA.
        let overridden =
            settings_dir_from(Some(r"C:\tmp\sandbox".into()), Some(r"C:\Users\x".into()))
                .expect("override resolves");
        assert_eq!(overridden, PathBuf::from(r"C:\tmp\sandbox"));
    }

    #[test]
    fn xdg_config_dir_resolution_precedence_and_errors_cleanly() {
        let err = settings_dir_from_xdg(None, None, None).expect_err("missing env must error");
        assert!(matches!(err, SkarnError::Config(ref m) if m.contains("XDG_CONFIG_HOME")));

        let from_home = settings_dir_from_xdg(None, Some("   ".into()), Some("/home/dev".into()))
            .expect("falls back to HOME/.config");
        assert_eq!(
            from_home,
            Path::new("/home/dev").join(".config").join(CONFIG_DIR)
        );

        let from_xdg = settings_dir_from_xdg(
            None,
            Some("/tmp/xdg-config".into()),
            Some("/home/dev".into()),
        )
        .expect("XDG_CONFIG_HOME wins over HOME");
        assert_eq!(from_xdg, Path::new("/tmp/xdg-config").join(CONFIG_DIR));

        let from_override = settings_dir_from_xdg(
            Some("/tmp/override".into()),
            Some("/tmp/xdg-config".into()),
            Some("/home/dev".into()),
        )
        .expect("override wins over XDG");
        assert_eq!(from_override, PathBuf::from("/tmp/override"));
    }

    #[test]
    fn load_or_default_keeps_the_toastable_error() {
        let dir = temp_settings_dir("load-or-default");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(SETTINGS_FILE_NAME), br#"{"_v":7}"#).expect("write v7 file");

        // load_or_default routes through load()/default_path(); point it at
        // the temp dir via the documented env override, then restore. No
        // other test in this crate reads the env var (they use load_from /
        // save_to), so the window is race-free.
        std::env::set_var(SETTINGS_DIR_ENV, &dir);
        let out = Settings::load_or_default();
        std::env::remove_var(SETTINGS_DIR_ENV);

        assert_eq!(out.0, Settings::default());
        assert!(
            out.1.is_some(),
            "the wipe error must be surfaced for toasting"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn serde_alias_legacy_deserializes_and_writes_skarn() {
        // skarn-v1-migration-compat
        let dir = temp_settings_dir("serde-alias-selora"); // skarn-v1-migration-compat
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let legacy_json = serde_json::json!({
            "_v": SCHEMA_VERSION,
            "selora": { // skarn-v1-migration-compat
                "base_url": "https://api.openai.com/v1",
                "active_model": "m",
                "disabled_providers": ["ollama"]
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&legacy_json).unwrap()).expect("write");

        let loaded = Settings::load_from(&path).expect("legacy selora root key loads"); // skarn-v1-migration-compat
        assert_eq!(loaded.skarn.base_url, "https://api.openai.com/v1");
        assert_eq!(loaded.skarn.active_model.as_deref(), Some("m"));
        assert_eq!(loaded.skarn.disabled_providers, vec!["ollama".to_string()]);

        loaded.save_to(&path).expect("resave");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        assert!(
            saved.get("skarn").is_some(),
            "saved JSON must contain skarn root key"
        );
        let legacy_missing = saved.get("selora").is_none(); // skarn-v1-migration-compat
        assert!(legacy_missing, "saved JSON must omit legacy root key");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_dir_migrates_once_and_writes_marker() {
        let root = temp_settings_dir("dir-migrate-once");
        let old_dir = root.join(LEGACY_CONFIG_DIR);
        let new_dir = root.join(CONFIG_DIR);
        std::fs::create_dir_all(old_dir.join("hot-exit")).expect("mkdir old");
        std::fs::write(old_dir.join(SETTINGS_FILE_NAME), br#"{"_v":1}"#).expect("settings");
        std::fs::write(old_dir.join("agent-preferences.json"), br#"{"revision":2}"#)
            .expect("prefs");
        std::fs::write(
            old_dir.join("hot-exit").join("buf.json"),
            br#"{"text":"hi"}"#,
        )
        .expect("hot");
        std::fs::write(old_dir.join(".api_key"), b"sk-test").expect("api key");

        let migrated = migrate_legacy_settings_dir(&old_dir, &new_dir).expect("migrate");
        assert!(migrated);
        assert!(new_dir.join(SETTINGS_FILE_NAME).is_file());
        assert!(new_dir.join("agent-preferences.json").is_file());
        assert!(new_dir.join("hot-exit").join("buf.json").is_file());
        assert!(new_dir.join(".api_key").is_file());
        let marker: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(new_dir.join(MIGRATION_MARKER_FILE)).expect("marker"),
        )
        .expect("marker json");
        assert_eq!(marker["migrated_from"], "selora-ide"); // skarn-v1-migration-compat
        assert!(marker["migrated_at_unix_secs"].as_u64().is_some());
        // Old dir remains intact as read-only fallback.
        assert!(old_dir.join(SETTINGS_FILE_NAME).is_file());

        // Second run is idempotent.
        let second = migrate_legacy_settings_dir(&old_dir, &new_dir).expect("second run");
        assert!(!second);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_dir_migration_skips_when_old_missing_and_preserves_existing_new() {
        let root = temp_settings_dir("dir-migrate-skip");
        let missing_old = root.join("missing-old");
        let new_dir_a = root.join("new-a");
        assert!(!migrate_legacy_settings_dir(&missing_old, &new_dir_a).expect("missing old ok"));
        assert!(!new_dir_a.exists());

        let old_dir = root.join(LEGACY_CONFIG_DIR);
        let new_dir_b = root.join(CONFIG_DIR);
        std::fs::create_dir_all(&old_dir).expect("mkdir old");
        std::fs::create_dir_all(&new_dir_b).expect("mkdir new");
        std::fs::write(
            old_dir.join(SETTINGS_FILE_NAME),
            br#"{"_v":1,"editor":{"font_size":12}}"#,
        )
        .expect("old settings");
        std::fs::write(
            new_dir_b.join(SETTINGS_FILE_NAME),
            br#"{"_v":1,"editor":{"font_size":20}}"#,
        )
        .expect("new settings");

        assert!(!migrate_legacy_settings_dir(&old_dir, &new_dir_b).expect("skip existing"));
        let loaded = Settings::load_from(&new_dir_b.join(SETTINGS_FILE_NAME)).expect("load");
        assert_eq!(
            loaded.editor.font_size, 20,
            "existing new settings must never be overwritten"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_load_falls_back_read_only_when_new_missing() {
        let root = temp_settings_dir("load-readonly-fallback");
        let old_dir = root.join(LEGACY_CONFIG_DIR);
        let new_dir = root.join(CONFIG_DIR);
        std::fs::create_dir_all(&old_dir).expect("mkdir old");
        let old_path = old_dir.join(SETTINGS_FILE_NAME);
        let new_path = new_dir.join(SETTINGS_FILE_NAME);
        let raw = r#"{"_v":1,"editor":{"font_size":19},"selora":{"base_url":"https://legacy.example/v1"}}"#; // skarn-v1-migration-compat
        std::fs::write(&old_path, raw).expect("write old");

        let loaded =
            load_from_with_legacy_fallback(&new_path, Some(&old_path)).expect("fallback load");
        assert_eq!(loaded.editor.font_size, 19);
        assert_eq!(loaded.skarn.base_url, "https://legacy.example/v1");
        assert!(
            !new_path.exists(),
            "read-only fallback must not fabricate new file"
        );
        assert_eq!(
            std::fs::read_to_string(&old_path).expect("old unchanged"),
            raw,
            "old dir must remain untouched"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn env_override_prefers_skarn_and_falls_back_to_legacy() {
        // skarn-v1-migration-compat
        let resolved = resolve_env_pair(
            Some("C:\\skarn-dir".into()),
            Some("C:\\selora-dir".into()), // skarn-v1-migration-compat
            SETTINGS_DIR_ENV,
            LEGACY_SETTINGS_DIR_ENV,
        );
        assert_eq!(
            resolved,
            Some(("C:\\skarn-dir".into(), SETTINGS_DIR_ENV)),
            "SKARN_SETTINGS_DIR must win over SELORA_SETTINGS_DIR" // skarn-v1-migration-compat
        );

        let fallback = resolve_env_pair(
            None,
            Some("C:\\selora-dir".into()), // skarn-v1-migration-compat
            SETTINGS_DIR_ENV,
            LEGACY_SETTINGS_DIR_ENV,
        );
        assert_eq!(
            fallback,
            Some(("C:\\selora-dir".into(), LEGACY_SETTINGS_DIR_ENV)), // skarn-v1-migration-compat
            "SELORA_SETTINGS_DIR must work as fallback"               // skarn-v1-migration-compat
        );
    }

    #[test]
    fn agent_settings_local_only_and_scoped_grant_ceiling_on_load() {
        let dir = temp_settings_dir("scoped-grants-ceiling");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{
                "_v": 1,
                "agent": {
                    "local_only": true,
                    "scoped_grants": [
                        {
                            "action_class": "file_edit",
                            "target_pattern": "src/*",
                            "decision": "allow_project",
                            "max_risk": "medium"
                        },
                        {
                            "action_class": "file_delete",
                            "target_pattern": "*",
                            "decision": "allow_project",
                            "max_risk": "high"
                        },
                        {
                            "action_class": "command_gated",
                            "target_pattern": "*",
                            "decision": "allow_session",
                            "max_risk": "critical"
                        },
                        {
                            "action_class": "command_gated",
                            "target_pattern": "rm -rf *",
                            "decision": "deny_project",
                            "max_risk": "critical"
                        }
                    ]
                }
            }"#,
        )
        .expect("write");

        let loaded = Settings::load_from(&path).expect("load");
        assert!(loaded.agent.local_only);
        assert_eq!(loaded.agent.scoped_grants.len(), 2);
        assert_eq!(
            loaded.agent.scoped_grants[0].decision,
            skarn_decision::GrantDecision::AllowProject
        );
        assert_eq!(
            loaded.agent.scoped_grants[0].max_risk,
            skarn_decision::RiskLevel::Medium
        );
        assert_eq!(
            loaded.agent.scoped_grants[1].decision,
            skarn_decision::GrantDecision::DenyProject
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn provider_models_default_empty_and_round_trip() {
        let dir = temp_settings_dir("provider-models-round-trip");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            &path,
            br#"{"_v":1,"skarn":{"base_url":"https://openrouter.ai/api/v1"}}"#,
        )
        .expect("write");

        let mut loaded = Settings::load_from(&path).expect("load legacy file");
        assert!(loaded.skarn.provider_models.is_empty());

        loaded.skarn.provider_models.insert(
            "openrouter".to_owned(),
            ProviderHarnessConfig {
                enabled_models: vec!["z-ai/glm-5.3-flash".into(), "custom/model-a".into()],
                custom_models: vec!["custom/model-a".into()],
            },
        );
        loaded.skarn.provider_models.insert(
            "custom".to_owned(),
            ProviderHarnessConfig {
                enabled_models: Vec::new(),
                custom_models: vec!["nvidia/nemotron-3.5-super".into()],
            },
        );
        loaded.save_to(&path).expect("save");

        let reloaded = Settings::load_from(&path).expect("reload");
        assert_eq!(reloaded.skarn.provider_models, loaded.skarn.provider_models);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn startup_mode_serde_round_trip_and_legacy_settings_defaults() {
        assert_eq!(StartupMode::default(), StartupMode::EditorSplit);
        for (variant, expected_json) in [
            (StartupMode::AgentsStandalone, r#""agents_standalone""#),
            (StartupMode::EditorOnly, r#""editor_only""#),
            (StartupMode::EditorSplit, r#""editor_split""#),
            (StartupMode::Both, r#""both""#),
            (StartupMode::RestoreLast, r#""restore_last""#),
        ] {
            let serialized = serde_json::to_string(&variant).expect("serialize StartupMode");
            assert_eq!(serialized, expected_json);
            let parsed: StartupMode =
                serde_json::from_str(&serialized).expect("deserialize StartupMode");
            assert_eq!(parsed, variant);
        }

        let dir = temp_settings_dir("startup-mode-legacy-defaults");
        let path = dir.join(SETTINGS_FILE_NAME);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&path, br#"{"_v":1,"editor":{"font_size":16}}"#).expect("write legacy");

        let mut loaded = Settings::load_from(&path).expect("load legacy settings.json");
        assert_eq!(loaded.startup_mode, StartupMode::EditorSplit);
        assert_eq!(loaded.last_active_surface, "editor");
        assert!(!loaded.keep_running_in_tray);

        loaded.startup_mode = StartupMode::AgentsStandalone;
        loaded.last_active_surface = "agents".into();
        loaded.keep_running_in_tray = true;
        loaded.save_to(&path).expect("save updated settings");

        let reloaded = Settings::load_from(&path).expect("reload updated settings");
        assert_eq!(reloaded.startup_mode, StartupMode::AgentsStandalone);
        assert_eq!(reloaded.last_active_surface, "agents");
        assert!(reloaded.keep_running_in_tray);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn trusted_workspaces_normalize_strip_verbatim_dedupe_and_round_trip() {
        let dir = temp_settings_dir("trusted-workspaces");
        let ws = dir.join("proj-alpha");
        std::fs::create_dir_all(&ws).expect("mkdir proj-alpha");
        let settings_path = dir.join(SETTINGS_FILE_NAME);

        let mut settings = Settings::default();
        assert!(settings.trusted_workspaces.is_empty());
        assert!(!settings.is_workspace_trusted(&ws));
        assert_eq!(
            settings.agent.default_permission_mode,
            skarn_decision::PermissionMode::Review
        );

        let normalized = settings.trust_workspace(&ws);
        assert!(
            !normalized.to_string_lossy().starts_with(r"\\?\"),
            "normalized trusted path must strip Windows verbatim prefix: {normalized:?}"
        );
        assert!(settings.is_workspace_trusted(&ws));

        #[cfg(windows)]
        {
            let verbatim = PathBuf::from(format!(r"\\?\{}", normalized.to_string_lossy()));
            assert!(settings.is_workspace_trusted(&verbatim));
            settings.trust_workspace(&verbatim);
            assert_eq!(settings.trusted_workspaces.len(), 1);
        }

        settings.agent.default_permission_mode = skarn_decision::PermissionMode::ReadOnly;
        settings.save_to(&settings_path).expect("save settings");

        let reloaded = Settings::load_from(&settings_path).expect("reload settings");
        assert_eq!(reloaded.trusted_workspaces.len(), 1);
        assert!(reloaded.is_workspace_trusted(&ws));
        assert_eq!(
            reloaded.agent.default_permission_mode,
            skarn_decision::PermissionMode::ReadOnly
        );

        let mut revoked = reloaded;
        assert!(revoked.revoke_workspace_trust(&ws));
        assert!(!revoked.is_workspace_trusted(&ws));
        assert!(!revoked.revoke_workspace_trust(&ws));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plane_binary_overrides_are_backward_compatible_and_round_trip() {
        // Legacy settings.json omitting `plane_binaries` loads with all None.
        let legacy: Settings = serde_json::from_str(r#"{"_v": 1}"#).expect("legacy json");
        assert!(legacy.plane_binaries.is_empty());

        // Round-trip via disk with whitespace trimming and empty-to-None sanitization.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let s = Settings {
            plane_binaries: PlaneBinaryOverrides {
                antigravity: Some("  C:\\custom\\agy.exe  ".into()),
                claude_agent: Some("   ".into()),
                codex: Some("/opt/codex/bin/codex".into()),
                gemini_cli: None,
            },
            ..Default::default()
        };
        s.save_to(&path).expect("save settings");

        let loaded = Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            loaded.plane_binaries.antigravity.as_deref(),
            Some("C:\\custom\\agy.exe")
        );
        assert_eq!(loaded.plane_binaries.claude_agent, None);
        assert_eq!(
            loaded.plane_binaries.codex.as_deref(),
            Some("/opt/codex/bin/codex")
        );
        assert_eq!(loaded.plane_binaries.gemini_cli, None);

        // Clearing all overrides omits `plane_binaries` from serialized JSON.
        let empty_json = serde_json::to_value(Settings::default()).expect("serialize default");
        assert!(empty_json.get("plane_binaries").is_none());
    }

    #[test]
    fn plane_install_root_is_backward_compatible_and_round_trips() {
        // Legacy settings.json omitting `plane_install_root` loads as None.
        let legacy: Settings = serde_json::from_str(r#"{"_v": 1}"#).expect("legacy json");
        assert_eq!(legacy.plane_install_root, None);

        // Default serialization omits `plane_install_root`.
        let empty_json = serde_json::to_value(Settings::default()).expect("serialize default");
        assert!(empty_json.get("plane_install_root").is_none());

        // Round-trip via disk with whitespace trimming.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let s = Settings {
            plane_install_root: Some("  X:\\skarn-tools  ".into()),
            ..Default::default()
        };
        s.save_to(&path).expect("save settings");
        let loaded = Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            loaded.plane_install_root.as_deref(),
            Some("X:\\skarn-tools")
        );

        // Whitespace-only values sanitize to None on load.
        let ws = Settings {
            plane_install_root: Some("   ".into()),
            ..Default::default()
        };
        ws.save_to(&path).expect("save ws settings");
        let reloaded = Settings::load_from(&path).expect("reload ws settings");
        assert_eq!(reloaded.plane_install_root, None);
    }

    #[test]
    fn last_execution_plane_is_backward_compatible_and_round_trips() {
        // Legacy settings.json omitting `last_execution_plane` loads as None without reset.
        let legacy: Settings = serde_json::from_str(r#"{"_v": 1}"#).expect("legacy json");
        assert_eq!(legacy.last_execution_plane, None);
        assert_eq!(legacy.version, SCHEMA_VERSION);

        // Default serialization omits `last_execution_plane`.
        let empty_json = serde_json::to_value(Settings::default()).expect("serialize default");
        assert!(empty_json.get("last_execution_plane").is_none());

        // Round-trip via disk trims whitespace.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let s = Settings {
            last_execution_plane: Some("  antigravity_acp  ".into()),
            ..Default::default()
        };
        s.save_to(&path).expect("save settings");
        let loaded = Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            loaded.last_execution_plane.as_deref(),
            Some("antigravity_acp")
        );

        // Blank or invalid control-char ids sanitize to None without wiping the file.
        for bad in ["   ", "bad\nid"] {
            let invalid = Settings {
                last_execution_plane: Some(bad.into()),
                ..Default::default()
            };
            invalid.save_to(&path).expect("save bad plane");
            let reloaded = Settings::load_from(&path).expect("reload bad plane");
            assert_eq!(reloaded.last_execution_plane, None);
        }
    }
}
