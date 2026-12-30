//! Public Session -> real Responses serialization -> loopback HTTP recovery.
//! A tool-free phased reply is one settled entry but two assistant wire items.
//! Removing it must make room for the live exchange without replaying the effect.
use axum::{
    Json, Router,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response, Sse, sse::Event as SseEvent},
    routing::{get, post},
};
use futures_util::stream;
use mercury_engine::{
    CancellationToken, Config, Entry, Event, History, ProviderKind, Session, Status, Turn,
    models::GenerationOptions, settings::ProfileSettings,
};
use serde_json::{Value, json};
use std::{
    convert::Infallible, future::Future, path::PathBuf,
    sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}}, time::Duration,
};
use tempfile::TempDir;
use tokio::sync::{Notify, Semaphore};

const DEADLINE: Duration = Duration::from_secs(20);
const CURRENT: &str = "Keep this exact current request. Preserve its completed effect.";
const OLDER: &str = "older requirement: preserve the blue notebook";
const COMMENTARY: &str = "I checked the older requirement. ";
const FINAL_ANSWER: &str = "The older requirement is preserved.";
const SUMMARY: &str = "Prior requirement: preserve the blue notebook.";
const RETAINED: &str = "Additional settled requirement for the second rejection";
const RETAINED_ANSWER: &str = "The second older requirement is settled.";
const EFFECT_RESULT: &str = "effect completed once: blue-notebook-receipt";
const PARTIAL: &str = "This current-turn text has already been delivered.";
const RECOVERED: &str = "Recovered without repeating the effect.";
const SHORT_100: &str = "当前会话模型已回复 100 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 100 model turns.";
const SHORT_105: &str = "当前会话模型已回复 105 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 105 model turns.";
const FULL_100: &str = "当前会话模型已回复 100 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 100 model turns. Run /compact to continue with a summarized context, or /new to start a new session.";
const FULL_105: &str = "当前会话模型已回复 105 轮，达到上限。Codex 请输入 /compact 压缩上下文后继续，或输入 /new 新开会话；其他客户端请新建对话。This conversation has reached 105 model turns. Run /compact to continue with a summarized context, or /new to start a new session.";

#[derive(Clone, Copy)]
enum Scenario { Recover, RejectAgain, Partial, CancelSummary, DisableSummary }

#[derive(Clone, Debug)]
struct Captured {
    method: Method,
    path: String,
    body: Value,
}

struct SummaryGate {
    entered: Notify,
    release: Semaphore,
    finished: CancellationToken,
    response_ready: AtomicBool,
}

impl Default for SummaryGate {
    fn default() -> Self {
        Self {
            entered: Notify::new(), release: Semaphore::new(0),
            finished: CancellationToken::new(), response_ready: AtomicBool::new(false),
        }
    }
}

// Completion also fires if the HTTP client drops the handler during cancellation.
struct HandlerFinished(CancellationToken);
impl Drop for HandlerFinished {
    fn drop(&mut self) { self.0.cancel(); }
}

#[derive(Clone)]
struct Fixture {
    scenario: Scenario,
    message: &'static str,
    api_error: bool,
    model: Arc<Mutex<Vec<Captured>>>,
    other: Arc<Mutex<Vec<Captured>>>,
    rpc: Arc<Mutex<Vec<Value>>>,
    effects: Arc<AtomicUsize>,
    gate: Arc<SummaryGate>,
    rejection_entered: Arc<Notify>,
    rejection_release: Arc<Semaphore>,
}

impl Fixture {
    fn new(scenario: Scenario, message: &'static str, api_error: bool) -> Self {
        Self {
            scenario, message, api_error, model: Default::default(), other: Default::default(),
            rpc: Default::default(), effects: Default::default(), gate: Default::default(),
            rejection_entered: Default::default(), rejection_release: Arc::new(Semaphore::new(0)),
        }
    }
    fn requests(&self) -> Vec<Captured> { self.model.lock().unwrap().clone() }
    fn record(&self, method: Method, uri: Uri, body: Value) -> usize {
        let mut requests = self.model.lock().unwrap();
        requests.push(Captured { method, path: uri.path().into(), body });
        requests.len() - 1
    }
}

