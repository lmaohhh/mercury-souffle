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

#[tokio::test]
async fn turn_limit_sync_commandcode_special_errors_preserve_limit_class_and_advice() {
    for (code, kind, advice) in [
        ("cmd_zdr_no_providers", FailureKind::Rejection, "Turn off ZDR for this model or pick another model."),
        ("upgrade_required", FailureKind::Quota, "Add credits to your plan"),
    ] {
        let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{
            "code":code, "message":TURN_MESSAGES[3]
        }}), false, false).await;
        let provider = fixture.provider("responses");
        let (result, text, requests) = fixture.dispatch(&provider).await;
        assert_eq!(requests.len(), 1, "special failure must not start discovery");
        assert_responses_request(&requests[0]);
        assert!(text.is_empty());
        let error = result.err().expect("special rejection");
        let failure = error.downcast_ref::<ProviderFailure>().unwrap();
        assert_eq!(failure.status, Some(StatusCode::BAD_REQUEST));
        assert_eq!(failure.kind, kind);
        assert!(failure.turn_limit && !failure.committed);
        assert!(failure.message.contains(advice));
        if kind == FailureKind::Rejection {
            assert!(failure.message.contains(TURN_MESSAGES[3]));
            assert!(failure.message.contains("https://commandcode.ai/docs/resources/zdr"));
        }
        assert!(provider.options().zdr);
        assert_eq!(failure.cooldown_route, Some(provider.cooldown_identity()));
        assert!(is_response_turn_limit(&provider, &error));
    }
}

#[tokio::test]
async fn turn_limit_sync_overlapping_size_code_cannot_reenter_through_overflow() {
    let fixture = Fixture::start(RESPONSES_PATH, json!({"error":{
        "code":"request_too_large", "message":TURN_MESSAGES[2]
    }}), false, false).await;
    let provider = fixture.provider("responses");
    let (reply, text, requests) = fixture.dispatch(&provider).await;
    assert_eq!(requests.len(), 1);
    assert_responses_request(&requests[0]);
    assert!(text.is_empty());
    let error = reply.err().expect("overlapping rejection");
    let detail = format!("request_too_large: {}", TURN_MESSAGES[2]);
    assert_original_turn_limit(&provider, &error, FailureKind::BodyTooLarge, &detail);
    assert!(crate::context::is_overflow(&error));
    let admit = |streamed, delivered, tried, cancelled, retried| {
        crate::should_retry_context_error(&provider, &error, streamed, delivered, tried, cancelled, retried)
    };
    assert!(admit(false, false, false, false, false));
    assert!(admit(false, false, false, false, true), "independent of an ordinary round retry");
    assert!(!admit(false, true, false, false, false), "text in a previous tool round");
    assert!(!admit(false, false, true, false, false), "new round, same user turn");
    assert!(!admit(false, false, false, true, false));
    assert!(!admit(true, false, false, false, false));
}

#[tokio::test]
async fn turn_limit_sync_ordinary_size_and_direct_chat_keep_round_scoped_admission() {
    for (path, protocol, reason) in [
        (RESPONSES_PATH, "responses", "request exceeds the byte limit"),
        (CHAT_PATH, "chat-completions", TURN_MESSAGES[2]),
    ] {
        let fixture = Fixture::start(path, json!({"error":{
            "code":"request_too_large", "message":reason
        }}), false, false).await;
        let provider = fixture.provider(protocol);
        let (reply, text, requests) = fixture.dispatch(&provider).await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, path);
        assert!(text.is_empty());
        let error = reply.err().unwrap();
        assert!(!is_response_turn_limit(&provider, &error));
        assert_eq!(is_byte_cap(&error), Some(true));
        assert!(crate::should_retry_context_error(&provider, &error, false, true, true, false, false));
        assert!(!crate::should_retry_context_error(&provider, &error, false, false, false, false, true));
    }
}

// Use a real replaying Attempt. The subscription-shaped owner never performs I/O:
// only the independent loopback fixture below can supply an HTTP response.
fn checkpoint_owner() -> Provider {
    let account = crate::accounts::provider("openai-codex").unwrap();
    let original = Config {
        base_url: account.base_url.into(),
        model: account.default_model.into(),
        ..Default::default()
    };
    let mut owner = Provider::new(Config {
        api_key: "checkpoint-fixture".into(),
        ..original.clone()
    }).unwrap();
    owner.unresolved = Some(original);
    owner.renew = Some(Arc::new(|| panic!("no account access in this fixture")));
    owner.keys.get_mut().unwrap().grant = Some("checkpoint-grant".into());
    owner.configure_compaction(true, 96_000);
    owner
}

