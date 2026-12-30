use super::*;
use axum::http::{Method, Uri};

const MODEL: &str = "deepseek/deepseek-v4.1-flash";
const RESPONSES_PATH: &str = "/provider/v1/responses";
const CHAT_PATH: &str = "/provider/v1/chat/completions";
const CATALOG_PATH: &str = "/provider/v1/models";
// Literal HTTP fixtures, independent of the production classifier/message helpers.
const TURN_MESSAGES: [&str; 4] = [
    "当前会话模型已回复 100 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 100 model turns.",
    "当前会话模型已回复 100 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 100 model turns. Run /compact to continue with a summarized context, or /new to start a new session.",
    "当前会话模型已回复 105 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 105 model turns.",
    "当前会话模型已回复 105 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 105 model turns. Run /compact to continue with a summarized context, or /new to start a new session.",
];

#[derive(Clone, Debug)]
struct WireRequest {
    method: Method,
    path: String,
    body: Vec<u8>,
    authorization: Option<String>,
}

struct Fixture {
    base: String,
    requests: Arc<std::sync::Mutex<Vec<WireRequest>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn start(
        primary: &'static str,
        error: Value,
        succeed_on_retry: bool,
        invalid_bearer: bool,
    ) -> Self {
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = requests.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        // Record ALL methods and paths, including unexpected catalog/alternate-wire traffic.
        let router = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let captured = captured.clone();
            let attempts = attempts.clone();
            let error = error.clone();
            async move {
                let path = uri.to_string();
                captured.lock().unwrap().push(WireRequest {
                    method,
                    path: path.clone(),
                    body: body.to_vec(),
                    authorization: headers.get("authorization").map(|value| value.to_str().unwrap().to_owned()),
                });
                if path == CATALOG_PATH {
                    // Deliberately conflicts with the saved Responses route. A real stale
                    // unsupported-model failure MUST be able to use this catalog and wire.
                    return Json(json!({"data":[{
                        "id":"deepseek/deepseek-v4.1-flash",
                        "supported_endpoints":["/chat/completions"]
                    }]})).into_response();
                }
                if path == primary {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    if !succeed_on_retry || attempt == 0 {
                        let mut response = (StatusCode::BAD_REQUEST, Json(error)).into_response();
                        if invalid_bearer {
                            response.headers_mut().insert(
                                reqwest::header::WWW_AUTHENTICATE,
                                HeaderValue::from_static("Bearer error=\"invalid_token\""),
                            );
                        }
                        return response;
                    }
                }
                match path.as_str() {
                    RESPONSES_PATH => sse(RESPONSES_TEXT),
                    CHAT_PATH => sse(OPENAI_TEXT),
                    "/provider/v1/messages" => sse(ANTHROPIC_TEXT),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        });
        let (base, server) = serve(router).await;
        Self { base, requests, server }
    }

    fn provider(&self, protocol: &str) -> Provider {
        // Provider construction consults the ZDR environment; release this guard before I/O.
        let _env = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        Provider::new_with_options(Config {
            base_url: format!("{}/provider/v1", self.base),
            model: MODEL.into(),
            api_key: "cc-fixture-key".into(),
            kind: ProviderKind::CommandCode,
            commandcode_env_zdr: None,
            endpoint_protocol: None,
            cliproxyapi: None,
        }, crate::models::GenerationOptions {
            api_protocol: Some(protocol.into()),
            ..Default::default()
        }).unwrap()
    }

    async fn dispatch(&self, provider: &Provider) -> (Result<ProviderOutput>, String, Vec<WireRequest>) {
        let mut text = String::new();
        let output = tokio::time::timeout(Duration::from_secs(5),
            provider.stream_with_evidence(user_messages(), &[], |delta| {
                text.push_str(delta);
                Ok(())
            }),
        ).await.expect("loopback provider dispatch exceeded its scoped deadline");
        let requests = self.requests.lock().unwrap().clone();
        (output, text, requests)
    }
}

fn assert_responses_request(request: &WireRequest) {
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.path, RESPONSES_PATH);
    assert_eq!(serde_json::from_slice::<Value>(&request.body).unwrap(), json!({
        "model":"deepseek/deepseek-v4.1-flash",
        "instructions":"",
        "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"Hello"}]}],
        "stream":true,
        "store":false,
        "parallel_tool_calls":true,
        "include":["reasoning.encrypted_content"]
    }));
}

fn assert_chat_request(request: &WireRequest) {
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.path, CHAT_PATH);
    assert_eq!(serde_json::from_slice::<Value>(&request.body).unwrap(), json!({
        "model":"deepseek/deepseek-v4.1-flash",
        "messages":[{"role":"user","content":"Hello"}],
        "stream":true
    }));
}

fn assert_original_turn_limit(provider: &Provider, error: &anyhow::Error, kind: FailureKind, detail: &str) {
    let failure = error.downcast_ref::<ProviderFailure>().expect("the original typed HTTP failure");
    assert_eq!(failure.status, Some(StatusCode::BAD_REQUEST));
    assert_eq!(failure.kind, kind);
    assert!(failure.turn_limit);
    assert!(!failure.committed);
    assert_eq!(failure.message, format!("Provider HTTP 400 Bad Request — {detail}"));
    assert!(is_response_turn_limit(provider, error));
}