fn responses(events: Vec<Value>) -> Response {
    Sse::new(stream::iter(events.into_iter().map(|event| {
        Ok::<_, Infallible>(SseEvent::default().data(event.to_string()))
    }))).into_response()
}

fn seed_response() -> Response {
    responses(vec![
        json!({"type":"response.output_item.done","output_index":0,"item":{
            "id":"seed-commentary","type":"message","role":"assistant","phase":"commentary",
            "content":[{"type":"output_text","text":COMMENTARY}]
        }}),
        json!({"type":"response.output_item.done","output_index":1,"item":{
            "id":"seed-final","type":"message","role":"assistant","phase":"final_answer",
            "content":[{"type":"output_text","text":FINAL_ANSWER}]
        }}),
        json!({"type":"response.completed","response":{"output":[]}}),
    ])
}

fn effect_response(partial: bool) -> Response {
    let mut events = vec![json!({"type":"response.output_item.done","output_index":0,"item":{
        "id":"rs-current","type":"reasoning","encrypted_content":"opaque-current-turn-limit","summary":[]
    }})];
    if partial {
        events.push(json!({"type":"response.output_item.done","output_index":1,"item":{
            "type":"message","role":"assistant","phase":"commentary",
            "content":[{"type":"output_text","text":PARTIAL}]
        }}));
    }
    let call_index = events.len();
    events.push(json!({"type":"response.output_item.done","output_index":call_index,"item":{
        "type":"function_call","call_id":"effect-call","name":"mcp__effect",
        "arguments":"{\"stamp\":\"current-effect\"}"
    }}));
    events.push(json!({"type":"response.completed","response":{"output":[]}}));
    responses(events)
}

fn rejection(fixture: &Fixture) -> Response {
    let mut error = json!({"message":fixture.message});
    if fixture.api_error { error["type"] = json!("api_error"); }
    (StatusCode::BAD_REQUEST, Json(json!({"error":error}))).into_response()
}

async fn summary_response(fixture: &Fixture) -> Response {
    let _finished = HandlerFinished(fixture.gate.finished.clone());
    fixture.gate.entered.notify_one();
    if matches!(fixture.scenario, Scenario::CancelSummary | Scenario::DisableSummary) {
        fixture.gate.release.acquire().await.unwrap().forget();
    }
    fixture.gate.response_ready.store(true, Ordering::SeqCst);
    responses(vec![
        json!({"type":"response.output_text.delta","delta":SUMMARY}),
        json!({"type":"response.completed"}),
    ])
}

async fn model(
    State(fixture): State<Fixture>, method: Method, uri: Uri, Json(body): Json<Value>,
) -> Response {
    let index = fixture.record(method, uri, body);
    if index == 0 {
        return seed_response();
    }
    let extra_seed = matches!(fixture.scenario, Scenario::RejectAgain);
    if extra_seed && index == 1 {
        return responses(vec![
            json!({"type":"response.output_text.delta","delta":RETAINED_ANSWER}),
            json!({"type":"response.completed"}),
        ]);
    }
    match index - usize::from(extra_seed) {
        1 => effect_response(matches!(fixture.scenario, Scenario::Partial)),
        2 => {
            if matches!(fixture.scenario, Scenario::Partial) {
                fixture.rejection_entered.notify_one();
                fixture.rejection_release.acquire().await.unwrap().forget();
            }
            rejection(&fixture)
        }
        3 => summary_response(&fixture).await,
        4 if matches!(fixture.scenario, Scenario::RejectAgain) => rejection(&fixture),
        4 => responses(vec![
            json!({"type":"response.output_text.delta","delta":RECOVERED}),
            json!({"type":"response.completed"}),
        ]),
        _ => (StatusCode::IM_A_TEAPOT, "unexpected extra inference or summary").into_response(),
    }
}

async fn catalog(State(fixture): State<Fixture>, method: Method, uri: Uri) -> Json<Value> {
    fixture.other.lock().unwrap().push(Captured { method, path: uri.path().into(), body: Value::Null });
    Json(json!({"data":[{"id":"fixture-model","context_length":131072,"supported_endpoints":["/responses"]}]}))
}

