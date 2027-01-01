#[cfg(test)]
mod cases {
    use super::super::*;
    use skarn_decision::{
        ActionClass, ActionDescriptor, CalibrationTable, DecisionOption, DecisionOrchestrator,
        DecisionPhase, EvidenceItem, EvidenceSourceKind, ExecutionTier, FilesystemWorkspaceReader,
        PermissionMode, ScopedPolicyStore, SnapshotCapturer, TrustedFrame, WorkspaceSnapshot,
    };
    use skarn_decision::{
        DecisionCancelToken, DecisionProvider, DecisionRequest, DecisionType, EvidenceTrust,
        ProviderError, RiskLevel,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sample_noul_request(local_only: bool) -> DecisionRequest {
        DecisionRequest {
            request_id: "req-noul".to_owned(),
            task_type: "decision.noul".to_owned(),
            snapshot: WorkspaceSnapshot {
                snapshot_id: "snap-1".to_owned(),
                workspace_root: ".".to_owned(),
                git_head: None,
                document_versions: BTreeMap::new(),
                workspace_trusted: true,
                trust_epoch: 1,
                local_only,
                captured_at_ms: 1000,
            },
            trusted_frame: TrustedFrame {
                question: "Is this read-only action safe?".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: vec![EvidenceItem::new(
                "ev-1",
                EvidenceSourceKind::File,
                "src/main.rs:1",
                EvidenceTrust::UntrustedWorkspace,
                "fn main() {}",
            )],
            deadline_ms: 4000,
        }
    }

    fn sample_choice_request(local_only: bool) -> DecisionRequest {
        let mut req = sample_noul_request(local_only);
        req.task_type = "decision.choice".to_owned();
        req.trusted_frame.options = vec![
            DecisionOption {
                id: "opt_inspect".to_owned(),
                label: "Inspect module".to_owned(),
                action_id: None,
            },
            DecisionOption {
                id: "opt_defer".to_owned(),
                label: "Defer".to_owned(),
                action_id: None,
            },
        ];
        req
    }

    fn sample_score_request(local_only: bool) -> DecisionRequest {
        let mut req = sample_noul_request(local_only);
        req.task_type = "decision.score".to_owned();
        req
    }

    #[tokio::test]
    async fn jev_wire_contract_noul_choice_score_errors_and_secret_hygiene() {
        let server = MockServer::start().await;
        let secret_key = "jev-secret-token-xyz-9999";

        // 1. Noul 200
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .and(header(
                "authorization",
                format!("Bearer {secret_key}").as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": { "decision": { "noul": 0.91, "confidence": 0.91 } },
                "usage": { "input_tokens": 120, "output_tokens": 8 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let provider = JevDecisionProvider::new(JevConfig {
            base_url: server.uri(),
            model: "jev-latest".to_owned(),
            api_key: secret_key.to_owned(),
        });
        assert!(format!("{provider:?}").contains("[REDACTED]"));
        assert!(!format!("{provider:?}").contains(secret_key));

        let cancel = DecisionCancelToken::new();
        let noul = provider
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect("jev noul");
        assert_eq!(noul.decision_type, DecisionType::Binary);
        assert_eq!(noul.value, serde_json::json!(true));
        assert_eq!(noul.usage.unwrap().input_tokens, 120);

        // 2. Choice 200
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {
                    "decision": {
                        "choice": "opt_inspect",
                        "probabilities": { "opt_inspect": 0.88, "opt_defer": 0.12 }
                    }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let choice = provider
            .decide(&sample_choice_request(false), &cancel)
            .await
            .expect("jev choice");
        assert_eq!(choice.decision_type, DecisionType::Choice);
        assert_eq!(choice.value, serde_json::json!("opt_inspect"));

        // 3. Score 200 (with absent legend)
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {
                    "decision": {
                        "score": 0.84,
                        "probabilities": { "0": 0.05, "1": 0.11, "2": 0.84 }
                    }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let score = provider
            .decide(&sample_score_request(false), &cancel)
            .await
            .expect("jev score");
        assert_eq!(score.decision_type, DecisionType::Score);

        // 4. Out-of-range probability rejected
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": { "decision": { "noul": 1.42 } }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let bad_range = provider
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("out of range rejected");
        assert!(matches!(bad_range, ProviderError::InvalidOutput(_)));

        // 5. Malformed JSON rejected
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{not-json"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let bad_json = provider
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("malformed json rejected");
        assert!(matches!(bad_json, ProviderError::InvalidOutput(_)));

        // 6. Status codes 400 / 401 / 422 / 429 / 529 + secret scrubbing
        for code in [400u16, 401, 422, 429, 529] {
            Mock::given(method("POST"))
                .and(path("/v1/systemone"))
                .respond_with(ResponseTemplate::new(code).set_body_string(format!(
                    "error echoing Authorization: Bearer {secret_key} and {secret_key}"
                )))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let err = provider
                .decide(&sample_noul_request(false), &cancel)
                .await
                .expect_err("http error must fail");
            let msg = err.to_string();
            assert!(
                !msg.contains(secret_key),
                "secret leaked in {code} error: {msg}"
            );
            assert!(
                !msg.contains("Bearer jev-"),
                "bearer leaked in {code} error: {msg}"
            );
        }

        // 7. Cancellation
        let slow_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_secs(5))
                    .set_body_json(
                        serde_json::json!({ "answers": { "decision": { "noul": 0.9 } } }),
                    ),
            )
            .mount(&slow_server)
            .await;
        let slow_provider = JevDecisionProvider::new(JevConfig {
            base_url: slow_server.uri(),
            model: "jev-latest".to_owned(),
            api_key: secret_key.to_owned(),
        });
        let cancel_tok = DecisionCancelToken::new();
        let tok_clone = cancel_tok.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            tok_clone.cancel();
        });
        let cancel_err = slow_provider
            .decide(&sample_noul_request(false), &cancel_tok)
            .await
            .expect_err("cancel must abort");
        assert_eq!(cancel_err, ProviderError::Cancelled);
    }

    #[tokio::test]
    async fn gemini_wire_contract_cost_free_tier_guard_and_secret_hygiene() {
        let server = MockServer::start().await;
        let api_key = "AIzaSyGeminiDecisionSecretKey123456";

        // 1. Free tier unacknowledged -> MUST refuse with 0 HTTP calls
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let unacked = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            base_url: server.uri(),
            model: "gemini-decision-1".to_owned(),
            api_key: api_key.to_owned(),
            tier_mode: GeminiTierMode::Free,
            free_tier_acknowledged: false,
        });
        let cancel = DecisionCancelToken::new();
        let guard_err = unacked
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("unacknowledged free tier must refuse");
        assert!(matches!(guard_err, ProviderError::Unavailable(_)));
        assert!(!guard_err.to_string().contains(api_key));

        // 2. Paid tier with x-goog-api-key + $0.10/1M input cost & 0 output tokens
        let paid_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .and(header("x-goog-api-key", api_key))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {
                    "decision": {
                        "noul": 0.94,
                        "confidence": 0.94
                    }
                },
                "usage": {
                    "total_tokens": 1000000,
                    "total_input_tokens": 1000000,
                    "total_output_tokens": 0
                }
            })))
            .up_to_n_times(1)
            .mount(&paid_server)
            .await;

        let paid = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            base_url: paid_server.uri(),
            model: "gemini-decision-1".to_owned(),
            api_key: api_key.to_owned(),
            tier_mode: GeminiTierMode::Paid,
            free_tier_acknowledged: false,
        });
        assert!(format!("{paid:?}").contains("[REDACTED]"));
        assert!(!format!("{paid:?}").contains(api_key));

        let res = paid
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect("paid gemini decision");
        let usage = res.usage.expect("usage present");
        assert_eq!(usage.input_tokens, 1_000_000);
        assert_eq!(usage.output_tokens, 0);
        assert!((usage.estimated_cost_usd - 0.10).abs() < 1e-9);

        // 3. Error scrubbing on x-goog-api-key & AIza*
        Mock::given(method("POST"))
            .and(path("/v1beta/decisions"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_string(format!("invalid x-goog-api-key: {api_key}")),
            )
            .up_to_n_times(1)
            .mount(&paid_server)
            .await;
        let auth_err = paid
            .decide(&sample_noul_request(false), &cancel)
            .await
            .expect_err("401 fails");
        assert!(!auth_err.to_string().contains(api_key));
        assert!(!auth_err.to_string().contains("AIzaSy"));
    }

    #[tokio::test]
    async fn custom_endpoint_rejects_non_https_remote_and_chat_completions() {
        let cancel = DecisionCancelToken::new();
        let req = sample_noul_request(false);

        let insecure = CustomDecisionProvider::new(CustomDecisionConfig {
            endpoint_url: "http://remote.example.com/decisions".to_owned(),
            model_id: "custom-dec-1".to_owned(),
            auth_header_mode: CustomAuthHeaderMode::Bearer,
            api_key: "secret-12345".to_owned(),
        });
        let err = insecure
            .decide(&req, &cancel)
            .await
            .expect_err("must reject remote http");
        assert!(matches!(err, ProviderError::Unavailable(_)));

        let chat_url = CustomDecisionProvider::new(CustomDecisionConfig {
            endpoint_url: "https://remote.example.com/v1/chat/completions".to_owned(),
            model_id: "gpt-4o".to_owned(),
            auth_header_mode: CustomAuthHeaderMode::Bearer,
            api_key: "secret-12345".to_owned(),
        });
        let err2 = chat_url
            .decide(&req, &cancel)
            .await
            .expect_err("must reject chat/completions");
        assert!(matches!(err2, ProviderError::Unavailable(_)));
    }

    #[tokio::test]
    async fn local_only_emits_zero_http_requests_even_with_all_cloud_keys_configured() {
        let jev_server = MockServer::start().await;
        let gemini_server = MockServer::start().await;
        let custom_server = MockServer::start().await;

        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&jev_server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&gemini_server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&custom_server)
            .await;

        let jev = Arc::new(JevDecisionProvider::new(JevConfig {
            base_url: jev_server.uri(),
            model: "jev-latest".to_owned(),
            api_key: "jev-key-1234".to_owned(),
        }));
        let gemini = Arc::new(GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            base_url: gemini_server.uri(),
            model: "gemini-decision-1".to_owned(),
            api_key: "AIzaSyTestLocalOnly12345".to_owned(),
            tier_mode: GeminiTierMode::Paid,
            free_tier_acknowledged: true,
        }));
        let custom = Arc::new(CustomDecisionProvider::new(CustomDecisionConfig {
            endpoint_url: format!("{}/decide", custom_server.uri()),
            model_id: "custom-1".to_owned(),
            auth_header_mode: CustomAuthHeaderMode::XApiKey,
            api_key: "custom-key-1234".to_owned(),
        }));

        let dir = std::env::temp_dir().join(format!("skarn-dp-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).expect("mkdir");
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").expect("seed");
        let reader = FilesystemWorkspaceReader::new(&dir, true, true);
        let snap = SnapshotCapturer::capture(&reader, &["src/main.rs"], 1000).expect("snap");
        assert!(snap.local_only);

        let req = DecisionRequest {
            request_id: "req-local-only".to_owned(),
            task_type: "tier2.select_action".to_owned(),
            snapshot: snap,
            trusted_frame: TrustedFrame {
                question: "Select action".to_owned(),
                options: Vec::new(),
                allowed_actions: vec![ActionDescriptor {
                    action_id: "read_file".to_owned(),
                    action_class: ActionClass::ReadInspect,
                    risk: RiskLevel::Low,
                    target_path: Some("src/main.rs".to_owned()),
                }],
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 4000,
        };

        let orch =
            DecisionOrchestrator::new(CalibrationTable::default(), vec![jev, gemini, custom])
                .with_provider_order(vec!["jev".into(), "gemini".into(), "custom".into()]);
        let store = ScopedPolicyStore::new();
        let cancel = DecisionCancelToken::new();

        let outcome = orch
            .evaluate(&req, &reader, &store, None, None, &cancel)
            .await;
        assert_eq!(outcome.phase, DecisionPhase::Escalated);
        assert_eq!(
            outcome.explanation.selected_tier,
            ExecutionTier::Tier3GeneralLlm
        );
        assert!(outcome.explanation.privacy_blocked_cloud);
        assert_eq!(outcome.explanation.reason_code, "blocked_by_local_only");
    }
}
