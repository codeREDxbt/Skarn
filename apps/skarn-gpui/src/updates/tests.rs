#[cfg(test)]
mod cases {
    //! Unit tests for the native GPUI auto-updater.

    use std::path::Path;

    use sha2::{Digest, Sha256};
    use skarn_ai::updates::{ReleaseAsset, ReleaseInfo};

    use super::super::install::finish_deb_install_output;
    use super::super::platform::{
        current_linux_install_kind, find_executable_in_path, is_debian_family_text,
    };
    use super::super::*;

    const TEST_MINISIGN_PUBKEY: &str = "RWSaa+s23oDkOUE8MKaUJW0wLP6kaHjY2VesChVslpPCEqA44BKgMvYi";
    const TEST_PAYLOAD: &[u8] = b"skarn-signed-artifact-payload";
    const TEST_SHA256SUMS: &str = "\
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  Skarn-Setup-0.2.1.exe
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  skarn-0.2.1-x86_64-linux.tar.gz
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  skarn_0.2.1_amd64.deb
";
    const TEST_SIG_VALID_V021: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkOSfdtm03kynJ5QQmBa461fvxa7ie5v1lugAVDDXnrAXs0Gl0zu72DS55wuM9K0o5ZTJ2J/dkUSiqqUmxJszuVA0=
trusted comment: tag:v0.2.1 repo:codeREDxbt/Skarn
xmKEieQzDVCj3l+i16gKxi8xNYu4njzhR9uCTOZEws65YfeIA0S7xkxcZBcETRVel89V+ojPAl6wiIthpHrhDQ==";
    const TEST_SIG_WRONG_TAG: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkOeVmjPVB+6rOo9PkXvNg3BCu8bUt6cThWuP5gPe0Rm+xZxoIyL6R1IU9FBl6DxJpHTpusql0isIKuhZyNHdMpgA=
trusted comment: tag:v0.2.0 repo:codeREDxbt/Skarn
6o3rHbOZTfcEOs7bZZ0Sq81ZQhXnd+DfTspCNjtDCzW2U+/NYoqGJpaLivMxSYt7NdXSvmcST2F2Q009fbwxAg==";
    const TEST_SIG_WRONG_REPO: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkObr2G3MSNjriuU46tl+/kodpPxHIJFNR6F0lGASvLx3AtTACqqW1hmt0WBqC9mqyb95yIQvd5Sst32KuocoZywI=
trusted comment: tag:v0.2.1 repo:attacker/Skarn
0dMQSTUaCHasnMyIHuaUhFWvqjjUykLnSJlEEJyUkXtjv8xitiyq/RDmlvZCuVb5kv0EruHBvRigv8fbe+hrCA==";