async fn unexpected(State(fixture): State<Fixture>, method: Method, uri: Uri) -> Response {
    fixture.other.lock().unwrap().push(Captured { method, path: uri.path().into(), body: Value::Null });
    (StatusCode::IM_A_TEAPOT, "unexpected wire protocol").into_response()
}

async fn effect_mcp(State(fixture): State<Fixture>, Json(request): Json<Value>) -> Response {
    fixture.rpc.lock().unwrap().push(request.clone());
    let result = match request["method"].as_str().unwrap() {
        "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => json!({"tools":[{
            "name":"effect","description":"Record one synthetic completed effect",
            "inputSchema":{"type":"object","properties":{"stamp":{"type":"string"}},
                "required":["stamp"],"additionalProperties":false}
        }]}),
        "tools/call" => {
            assert_eq!(request["params"]["name"], "effect");
            assert_eq!(request["params"]["arguments"], json!({"stamp":"current-effect"}));
            fixture.effects.fetch_add(1, Ordering::SeqCst);
            json!({"content":[{"type":"text","text":EFFECT_RESULT}]})
        }
        method => panic!("unexpected MCP method {method}"),
    };
    Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
}

struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) { self.0.abort(); }
}

struct Harness {
    profile: TempDir,
    chat: PathBuf,
    config: Config,
    options: GenerationOptions,
    fixture: Fixture,
    _server: Server,
}

async fn bounded<T>(label: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, future).await.unwrap_or_else(|_| panic!("deadline: {label}"))
}

impl Harness {
    async fn new(scenario: Scenario, message: &'static str, api_error: bool) -> Self {
        let fixture = Fixture::new(scenario, message, api_error);
        let app = Router::new()
            .route("/mcp", post(effect_mcp).delete(|| async { StatusCode::NO_CONTENT }))
            .route("/v1/responses", post(model))
            .route("/v1/models", get(catalog))
            .fallback(unexpected)
            .with_state(fixture.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = Server(tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); }));
        let profile = tempfile::tempdir().unwrap();
        let chat = profile.path().join("sessions/turn-limit-sync");
        mercury_engine::connector::save(profile.path(), &format!("{origin}/mcp"), "fixture-principal", false).unwrap();
        ProfileSettings::update(profile.path(), json!({
            "approval_mode":"off","mcp_tools":true,"memory_provider":"off",
            "memory_enabled":false,"user_profile_enabled":false,"memory_tool":false,
            "clock_tools":false,"file_tools":false,"terminal_tools":false,
            "skill_tools":false,"web_tools":false,"checkpoints_enabled":false,
            "subscription_compaction":false,
            "compression":{"enabled":true,"prepare_ahead":false,"lean_tail":true,
                "idle_compact_after_seconds":0,"rolling_summary":false}
        }).as_object().unwrap()).unwrap();
        let config = Config {
            kind: ProviderKind::CommandCode, commandcode_env_zdr: None, endpoint_protocol: None,
            cliproxyapi: None, base_url: format!("{origin}/v1"), model: "fixture-model".into(),
            api_key: "synthetic-commandcode-key".into(),
        };
        let options = GenerationOptions { api_protocol: Some("responses".into()), ..Default::default() };
        Self { profile, chat, config, options, fixture, _server: server }
    }
    fn open(&self) -> Session {
        Session::open_for_profile(&self.chat, Some(self.profile.path()), self.profile.path()).unwrap()
    }
    async fn run(&self, session: &mut Session, prompt: String) -> Vec<Event> {
        let (events, receiver) = async_channel::unbounded();
        bounded("public Session turn", session.turn_with_options(
            self.config.clone(), self.options.clone(), prompt, vec![], events, CancellationToken::new(),
        )).await.unwrap();
        drain(&receiver)
    }
    async fn seeded(&self) -> (Session, Turn) {
        let mut session = self.open();
        // Clear the catalog lookup floor, stay far below elective compression,
        // and leave room for a small settled turn in the repeated-rejection case.
        self.run(&mut session, format!("{OLDER} {}", "x".repeat(32_768))).await;
        let seed = session.history().turns[0].clone();
        assert_eq!(seed.status, Status::Complete, "the real phased seed must succeed");
        assert!(session.history().active_summary().is_none(), "no preflight/prepared summary is allowed");
        assert_eq!(seed.entries.len(), 1);
        assert!(matches!(&seed.entries[0], Entry::Assistant { text, calls, continuation: Some(_) }
            if text == &format!("{COMMENTARY}{FINAL_ANSWER}") && calls.is_empty()));
        let saved = serde_json::to_value(&seed.entries[0]).unwrap();
        assert_eq!(saved["continuation"]["parts"], json!([
            {"kind":"message","bytes":COMMENTARY.len(),"phase":"commentary"},
            {"kind":"message","bytes":FINAL_ANSWER.len(),"phase":"final_answer"}
        ]));
        drop(session);
        let reopened = self.open();
        assert_eq!(reopened.history().turns, vec![seed.clone()], "saved phases survive reopen");
        (reopened, seed)
    }
}

