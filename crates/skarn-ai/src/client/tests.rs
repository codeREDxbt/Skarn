#[cfg(test)]
mod cases {
    use super::super::errors::{retry_delay, with_jitter, MAX_RETRY_DELAY, RETRY_JITTER_PERCENT};
    use super::super::*;
    use crate::chat_types::{ToolCall, ToolCallAccumulator, ToolSpec};
    use crate::reasoning::ReasoningKind;
    use crate::sse::MAX_DATA_FIELD_BYTES;
    use crate::types::{
        ChatEvent, ChatRequest, ModelCategory, SkarnStatus, ToolCapability, ToolSupportStatus,
    };
    use crate::types::{ChatMessage, Role};
    use skarn_core::SkarnError;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

    use wiremock::matchers::{body_json, body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TEST_KEY: &str = "sk-gw-test-key-000000000000";

    fn test_client(base_url: &str) -> SkarnClient {
        let mut client = SkarnClient::new(base_url, TEST_KEY);
        // Same retry policy, millisecond delays: retries stay observable
        // without slowing the suite down.
        client.net_retry_delay = Duration::from_millis(2);
        client.http_retry_delay = Duration::from_millis(2);
        client
    }

    fn chat_request() -> ChatRequest {
        // "1234" → 4 chars → 1 estimated prompt token.
        ChatRequest::new("test-model", vec![ChatMessage::user("1234")])
    }

    // A short Content-Length body makes reqwest report a body decoding error.
    fn interrupted_server(
        first_body: &'static str,
        retry: bool,
    ) -> (String, std::thread::JoinHandle<usize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let count = if retry { 2 } else { 1 };
            for attempt in 0..count {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                loop {
                    let n = socket.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&request[..end]);
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let body = if attempt == 0 {
                    first_body
                } else {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\ndata: [DONE]\n\n"
                };
                let length = if attempt == 0 {
                    body.len() + 100
                } else {
                    body.len()
                };
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}").unwrap();
            }
            count
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn interrupted_stream_before_output_recovers_without_duplicate_events() {
        let (url, server) = interrupted_server(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
            true,
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        test_client(&url)
            .stream_chat(chat_request(), tx)
            .await
            .unwrap();
        let events = drain(&mut rx);
        assert_eq!(deltas(&events), ["recovered"]);
        assert!(matches!(events.last(), Some(ChatEvent::Done(_))));
        assert_eq!(server.join().unwrap(), 2);
    }

    #[tokio::test]
    async fn interrupted_stream_after_output_never_replays() {
        let (url, server) = interrupted_server(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            false,
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        let error = test_client(&url)
            .stream_chat(chat_request(), tx)
            .await
            .unwrap_err();
        assert!(matches!(error, SkarnError::Net(_)));
        let events = drain(&mut rx);
        assert_eq!(deltas(&events), ["partial"]);
        assert!(matches!(events.last(), Some(ChatEvent::Error(_))));
        assert_eq!(server.join().unwrap(), 1);
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<ChatEvent>) -> Vec<ChatEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    fn deltas(events: &[ChatEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                ChatEvent::Delta(delta) => Some(delta.clone()),
                _ => None,
            })
            .collect()
    }

    fn models_json() -> serde_json::Value {
        serde_json::json!({
            "object": "list",
            "data": [
                {
                    "id": "claude-opus-5-5",
                    "display_name": "Claude Opus 5.5",
                    "context_window": 200000,
                    "price_per_1k_input": 0.015,
                    "price_per_1k_output": 0.075,
                    "supports_streaming": true,
                    "supports_tools": true,
                    "family": "claude"
                },
                { "id": "glm-5.3" }
            ]
        })
    }

    #[tokio::test]
    async fn list_models_returns_models_with_bearer_auth() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("authorization", format!("Bearer {TEST_KEY}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(models_json()))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let models = client.list_models().await.expect("list_models succeeds");

        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "claude-opus-5-5");
        assert_eq!(models[0].price_per_1k_output, 0.075);
        assert_eq!(models[0].family, "claude");
        // Missing display_name falls back to the id.
        assert_eq!(models[1].display_name, "glm-5.3");
    }

    #[tokio::test]
    async fn list_models_invalid_json_is_an_ai_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let err = client.list_models().await.unwrap_err();
        assert!(matches!(&err, SkarnError::Ai(msg) if msg.contains("models response")));
    }

    #[tokio::test]
    async fn stream_chat_happy_path_streams_deltas_and_returns_receipt() {
        let server = MockServer::start().await;
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":2,\"cost_usd\":0.0013}}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            // The wire request must carry stream: true.
            .and(body_partial_json(
                serde_json::json!({ "model": "test-model", "stream": true }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receipt = client
            .stream_chat(chat_request(), tx)
            .await
            .expect("stream_chat succeeds");

        let events = drain(&mut rx);
        assert_eq!(deltas(&events), ["Hello", " world"]);
        assert!(matches!(events.last(), Some(ChatEvent::Done(_))));

        assert_eq!(receipt.model, "test-model");
        assert_eq!(receipt.prompt_tokens, 9);
        assert_eq!(receipt.completion_tokens, 2);
        assert_eq!(receipt.cost_usd, 0.0013);
        assert!(!receipt.estimated, "gateway sent exact usage");
        assert!(!receipt.request_id.is_nil());
        assert!(matches!(events.last(), Some(ChatEvent::Done(done)) if *done == receipt));
    }

    #[tokio::test]
    async fn stream_chat_reasoning_content_wrapped_in_think_tags() {
        let server = MockServer::start().await;
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking step 1\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"direct answer\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _receipt = client
            .stream_chat(chat_request(), tx)
            .await
            .expect("stream_chat succeeds");

        let events = drain(&mut rx);
        let joined: String = deltas(&events).join("");
        assert!(joined.contains("<think>thinking step 1</think>\n\ndirect answer"));
    }

    #[tokio::test]
    async fn stream_chat_without_usage_estimates_tokens_from_chars() {
        let server = MockServer::start().await;
        // 8 output chars → 2 estimated completion tokens; no usage block.
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"abcd\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"abcd\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse))
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receipt = client
            .stream_chat(chat_request(), tx)
            .await
            .expect("stream_chat succeeds");

        assert!(receipt.estimated, "no usage → estimated");
        // Prompt "1234" → 1 token; completion "abcdabcd" → 2 tokens (chars/4).
        assert_eq!(receipt.prompt_tokens, 1);
        assert_eq!(receipt.completion_tokens, 2);
        assert_eq!(receipt.cost_usd, 0.0);
        assert_eq!(deltas(&drain(&mut rx)), ["abcd", "abcd"]);
    }

    #[tokio::test]
    async fn stream_chat_401_maps_to_auth_error_with_no_retry() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
            .expect(1) // 401 is never retried (ARCHITECTURE.md §6.5)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();

        assert!(
            matches!(&err, SkarnError::Auth(msg) if msg.contains("401")),
            "expected Auth(401), got: {err:?}"
        );
        let events = drain(&mut rx);
        assert!(matches!(events.first(), Some(ChatEvent::Error(_))));
    }

    #[tokio::test]
    async fn stream_chat_502_retries_three_times_then_fails() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(502).set_body_string("bad gateway"))
            .expect(4) // 1 attempt + 3 retries (ARCHITECTURE.md §6.5)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();