    fn sample_release_with_urls(
        installer_url: String,
        manifest_url: Option<String>,
        sig_url: Option<String>,
    ) -> UpdateCheckResult {
        UpdateCheckResult {
            current_version: "0.2.0".into(),
            latest_tag: "v0.2.1".into(),
            newer: true,
            release_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
            installer_available: manifest_url.is_some() && sig_url.is_some(),
            installer: Some(ReleaseAsset {
                name: "Skarn-Setup-0.2.1.exe".into(),
                download_url: installer_url,
                size: TEST_PAYLOAD.len() as u64,
            }),
            checksum: None,
            checksums_manifest: manifest_url.map(|url| ReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                download_url: url,
                size: TEST_SHA256SUMS.len() as u64,
            }),
            checksums_signature: sig_url.map(|url| ReleaseAsset {
                name: "SHA256SUMS.txt.minisig".into(),
                download_url: url,
                size: TEST_SIG_VALID_V021.len() as u64,
            }),
            release_notes: None,
        }
    }

    #[test]
    fn current_version_and_security_flags_match_v020() {
        let parsed = parse_semver_triple(CURRENT_VERSION).expect("valid semver triple");
        assert_eq!(parsed, (0, 2, 3), "Current GPUI workspace version is 0.2.3");
        assert_eq!(
            latest_release_url(),
            "https://api.github.com/repos/codeREDxbt/Skarn/releases/latest"
        );
        const {
            assert!(UPDATES_ENABLED);
            assert!(!REQUIRE_AUTHENTICODE);
        }
    }

    #[test]
    fn platform_artifact_selection_and_linux_kind_detection() {
        // Debian/Ubuntu host with dpkg+apt and ownership/distro match -> Deb
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), true, true, true),
            LinuxInstallKind::Deb
        );
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), true, false, true),
            LinuxInstallKind::Deb
        );
        // Arch / Fedora / NixOS host at /usr/bin/skarn without dpkg/apt -> NOT Deb
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), false, false, false),
            LinuxInstallKind::Tarball
        );
        assert_eq!(
            detect_linux_install_kind_with(Path::new("/usr/bin/skarn"), true, false, false),
            LinuxInstallKind::Tarball
        );
        // User-local install stays Tarball even on Debian
        assert_eq!(
            detect_linux_install_kind_with(
                Path::new("/home/user/.local/skarn.app/bin/skarn"),
                true,
                false,
                true
            ),
            LinuxInstallKind::Tarball
        );
        assert!(is_debian_family_text("ID=ubuntu\nID_LIKE=debian\n"));
        assert!(!is_debian_family_text("ID=arch\nID_LIKE=archlinux\n"));

        // Non-zero exit code / polkit denial must NOT report RestartRequired.
        let deb_path = Path::new("/tmp/skarn_0.2.1_amd64.deb");
        let cmd = "sudo apt install '/tmp/skarn_0.2.1_amd64.deb'";
        let exit_status = |code: i32| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code << 8)
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code as u32)
            }
        };
        assert_eq!(
            finish_deb_install_output(
                deb_path,
                cmd,
                Ok(std::process::Output {
                    status: exit_status(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                }),
            ),
            Ok(InstallOutcome::RestartRequired)
        );
        let denied = finish_deb_install_output(
            deb_path,
            cmd,
            Ok(std::process::Output {
                status: exit_status(126),
                stdout: Vec::new(),
                stderr: Vec::new(),
            }),
        );
        assert!(
            matches!(denied, Err(UpdateError::Failed(ref msg)) if msg.contains("cancelled or denied"))
        );
        let failed = finish_deb_install_output(
            deb_path,
            cmd,
            Ok(std::process::Output {
                status: exit_status(1),
                stdout: Vec::new(),
                stderr: b"dpkg error".to_vec(),
            }),
        );
        assert!(matches!(failed, Err(UpdateError::Failed(ref msg)) if msg.contains("dpkg error")));
        let missing = finish_deb_install_output(
            deb_path,
            cmd,
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "pkexec missing",
            )),
        );
        assert!(matches!(missing, Ok(InstallOutcome::ManualInstall { .. })));

        let info = ReleaseInfo {
            tag: "v0.2.1".into(),
            html_url: format!("{REPOSITORY_URL}/releases/tag/v0.2.1"),
            newer: true,
            installer: Some(ReleaseAsset {
                name: "Skarn-Setup-0.2.1.exe".into(),
                download_url: "https://example.invalid/win.exe".into(),
                size: 10,
            }),
            checksum: None,
            checksums_manifest: Some(ReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                size: 10,
            }),
            checksums_signature: Some(ReleaseAsset {
                name: "SHA256SUMS.txt.minisig".into(),
                download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                size: 10,
            }),
            linux_tarball: Some(ReleaseAsset {
                name: "skarn-0.2.1-x86_64-linux.tar.gz".into(),
                download_url: "https://example.invalid/linux.tar.gz".into(),
                size: 20,
            }),
            linux_deb: Some(ReleaseAsset {
                name: "skarn_0.2.1_amd64.deb".into(),
                download_url: "https://example.invalid/linux.deb".into(),
                size: 30,
            }),
            body: None,
        };

        assert_eq!(
            select_artifact_for_platform(&info, "windows", LinuxInstallKind::Tarball)
                .unwrap()
                .name,
            "Skarn-Setup-0.2.1.exe"
        );
        assert_eq!(
            select_artifact_for_platform(&info, "linux", LinuxInstallKind::Tarball)
                .unwrap()
                .name,
            "skarn-0.2.1-x86_64-linux.tar.gz"
        );
        assert_eq!(
            select_artifact_for_platform(&info, "linux", LinuxInstallKind::Deb)
                .unwrap()
                .name,
            "skarn_0.2.1_amd64.deb"
        );
    }

    #[test]
    fn semver_comparison_covers_gpui_progression_and_rejects_malformed() {
        let url = |tag: &str| format!("{REPOSITORY_URL}/releases/tag/{tag}");
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v0.2.1",
            &url("v0.2.1"),
            Some("Skarn-Setup-0.2.1.exe")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v0.2.1",
            &url("v0.2.1"),
            Some("skarn-0.2.1-x86_64-linux.tar.gz")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v0.2.1",
            &url("v0.2.1"),
            Some("skarn_0.2.1_amd64.deb")
        ));
        assert!(is_newer_gpui_release(
            "0.2.0",
            "v1.0.0",
            &url("v1.0.0"),
            Some("Skarn-Setup-1.0.0.exe")
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.2.0",
            &url("v0.2.0"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.1.9",
            &url("v0.1.9"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "nightly",
            &url("nightly"),
            None
        ));
        assert!(!is_newer_gpui_release(
            "0.2.0",
            "v0.2.1-rc1",
            &url("v0.2.1-rc1"),
            None
        ));
    }

    #[test]
    fn legacy_archived_tauri_and_foreign_repo_releases_are_ignored() {
        let legacy_repo = "https://github.com/ToxicAngelX/Selora-IDE/releases/tag/v9.9.9"; // skarn-allow-legacy-fixture
        assert!(is_legacy_tauri_release("v9.9.9", legacy_repo, None));
        assert!(!is_newer_gpui_release("0.2.0", "v9.9.9", legacy_repo, None));

        let same_repo = format!("{REPOSITORY_URL}/releases/tag/v1.0.1");
        assert!(is_legacy_tauri_release("tauri-v1.0.1", &same_repo, None));
        assert!(is_legacy_tauri_release("v1.0.1-legacy", &same_repo, None));
        assert!(is_legacy_tauri_release(
            "v1.0.1",
            &same_repo,
            Some("Selora-IDE-Setup-1.0.1.exe") // skarn-allow-legacy-fixture
        ));

        let evaluated = evaluate_release_info(
            "0.2.0",
            ReleaseInfo {
                tag: "v9.9.9".into(),
                html_url: legacy_repo.into(),
                newer: true,
                installer: Some(ReleaseAsset {
                    name: "Skarn-Setup-9.9.9.exe".into(),
                    download_url: "https://example.invalid/setup.exe".into(),
                    size: 10,
                }),
                checksum: None,
                checksums_manifest: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt".into(),
                    size: 64,
                }),
                checksums_signature: Some(ReleaseAsset {
                    name: "SHA256SUMS.txt.minisig".into(),
                    download_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
                    size: 64,
                }),
                linux_tarball: None,
                linux_deb: None,
                body: None,
            },
        );
        assert!(!evaluated.newer);
        assert!(!evaluated.installer_available);
        assert!(evaluated.installer.is_none());
        assert!(evaluated.checksums_manifest.is_none());
        assert!(evaluated.checksums_signature.is_none());
    }

    #[tokio::test]
    async fn loopback_full_pipeline_verifies_valid_release_and_blocks_tampering_before_download() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SHA256SUMS))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_VALID_V021))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/Skarn-Setup-0.2.1.exe"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(TEST_PAYLOAD))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let release = sample_release_with_urls(
            format!("{}/Skarn-Setup-0.2.1.exe", server.uri()),
            Some(format!("{}/SHA256SUMS.txt", server.uri())),
            Some(format!("{}/SHA256SUMS.txt.minisig", server.uri())),
        );
        let staged = download_and_verify_update_with_key(
            &release,
            false,
            TEST_MINISIGN_PUBKEY,
            "codeREDxbt/Skarn",
            dir.path(),
            &|_, _| {},
        )
        .await
        .expect("signed loopback update succeeds");
        assert!(staged.exists());
        assert_eq!(std::fs::read(&staged).unwrap(), TEST_PAYLOAD);
        server.verify().await;

        // Now verify missing/wrong-tag/wrong-repo fail closed WITHOUT downloading the binary.
        let bad_server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SHA256SUMS))
            .mount(&bad_server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/wrong-tag.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_WRONG_TAG))
            .mount(&bad_server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/wrong-repo.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_WRONG_REPO))
            .mount(&bad_server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/never-download.exe"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(TEST_PAYLOAD))
            .expect(0)
            .mount(&bad_server)
            .await;

        for sig_opt in [
            None,
            Some(format!("{}/wrong-tag.minisig", bad_server.uri())),
            Some(format!("{}/wrong-repo.minisig", bad_server.uri())),
        ] {
            let bad_release = sample_release_with_urls(
                format!("{}/never-download.exe", bad_server.uri()),
                Some(format!("{}/SHA256SUMS.txt", bad_server.uri())),
                sig_opt,
            );
            let bad_dir = tempfile::tempdir().expect("tempdir");
            let err = download_and_verify_update_with_key(
                &bad_release,
                false,
                TEST_MINISIGN_PUBKEY,
                "codeREDxbt/Skarn",
                bad_dir.path(),
                &|_, _| {},
            )
            .await
            .expect_err("unsigned or mismatched release must fail closed");
            assert_eq!(err.code(), "update_failed");
            assert!(
                std::fs::read_dir(bad_dir.path()).unwrap().count() == 0,
                "failed verification must leave zero staged files"
            );
        }
        bad_server.verify().await;
    }

    #[tokio::test]
    async fn loopback_tampered_binary_deletes_staged_files() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SHA256SUMS))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/SHA256SUMS.txt.minisig"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(TEST_SIG_VALID_V021))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::path("/Skarn-Setup-0.2.1.exe"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"corrupted-binary"))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let release = sample_release_with_urls(
            format!("{}/Skarn-Setup-0.2.1.exe", server.uri()),
            Some(format!("{}/SHA256SUMS.txt", server.uri())),
            Some(format!("{}/SHA256SUMS.txt.minisig", server.uri())),
        );
        assert!(download_and_verify_update_with_key(
            &release,
            false,
            TEST_MINISIGN_PUBKEY,
            "codeREDxbt/Skarn",
            dir.path(),
            &|_, _| {},
        )
        .await
        .is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn sha256_verification_accepts_matching_digest_and_rejects_tampering() {
        let payload = b"skarn-gpui-installer-fixture";
        let digest = Sha256::digest(payload);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let sidecar = format!("{}  Skarn-Setup-0.2.1.exe\n", hex.to_ascii_uppercase());

        assert_eq!(verify_sha256_bytes(payload, &sidecar).unwrap(), hex);
        assert!(verify_sha256_bytes(b"tampered", &sidecar).is_err());
        assert!(verify_sha256_bytes(payload, "<html>error</html>").is_err());
    }

    #[test]
    fn atomic_swap_tarball_replaces_binary_cleanly() {
        if find_executable_in_path("tar").is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let archive_src = dir.path().join("skarn-0.2.1-x86_64-linux").join("bin");
        std::fs::create_dir_all(&archive_src).unwrap();
        let new_bin = archive_src.join("skarn");
        std::fs::write(&new_bin, b"new-skarn-binary-v0.2.1").unwrap();

        let tarball = dir.path().join("skarn-0.2.1-x86_64-linux.tar.gz");
        let status = std::process::Command::new("tar")
            .args(["-czf"])
            .arg(&tarball)
            .args(["-C"])
            .arg(dir.path())
            .arg("skarn-0.2.1-x86_64-linux")
            .status()
            .expect("tar create");
        assert!(status.success());

        let install_dir = dir.path().join("install");
        std::fs::create_dir_all(&install_dir).unwrap();
        let target_exe = install_dir.join("skarn");
        std::fs::write(&target_exe, b"old-skarn-binary-v0.2.0").unwrap();

        let outcome = atomic_swap_tarball_binary(&tarball, &target_exe).expect("swap succeeds");
        assert_eq!(outcome, InstallOutcome::RestartRequired);
        assert_eq!(
            std::fs::read(&target_exe).unwrap(),
            b"new-skarn-binary-v0.2.1"
        );
        assert!(!install_dir
            .join(format!(".skarn-update.{}", std::process::id()))
            .exists());
    }

    #[tokio::test]
    async fn local_only_strictly_blocks_check_and_download_with_zero_network_calls() {
        let err = check_for_update(true)
            .await
            .expect_err("local_only must block check_for_update");
        assert_eq!(err, UpdateError::LocalOnly);
        assert_eq!(err.code(), "local_only_blocked");
        assert!(!err.retryable());

        let seam_err = check_for_update_at("http://127.0.0.1:9/unreachable", "0.2.0", true)
            .await
            .expect_err("local_only must block before connecting");
        assert_eq!(seam_err, UpdateError::LocalOnly);

        let dummy_release = sample_release_with_urls(
            "http://127.0.0.1:9/setup.exe".into(),
            Some("http://127.0.0.1:9/SHA256SUMS.txt".into()),
            Some("http://127.0.0.1:9/SHA256SUMS.txt.minisig".into()),
        );
        let dl_err = download_and_verify_update(&dummy_release, true, &|_, _| {})
            .await
            .expect_err("local_only must block download_and_verify_update");
        assert_eq!(dl_err, UpdateError::LocalOnly);
    }

    #[cfg(windows)]
    #[test]
    fn unsigned_or_missing_installer_is_rejected_when_authenticode_called() {
        let missing = update_dir().join("skarn-gpui-nonexistent-sig-test.exe");
        assert!(verify_authenticode(&missing).is_err());
        let unsigned =
            std::env::temp_dir().join(format!("skarn-gpui-unsigned-{}.exe", std::process::id()));
        std::fs::write(&unsigned, b"unsigned installer").expect("write temp unsigned");
        let res = verify_authenticode(&unsigned);
        let _ = std::fs::remove_file(&unsigned);
        assert!(res.is_err());
    }

    #[test]
    fn current_linux_install_kind_is_memoized_and_consistent() {
        let first = current_linux_install_kind();
        let second = current_linux_install_kind();
        assert_eq!(first, second);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(first, LinuxInstallKind::Tarball);
    }

    #[test]
    fn release_notes_and_changelog_extraction_format_and_fallback_cleanly() {
        assert_eq!(format_release_notes(None), None);
        assert_eq!(format_release_notes(Some("   \r\n\t  ")), None);

        let sample = "## Added\r\n\r\n- **Faster thumbnails** ([PR #70](https://example.com/70))\r\n* `LRU` cache cap\r\n\r\n\r\nFixed leak\r\n";
        let formatted = format_release_notes(Some(sample)).expect("formatted notes");
        assert_eq!(
            formatted,
            "Added\n\n• Faster thumbnails (PR #70)\n• LRU cache cap\n\nFixed leak"
        );

        let changelog = "\
# Changelog\n\n\
## [Unreleased]\n\n\
## [0.2.1] - 2026-12-31\n\
### Added\n\
- **Reasoning controls**\n\n\
## [0.2.0] - 2026-12-30\n\
- Older entry\n";
        let section = extract_changelog_section(changelog, "v0.2.1").expect("section");
        assert!(section.contains("Reasoning controls"));
        assert!(!section.contains("Older entry"));
        assert_eq!(extract_changelog_section(changelog, "9.9.9"), None);

        let current = current_version_highlights();
        assert!(!current.trim().is_empty());
    }
}