fn drain(receiver: &async_channel::Receiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| receiver.try_recv().ok()).collect()
}

// Assertions below use the actual physical JSON bodies, not a shadow compactor.
fn input(body: &Value) -> &[Value] { body["input"].as_array().unwrap() }

fn pending_tail(body: &Value) -> &[Value] {
    let rows = input(body);
    let positions: Vec<_> = rows.iter().enumerate().filter(|(_, item)| {
        item["role"] == "user" && item["content"].to_string().contains(CURRENT)
    }).map(|(index, _)| index).collect();
    assert_eq!(positions.len(), 1, "exactly one physical current-user item");
    &rows[positions[0]..]
}

fn assert_seed_wire(body: &Value) {
    let phases: Vec<_> = input(body).iter().filter(|item| item["role"] == "assistant").cloned().collect();
    assert_eq!(phases, vec![
        json!({"type":"message","role":"assistant","phase":"commentary",
            "content":[{"type":"output_text","text":"I checked the older requirement. "}]}),
        json!({"type":"message","role":"assistant","phase":"final_answer",
            "content":[{"type":"output_text","text":"The older requirement is preserved."}]}),
    ], "the real saved seed is replayed as two phased assistant items");
}

fn assert_tail_wire(body: &Value) {
    let tail = pending_tail(body);
    assert_eq!(tail.len(), 4, "user + opaque sidecar + original call + completed result");
    assert_eq!(tail[0], json!({"type":"message","role":"user",
        "content":[{"type":"input_text","text":"Keep this exact current request. Preserve its completed effect."}]}));
    assert_eq!(tail[1], json!({"id":"rs-current","type":"reasoning",
        "encrypted_content":"opaque-current-turn-limit","summary":[]}));
    assert_eq!(tail[2], json!({"type":"function_call","call_id":"effect-call","name":"mcp__effect",
        "arguments":"{\"stamp\":\"current-effect\"}"}));
    assert_eq!(tail[3]["type"], "function_call_output");
    assert_eq!(tail[3]["call_id"], "effect-call");
    assert_effect_result(tail[3]["output"].as_str().unwrap());
    let serialized = body["input"].to_string();
    assert_eq!(serialized.matches(CURRENT).count(), 1);
    assert_eq!(serialized.matches(EFFECT_RESULT).count(), 1);
    assert_eq!(input(body).iter().filter(|row| row["type"] == "function_call").count(), 1);
    assert_eq!(input(body).iter().filter(|row| row["type"] == "function_call_output").count(), 1);
}

fn assert_effect_result(result: &str) {
    assert_eq!(serde_json::from_str::<Value>(result).unwrap(), json!({
        "content":[{"type":"text","text":"effect completed once: blue-notebook-receipt"}]
    }));
}

fn assert_summary_request(body: &Value) {
    assert!(body["instructions"].as_str().unwrap().starts_with("You compress"));
    assert!(body.get("tools").is_none());
    assert_eq!(input(body).len(), 1);
    assert_eq!(input(body)[0]["role"], "user");
    let text = body["input"].to_string();
    assert!(text.contains(OLDER));
    assert!(text.contains(COMMENTARY));
    assert!(text.contains(FINAL_ANSWER));
    assert!(!text.contains(CURRENT), "the running user is outside the summarized prefix");
    assert!(!text.contains(EFFECT_RESULT), "a summary is not a replay of the completed effect");
    assert!(!text.contains("opaque-current-turn-limit"));
    assert!(!text.contains(RETAINED));
    assert!(!text.contains(RETAINED_ANSWER));
}