#[tokio::test]
async fn turn_limit_sync_active_checkpoint_rejection_yields_only_to_exact_limit() {
    let peer = Fixture::start(RESPONSES_PATH, json!({"error":{
        "code":"unsupported_context_management", "message":TURN_MESSAGES[3]
    }}), false, false).await;
    let (reply, text, requests) = peer.dispatch(&peer.provider("responses")).await;
    assert_eq!(requests.len(), 1);
    assert!(text.is_empty());
    let mut failure = reply.err().unwrap().downcast::<ProviderFailure>().unwrap();
    assert!(failure.turn_limit);
    let owner = checkpoint_owner();
    let mut body = json!({"model":owner.config().model,"store":false,"input":[
        {"type":"message","role":"user","content":"covered"},
        {"type":"compaction","id":"cp_123","encrypted_content":"fixture"},
        {"type":"message","role":"user","content":"pending"}
    ]});
    let format = RequestFormat::Stream {
        keep_items: true, timeout: None, cache_refresh: false, checkpoint_required: true, allow_retries: true,
    };
    let scope = owner.continuation_route().unwrap();
    let mut attempt = owner.prepare_request_checkpoint(&mut body, Some(&scope), format).unwrap();
    let mut credential = RequestCredential::borrowed("checkpoint-fixture".into());
    credential.grant = Some("checkpoint-grant".into());
    let wire = owner.prepare_request_wire(&mut body, &mut attempt, Some(&scope), &scope, &credential).unwrap();
    assert_eq!(wire["input"][0]["type"], "compaction");
    assert_eq!(wire["context_management"][0]["compact_threshold"], 87_808);
    let active = attempt.as_ref().unwrap();
    assert!(active.required());
    assert_eq!(active.check_rejection(&failure), Err(RefitRequired::Rejected), "real competing signal");
    let mut transient = false;
    let mut reasoning = false;
    let result = owner.recover_request_failure(
        &mut body, &mut attempt, &mut credential, &mut failure, &mut transient, &mut reasoning, format,
    ).await;
    assert!(!result.unwrap(), "return the HTTP failure, not a refit or an in-place retry");
    assert!(!transient && !reasoning && attempt.is_some());
    failure.turn_limit = false;
    let ordinary = owner.recover_request_failure(
        &mut body, &mut attempt, &mut credential, &mut failure, &mut transient, &mut reasoning, format,
    ).await;
    assert_eq!(RefitRequired::pending(&ordinary, false, false), Some(RefitRequired::Rejected));
}

const GPT: &str = "gpt-6-luna";
const ALTERNATE: &str = "alternate-model";
const QUESTION: &str = "What was the earlier decision?";
const SUMMARY_FRAME: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Decision: blue.\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":51,\"output_tokens\":7}}}\n\n",
);

enum Reply {
    Bad(Value),
    Models,
    Events(&'static str),
}

impl Reply {
    fn respond(self) -> Response {
        match self {
            Self::Bad(error) => (StatusCode::BAD_REQUEST, Json(error)).into_response(),
            Self::Models => Json(json!({"data":[
                {"id":MODEL,"supported_endpoints":["/chat/completions"]},
                {"id":GPT,"supported_endpoints":["/chat/completions","/responses"]},
                {"id":ALTERNATE,"supported_endpoints":["/responses"]}
            ]})).into_response(),
            Self::Events(data) => sse(data),
        }
    }
}

fn wrong_wire() -> Reply {
    Reply::Bad(json!({"error":{"code":"unsupported_model","message":"wrong endpoint"}}))
}

fn exact_limit() -> Reply {
    Reply::Bad(json!({"error":{"message":TURN_MESSAGES[2]}}))
}

fn transient(message: &str) -> Reply {
    Reply::Bad(json!({"error":{"type":"api_error","message":message}}))
}

impl Fixture {
    // Record before replying, including unexpected requests. A wrong verb, missing
    // ZDR header or a send beyond the script cannot produce a successful answer.
    async fn scripted(replies: Vec<Reply>) -> Self {
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = requests.clone();
        let replies = Arc::new(std::sync::Mutex::new(replies.into_iter()));
        let router = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let captured = captured.clone();
            let replies = replies.clone();
            async move {
                let valid = if uri.path() == CATALOG_PATH {
                    method == Method::GET && body.is_empty()
                } else {
                    method == Method::POST && headers.get("x-cmd-zdr").is_some_and(|v| v == "1")
                };
                captured.lock().unwrap().push(WireRequest {
                    method, path: uri.to_string(), body: body.to_vec(),
                    authorization: headers.get("authorization").map(|value| value.to_str().unwrap().to_owned()),
                });
                if !valid {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let reply = replies.lock().unwrap().next();
                reply.map(Reply::respond).unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
            }
        });
        let (base, server) = serve(router).await;
        Self { base, requests, server }
    }