#[tokio::test]
async fn turn_limit_sync_commandcode_exact_forms_skip_catalog_and_alternate_wire() {
    for message in TURN_MESSAGES {
        let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{"message":message}}), false, false).await;
        let provider = fixture.provider("responses");
        let (output, text, requests) = fixture.dispatch(&provider).await;
        assert_eq!(requests.len(), 1, "one physical request; no catalog or alternate wire: {message}");
        assert_responses_request(&requests[0]);
        assert!(text.is_empty(), "no alternate-wire answer may escape");
        let error = output.err().expect("the turn-limit failure must reach the engine");
        assert_original_turn_limit(&provider, &error, FailureKind::Rejection, message);
    }
}

#[tokio::test]
async fn turn_limit_sync_commandcode_api_error_forms_skip_same_body_retry() {
    for message in TURN_MESSAGES {
        let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{"type":"api_error","message":message}}), false, false).await;
        let provider = fixture.provider("responses");
        let (output, text, requests) = fixture.dispatch(&provider).await;
        assert_eq!(requests.len(), 1, "generic api_error must not resend uncompacted input: {message}");
        assert_responses_request(&requests[0]);
        assert!(text.is_empty());
        let error = output.err().expect("the turn-limit failure must reach the engine");
        assert_original_turn_limit(&provider, &error, FailureKind::Transient, message);
    }
}

#[tokio::test]
async fn turn_limit_sync_conflicting_code_keeps_the_typed_turn_limit() {
    // An error code may add rejection vocabulary to the display string. It does
    // not change the exact upstream message that owns turn-limit recognition.
    let message = TURN_MESSAGES[3];
    let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{
        "code":"unsupported_context_management", "message":message
    }}), false, false).await;
    let provider = fixture.provider("responses");
    let (output, text, requests) = fixture.dispatch(&provider).await;
    assert_eq!(requests.len(), 1, "no model discovery or rewrite");
    assert_responses_request(&requests[0]);
    assert!(text.is_empty());
    let error = output.err().expect("typed limit despite conflicting metadata");
    let detail = format!("unsupported_context_management: {message}");
    assert_original_turn_limit(&provider, &error, FailureKind::Rejection, &detail);
}

#[tokio::test]
async fn turn_limit_sync_turn_limit_does_not_renew_a_rejected_credential() {
    let message = TURN_MESSAGES[3];
    let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{"message":message}}), false, true).await;
    let refreshes = Arc::new(AtomicUsize::new(0));
    let provider = fixture.provider("responses").with_renewal(Some(managed_fixture(refreshes.clone())));
    let (output, text, requests) = fixture.dispatch(&provider).await;
    assert_eq!(requests.len(), 1);
    assert_responses_request(&requests[0]);
    assert_eq!(requests[0].authorization.as_deref(), Some("Bearer fixture-rejected-oauth-access"));
    assert_eq!(refreshes.load(Ordering::SeqCst), 0, "no rejected-credential recovery");
    assert!(text.is_empty());
    let error = output.err().expect("original rejection, not credential renewal");
    assert_original_turn_limit(&provider, &error, FailureKind::Authentication, message);
}

#[tokio::test]
async fn turn_limit_sync_genuine_unsupported_model_still_corrects_the_protocol() {
    let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{
        "code":"unsupported_model","message":"use chat"
    }}), false, false).await;
    let provider = fixture.provider("responses");
    let (output, text, requests) = fixture.dispatch(&provider).await;
    assert_eq!(requests.len(), 3, "stale Responses POST, catalog GET, corrected chat POST");
    assert_responses_request(&requests[0]);
    assert_eq!(requests[1].method, Method::GET);
    assert_eq!(requests[1].path, CATALOG_PATH);
    assert!(requests[1].body.is_empty(), "the catalog is a bodyless GET");
    assert_chat_request(&requests[2]);
    assert_eq!(text, "Hello");
    let output = output.expect("legitimate unsupported-model correction remains available");
    assert!(output.replay_route.is_some());
    assert!(output.continuation.is_none());
}

#[tokio::test]
async fn turn_limit_sync_ordinary_transient_retains_one_same_wire_retry() {
    for succeeds in [false, true] {
        let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{
            "type":"api_error","message":"upstream temporarily unavailable"
        }}), succeeds, false).await;
        let provider = fixture.provider("responses");
        let (output, text, requests) = fixture.dispatch(&provider).await;
        assert_eq!(requests.len(), 2, "one ordinary transient retry, never catalog correction");
        for request in &requests { assert_responses_request(request); }
        assert_eq!(requests[0].body, requests[1].body, "ordinary retry keeps the original wire bytes");
        if succeeds {
            output.expect("an ordinary transient can recover");
            assert_eq!(text, "Hi");
        } else {
            let error = output.err().expect("ordinary retry is still bounded");
            let failure = error.downcast_ref::<ProviderFailure>().unwrap();
            assert_eq!(failure.kind, FailureKind::Transient);
            assert!(!failure.turn_limit);
            assert!(!failure.committed);
            assert!(!is_response_turn_limit(&provider, &error));
            assert!(text.is_empty());
        }
    }
}

#[tokio::test]
async fn turn_limit_sync_other_protocol_keeps_its_existing_transient_handling() {
    let fixture = Fixture::start(CHAT_PATH, json!({"error":{
        "type":"api_error","message":TURN_MESSAGES[2]
    }}), true, false).await;
    let provider = fixture.provider("chat-completions");
    let (output, text, requests) = fixture.dispatch(&provider).await;
    assert_eq!(requests.len(), 2, "the new interception fence is Responses-only");
    for request in &requests { assert_chat_request(request); }
    assert_eq!(requests[0].body, requests[1].body);
    output.expect("other-protocol retry behavior remains unchanged");
    assert_eq!(text, "Hello");
}