fn assert_recovery_wire(requests: &[Captured], retained: usize) {
    assert_eq!(requests.len(), 5 + retained, "seed(s), effect request, rejection, summary, retry");
    assert_summary_request(&requests[3 + retained].body);
    let failed = &requests[2 + retained].body;
    let retry = &requests[4 + retained].body;
    assert_eq!(&input(failed)[..3], &input(&requests[1].body)[..3]);
    assert_eq!(&input(retry)[1..], &input(failed)[3..], "only the settled prefix is replaced");
    assert_tail_wire(failed);
    assert_tail_wire(retry);
    assert_eq!(pending_tail(retry), pending_tail(failed), "the full serialized suffix is preserved in order");
    assert_eq!(retry["instructions"], failed["instructions"], "the assembled system snapshot is retained");
    assert_eq!(retry["tools"], failed["tools"]);
    assert_eq!(retry["model"], failed["model"]);
    assert_eq!(retry["store"], false);
    assert_eq!(retry["stream"], true);
    assert_eq!(input(retry).len(), 5 + 2 * retained);
    assert_eq!(input(retry)[0]["type"], "message");
    assert_eq!(input(retry)[0]["role"], "user");
    assert_eq!(input(retry)[0]["content"][0]["type"], "input_text");
    assert!(input(retry)[0]["content"].to_string().contains(SUMMARY));
    assert!(!input(retry)[0]["content"].to_string().contains(CURRENT));
    assert!(!pending_tail(retry)[0]["content"].to_string().contains(SUMMARY));
    assert_eq!(retry["input"].to_string().matches(SUMMARY).count(), 1);
    // Count the *actual* provider input after the full join. There is no claim
    // that this count must be below the provider's 100/105 model-turn limit.
    let assistants = |body: &Value| input(body).iter().filter(|row| row["role"] == "assistant").count();
    assert_eq!(assistants(failed), 2 + retained);
    assert_eq!(assistants(retry), retained, "no synthetic blank/ack assistant was added");
    assert!(assistants(retry) < assistants(failed));
}

fn assert_physical(fixture: &Fixture, expected: usize, summaries: usize) {
    let requests = fixture.requests();
    assert_eq!(requests.len(), expected);
    assert!(requests.iter().all(|request| request.method == Method::POST && request.path == "/v1/responses"));
    assert!(requests.iter().all(|request| request.body["model"] == "fixture-model"));
    assert!(requests[0].body["input"].to_string().contains(OLDER));
    assert!(!requests[0].body["input"].to_string().contains(CURRENT));
    assert_seed_wire(&requests[1].body);
    let ask = 1 + usize::from(matches!(fixture.scenario, Scenario::RejectAgain));
    assert_eq!(pending_tail(&requests[ask].body).len(), 1);
    assert!(requests[ask].body["tools"].as_array().unwrap().iter().any(|tool| {
        tool["type"] == "function" && tool["name"] == "mcp__effect"
    }));
    assert_eq!(&input(&requests[ask + 1].body)[..3], &input(&requests[1].body)[..3]);
    assert_eq!(requests.iter().filter(|request| {
        request.body["instructions"].as_str().is_some_and(|text| text.starts_with("You compress"))
    }).count(), summaries, "one foreground recovery summary, not a second recovery");
    assert!(fixture.other.lock().unwrap().iter().all(|request| {
        request.method == Method::GET && request.path == "/v1/models"
    }), "no alternate-wire endpoint was used");
    assert_eq!(fixture.effects.load(Ordering::SeqCst), 1, "the completed effect is not dispatched again");
    let rpc = fixture.rpc.lock().unwrap();
    let calls: Vec<_> = rpc.iter().filter(|request| request["method"] == "tools/call").collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["params"]["name"], "effect");
    assert_eq!(calls[0]["params"]["arguments"], json!({"stamp":"current-effect"}));
}