    fn stale_chat(&self) -> Provider {
        let saved = self.provider("chat-completions");
        Provider::new_with_options(Config {
            model: GPT.into(), ..saved.config().clone()
        }, saved.options().clone()).unwrap()
    }

    fn traffic(&self, paths: &[&str], bearer: &str) -> Vec<Value> {
        let requests = self.requests.lock().unwrap();
        let actual: Vec<_> = requests.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(actual.as_slice(), paths, "all physical requests, in order");
        requests.iter().map(|r| {
            if r.path == CATALOG_PATH {
                assert_eq!(r.method, Method::GET);
                assert!(r.body.is_empty());
                Value::Null
            } else {
                assert_eq!(r.method, Method::POST);
                assert!(r.authorization.as_deref() == Some(bearer), "wrong inference credential");
                serde_json::from_slice::<Value>(&r.body).unwrap()
            }
        }).collect()
    }
}

#[tokio::test]
async fn turn_limit_sync_committed_sse_cannot_start_catalog_correction() {
    let fixture = Fixture::scripted(vec![Reply::Events(concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"A\"}\n\n",
        "data: {\"type\":\"error\",\"status\":400,\"error\":{\"code\":\"unsupported_model\",\"message\":\"use chat\"}}\n\n",
    )), Reply::Models, Reply::Events(OPENAI_TEXT)]).await;
    let provider = fixture.provider("responses");
    let (reply, text, requests) = fixture.dispatch(&provider).await;
    assert_eq!(text, "A");
    assert_eq!(requests.len(), 1);
    assert_responses_request(&requests[0]);
    let error = reply.err().expect("the original stream error");
    let failure = error.downcast_ref::<ProviderFailure>().unwrap();
    assert_eq!(failure.status, Some(StatusCode::BAD_REQUEST));
    assert_eq!(failure.kind, FailureKind::Rejection);
    assert!(failure.committed && !failure.turn_limit);
    assert!(!provider.unsupported_model(&error));
    assert!(!can_fallback(&error));
    assert!(!is_response_turn_limit(&provider, &error));
}

#[tokio::test]
async fn turn_limit_sync_corrected_limit_identifies_the_failing_wire_and_credential() {
    for responses in [false, true] {
        let fixture = Fixture::scripted(vec![wrong_wire(), Reply::Models, exact_limit()]).await;
        let saved = if responses { fixture.stale_chat() } else { fixture.provider("responses") };
        let refreshes = Arc::new(AtomicUsize::new(0));
        let saved = saved.with_renewal(Some(managed_fixture(refreshes.clone())));
        let (reply, text, _) = fixture.dispatch(&saved).await;
        let (first, second) = if responses { (CHAT_PATH, RESPONSES_PATH) } else { (RESPONSES_PATH, CHAT_PATH) };
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        assert!(text.is_empty());
        let error = reply.err().expect("corrected wire rejected");
        let failure = error.downcast_ref::<ProviderFailure>().unwrap();
        assert!(failure.turn_limit && !failure.committed);
        assert_eq!(failure.kind, FailureKind::Rejection);
        assert_eq!(failure.status, Some(StatusCode::BAD_REQUEST));
        assert_eq!(failure.message, format!("Provider HTTP 400 Bad Request — {}", TURN_MESSAGES[2]));
        assert_ne!(failure.cooldown_route.unwrap(), saved.cooldown_identity());
        assert_eq!(is_response_turn_limit(&saved, &error), responses);
        assert_eq!(crate::should_retry_context_error(&saved, &error, false, false, false, false, false), responses);
        fixture.traffic(&[first, CATALOG_PATH, second], "Bearer fixture-rejected-oauth-access");
    }
}

