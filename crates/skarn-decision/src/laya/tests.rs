#[cfg(test)]
mod cases {
    use super::super::lifecycle::encode_hex;
    use super::super::*;
    use crate::providers::DecisionCancelToken;
    use crate::snapshot::sha256_bytes;
    use ed25519_dalek::{Signer, SigningKey};
    use std::path::{Path, PathBuf};

    fn signed_bundle(payload: &[u8], seed: u8) -> (String, String, String) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let sig = sk.sign(payload);
        (
            sha256_bytes(payload),
            encode_hex(&sig.to_bytes()),
            encode_hex(&sk.verifying_key().to_bytes()),
        )
    }

    #[test]
    fn hardware_probe_recommends_all_profiles_cleanly() {
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                8,
                16 * 1024 * 1024 * 1024,
                8 * 1024 * 1024 * 1024,
                true,
                50 * 1024 * 1024 * 1024
            ),
            LayaInstallProfile::GpuAccelerated
        );
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                8,
                16 * 1024 * 1024 * 1024,
                8 * 1024 * 1024 * 1024,
                false,
                50 * 1024 * 1024 * 1024
            ),
            LayaInstallProfile::Recommended
        );
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                2,
                4 * 1024 * 1024 * 1024,
                2 * 1024 * 1024 * 1024,
                false,
                20 * 1024 * 1024 * 1024
            ),
            LayaInstallProfile::CpuOnly
        );
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                8,
                16 * 1024 * 1024 * 1024,
                8 * 1024 * 1024 * 1024,
                false,
                100 * 1024 * 1024
            ),
            LayaInstallProfile::NotNow
        );
    }

    #[test]
    fn bad_sha256_or_bad_signature_aborts_before_activation_and_preserves_prior_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = LayaLifecycleManager::new(dir.path());

        let v1 = b"laya-binary-v1";
        let (sha1, sig1, pk1) = signed_bundle(v1, 1);
        let meta1 = mgr
            .install_verified_bytes(
                "1.0.0",
                LayaInstallProfile::Recommended,
                v1,
                &sha1,
                &sig1,
                &pk1,
            )
            .expect("v1 install succeeds");
        assert_eq!(meta1.active_version, "1.0.0");

        // Corrupt SHA-256 on v2
        let v2 = b"laya-binary-v2";
        let (_, sig2, pk2) = signed_bundle(v2, 2);
        let bad_sha = "0".repeat(64);
        let err = mgr
            .install_verified_bytes(
                "2.0.0",
                LayaInstallProfile::CpuOnly,
                v2,
                &bad_sha,
                &sig2,
                &pk2,
            )
            .expect_err("corrupt sha256 must fail");
        assert!(matches!(err, LayaError::VerificationFailed(_)));
        assert!(
            !dir.path().join("versions/2.0.0").exists(),
            "bad version must not activate"
        );
        assert!(
            !dir.path().join("staging/2.0.0.part").exists(),
            "staging must be purged"
        );
        assert_eq!(mgr.active_metadata().unwrap().active_version, "1.0.0");

        // Invalid Ed25519 signature on v2
        let sha2 = sha256_bytes(v2);
        let bad_sig = "ff".repeat(64);
        let err_sig = mgr
            .install_verified_bytes(
                "2.0.0",
                LayaInstallProfile::CpuOnly,
                v2,
                &sha2,
                &bad_sig,
                &pk2,
            )
            .expect_err("invalid ed25519 signature must fail");
        assert!(matches!(err_sig, LayaError::VerificationFailed(_)));
        assert!(!dir.path().join("versions/2.0.0").exists());
        assert_eq!(mgr.active_metadata().unwrap().active_version, "1.0.0");
        assert!(matches!(
            mgr.state(),
            LayaLifecycleState::Ready { version, .. } if version == "1.0.0"
        ));
    }

    #[tokio::test]
    async fn laya_update_rollback_uninstall_and_self_test() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = LayaLifecycleManager::new(dir.path());

        let v1 = b"laya-v1";
        let (sha1, sig1, pk1) = signed_bundle(v1, 3);
        mgr.install_verified_bytes(
            "1.0.0",
            LayaInstallProfile::Recommended,
            v1,
            &sha1,
            &sig1,
            &pk1,
        )
        .expect("install v1");

        let v2 = b"laya-v2";
        let (sha2, sig2, pk2) = signed_bundle(v2, 3);
        let meta2 = mgr
            .install_verified_bytes(
                "2.0.0",
                LayaInstallProfile::GpuAccelerated,
                v2,
                &sha2,
                &sig2,
                &pk2,
            )
            .expect("install v2");
        assert_eq!(meta2.active_version, "2.0.0");
        assert_eq!(meta2.previous_version.as_deref(), Some("1.0.0"));

        let rolled = mgr.rollback().expect("rollback to v1");
        assert_eq!(rolled.active_version, "1.0.0");
        assert_eq!(rolled.previous_version.as_deref(), Some("2.0.0"));

        let adapter = DevMockLayaRuntimeAdapter::new(LayaInstallProfile::Recommended);
        let cancel = DecisionCancelToken::new();
        let report = adapter.self_test(&cancel).await.expect("self test");
        assert!(report.passed);
        assert_eq!(report.checks_run, 3);

        mgr.uninstall().expect("uninstall");
        assert_eq!(mgr.state(), LayaLifecycleState::NotInstalled);
        assert!(!dir.path().join("versions").exists());
        assert!(!dir.path().join("staging").exists());
        assert!(!dir.path().join("active.json").exists());
    }

    #[test]
    fn rejects_dot_and_trailing_dot_versions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = LayaLifecycleManager::new(dir.path());
        assert!(matches!(
            mgr.install_dev_mock_version(".", LayaInstallProfile::Recommended),
            Err(LayaError::InvalidVersion(_))
        ));
        assert!(matches!(
            mgr.install_dev_mock_version("1.0.", LayaInstallProfile::Recommended),
            Err(LayaError::InvalidVersion(_))
        ));
    }

    #[test]
    fn phase3b_security_invariants_hold() {
        assert!(!crate::validator::is_simple_allowlisted_command(
            "git branch -D main"
        ));
        assert!(!crate::validator::is_simple_allowlisted_command(
            "git diff --output=/tmp/out"
        ));
        assert!(!crate::validator::is_simple_allowlisted_command(
            "cargo check --manifest-path /x/Cargo.toml"
        ));
        assert!(!crate::validator::is_simple_allowlisted_command("ls /etc"));
        assert!(!crate::validator::is_simple_allowlisted_command(
            "echo %PATH%"
        ));
        assert!(crate::validator::is_simple_allowlisted_command(
            "git branch --show-current"
        ));
        assert!(crate::validator::is_simple_allowlisted_command(
            "git status"
        ));
        assert!(crate::validator::is_simple_allowlisted_command(
            "cargo check --lib"
        ));

        assert!(crate::validator::is_secret_path(".env::$DATA"));
        assert!(crate::validator::is_secret_path(".env "));
        assert!(crate::validator::is_secret_path("keys/id_ed25519"));
        assert_eq!(
            crate::validator::de_verbatim(Path::new(r"\\?\Unc\srv\sh\a")),
            PathBuf::from(r"\\srv\sh\a")
        );

        let err = crate::types::ValidationError::new(
            "bad_gsk_1234567890",
            "x-api-key=supersecretvalue",
            "client_secret=verysecret",
        );
        assert!(!err.field.contains("supersecretvalue"));
        assert!(!err.message.contains("verysecret"));
        assert!(!crate::scrub_secrets("token gsk_abcdefghijkl").contains("gsk_abcdefghijkl"));
        assert!(!crate::scrub_secrets("AKIAIOSFODNN7EXAMPLE").contains("AKIAIOSFODNN7EXAMPLE"));
    }
}