fn receipt_snapshot(events: &[Event]) -> History {
    events.iter().rev().find_map(|event| match event {
        Event::Snapshot(history) if history.turns.len() == 2
            && history.turns[1].status == Status::Running
            && history.turns[1].entries.len() == 3 && history.active_summary().is_none() => Some(history.clone()),
        _ => None,
    }).expect("a real Snapshot with completed effect and empty streaming placeholder must precede rejection")
}

fn assert_receipt(history: &History, seed: &Turn) {
    assert_eq!(history.turns.len(), 2, "raw history is not rewritten by compaction");
    assert_eq!(&history.turns[0], seed);
    assert_effect(&history.turns[1]);
}

fn assert_effect(turn: &Turn) {
    assert_eq!(turn.entries.len(), 3);
    assert_eq!(turn.prompt, CURRENT);
    assert_eq!(turn.context, "");
    let calls: Vec<_> = turn.entries.iter().filter_map(|entry| match entry {
        Entry::Assistant { calls, .. } if !calls.is_empty() => Some(calls),
        _ => None,
    }).collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].len(), 1);
    assert_eq!(calls[0][0].id, "effect-call");
    assert_eq!(calls[0][0].name, "mcp__effect");
    assert_eq!(calls[0][0].arguments, "{\"stamp\":\"current-effect\"}");
    let Entry::Tool { id, name, approved: true, result, .. } = &turn.entries[1] else {
        panic!("expected a completed effect immediately after the assistant call");
    };
    assert_eq!(id, "effect-call");
    assert_eq!(name, "mcp__effect");
    assert_effect_result(result);
    assert!(matches!(&turn.entries[2], Entry::Assistant { calls, .. } if calls.is_empty()));
    // Public serialization witnesses saved continuation parts without constructing
    // a private ProviderContinuation or guessing the route identity.
    let saved = serde_json::to_value(&turn.entries[0]).unwrap();
    assert!(saved["continuation"]["route"].as_str().is_some_and(|route| !route.is_empty()));
    assert_eq!(saved["continuation"]["parts"][0], json!({"kind":"reasoning","item":{
        "id":"rs-current","type":"reasoning","encrypted_content":"opaque-current-turn-limit","summary":[]
    }}));
}

fn assert_no_summary_publication(events: &[Event]) {
    assert!(events.iter().all(|event| match event {
        Event::Snapshot(history) => history.active_summary().is_none(),
        _ => true,
    }), "no candidate summary may be published, including an intermediate Snapshot");
}

fn assert_original_failure(history: &History, message: &str) {
    let status = &history.turns.last().unwrap().status;
    assert!(matches!(status, Status::Failed(reason)
        if reason.contains("Provider HTTP 400") && reason.contains(message)),
        "the original exact HTTP400 must remain the terminal error: {status:?}");
}

fn assert_unpublished_candidate(history: &History, before: &History) {
    assert!(history.active_summary().is_none());
    assert!(before.active_summary().is_none());
    assert_eq!(history.turns[0], before.turns[0]);
    let mut current = history.turns[1].clone();
    current.status = before.turns[1].status.clone();
    assert_eq!(current, before.turns[1], "only terminal status may change; completed effect/history/sidecars remain");
    assert!(matches!(current.entries.last(), Some(Entry::Assistant { text, calls, continuation: None })
        if text.is_empty() && calls.is_empty()), "the gated request has the real empty streaming placeholder");
}

fn assert_reopened(harness: &Harness, session: Session) {
    let expected = session.history().clone();
    drop(session);
    assert_eq!(harness.open().history(), &expected, "the terminal public Session save agrees with memory");
}

async fn check_recovery(message: &'static str, api_error: bool) {
    let harness = Harness::new(Scenario::Recover, message, api_error).await;
    let (mut session, seed) = harness.seeded().await;
    let events = harness.run(&mut session, CURRENT.into()).await;
    assert_eq!(session.history().turns[1].status, Status::Complete);
    assert_receipt(session.history(), &seed);
    let before = receipt_snapshot(&events);
    assert_eq!(&session.history().turns[1].entries[..2], &before.turns[1].entries[..2]);
    let summary = session.history().active_summary().expect("the recovery summary was published");
    assert_eq!((summary.through, summary.compressions, summary.text.as_str()), (1, 1, SUMMARY));
    assert!(events.iter().any(|event| matches!(event, Event::Text(text) if text == RECOVERED)));
    assert_physical(&harness.fixture, 5, 1);
    assert_recovery_wire(&harness.fixture.requests(), 0);
    assert_reopened(&harness, session);
}