#[tokio::test]
async fn turn_limit_sync_precommit_sse_still_allows_genuine_protocol_correction() {
    let fixture = Fixture::scripted(vec![Reply::Events(
        "data: {\"type\":\"error\",\"status\":400,\"error\":{\"code\":\"unsupported_model\",\"message\":\"use chat\"}}\n\n",
    ), Reply::Models, Reply::Events(OPENAI_TEXT)]).await;
    let (reply, text, _) = fixture.dispatch(&fixture.provider("responses")).await;
    assert!(reply.unwrap().replay_route.is_some());
    assert_eq!(text, "Hello");
    fixture.traffic(&[RESPONSES_PATH, CATALOG_PATH, CHAT_PATH], "Bearer cc-fixture-key");
}

// Drive the private turn boundary, not a copy of its selection predicates. A
// small settled prefix is enough for recovery and stays below catalog sizing.
async fn engine_reply(saved: Provider, fallback: bool) -> History {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path();
    let alternatives = if fallback {
        json!([{"provider":"chat","model":ALTERNATE}])
    } else {
        json!([])
    };
    crate::settings::ProfileSettings::update(root, json!({
        "fallback_providers":alternatives,
        "memory_provider":"off", "memory_enabled":false, "user_profile_enabled":false,
        "memory_tool":false, "subscription_compaction":false,
        "compression":{"enabled":true,"prepare_ahead":false,"lean_tail":true,
            "idle_compact_after_seconds":0,"rolling_summary":false}
    }).as_object().unwrap()).unwrap();
    let mut session = crate::Session::open_text_only(&root.join("sessions/repair"), Some(root), root).unwrap();
    let seed = crate::Turn {
        prompt: format!("Remember the decision. {}", "x".repeat(4096)),
        model: saved.config().model.clone(),
        status: Status::Complete,
        entries: vec![Entry::Assistant {
            text: "We chose blue.".into(), calls: Vec::new(), continuation: None,
        }],
        context: String::new(), attachments: Vec::new(), guards: Default::default(), message_times: Vec::new(),
    };
    session.record_turn(seed.clone()).unwrap();
    let mut options = saved.options().clone();
    options.max_output_tokens = Some(733);
    let (tx, _rx) = async_channel::unbounded();
    let turn = session.execute(
        saved.config().clone(), options, QUESTION.into(), vec![], tx, crate::CancellationToken::new(),
        true, crate::TurnControls::default(),
    );
    tokio::time::timeout(Duration::from_secs(20), turn).await.expect("bounded local turn").unwrap();
    let history = session.history();
    assert_eq!(history.turns.len(), 2);
    assert_eq!(history.turns[0], seed);
    assert_eq!(history.turns[1].prompt, QUESTION);
    history.clone()
}

fn assert_turn_failed(history: &History, reason: &str) {
    assert!(matches!(&history.turns[1].status, Status::Failed(detail) if detail.contains("Provider HTTP 400") && detail.contains(reason)));
    assert!(matches!(history.turns[1].entries.as_slice(),
        [Entry::Assistant {text, calls, ..}] if text.is_empty() && calls.is_empty()));
}

fn assert_turn_answer(history: &History, answer: &str) {
    assert_eq!(history.turns[1].status, Status::Complete);
    assert!(matches!(history.turns[1].entries.as_slice(),
        [Entry::Assistant {text, calls, ..}] if text == answer && calls.is_empty()));
}

fn assert_compacted(history: &History, rejected: &Value, summary: &Value, retry: &Value) {
    let saved = history.active_summary().unwrap();
    assert_eq!((saved.through, saved.compressions, saved.text.as_str()), (1, 1, "Decision: blue."));
    assert!(summary["instructions"].as_str().unwrap().starts_with("You compress"));
    assert!(summary["input"].to_string().contains("We chose blue."));
    assert!(!summary["input"].to_string().contains(QUESTION));
    assert!(summary.get("tools").is_none());
    assert_eq!(rejected["input"].as_array().unwrap().len(), 3);
    assert_eq!(rejected["input"][1]["role"], "assistant");
    assert_eq!(retry["input"].as_array().unwrap().len(), 2);
    assert_eq!(retry["input"][0]["role"], "user");
    assert!(retry["input"][0].to_string().contains("Decision: blue."));
    assert_eq!(retry["input"][1], rejected["input"][2]);
    assert_eq!(retry["input"][1]["content"][0]["text"], QUESTION);
    assert_eq!(retry["include"], json!(["reasoning.encrypted_content"]));
    assert!(retry.get("previous_response_id").is_none());
}