        assert!(
            matches!(&err, SkarnError::Ai(msg) if msg.contains("502") && msg.contains("bad gateway")),
            "expected Ai(502), got: {err:?}"
        );
        assert!(matches!(drain(&mut rx).first(), Some(ChatEvent::Error(_))));
    }

    #[tokio::test]
    async fn stream_chat_other_4xx_surfaces_gateway_message_without_retry() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_string("model `nope` not found"))
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();

        assert!(
            matches!(&err, SkarnError::Ai(msg) if msg.contains("model `nope` not found")),
            "gateway's own words must surface, got: {err:?}"
        );
    }

    #[tokio::test]
    async fn stream_chat_404_explains_provider_model_account_mismatch() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(404).set_body_string(
                "{\"status\":404,\"title\":\"Not Found\",\"detail\":\"Function 'internal-id': Not found for account 'account-id'\"}",
            ))
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();
        let message = err.to_string();

        assert!(
            message.contains("Function 'internal-id'"),
            "provider body: {message}"
        );
        assert!(
            message.contains("not available on this provider account"),
            "account guidance: {message}"
        );
        assert!(
            message.contains("chat-capable model"),
            "model guidance: {message}"
        );
    }

    #[tokio::test]
    async fn stream_chat_missing_done_is_a_stream_error() {
        let server = MockServer::start().await;
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n";
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse))
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();

        assert!(
            matches!(&err, SkarnError::Ai(msg) if msg.contains("closed before [DONE]")),
            "expected missing-[DONE] error, got: {err:?}"
        );
        let events = drain(&mut rx);
        assert_eq!(deltas(&events), ["Hi"]);
        assert!(matches!(events.last(), Some(ChatEvent::Error(_))));
    }

    #[tokio::test]
    async fn stream_chat_oversized_chunk_aborts_the_stream() {
        let server = MockServer::start().await;
        let mut sse = String::from("data: ");
        sse.push_str(&"x".repeat(MAX_DATA_FIELD_BYTES + 1));
        sse.push_str("\n\n");
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse))
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();
        assert!(
            matches!(&err, SkarnError::Ai(msg) if msg.contains("oversized")),
            "expected oversized-chunk error, got: {err:?}"
        );
    }

    #[tokio::test]
    async fn ghost_complete_returns_the_trimmed_first_choice() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            // Ghost completions are non-streaming on the wire.
            .and(body_partial_json(
                serde_json::json!({ "model": "glm-5.3", "stream": false }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [
                    { "message": { "role": "assistant", "content": "  foo(bar);\n" } },
                    { "message": { "role": "assistant", "content": "ignored" } }
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let suggestion = client
            .ghost_complete("glm-5.3", "fn main() { /* caret */ ")
            .await
            .expect("ghost_complete succeeds");
        assert_eq!(suggestion.as_deref(), Some("foo(bar);"));
    }

    #[tokio::test]
    async fn ghost_complete_blank_reply_is_none_not_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [ { "message": { "content": "   " } } ]
            })))
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        assert_eq!(
            client.ghost_complete("m", "prefix").await.expect("ok"),
            None
        );
    }

    #[tokio::test]
    async fn ghost_complete_no_choices_is_none() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": []
            })))
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        assert_eq!(
            client.ghost_complete("m", "prefix").await.expect("ok"),
            None
        );
    }

    #[tokio::test]
    async fn ghost_complete_401_is_an_auth_error() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let err = client.ghost_complete("m", "prefix").await.unwrap_err();
        assert!(matches!(&err, SkarnError::Auth(msg) if msg.contains("401")));
    }

    #[tokio::test]
    async fn status_reports_connected_on_any_http_response() {
        // Even a 404 on HEAD means the gateway answered: reachable.
        let server = MockServer::start().await;
        Mock::given(method("HEAD"))
            .and(path("/"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        match client.status().await {
            SkarnStatus::Connected { model, latency_ms } => {
                assert_eq!(model, None);
                assert!(latency_ms < 60_000, "latency should be small: {latency_ms}");
            }
            other => panic!("expected Connected, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn status_reports_disconnected_on_transport_failure() {
        // Bind a port and drop the listener: connection refused.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);

        let client = test_client(&format!("http://127.0.0.1:{port}"));
        assert_eq!(client.status().await, SkarnStatus::Disconnected);
    }

    #[tokio::test]
    async fn list_models_502_then_success_recovers() {
        let server = MockServer::start().await;
        // Mounted first → matched after the flaky one exhausts itself.
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(models_json()))
            .mount(&server)
            .await;
        // Mounted last → tried first (wiremock matches newest first), exactly once.
        // The guard must stay bound: dropping it early would unmount the mock.
        let _flaky = Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(502))
            .up_to_n_times(1)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let models = client.list_models().await.expect("recovers after one 502");
        assert_eq!(models.len(), 2);
    }

    #[tokio::test]
    async fn network_error_is_retried_once_then_surfaced() {
        // Bind a port and drop the listener: nothing is listening there, so
        // the connection is refused — a network error, not an HTTP status.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);

        let client = test_client(&format!("http://127.0.0.1:{port}"));
        let err = client.list_models().await.unwrap_err();
        assert!(
            matches!(&err, SkarnError::Net(msg) if msg.contains("cannot reach the AI gateway")),
            "expected a readable Net error, got: {err:?}"
        );
        assert_eq!(classify_failure(&err), GatewayFailure::Network);
        assert!(!is_timeout(&err));
        let message = user_message(&err);
        assert!(
            message.contains("internet connection"),
            "network copy must be actionable: {message}"
        );
        assert!(!message.contains(TEST_KEY), "key leaked: {message}");
    }

    #[test]
    fn backoff_is_capped_exponential_and_jitter_stays_bounded() {
        let base = Duration::from_secs(1);
        assert_eq!(retry_delay(base, 0), Duration::from_secs(1));
        assert_eq!(retry_delay(base, 1), Duration::from_secs(2));
        assert_eq!(retry_delay(base, 2), Duration::from_secs(4));
        assert_eq!(retry_delay(base, 3), Duration::from_secs(8));
        // The §6.5 ceiling holds for every later attempt.
        assert_eq!(retry_delay(base, 9), MAX_RETRY_DELAY);
        assert_eq!(retry_delay(base, usize::MAX), MAX_RETRY_DELAY);

        let delay = Duration::from_millis(2000);
        for _ in 0..32 {
            let jittered = with_jitter(delay);
            assert!(jittered >= delay, "jitter must only add: {jittered:?}");
            assert!(
                jittered <= delay + delay * RETRY_JITTER_PERCENT as u32 / 100,
                "jitter exceeded its cap: {jittered:?}"
            );
        }
    }

    #[tokio::test]
    async fn stream_chat_403_is_an_auth_error_with_no_retry() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(403).set_body_string("key not allowed"))
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();

        assert!(matches!(&err, SkarnError::Auth(msg) if msg.contains("403")));
        assert_eq!(classify_failure(&err), GatewayFailure::Auth);
        assert!(
            user_message(&err).contains("Check the key in Settings"),
            "bad-key copy must be actionable"
        );
    }

    #[tokio::test]
    async fn models_timeout_is_typed_and_bounded() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(400))
                    .set_body_json(models_json()),
            )
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let mut client = test_client(&server.uri());
        client.request_timeout = Duration::from_millis(50);
        let started = Instant::now();
        let err = client.list_models().await.unwrap_err();
        let elapsed = started.elapsed();

        assert!(is_timeout(&err), "expected a typed timeout, got: {err:?}");
        assert_eq!(classify_failure(&err), GatewayFailure::Timeout);
        assert!(
            matches!(&err, SkarnError::Net(msg) if msg.starts_with(TIMEOUT_MARKER) && msg.contains("model catalog")),
            "timeout must name the request: {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the deadline must be enforced, took {elapsed:?}"
        );
        assert!(user_message(&err).contains("did not answer in time"));
    }

    #[tokio::test]
    async fn stream_chat_header_timeout_ends_the_turn_typed() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(400))
                    .set_body_string("data: [DONE]\n\n"),
            )
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let mut client = test_client(&server.uri());
        client.stream_response_timeout = Duration::from_millis(50);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(chat_request(), tx).await.unwrap_err();

        assert!(is_timeout(&err), "expected a typed timeout, got: {err:?}");
        let events = drain(&mut rx);
        assert!(
            matches!(events.first(), Some(ChatEvent::Error(error)) if is_timeout(error)),
            "the timeout must be surfaced as a terminal error event: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ChatEvent::Done(_))),
            "a timed-out turn must not report Done"
        );
    }

    #[tokio::test]
    async fn bad_request_is_never_retried() {
        let server = MockServer::start().await;
        let _mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_string("bad model"))
            .expect(1)
            .mount_as_scoped(&server)
            .await;

        let client = test_client(&server.uri());
        let mut request = chat_request();
        request.messages.clear(); // a gateway would reject this
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = client.stream_chat(request, tx).await.unwrap_err();
        assert_eq!(classify_failure(&err), GatewayFailure::Rejected);
    }

    #[tokio::test]
    async fn gateway_body_echoing_the_key_is_redacted_in_errors() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(403)
                    .set_body_string(format!("key {TEST_KEY} is not allowed")),
            )
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let err = client.list_models().await.unwrap_err();
        let rendered = err.to_string();
        assert!(!rendered.contains(TEST_KEY), "key leaked: {rendered}");
        assert!(
            rendered.contains("[REDACTED]"),
            "expected redaction: {rendered}"
        );
    }

    #[test]
    fn debug_output_never_contains_the_api_key() {
        let client = SkarnClient::new("http://example.test/", TEST_KEY);
        let rendered = format!("{client:?}");
        assert!(!rendered.contains(TEST_KEY), "key leaked: {rendered}");
        assert!(rendered.contains("[REDACTED]"));
        assert!(rendered.contains("http://example.test")); // trailing / trimmed
    }

    // ---- Phase 5a: tool-call request plumbing (ARCHITECTURE.md §17.6) ----

    /// The two-tool manifest the scripted agent conversation arms.
    fn agent_manifest() -> Vec<ToolSpec> {
        vec![
            ToolSpec::new(
                "read_file",
                "Read a workspace file",
                serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }),
            ),
            ToolSpec::new(
                "write_file",
                "Write a workspace file",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }),
            ),
        ]
    }

    /// One streamed SSE chunk carrying a content delta.
    fn content_chunk(text: &str) -> serde_json::Value {
        serde_json::json!({ "choices": [ { "delta": { "content": text } } ] })
    }

    /// One streamed SSE chunk carrying a single `delta.tool_calls[]`
    /// fragment. Absent fields are sent as JSON `null` — the parser also
    /// handles fully omitted keys.
    fn fragment_chunk(
        index: Option<usize>,
        id: Option<&str>,
        name: Option<&str>,
        arguments: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "choices": [ {
                "delta": { "tool_calls": [ {
                    "index": index,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments }
                } ] }
            } ]
        })
    }

    /// The terminal chunk: the gateway's `finish_reason`.
    fn finish_chunk(reason: &str) -> serde_json::Value {
        serde_json::json!({ "choices": [ { "delta": {}, "finish_reason": reason } ] })
    }

    /// Wrap streamed chunks into an SSE body terminated by `[DONE]`.
    fn sse_body(chunks: &[serde_json::Value]) -> String {
        let mut body = String::new();
        for chunk in chunks {
            body.push_str("data: ");
            body.push_str(&chunk.to_string());
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        body
    }

    /// Stream one armed agent turn and return `(text, tool_calls)` —
    /// exactly what the Phase 5c loop does per iteration: relay events,
    /// accumulate tool-call fragments, drain at `Done`.
    async fn run_agent_turn(
        client: &SkarnClient,
        conversation: Vec<ChatMessage>,
    ) -> (String, Vec<ToolCall>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receipt = client
            .stream_chat(
                ChatRequest::new("test-model", conversation).with_tools(agent_manifest()),
                tx,
            )
            .await
            .expect("turn streams successfully");

        let events = drain(&mut rx);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ChatEvent::Error(_))),
            "no error events expected: {events:?}"
        );
        assert!(
            matches!(events.last(), Some(ChatEvent::Done(done)) if *done == receipt),
            "the stream must end with the returned receipt"
        );

        let mut accumulator = ToolCallAccumulator::new();
        for event in &events {
            accumulator.feed(event);
        }
        (deltas(&events).concat(), accumulator.finish())
    }

    /// The scripted 3-turn agent conversation (deliverable): turn 1 asks
    /// for a read, turn 2 for a write (arguments split mid-JSON across
    /// chunks), turn 3 answers with plain text. Every request body is
    /// exact-matched against the hand-written OpenAI wire shape — tools
    /// armed, assistant `tool_calls` replayed, tool results appended.
    #[tokio::test]
    async fn agent_three_turn_conversation_read_write_then_answer() {
        let server = MockServer::start().await;

        let user_prompt = "Read src/main.rs and add an entry-point comment.";
        let read_args = r#"{"path":"src/main.rs"}"#;
        let write_args = r#"{"path":"src/lib.rs","content":"// entry point\n"}"#;
        let read_result = "fn main() { println!(\"hello, skarn\"); }";
        let write_result = "wrote 25 bytes to src/lib.rs";

        let read_call = ToolCall {
            id: "call_read_1".into(),
            name: "read_file".into(),
            arguments: read_args.into(),
        };
        let write_call = ToolCall {
            id: "call_write_1".into(),
            name: "write_file".into(),
            arguments: write_args.into(),
        };

        // The expected wire bodies, hand-written (not produced by the
        // serializer under test): the OpenAI `tools` array shape, the
        // assistant message's nested `tool_calls`, the tool-result
        // messages.
        let expected_tools = serde_json::json!([
            {
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a workspace file",
                    "parameters": {
                        "type": "object",
                        "properties": { "path": { "type": "string" } },
                        "required": ["path"]
                    }
                }
            },
            {
                "type": "function",
                "function": {
                    "name": "write_file",
                    "description": "Write a workspace file",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "content": { "type": "string" }
                        },
                        "required": ["path", "content"]
                    }
                }
            }
        ]);
        let assistant_read = serde_json::json!({
            "role": "assistant",
            "content": "Let me read that.",
            "tool_calls": [
                { "id": "call_read_1", "type": "function",
                  "function": { "name": "read_file", "arguments": read_args } }
            ]
        });
        let assistant_write = serde_json::json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [
                { "id": "call_write_1", "type": "function",
                  "function": { "name": "write_file", "arguments": write_args } }
            ]
        });
        let turn_bodies = [
            serde_json::json!({
                "model": "test-model",
                "messages": [ { "role": "user", "content": user_prompt } ],
                "temperature": 0.7,
                "stream": true,
                "tools": expected_tools
            }),
            serde_json::json!({
                "model": "test-model",
                "messages": [
                    { "role": "user", "content": user_prompt },
                    assistant_read.clone(),
                    { "role": "tool", "tool_call_id": "call_read_1", "content": read_result }
                ],
                "temperature": 0.7,
                "stream": true,
                "tools": expected_tools.clone()
            }),
            serde_json::json!({
                "model": "test-model",
                "messages": [
                    { "role": "user", "content": user_prompt },
                    assistant_read,
                    { "role": "tool", "tool_call_id": "call_read_1", "content": read_result },
                    assistant_write,
                    { "role": "tool", "tool_call_id": "call_write_1", "content": write_result }
                ],
                "temperature": 0.7,
                "stream": true,
                "tools": expected_tools
            }),
        ];

        // Turn 1: text commentary, then a read_file call whose arguments
        // stream in three pieces (id+name first, then two argument
        // fragments), finish_reason "tool_calls".
        let turn1_sse = sse_body(&[
            content_chunk("Let me read that."),
            fragment_chunk(Some(0), Some("call_read_1"), Some("read_file"), ""),
            fragment_chunk(Some(0), None, None, "{\"path\""),
            fragment_chunk(Some(0), None, None, ":\"src/main.rs\"}"),
            finish_chunk("tool_calls"),
        ]);
        // Turn 2: a write_file call with arguments split mid-JSON, one
        // fragment missing its `index` (single-call gateway quirk), one
        // empty trailing fragment.
        let turn2_sse = sse_body(&[
            fragment_chunk(Some(0), Some("call_write_1"), Some("write_file"), ""),
            fragment_chunk(None, None, None, "{\"path\":\"src/lib.rs\",\"co"),
            fragment_chunk(Some(0), None, None, "ntent\":\"// entry point\\n\"}"),
            fragment_chunk(Some(0), None, None, ""),
            finish_chunk("tool_calls"),
        ]);
        // Turn 3: the final answer, finish_reason "stop", with usage.
        let turn3_sse = sse_body(&[
            content_chunk("Done — src/lib.rs now opens "),
            content_chunk("with `// entry point`."),
            serde_json::json!({
                "choices": [ { "delta": {}, "finish_reason": "stop" } ],
                "usage": { "prompt_tokens": 42, "completion_tokens": 9, "cost_usd": 0.0021 }
            }),
        ]);

        // Scoped guards live to the end of the test (each verifies its
        // expect(1) on drop — one exact-body hit per turn).
        let mut guards = Vec::new();
        for (body, sse) in std::iter::zip(turn_bodies, [turn1_sse, turn2_sse, turn3_sse]) {
            guards.push(
                Mock::given(method("POST"))
                    .and(path("/v1/chat/completions"))
                    .and(body_json(body))
                    .respond_with(ResponseTemplate::new(200).set_body_string(sse))
                    .expect(1)
                    .mount_as_scoped(&server)
                    .await,
            );
        }

        let client = test_client(&server.uri());
        let mut conversation = vec![ChatMessage::user(user_prompt)];

        // Turn 1 — the model asks for a read (finish_reason: tool_calls).
        let (text, calls) = run_agent_turn(&client, conversation.clone()).await;
        assert_eq!(text, "Let me read that.");
        assert_eq!(calls, vec![read_call]);
        let mut assistant = ChatMessage::assistant(text);
        assistant.tool_calls = Some(calls);
        conversation.push(assistant);
        conversation.push(ChatMessage::tool_result("call_read_1", read_result));

        // Turn 2 — the model asks for a write (arguments reassembled).
        let (text, calls) = run_agent_turn(&client, conversation.clone()).await;
        assert_eq!(text, "");
        assert_eq!(calls, vec![write_call]);
        let mut assistant = ChatMessage::assistant(text);
        assistant.tool_calls = Some(calls);
        conversation.push(assistant);
        conversation.push(ChatMessage::tool_result("call_write_1", write_result));

        // Turn 3 — the final answer (finish_reason: stop, no tool calls).
        let (text, calls) = run_agent_turn(&client, conversation).await;
        assert!(
            calls.is_empty(),
            "a stop turn must drain no tool calls: {calls:?}"
        );
        assert_eq!(text, "Done — src/lib.rs now opens with `// entry point`.");
    }

    /// Plain chat never arms tools: an exact body match with no `tools`
    /// key (any `tools` field on the wire would miss the mock and fail).
    #[tokio::test]
    async fn plain_chat_request_carries_no_tools_on_the_wire() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_json(serde_json::json!({
                "model": "test-model",
                "messages": [ { "role": "user", "content": "1234" } ],
                "temperature": 0.7,
                "stream": true
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(sse_body(&[content_chunk("hi"), finish_chunk("stop")])),
            )
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receipt = client
            .stream_chat(chat_request(), tx)
            .await
            .expect("plain chat streams");
        assert_eq!(deltas(&drain(&mut rx)), ["hi"]);
        assert!(!receipt.request_id.is_nil());
    }

    /// The loop's tool_calls-vs-stop seam: `finish_reason: "tool_calls"`
    /// streams drain into calls (and at most commentary text);
    /// `finish_reason: "stop"` streams drain nothing and the text is the
    /// final answer.
    #[tokio::test]
    async fn finish_reason_distinguishes_tool_calls_from_stop() {
        let tool_calls_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse_body(&[
                fragment_chunk(
                    Some(0),
                    Some("call_1"),
                    Some("read_file"),
                    r#"{"path":"a.rs"}"#,
                ),
                finish_chunk("tool_calls"),
            ])))
            .expect(1)
            .mount(&tool_calls_server)
            .await;
        let client = test_client(&tool_calls_server.uri());
        let (text, calls) = run_agent_turn(&client, vec![ChatMessage::user("read a.rs")]).await;
        assert_eq!(text, "");
        assert_eq!(
            calls,
            vec![ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"a.rs"}"#.into(),
            }]
        );

        let stop_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse_body(&[
                content_chunk("The answer is 42."),
                finish_chunk("stop"),
            ])))
            .expect(1)
            .mount(&stop_server)
            .await;
        let client = test_client(&stop_server.uri());
        let (text, calls) = run_agent_turn(&client, vec![ChatMessage::user("the answer?")]).await;
        assert!(calls.is_empty(), "stop drains no calls: {calls:?}");
        assert_eq!(text, "The answer is 42.");
    }

    /// Gateway quirk: single-call responses that omit `index` on every
    /// fragment still reassemble into one call.
    #[tokio::test]
    async fn stream_fragments_without_index_reassemble_into_the_first_call() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse_body(&[
                fragment_chunk(None, Some("call_9"), Some("list_dir"), ""),
                fragment_chunk(None, None, None, "{\"path\""),
                fragment_chunk(None, None, None, ":\".\"}"),
                finish_chunk("tool_calls"),
            ])))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (_, calls) = run_agent_turn(&client, vec![ChatMessage::user("list")]).await;
        assert_eq!(
            calls,
            vec![ToolCall {
                id: "call_9".into(),
                name: "list_dir".into(),
                arguments: "{\"path\":\".\"}".into(),
            }]
        );
    }

    /// Non-streaming replies carry complete `tool_calls` on the assistant
    /// message (ARCHITECTURE.md §17.6) — including the gateway quirk of
    /// arguments already parsed into a JSON object.
    #[tokio::test]
    async fn complete_chat_parses_tool_calls_from_the_assistant_message() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(
                serde_json::json!({ "model": "test-model", "stream": false }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [ {
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [
                            {
                                "id": "call_1",
                                "type": "function",
                                "function": {
                                    "name": "read_file",
                                    "arguments": "{\"path\":\"src/main.rs\"}"
                                }
                            },
                            {
                                "id": "call_2",
                                "type": "function",
                                "function": { "name": "list_dir", "arguments": { "path": "." } }
                            }
                        ]
                    }
                } ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let message = client
            .complete_chat(chat_request())
            .await
            .expect("complete_chat succeeds")
            .expect("a message");
        assert_eq!(message.role, Role::Assistant);
        assert_eq!(message.content, "");
        let calls = message.tool_calls.expect("two tool calls");
        assert_eq!(
            calls[0],
            ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"src/main.rs"}"#.into(),
            }
        );
        assert_eq!(calls[1].name, "list_dir");
        assert_eq!(calls[1].arguments, "{\"path\":\".\"}");
    }

    /// Non-streaming plain replies come back as ordinary assistant
    /// messages; no choices is `Ok(None)`, not an error.
    #[tokio::test]
    async fn complete_chat_returns_plain_replies_and_none_without_choices() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [ { "message": { "role": "assistant", "content": "hello there" } } ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client = test_client(&server.uri());
        let message = client
            .complete_chat(chat_request())
            .await
            .expect("complete_chat succeeds")
            .expect("a message");
        assert_eq!(message, ChatMessage::assistant("hello there"));

        let empty = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "choices": [] })),
            )
            .expect(1)
            .mount(&empty)
            .await;
        let client = test_client(&empty.uri());
        assert!(
            matches!(client.complete_chat(chat_request()).await, Ok(None)),
            "no choices is Ok(None)"
        );
    }

    #[tokio::test]
    async fn nvidia_catalog_applies_narrow_evidence_based_capability_policy() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list",
                "data": [
                    {
                        "id": "mistralai/mistral-large-4-1t-a52b",
                        "object": "model",
                        "created": 1700000000,
                        "owned_by": "mistralai"
                    },
                    {
                        "id": "meta/muse-glimmer-30b",
                        "object": "model",
                        "created": 1700000000,
                        "owned_by": "meta"
                    },
                    {
                        "id": "qwen/qwen3-coder-480b",
                        "object": "model",
                        "created": 1700000000,
                        "owned_by": "qwen"
                    },
                    {
                        "id": "nvidia/nv-embedqa-e5-v5",
                        "object": "model",
                        "created": 1700000000,
                        "owned_by": "nvidia"
                    },
                    {
                        "id": "acme/custom-unlisted-chat",
                        "object": "model",
                        "created": 1700000000,
                        "owned_by": "acme"
                    }
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = SkarnClient::new(&format!("{}/v1", server.uri()), "nvapi-secret-key-9999");
        let models = client.list_models().await.expect("list_models succeeds");
        assert_eq!(models.len(), 5);

        let mistral = models
            .iter()
            .find(|m| m.id == "mistralai/mistral-large-4-1t-a52b")
            .unwrap();
        assert_eq!(mistral.tool_capability, ToolCapability::Supported);
        assert_eq!(mistral.tool_support_status, ToolSupportStatus::Verified);
        assert!(mistral.is_available());

        let muse = models
            .iter()
            .find(|m| m.id == "meta/muse-glimmer-30b")
            .unwrap();
        assert_eq!(muse.tool_capability, ToolCapability::Unsupported);
        assert_eq!(muse.tool_support_status, ToolSupportStatus::Unsupported);
        assert!(!muse.is_available());

        // Known tool-capable coding family resolves via bundled Tier 2 catalog.
        let qwen3 = models
            .iter()
            .find(|m| m.id == "qwen/qwen3-coder-480b")
            .unwrap();
        assert_eq!(qwen3.tool_capability, ToolCapability::Supported);
        assert_eq!(qwen3.tool_support_status, ToolSupportStatus::Verified);
        assert_eq!(qwen3.model_category, ModelCategory::Chat);
        assert!(qwen3.supports_tools());
        assert!(qwen3.is_available());

        // Non-chat embedding model is classified non-chat and marked Unsupported.
        let embed = models
            .iter()
            .find(|m| m.id == "nvidia/nv-embedqa-e5-v5")
            .unwrap();
        assert_eq!(embed.model_category, ModelCategory::Embedding);
        assert_eq!(embed.tool_support_status, ToolSupportStatus::Unsupported);
        assert_eq!(embed.tool_capability, ToolCapability::Unsupported);

        // Unlisted custom chat models without explicit metadata stay Unknown / Unverified.
        let unverified = models
            .iter()
            .find(|m| m.id == "acme/custom-unlisted-chat")
            .unwrap();
        assert_eq!(unverified.tool_capability, ToolCapability::Unknown);
        assert_eq!(
            unverified.tool_support_status,
            ToolSupportStatus::Unverified
        );
        assert_eq!(unverified.model_category, ModelCategory::Chat);
        assert!(!unverified.supports_tools());
        assert!(unverified.is_available());
    }

    #[tokio::test]
    async fn provider_410_and_400_tool_errors_and_404_redact_api_key() {
        let secret = "nvapi-super-secret-do-not-leak-4321";

        let server_410 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(410).set_body_string("Gone: model retired"))
            .mount(&server_410)
            .await;
        let client_410 = SkarnClient::new(&format!("{}/v1", server_410.uri()), secret);
        let req_410 = ChatRequest {
            model: "meta/muse-glimmer-30b".into(),
            messages: vec![ChatMessage::user("hi")],
            stream: false,
            ..chat_request()
        };
        let err_410 = client_410
            .complete_chat(req_410)
            .await
            .unwrap_err()
            .to_string();
        assert!(err_410.contains("410") || err_410.contains("retired"));
        assert!(err_410.contains("meta/muse-glimmer-30b"));
        assert!(!err_410.contains(secret));

        let server_400 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(400).set_body_string(
                    "This model does not support tool calling or function_calling",
                ),
            )
            .mount(&server_400)
            .await;
        let client_400 = SkarnClient::new(&format!("{}/v1", server_400.uri()), secret);
        let outcome_400 = client_400
            .probe_tool_capability("chat/only-model")
            .await
            .expect("probe returns typed outcome");
        assert!(
            matches!(outcome_400, ToolProbeOutcome::Unsupported(ref msg) if !msg.contains(secret)),
            "expected Unsupported without leaking secret, got {outcome_400:?}"
        );

        let server_404 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_string("Function abc-123: Not found for account"),
            )
            .mount(&server_404)
            .await;
        let client_404 = SkarnClient::new(&format!("{}/v1", server_404.uri()), secret);
        let outcome_404 = client_404
            .probe_tool_capability("unentitled/model")
            .await
            .expect("probe returns typed outcome");
        assert!(
            matches!(outcome_404, ToolProbeOutcome::Inconclusive(ref msg) if !msg.contains(secret) && msg.contains("unentitled/model")),
            "404 must fail probe cleanly instead of proving support: {outcome_404:?}"
        );
    }

    #[tokio::test]
    async fn probe_tool_capability_uses_160_token_budget_and_requires_real_tool_call() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({
                "model": "mistralai/mistral-large-4-1t-a52b",
                "stream": false,
                "max_tokens": 160
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_probe_1",
                            "type": "function",
                            "function": {
                                "name": "skarn_probe_echo",
                                "arguments": "{\"value\":\"ok\"}"
                            }
                        }]
                    }
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = SkarnClient::new(&format!("{}/v1", server.uri()), "nvapi-secret");
        let outcome = client
            .probe_tool_capability("mistralai/mistral-large-4-1t-a52b")
            .await
            .expect("probe returns outcome");
        assert_eq!(outcome, ToolProbeOutcome::Supported);
    }

    #[tokio::test]
    async fn stream_chat_normalizes_standard_effort_and_falls_back_when_rejected() {
        let server_norm = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({
                "model": "minimaxai/minimax-m3.1-flash",
                "reasoning_effort": "medium",
                "stream": true
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body(&[content_chunk("ok"), finish_chunk("stop")])),
            )
            .expect(1)
            .mount(&server_norm)
            .await;

        let client_norm = SkarnClient::new(&format!("{}/v1", server_norm.uri()), "nvapi-secret");
        let mut req = ChatRequest::new(
            "minimaxai/minimax-m3.1-flash",
            vec![ChatMessage::user("hi")],
        );
        // Simulate raw UI label even if struct field was populated directly.
        req.reasoning_effort = Some("standard".into());
        let (tx, _rx) = mpsc::unbounded_channel();
        client_norm
            .stream_chat(req, tx)
            .await
            .expect("normalized reasoning_effort succeeds");

        // If gateway rejects reasoning_effort via HTTP 400, client retries once without it.
        let server_fallback = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(
                serde_json::json!({ "reasoning_effort": "medium" }),
            ))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_string("Unrecognized request argument: reasoning_effort"),
            )
            .expect(1)
            .mount(&server_fallback)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body(&[
                        content_chunk("recovered"),
                        finish_chunk("stop"),
                    ])),
            )
            .expect(1)
            .mount(&server_fallback)
            .await;

        let client_fb = SkarnClient::new(&format!("{}/v1", server_fallback.uri()), "nvapi-secret");
        let req_fb = ChatRequest::new(
            "minimaxai/minimax-m3.1-flash",
            vec![ChatMessage::user("hi")],
        )
        .with_reasoning_effort(Some("standard".into()));
        let (tx_fb, _rx_fb) = mpsc::unbounded_channel();
        client_fb
            .stream_chat(req_fb, tx_fb)
            .await
            .expect("fallback retry without reasoning_effort succeeds");
        let recorded = server_fallback.received_requests().await.unwrap();
        let second_body: serde_json::Value = serde_json::from_slice(&recorded[1].body).unwrap();
        assert!(second_body.get("reasoning_effort").is_none());

        // Opaque NVIDIA-style HTTP 400 ("Invalid request") also strips rejected reasoning_effort cleanly.
        let opaque_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/integrate.api.nvidia.com/v1/chat/completions"))
            .and(body_partial_json(
                serde_json::json!({ "reasoning_effort": "medium" }),
            ))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "message": "Invalid request",
                "type": "Bad Request",
                "code": 400
            })))
            .expect(1)
            .mount(&opaque_server)
            .await;
        Mock::given(method("POST"))
            .and(path("/integrate.api.nvidia.com/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body(&[
                        content_chunk("opaque recovered"),
                        finish_chunk("stop"),
                    ])),
            )
            .expect(1)
            .mount(&opaque_server)
            .await;
        let opaque_client = SkarnClient::new(
            &format!("{}/integrate.api.nvidia.com/v1", opaque_server.uri()),
            "nvapi-secret",
        );
        let req_opaque = ChatRequest::new(
            "minimaxai/minimax-m3.1-flash",
            vec![ChatMessage::user("hi")],
        )
        .with_reasoning_effort(Some("medium".into()));
        let (tx_op, _rx_op) = mpsc::unbounded_channel();
        opaque_client
            .stream_chat(req_opaque, tx_op)
            .await
            .expect("opaque 400 fallback without reasoning_effort succeeds");
        let op_recorded = opaque_server.received_requests().await.unwrap();
        let op_second_body: serde_json::Value =
            serde_json::from_slice(&op_recorded[1].body).unwrap();
        assert!(op_second_body.get("reasoning_effort").is_none());
    }

    #[tokio::test]
    async fn gemini_v1beta_openai_url_and_finish_reason_eof_complete_cleanly() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/openai/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"thought\":\"plan step\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n"
                    )),
            )
            .expect(1)
            .mount(&server)
            .await;

        let client = SkarnClient::new(&format!("{}/v1beta/openai", server.uri()), "goog-key");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = ChatRequest::new("gemini-2.5-pro", vec![ChatMessage::user("hi")])
            .with_reasoning_effort(Some("high".into()));
        let receipt = client
            .stream_chat(req, tx)
            .await
            .expect("stream with finish_reason completes without [DONE]");
        assert_eq!(receipt.completion_tokens, 3); // "plan step" (9) + "done" (4) = 13 chars -> 13/4 = 3
        let events = drain(&mut rx);
        assert_eq!(
            deltas(&events),
            ["<think>", "plan step", "</think>\n\n", "done"]
        );
        assert!(matches!(events.last(), Some(ChatEvent::Done(_))));
    }

    #[tokio::test]
    async fn openrouter_uses_reasoning_object_and_extracts_reasoning_details_without_duplication() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/openrouter.ai/api/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({
                "model": "anthropic/claude-sonnet-4",
                "reasoning": { "effort": "high" }
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"text\":\"trace\"}]}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .expect(1)
            .mount(&server)
            .await;

        let client = SkarnClient::new(&format!("{}/openrouter.ai/api/v1", server.uri()), "or-key");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = ChatRequest::new("anthropic/claude-sonnet-4", vec![ChatMessage::user("hi")])
            .with_reasoning_effort(Some("max".into()));
        client
            .stream_chat(req, tx)
            .await
            .expect("openrouter stream succeeds");

        let recorded = server.received_requests().await.unwrap();
        let wire: serde_json::Value = serde_json::from_slice(&recorded[0].body).unwrap();
        assert!(wire.get("reasoning_effort").is_none());
        let events = drain(&mut rx);
        assert_eq!(
            deltas(&events),
            ["<think>", "trace", "</think>\n\n", "answer"]
        );
    }

    #[tokio::test]
    async fn deepseek_uses_thinking_toggle_and_splits_assistant_tool_reasoning_content() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({
                "model": "deepseek-reasoner",
                "thinking": { "type": "enabled" }
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body(&[content_chunk("ok"), finish_chunk("stop")])),
            )
            .expect(1)
            .mount(&server)
            .await;

        let client = SkarnClient::new(&format!("{}/v1", server.uri()), "ds-key");
        let mut assistant_with_tools =
            ChatMessage::assistant("<think>step 1</think>\n\ncalling tool");
        assistant_with_tools.tool_calls = Some(vec![ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        }]);
        let req = ChatRequest::new(
            "deepseek-reasoner",
            vec![
                ChatMessage::user("go"),
                assistant_with_tools,
                ChatMessage::tool_result("call_1", "ok"),
            ],
        )
        .with_reasoning_effort(Some("standard".into()));
        let (tx, _rx) = mpsc::unbounded_channel();
        client
            .stream_chat(req, tx)
            .await
            .expect("deepseek stream succeeds");

        let recorded = server.received_requests().await.unwrap();
        let wire: serde_json::Value = serde_json::from_slice(&recorded[0].body).unwrap();
        assert!(wire.get("reasoning_effort").is_none());
        assert_eq!(wire["messages"][1]["reasoning_content"], "step 1");
        assert_eq!(wire["messages"][1]["content"], "calling tool");
    }

    #[tokio::test]
    async fn openai_reasoning_model_and_generic_temperature_fallback_succeed() {
        // Direct OpenAI o3 omits default temperature & maps max_tokens -> max_completion_tokens
        let o3_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "hi" } }]
            })))
            .expect(1)
            .mount(&o3_server)
            .await;
        let o3_client = SkarnClient::new(&format!("{}/v1", o3_server.uri()), "sk-test");
        let mut o3_req = ChatRequest::new("o3", vec![ChatMessage::user("hi")]);
        o3_req.max_tokens = Some(512);
        o3_client.complete_chat(o3_req).await.expect("o3 succeeds");
        let rec = o3_server.received_requests().await.unwrap();
        let wire: serde_json::Value = serde_json::from_slice(&rec[0].body).unwrap();
        assert!(wire.get("temperature").is_none());
        assert!(wire.get("max_tokens").is_none());
        assert_eq!(wire["max_completion_tokens"], 512);

        // Generic gateway rejecting temperature + max_tokens recovers cleanly on retry
        let fb_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({ "max_tokens": 160 })))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_string("Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead."),
            )
            .expect(1)
            .mount(&fb_server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({ "max_completion_tokens": 160 })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": { "name": "skarn_probe_echo", "arguments": "{\"text\":\"ok\"}" }
                        }]
                    }
                }]
            })))
            .expect(1)
            .mount(&fb_server)
            .await;

        let fb_client = SkarnClient::new(&format!("{}/v1", fb_server.uri()), "sk-test");
        let outcome = fb_client
            .probe_tool_capability("custom-reasoning-model")
            .await
            .unwrap();
        assert_eq!(outcome, ToolProbeOutcome::Supported);
    }

    #[tokio::test]
    async fn probe_retries_with_1024_budget_when_reasoning_exhausts_160_tokens() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({ "max_tokens": 160 })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "<think>still thinking" } }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({ "max_tokens": 1024 })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "call_2",
                            "type": "function",
                            "function": { "name": "skarn_probe_echo", "arguments": "{\"text\":\"ok\"}" }
                        }]
                    }
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = SkarnClient::new(&format!("{}/v1", server.uri()), "sk-test");
        let outcome = client
            .probe_tool_capability("thinking-model")
            .await
            .unwrap();
        assert_eq!(outcome, ToolProbeOutcome::Supported);
    }

    #[tokio::test]
    async fn anthropic_sends_headers_and_omits_temp_when_thinking_or_reasoning_when_none() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api.anthropic.com/v1/chat/completions"))
            .and(header("x-api-key", "ant-secret"))
            .and(header("anthropic-version", "2023-06-01"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body(&[content_chunk("ok"), finish_chunk("stop")])),
            )
            .expect(2)
            .mount(&server)
            .await;

        let client = SkarnClient::new(
            &format!("{}/api.anthropic.com/v1", server.uri()),
            "ant-secret",
        );
        let (tx1, _rx1) = mpsc::unbounded_channel();
        let req_on = ChatRequest::new("claude-sonnet-4", vec![ChatMessage::user("hi")])
            .with_reasoning_effort(Some("max".into()));
        client
            .stream_chat(req_on, tx1)
            .await
            .expect("anthropic thinking succeeds");

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let req_off = ChatRequest::new("claude-sonnet-4", vec![ChatMessage::user("hi")])
            .with_reasoning_effort(Some("none".into()));
        client
            .stream_chat(req_off, tx2)
            .await
            .expect("anthropic off succeeds");

        let recs = server.received_requests().await.unwrap();
        let on_wire: serde_json::Value = serde_json::from_slice(&recs[0].body).unwrap();
        assert_eq!(on_wire["reasoning_effort"], "high");
        assert!(on_wire.get("temperature").is_none());

        let off_wire: serde_json::Value = serde_json::from_slice(&recs[1].body).unwrap();
        assert!(off_wire.get("reasoning_effort").is_none());
        assert_eq!(off_wire["temperature"], 0.7);
    }

    #[tokio::test]
    async fn w1_openrouter_discovery_and_ollama_show_caching_and_fallback() {
        // 1. OpenRouter metadata discovery (supported_efforts, default_effort, mandatory, vision)
        let or_server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/openrouter.ai/api/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{
                    "id": "anthropic/claude-opus-4-6",
                    "name": "Claude Opus 4.6",
                    "context_length": 200000,
                    "supported_parameters": ["tools", "reasoning", "max_tokens"],
                    "supported_efforts": ["low", "medium", "high", "xhigh", "max"],
                    "default_effort": "medium",
                    "mandatory": false,
                    "supports_max_tokens": true,
                    "architecture": { "input_modalities": ["text", "image"] }
                }]
            })))
            .expect(1)
            .mount(&or_server)
            .await;

        let or_client = SkarnClient::new(
            &format!("{}/openrouter.ai/api/v1", or_server.uri()),
            "or-key",
        );
        let or_models = or_client.list_models().await.expect("openrouter models");
        assert_eq!(
            or_models[0].reasoning_capability.kind,
            ReasoningKind::Levels
        );
        assert_eq!(
            or_models[0].reasoning_capability.supported_levels,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            or_models[0].reasoning_capability.default_level.as_deref(),
            Some("medium")
        );
        assert!(!or_models[0].reasoning_capability.mandatory);
        assert!(or_models[0].supports_vision);

        // 2. Ollama /api/tags + /api/show caching (second list_models reuses cache) + 404 fallback
        let ol_server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ollama/v1/models"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&ol_server)
            .await;
        Mock::given(method("GET"))
            .and(path("/ollama/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    { "name": "gpt-oss:20b" },
                    { "name": "qwen3:8b" }
                ]
            })))
            .expect(2)
            .mount(&ol_server)
            .await;
        Mock::given(method("POST"))
            .and(path("/ollama/api/show"))
            .and(body_partial_json(
                serde_json::json!({ "model": "gpt-oss:20b" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "capabilities": ["completion", "tools", "thinking", "vision"],
                "thinking": {
                    "values": ["low", "medium", "high"],
                    "default": "medium"
                }
            })))
            .expect(1) // Proves second call hits cache!
            .mount(&ol_server)
            .await;
        Mock::given(method("POST"))
            .and(path("/ollama/api/show"))
            .and(body_partial_json(
                serde_json::json!({ "model": "qwen3:8b" }),
            ))
            .respond_with(ResponseTemplate::new(404))
            .expect(2) // Uncached 404 gracefully falls back to qwen3 family inference
            .mount(&ol_server)
            .await;

        let ol_client = SkarnClient::new(&format!("{}/ollama/v1", ol_server.uri()), "");
        let first = ol_client.list_models().await.expect("ollama first");
        let gpt_oss = first.iter().find(|m| m.id == "gpt-oss:20b").unwrap();
        assert_eq!(gpt_oss.reasoning_capability.kind, ReasoningKind::Levels);
        assert_eq!(
            gpt_oss.reasoning_capability.supported_levels,
            vec!["low", "medium", "high"]
        );
        assert!(gpt_oss.supports_vision);
        assert_eq!(gpt_oss.tool_capability, ToolCapability::Supported);

        let qwen3 = first.iter().find(|m| m.id == "qwen3:8b").unwrap();
        assert_eq!(qwen3.reasoning_capability.kind, ReasoningKind::Toggle);

        let second = ol_client.list_models().await.expect("ollama second");
        assert_eq!(second.len(), 2);
        ol_server.verify().await;
    }

    #[tokio::test]
    async fn w1_provider_effort_wire_precision_and_omissions() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "ok" } }]
            })))
            .mount(&server)
            .await;

        // OpenAI: gpt-5.2 sends xhigh; gpt-4o omits reasoning_effort completely
        let openai = SkarnClient::new(&format!("{}/api.openai.com/v1", server.uri()), "sk-test");
        openai
            .complete_chat(
                ChatRequest::new("gpt-5.2", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("xhigh".into())),
            )
            .await
            .unwrap();
        openai
            .complete_chat(
                ChatRequest::new("gpt-4o", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("high".into())),
            )
            .await
            .unwrap();

        // Anthropic: opus-4-6 sends xhigh, omits minimal/none; 3.7 sends thinking budget when on and omits when none
        let anthropic =
            SkarnClient::new(&format!("{}/api.anthropic.com/v1", server.uri()), "ant-key");
        anthropic
            .complete_chat(
                ChatRequest::new("claude-opus-4-6", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("xhigh".into())),
            )
            .await
            .unwrap();
        anthropic
            .complete_chat(
                ChatRequest::new("claude-opus-4-6", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("minimal".into())),
            )
            .await
            .unwrap();
        anthropic
            .complete_chat(
                ChatRequest::new("claude-3-7-sonnet", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("high".into())),
            )
            .await
            .unwrap();

        // Gemini native /v1beta: 2.5-pro uses thinkingBudget; 4-pro uses thinkingLevel and omits minimal
        let gemini = SkarnClient::new(
            &format!("{}/generativelanguage.googleapis.com/v1beta", server.uri()),
            "goog-key",
        );
        gemini
            .complete_chat(
                ChatRequest::new("gemini-2.5-pro", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("high".into())),
            )
            .await
            .unwrap();
        gemini
            .complete_chat(
                ChatRequest::new("gemini-4-pro", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("xhigh".into())),
            )
            .await
            .unwrap();
        gemini
            .complete_chat(
                ChatRequest::new("gemini-4-pro", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("minimal".into())),
            )
            .await
            .unwrap();

        // DeepSeek / GLM + Custom endpoint passthrough & default omission
        let glm = SkarnClient::new(&format!("{}/z.ai/api/v1", server.uri()), "glm-key");
        glm.complete_chat(
            ChatRequest::new("glm-4.6", vec![ChatMessage::user("hi")])
                .with_reasoning_effort(Some("none".into())),
        )
        .await
        .unwrap();

        // Unknown model on custom endpoint omits speculative reasoning_effort; NVIDIA Kimi K3.1 Pro
        // permits genuine `medium`/`low` while omitting unsupported `high`/`xhigh`.
        let custom = SkarnClient::new(&format!("{}/custom-proxy/v1", server.uri()), "cust-key");
        custom
            .complete_chat(
                ChatRequest::new("my-custom-model", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("xhigh".into())),
            )
            .await
            .unwrap();
        let nvidia = SkarnClient::new(
            &format!("{}/integrate.api.nvidia.com/v1", server.uri()),
            "nvapi-key",
        );
        nvidia
            .complete_chat(
                ChatRequest::new("moonshotai/kimi-k3.1-pro", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("medium".into())),
            )
            .await
            .unwrap();
        nvidia
            .complete_chat(
                ChatRequest::new("moonshotai/kimi-k3.1-pro", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("high".into())),
            )
            .await
            .unwrap();
        nvidia
            .complete_chat(
                ChatRequest::new("moonshotai/kimi-k3.1-pro", vec![ChatMessage::user("hi")])
                    .with_reasoning_effort(Some("xhigh".into())),
            )
            .await
            .unwrap();

        let reqs = server.received_requests().await.unwrap();
        let bodies: Vec<serde_json::Value> = reqs
            .iter()
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect();

        assert_eq!(bodies[0]["reasoning_effort"], "xhigh");
        assert!(bodies[1].get("reasoning_effort").is_none()); // gpt-4o omitted

        assert_eq!(bodies[2]["reasoning_effort"], "xhigh");
        assert!(bodies[3].get("reasoning_effort").is_none()); // opus-4-6 omits minimal
        assert!(bodies[3].get("thinking").is_none());
        assert_eq!(bodies[4]["thinking"]["type"], "enabled");
        assert_eq!(bodies[4]["thinking"]["budget_tokens"], 16384);
        assert!(bodies[4].get("reasoning_effort").is_none());

        assert_eq!(
            bodies[5]["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            24576
        );
        assert!(bodies[5].get("reasoning_effort").is_none());
        assert_eq!(
            bodies[6]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "xhigh"
        );
        assert!(bodies[7].get("generationConfig").is_none()); // gemini-4 omits minimal
        assert!(bodies[7].get("reasoning_effort").is_none());

        assert_eq!(bodies[8]["thinking"]["type"], "disabled");
        assert!(bodies[9].get("reasoning_effort").is_none()); // unknown custom model omitted
        assert_eq!(bodies[10]["reasoning_effort"], "medium"); // NVIDIA kimi-k3.1-pro genuine medium
        assert!(bodies[11].get("reasoning_effort").is_none()); // NVIDIA kimi-k3.1-pro omits high
        assert!(bodies[12].get("reasoning_effort").is_none()); // NVIDIA kimi-k3.1-pro omits xhigh
    }

    #[tokio::test]
    async fn w1_multimodal_images_serialize_natively_per_provider_and_scrub_from_errors() {
        let img = crate::types::validate_image_attachment(
            "image/png",
            "iVBORw0KGgo=",
            Some("clip.png".into()),
            Some(1),
            Some(1),
        )
        .unwrap();
        let msg = ChatMessage::user_with_images("describe", vec![img]);

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "seen" } }]
            })))
            .mount(&server)
            .await;

        // OpenAI / OpenRouter
        let openai = SkarnClient::new(&format!("{}/api.openai.com/v1", server.uri()), "sk-test");
        openai
            .complete_chat(ChatRequest::new("gpt-4o", vec![msg.clone()]))
            .await
            .unwrap();

        // Anthropic
        let anthropic =
            SkarnClient::new(&format!("{}/api.anthropic.com/v1", server.uri()), "ant-key");
        anthropic
            .complete_chat(ChatRequest::new("claude-sonnet-4", vec![msg.clone()]))
            .await
            .unwrap();

        // Gemini native
        let gemini = SkarnClient::new(
            &format!("{}/generativelanguage.googleapis.com/v1beta", server.uri()),
            "goog-key",
        );
        gemini
            .complete_chat(ChatRequest::new("gemini-2.5-pro", vec![msg.clone()]))
            .await
            .unwrap();

        // Ollama native /api/chat
        let ollama = SkarnClient::new(&format!("{}/ollama/api/chat", server.uri()), "");
        ollama
            .complete_chat(ChatRequest::new("llava:latest", vec![msg]))
            .await
            .unwrap();

        let reqs = server.received_requests().await.unwrap();
        let bodies: Vec<serde_json::Value> = reqs
            .iter()
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect();

        assert_eq!(bodies[0]["messages"][0]["content"][0]["type"], "text");
        assert_eq!(bodies[0]["messages"][0]["content"][1]["type"], "image_url");
        assert_eq!(
            bodies[0]["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );

        assert_eq!(bodies[1]["messages"][0]["content"][1]["type"], "image");
        assert_eq!(
            bodies[1]["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(
            bodies[1]["messages"][0]["content"][1]["source"]["data"],
            "iVBORw0KGgo="
        );

        assert_eq!(
            bodies[2]["messages"][0]["content"][1]["inline_data"]["mime_type"],
            "image/png"
        );
        assert_eq!(
            bodies[2]["messages"][0]["content"][1]["inline_data"]["data"],
            "iVBORw0KGgo="
        );

        assert_eq!(bodies[3]["messages"][0]["content"], "describe");
        assert_eq!(bodies[3]["messages"][0]["images"][0], "iVBORw0KGgo=");

        // Redaction check on echoed base64 data URLs
        let scrubbed = openai.redact("echoed data:image/png;base64,iVBORw0KGgo= end");
        assert!(!scrubbed.contains("iVBORw0KGgo="));
        assert!(scrubbed.contains("[image: image/png,"));
    }

    #[tokio::test]
    async fn nemotron_and_toggle_reasoning_never_serialize_enabled_on_openai_compatible_wire() {
        let cap =
            crate::reasoning::infer_reasoning_capability("nvidia/nemotron-3.5-super-vl-120b-a12b");
        assert_eq!(cap.kind, crate::reasoning::ReasoningKind::Levels);
        assert_eq!(cap.supported_levels, vec!["none", "low", "high"]);
        assert_eq!(cap.default_level.as_deref(), Some("high"));

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{ "message": { "role": "assistant", "content": "ok" } }]
            })))
            .mount(&server)
            .await;

        let nim_client = SkarnClient::new(&format!("{}/v1", server.uri()), "nv-key");
        for effort in [
            None,
            Some("none"),
            Some("low"),
            Some("high"),
            Some("enabled"),
        ] {
            let mut req = ChatRequest::new(
                "nvidia/nemotron-3.5-super-vl-120b-a12b",
                vec![ChatMessage::user("hi")],
            );
            if let Some(e) = effort {
                req = req.with_reasoning_effort(Some(e.to_string()));
            }
            nim_client.complete_chat(req).await.unwrap();
        }

        // Toggle model on an OpenAI-compatible endpoint must omit reasoning_effort when enabled.
        let toggle_req = ChatRequest::new("qwen/qwen3-32b", vec![ChatMessage::user("hi")])
            .with_reasoning_effort(Some("enabled".into()));
        nim_client.complete_chat(toggle_req).await.unwrap();

        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 6);
        let bodies: Vec<serde_json::Value> = reqs
            .iter()
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect();

        for body in &bodies[..5] {
            if let Some(val) = body.get("reasoning_effort") {
                let s = val.as_str().expect("reasoning_effort must be a string");
                assert!(
                    matches!(s, "none" | "low" | "high"),
                    "nemotron-3.5 emitted unexpected reasoning_effort: {s}"
                );
                assert_ne!(s, "enabled");
            }
        }
        assert!(
            bodies[5].get("reasoning_effort").is_none(),
            "Toggle model on OpenAI-compatible endpoint should omit reasoning_effort, got {:?}",
            bodies[5].get("reasoning_effort")
        );
    }

    #[test]
    fn pass_h1_handoff_normalization_scrubs_foreign_thinking_and_injects_boundary() {
        let dirty = "<think>secret model-a reasoning</think>\n\n\
                     <thought_signature>abc-opaque-sig</thought_signature>\n\
                     Here is the clean answer.\n\
                     <thinking>more opaque steps</thinking>";
        let cleaned = scrub_non_portable_thinking(dirty);
        assert!(!cleaned.contains("<think>"));
        assert!(!cleaned.contains("secret model-a reasoning"));
        assert!(!cleaned.contains("abc-opaque-sig"));
        assert!(!cleaned.contains("more opaque steps"));
        assert_eq!(cleaned, "Here is the clean answer.");

        let mut messages = vec![
            ChatMessage::user("question 1"),
            ChatMessage::assistant("<think>only thoughts</think>"),
            ChatMessage::assistant(dirty),
            ChatMessage::user("question 2"),
        ];
        normalize_conversation_for_handoff(&mut messages);
        assert_eq!(
            messages[1].content,
            "[prior reasoning omitted on model handoff]"
        );
        assert_eq!(messages[2].content, "Here is the clean answer.");

        inject_handoff_boundary_before_last_user(
            &mut messages,
            "deepseek/deepseek-r1",
            "anthropic/claude-sonnet-4",
            None,
        );
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[3].role, crate::types::Role::System);
        assert!(messages[3].content.contains("anthropic/claude-sonnet-4"));
        assert!(messages[3].content.contains("deepseek/deepseek-r1"));
        assert_eq!(messages[4].role, crate::types::Role::User);
        assert_eq!(messages[4].content, "question 2");
    }

    #[tokio::test]
    async fn stream_chat_reassembles_split_tool_calls_with_stop_finish_and_split_think_tags() {
        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"nk>checking file</th\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ink>Reading now.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_s1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"src/lib.rs\\\"}\"}}]},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;

        let client = test_client(&server.uri());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _receipt = client
            .stream_chat(chat_request(), tx)
            .await
            .expect("stream completes cleanly");

        let mut acc = ToolCallAccumulator::new();
        let mut text = String::new();
        while let Ok(ev) = rx.try_recv() {
            match &ev {
                ChatEvent::Delta(d) => text.push_str(d),
                _ => acc.feed(&ev),
            }
        }
        let calls = acc.finish();
        assert_eq!(
            calls.len(),
            1,
            "tool calls must be preserved even with finish_reason=stop"
        );
        assert_eq!(calls[0].id, "call_s1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, r#"{"path":"src/lib.rs"}"#);
        assert_eq!(text, "<think>checking file</think>\n\nReading now.");
    }

    #[test]
    fn adapt_on_rejection_ignores_auth_401_and_redact_trims_key() {
        let mut req = ChatRequest::new("o3", vec![ChatMessage::user("hi")]);
        req.reasoning_effort = Some("high".to_owned());
        let mut adapt = crate::client::adaptation::PayloadAdaptation::for_request(
            "https://api.openai.com/v1",
            &req,
        );
        let auth_err =
            "key invalid or not authorized at https://api.openai.com/v1 (HTTP 401 Unauthorized)";
        assert!(!adapt.adapt_on_rejection(auth_err));

        let client = SkarnClient::new("https://api.openai.com/v1", "  sk-test-trim-key-123  ");
        assert!(client
            .redact("echoed sk-test-trim-key-123")
            .contains("[REDACTED]"));
    }
}