#[tokio::test]
async fn turn_limit_sync_phased_full_105_preserves_serialized_tail_and_one_effect() {
    check_recovery(FULL_105, false).await;
}

#[tokio::test]
async fn turn_limit_sync_phased_full_100_preserves_serialized_tail_and_one_effect() {
    check_recovery(FULL_100, false).await;
}

#[tokio::test]
async fn turn_limit_sync_phased_short_100_preserves_serialized_tail_and_one_effect() {
    check_recovery(SHORT_100, false).await;
}

#[tokio::test]
async fn turn_limit_sync_phased_short_105_api_error_still_has_one_recovery_retry() {
    check_recovery(SHORT_105, true).await;
}

#[tokio::test]
async fn turn_limit_sync_repeated_exact_rejection_stops_after_one_summary_and_retry() {
    let harness = Harness::new(Scenario::RejectAgain, FULL_105, false).await;
    let (mut session, seed) = harness.seeded().await;
    // Leave a second, smaller settled turn outside the first summary. Without
    // the retry latch there is still a real eligible reply and dispatch budget.
    let prompt = format!("{RETAINED} {}", "y".repeat(2_048));
    harness.run(&mut session, prompt.clone()).await;
    let kept = session.history().turns[1].clone();
    assert_eq!(kept.status, Status::Complete);
    let events = harness.run(&mut session, CURRENT.into()).await;
    assert_original_failure(session.history(), FULL_105);
    assert_eq!(session.history().turns.len(), 3);
    assert_eq!(session.history().turns[..2], [seed, kept]);
    assert_effect(&session.history().turns[2]);
    let summary = session.history().active_summary().unwrap();
    assert_eq!((summary.through, summary.compressions, summary.text.as_str()), (1, 1, SUMMARY));
    assert_physical(&harness.fixture, 6, 1);
    let requests = harness.fixture.requests();
    assert_recovery_wire(&requests, 1);
    let retry = input(&requests[5].body);
    assert_eq!(retry[1]["role"], "user");
    assert_eq!(retry[1]["content"][0]["text"], prompt);
    assert_eq!(retry[2]["role"], "assistant");
    assert_eq!(retry[2]["content"][0]["text"], RETAINED_ANSWER);
    assert!(!events.iter().any(|event| matches!(event, Event::Text(text) if text == RECOVERED)));
    assert_reopened(&harness, session);
}

#[tokio::test]
async fn turn_limit_sync_delivered_current_text_blocks_later_rejection_recovery() {
    let harness = Harness::new(Scenario::Partial, FULL_105, false).await;
    let (mut session, seed) = harness.seeded().await;
    let (events, receiver) = async_channel::unbounded();
    let observe = async {
        let mut seen = Vec::new();
        loop {
            let event = bounded("current-turn visible text", receiver.recv()).await.unwrap();
            let delivered = matches!(&event, Event::Text(text) if text == PARTIAL);
            seen.push(event);
            if delivered { break; }
        }
        bounded("later physical request after completed effect", harness.fixture.rejection_entered.notified()).await;
        assert_eq!(harness.fixture.effects.load(Ordering::SeqCst), 1);
        let requests = harness.fixture.requests();
        assert_eq!(requests.len(), 3);
        let tail = pending_tail(&requests[2].body);
        assert_eq!(tail.len(), 5);
        assert_eq!(tail[2]["phase"], "commentary");
        assert_eq!(tail[2]["content"][0]["text"], PARTIAL);
        assert_eq!(tail[3]["call_id"], "effect-call");
        assert_eq!(tail[4]["call_id"], "effect-call");
        harness.fixture.rejection_release.add_permits(1);
        seen
    };
    let (result, mut seen) = tokio::join!(
        bounded("partial-output public turn", session.turn_with_options(
            harness.config.clone(), harness.options.clone(), CURRENT.into(), vec![], events, CancellationToken::new(),
        )), observe,
    );
    result.unwrap();
    seen.extend(drain(&receiver));
    // Already-green delivered-text fence: the exact later HTTP400 is real, but
    // there must be no compaction dispatch or replay of the delivered text.
    assert_original_failure(session.history(), FULL_105);
    assert_receipt(session.history(), &seed);
    assert!(session.history().active_summary().is_none());
    assert_physical(&harness.fixture, 3, 0);
    assert_no_summary_publication(&seen);
    assert_unpublished_candidate(session.history(), &receipt_snapshot(&seen));
    assert!(matches!(&session.history().turns[1].entries[0], Entry::Assistant { text, .. } if text == PARTIAL));
    assert_eq!(seen.iter().filter(|event| matches!(event, Event::Text(text) if text == PARTIAL)).count(), 1);
    assert_reopened(&harness, session);
}