#[tokio::test]
async fn turn_limit_sync_corrected_chat_limit_does_not_compact_saved_responses() {
    for refusal in [exact_limit(), Reply::Bad(json!({"error":{
        "message":TURN_MESSAGES[2],"code":"request_too_large"
    }}))] {
        let fixture = Fixture::scripted(vec![wrong_wire(), Reply::Models, refusal]).await;
        let history = engine_reply(fixture.provider("responses"), false).await;
        let bodies = fixture.traffic(&[RESPONSES_PATH, CATALOG_PATH, CHAT_PATH], "Bearer cc-fixture-key");
        assert_eq!(bodies[0]["max_output_tokens"], 733);
        assert_eq!(bodies[2]["max_tokens"], 733);
        assert_eq!(bodies[2]["model"], MODEL);
        assert!(bodies[2]["messages"].to_string().contains(QUESTION));
        assert!(history.active_summary().is_none());
        assert_turn_failed(&history, TURN_MESSAGES[2]);
    }
}

#[tokio::test]
async fn turn_limit_sync_corrected_responses_runs_summary_and_retry_on_that_wire() {
    let fixture = Fixture::scripted(vec![
        wrong_wire(), Reply::Models, exact_limit(), Reply::Events(SUMMARY_FRAME), Reply::Events(RESPONSES_TEXT),
    ]).await;
    let history = engine_reply(fixture.stale_chat(), false).await;
    let bodies = fixture.traffic(&[CHAT_PATH, CATALOG_PATH, RESPONSES_PATH, RESPONSES_PATH, RESPONSES_PATH],
        "Bearer cc-fixture-key");
    assert_eq!(bodies[0]["model"], GPT);
    assert_eq!(bodies[0]["max_tokens"], 733);
    assert!(bodies[0]["messages"].to_string().contains(QUESTION));
    for body in &bodies[2..] {
        assert_eq!(body["model"], GPT);
        assert_eq!(body["max_output_tokens"], 733);
        assert!(body.get("messages").is_none());
    }
    assert_compacted(&history, &bodies[2], &bodies[3], &bodies[4]);
    assert_turn_answer(&history, "Hi");
}

#[tokio::test]
async fn turn_limit_sync_compacted_correction_does_not_discover_again() {
    let fixture = Fixture::scripted(vec![
        wrong_wire(), Reply::Models, exact_limit(), Reply::Events(SUMMARY_FRAME), wrong_wire(),
        Reply::Models,
    ]).await;
    let history = engine_reply(fixture.stale_chat(), false).await;
    let bodies = fixture.traffic(&[CHAT_PATH, CATALOG_PATH, RESPONSES_PATH, RESPONSES_PATH, RESPONSES_PATH],
        "Bearer cc-fixture-key");
    assert_compacted(&history, &bodies[2], &bodies[3], &bodies[4]);
    assert_turn_failed(&history, "unsupported_model");
}

#[tokio::test]
async fn turn_limit_sync_repeated_transient_limit_is_terminal_before_fallback() {
    let fixture = Fixture::scripted(vec![
        transient(TURN_MESSAGES[2]), Reply::Events(SUMMARY_FRAME), transient(TURN_MESSAGES[2]),
        Reply::Models, Reply::Events(RESPONSES_TEXT),
    ]).await;
    let history = engine_reply(fixture.provider("responses"), true).await;
    let bodies = fixture.traffic(&[RESPONSES_PATH, RESPONSES_PATH, RESPONSES_PATH], "Bearer cc-fixture-key");
    assert!(bodies.iter().all(|body| body["model"] == MODEL));
    assert_compacted(&history, &bodies[0], &bodies[1], &bodies[2]);
    assert_turn_failed(&history, TURN_MESSAGES[2]);
    assert_eq!(history.turns[1].model, MODEL);
}

#[tokio::test]
async fn turn_limit_sync_non_limit_transient_still_reaches_configured_alternate() {
    let fixture = Fixture::scripted(vec![
        transient("try later"), transient("try later"), Reply::Models, Reply::Events(RESPONSES_TEXT),
    ]).await;
    let history = engine_reply(fixture.provider("responses"), true).await;
    let bodies = fixture.traffic(&[RESPONSES_PATH, RESPONSES_PATH, CATALOG_PATH, RESPONSES_PATH],
        "Bearer cc-fixture-key");
    assert_eq!(bodies[0]["model"], MODEL);
    assert_eq!(bodies[0], bodies[1]);
    assert_eq!(bodies[3]["model"], ALTERNATE);
    assert!(bodies[3]["input"].to_string().contains(QUESTION));
    assert!(history.active_summary().is_none());
    assert_eq!(history.turns[1].model, ALTERNATE);
    assert_turn_answer(&history, "Hi");
}