async fn check_gated_summary(scenario: Scenario) {
    let harness = Harness::new(scenario, FULL_105, false).await;
    let (mut session, seed) = harness.seeded().await;
    let (events, receiver) = async_channel::unbounded();
    let cancel = CancellationToken::new();
    let observe = async {
        bounded("real recovery summary entered", harness.fixture.gate.entered.notified()).await;
        assert!(!harness.fixture.gate.response_ready.load(Ordering::SeqCst));
        assert_physical(&harness.fixture, 4, 1);
        assert_summary_request(&harness.fixture.requests()[3].body);
        assert_tail_wire(&harness.fixture.requests()[2].body);
        let seen = drain(&receiver);
        let before = receipt_snapshot(&seen);
        assert_receipt(&before, &seed);
        match scenario {
            Scenario::CancelSummary => cancel.cancel(),
            Scenario::DisableSummary => {
                ProfileSettings::update_dotted(harness.profile.path(), "compression.enabled", json!(false)).unwrap();
                assert!(!ProfileSettings::load(harness.profile.path()).unwrap().compression.enabled);
                harness.fixture.gate.release.add_permits(1);
            }
            _ => panic!("not a gated-summary scenario"),
        }
        (seen, before)
    };
    let (result, (mut seen, before)) = tokio::join!(
        bounded("gated-summary public turn", session.turn_with_options(
            harness.config.clone(), harness.options.clone(), CURRENT.into(), vec![], events, cancel.clone(),
        )), observe,
    );
    result.unwrap();
    seen.extend(drain(&receiver));
    match scenario {
        Scenario::CancelSummary => {
            assert_eq!(session.history().turns[1].status, Status::Interrupted);
            assert!(!harness.fixture.gate.response_ready.load(Ordering::SeqCst), "turn cancellation settles while the summary is still gated");
        }
        Scenario::DisableSummary => {
            assert_original_failure(session.history(), FULL_105);
            assert!(harness.fixture.gate.response_ready.load(Ordering::SeqCst), "the valid summary actually returned after opt-out");
        }
        _ => unreachable!(),
    }
    assert_unpublished_candidate(session.history(), &before);
    assert_no_summary_publication(&seen);
    assert_receipt(session.history(), &seed);
    assert_physical(&harness.fixture, 4, 1);
    // Release/finish any still-live server handler after the cancellation result.
    // No sleep, polling or inference is needed to prove the late response is inert.
    harness.fixture.gate.release.add_permits(1);
    bounded("summary handler completion or dropped handler", harness.fixture.gate.finished.cancelled()).await;
    assert_physical(&harness.fixture, 4, 1);
    assert_unpublished_candidate(session.history(), &before);
    assert_reopened(&harness, session);
}

#[tokio::test]
async fn turn_limit_sync_cancel_during_gated_summary_keeps_history_and_effect() {
    // Already-green cancellation fence, witnessed after the completed effect and
    // exact HTTP400 but before the summary can produce a candidate.
    check_gated_summary(Scenario::CancelSummary).await;
}

#[tokio::test]
async fn turn_limit_sync_opt_out_during_gated_summary_keeps_history_and_effect() {
    // The final settings fence exists already. Execute the enabled twin here so
    // the original phased-count defect cannot mask a removed opt-out fence.
    check_recovery(FULL_105, false).await;
    check_gated_summary(Scenario::DisableSummary).await;
}
