//! Native transcript peers exercise the production TrustedStdioSession constructor/lifecycle.
//! MERCURY_MCP_NATIVE_PEER must name the explicitly hosted-compiled native_peer.rs executable.
use super::*;
use std::fs;

pub(super) struct Peer {
    _home: tempfile::TempDir,
    binary: PathBuf,
}

impl Peer {
    pub(super) fn new(script: String) -> Self {
        let source = PathBuf::from(std::env::var_os("MERCURY_MCP_NATIVE_PEER")
            .expect("hosted setup must compile mcp/native_peer.rs; missing fixture is a failure"));
        assert!(source.is_absolute() && source.is_file(), "fixture must be an absolute built executable");
        let home = tempfile::tempdir().unwrap();
        let binary = home.path().join(format!("mercury-mcp-peer{}", std::env::consts::EXE_SUFFIX));
        fs::copy(source, &binary).unwrap();
        fs::write(home.path().join("peer.script"), script).unwrap();
        Self { _home: home, binary }
    }

    pub(super) fn binary(&self) -> &Path {
        &self.binary
    }

    pub(super) fn home(&self) -> &Path {
        self.binary.parent().unwrap()
    }

    fn report(&self) -> Value {
        serde_json::from_slice(&fs::read(self.home().join("launch.json")).unwrap()).unwrap()
    }

    pub(super) fn wire(&self) -> Vec<Value> {
        fs::read_to_string(self.home().join("wire.jsonl")).unwrap().lines()
            .map(|line| serde_json::from_str(line).expect("the real client must emit JSON lines"))
            .collect()
    }

    async fn ready(&self, name: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.home().join(format!("{name}.ready")).is_file() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }).await.expect("native peer did not reach its deterministic acceptance gate");
    }

    fn release(&self, name: &str) {
        fs::write(self.home().join(format!("{name}.release")), b"release").unwrap();
    }
}

pub(super) fn catalog() -> Value {
    // Deliberately literal and independent of the gateway's required-tool constant.
    json!([
        {"name":"list_windows","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"get_window_state","inputSchema":{"type":"object","properties":{
            "pid":{"type":"integer"},"window_id":{"type":"integer"},
            "include_screenshot":{"type":"boolean"},"include_accessibility_tree":{"type":"boolean"},
            "tree_format":{"type":"string","enum":["elements","both"]}
        },"required":["pid","window_id"],"additionalProperties":false}},
        {"name":"click","inputSchema":{"type":"object","properties":{
            "count":{"type":"integer","minimum":1,"maximum":3}
        },"additionalProperties":false}},
        {"name":"drag","inputSchema":{"type":"object"}},
        {"name":"scroll","inputSchema":{"type":"object"}},
        {"name":"type_text","inputSchema":{"type":"object"}},
        {"name":"press_key","inputSchema":{"type":"object"}},
        {"name":"set_value","inputSchema":{"type":"object"}}
    ])
}

pub(super) fn discovery(tools: Value) -> String {
    let hello = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}"#;
    let list = json!({"jsonrpc":"2.0","id":2,"result":{"tools":tools}});
    format!("read\nline {hello}\nread\nread\nline {list}\n")
}

fn calls(wire: &[Value]) -> usize {
    wire.iter().filter(|row| row["method"] == "tools/call").count()
}

#[tokio::test]
async fn actual_trusted_launch_is_literal_isolated_and_refreshes_the_live_catalog() {
    let refreshed = json!({"jsonrpc":"2.0","id":3,"result":{"tools":catalog()}});
    let reply = r#"{"jsonrpc":"2.0","id":4,"result":{"content":[],"unknown":{"opaque":[null,false]}}}"#;
    let peer = Peer::new(format!("{}read\nline {refreshed}\nread\nline {reply}\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    let report = peer.report();
    assert_eq!(report["args"], json!(["mcp","--legacy-mcp"]));
    assert_eq!(report["environment_names"], json!([]));
    assert_eq!(Path::new(report["cwd"].as_str().unwrap()).canonicalize().unwrap(), peer.home().canonicalize().unwrap());
    assert_eq!(Path::new(report["executable"].as_str().unwrap()).canonicalize().unwrap(), peer.binary.canonicalize().unwrap());
    let specs = session.specs();
    let names: Vec<_> = specs.iter().map(|spec| spec["function"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["trusted__click","trusted__drag","trusted__get_window_state","trusted__list_windows",
        "trusted__press_key","trusted__scroll","trusted__set_value","trusted__type_text"]);
    assert_eq!(specs[0]["function"]["parameters"]["properties"]["count"], json!({"type":"integer","minimum":1,"maximum":3}));
    assert_eq!(specs[2]["function"]["parameters"]["properties"]["tree_format"]["enum"], json!(["elements","both"]));
    assert!(session.call("double_click", &json!({})).await.is_err());
    assert_eq!(session.refresh().await.unwrap(), specs);
    assert_eq!(session.call("list_windows", &json!({})).await.unwrap(), json!({"content":[],"unknown":{"opaque":[null,false]}}));
    session.close().await;
    assert!(session.specs().is_empty());
    assert!(peer.home().join("eof.seen").is_file());
    let wire = peer.wire();
    assert_eq!(wire, vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"mercury","version":env!("CARGO_PKG_VERSION")}
        }}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_windows","arguments":{}}}),
    ]);
}

#[tokio::test]
async fn relative_and_missing_trusted_paths_are_rejected_before_launch() {
    for binary in [PathBuf::from("mercury-missing-native-peer"),
        tempfile::tempdir().unwrap().path().join("missing.exe")] {
        let error = TrustedStdioSession::connect(&binary).await.err().unwrap();
        assert_eq!(error.to_string(), "Configured stdio MCP path is unavailable");
    }
}

#[tokio::test]
async fn diagnostics_wrong_ids_and_reverse_requests_do_not_steal_the_matching_result() {
    let peer = Peer::new(format!("{}read\nline diagnostic-not-json\n\
line {{\"jsonrpc\":\"2.0\",\"id\":999,\"result\":\"unrelated\"}}\n\
line {{\"jsonrpc\":\"2.0\",\"id\":\"3\",\"result\":\"string-id\"}}\n\
line {{\"jsonrpc\":\"2.0\",\"id\":\"reverse\",\"method\":\"ping\"}}\nread\n\
line {{\"jsonrpc\":\"2.0\",\"id\":\"unsupported\",\"method\":\"sampling/createMessage\"}}\nread\n\
fragment {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"matched\":true}}}}\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    assert_eq!(session.call("list_windows", &json!({})).await.unwrap(), json!({"matched":true}));
    session.close().await;
    let wire = peer.wire();
    assert_eq!(calls(&wire), 1);
    assert_eq!(wire[4], json!({"jsonrpc":"2.0","id":"reverse","result":{}}));
    assert_eq!(wire[5], json!({"jsonrpc":"2.0","id":"unsupported","error":{"code":-32601,"message":"Method not found"}}));
}

#[tokio::test]
async fn accepted_response_faults_retire_the_stream_without_replaying_a_call() {
    for (tail, expected) in [
        ("line {\"jsonrpc\":\"1.0\",\"id\":3,\"result\":null}\nwait-eof\n", "Mismatched MCP response"),
        ("line {\"jsonrpc\":\"2.0\",\"id\":3}\nwait-eof\n", "Missing MCP result"),
        ("line {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{},\"error\":{\"code\":-9,\"message\":\"no\"}}\nwait-eof\n", "MCP tools/call failed (code -9)"),
        ("line {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{},\"error\":null}\nwait-eof\n", "MCP tools/call failed (code null)"),
        ("line {\"jsonrpc\":\"2.0\",\"id\":999,\"result\":{}}\n", "MCP server exited"),
        ("raw {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":\n", "MCP server exited"),
    ] {
        let peer = Peer::new(format!("{}read\n{tail}", discovery(catalog())));
        let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
        let error = session.call("list_windows", &json!({})).await.unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert!(session.inner.is_none());
        assert!(session.specs().is_empty());
        assert!(session.call("list_windows", &json!({})).await.is_err());
        assert!(session.refresh().await.is_err());
        assert_eq!(calls(&peer.wire()), 1);
    }
}

#[tokio::test]
async fn explicit_null_remains_a_successful_generic_trusted_result() {
    let peer = Peer::new(format!("{}read\nline {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":null}}\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    assert_eq!(session.call("list_windows", &json!({})).await.unwrap(), Value::Null);
    assert!(session.inner.is_some());
    session.close().await;
    assert_eq!(calls(&peer.wire()), 1);
}

#[tokio::test]
async fn real_stdio_line_limit_accepts_exactly_two_mib_and_retires_above_it() {
    let prefix = r#"{"jsonrpc":"2.0","id":3,"result":""#;
    let suffix = "\"}";
    for bytes in [2_097_152, 2_097_153] {
        let payload = "x".repeat(bytes - prefix.len() - suffix.len());
        let line = format!("{prefix}{payload}{suffix}");
        assert_eq!(line.len(), bytes);
        let peer = Peer::new(format!("{}read\nline {line}\nwait-eof\n", discovery(catalog())));
        let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
        let result = session.call("list_windows", &json!({})).await;
        if bytes == 2_097_152 {
            assert_eq!(result.unwrap().as_str().unwrap().len(), payload.len());
            session.close().await;
        } else {
            assert!(format!("{:#}", result.unwrap_err()).contains("MCP response too large"));
            assert!(session.inner.is_none());
        }
        assert_eq!(calls(&peer.wire()), 1);
    }
}

#[tokio::test]
async fn invalid_live_discovery_is_not_replaced_by_cached_success() {
    for page in [
        json!({"tools":null}),
        json!({"tools":[{"name":"duplicate","inputSchema":{}},{"name":"duplicate","inputSchema":{}}]}),
        json!({"tools":[{"name":"bad_schema","inputSchema":null}]}),
        json!({"tools":[{"name":"bad.name","inputSchema":{}}]}),
        json!({"tools":[{"inputSchema":{}}]}),
        json!({"tools":(0..129).map(|i| json!({"name":format!("t{i}"),"inputSchema":{}})).collect::<Vec<_>>()}),
    ] {
        let refresh = json!({"jsonrpc":"2.0","id":3,"result":page});
        let peer = Peer::new(format!("{}read\nline {refresh}\nwait-eof\n", discovery(catalog())));
        let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
        assert!(!session.specs().is_empty());
        assert!(session.refresh().await.is_err());
        assert!(session.specs().is_empty());
        assert!(session.call("list_windows", &json!({})).await.is_err());
        assert_eq!(calls(&peer.wire()), 0);
    }
}

#[tokio::test]
async fn a_second_real_list_installs_only_the_new_catalog_and_rejects_cursor_cycles() {
    let update = r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"replacement","inputSchema":{}}]}}"#;
    let peer = Peer::new(format!("{}read\nline {update}\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    let specs = session.refresh().await.unwrap();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0]["function"]["name"], "trusted__replacement");
    assert!(session.call("list_windows", &json!({})).await.is_err());
    session.close().await;
    assert_eq!(calls(&peer.wire()), 0);

    let peer = Peer::new(format!("{}read\n\
line {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"tools\":[],\"nextCursor\":\"repeat\"}}}}\nread\n\
line {{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{{\"tools\":[],\"nextCursor\":\"repeat\"}}}}\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    assert!(format!("{:#}", session.refresh().await.unwrap_err()).contains("Invalid MCP pagination"));
    assert!(session.inner.is_none());
    let wire = peer.wire();
    assert_eq!(wire[4]["params"], json!({"cursor":"repeat"}));
    assert_eq!(calls(&wire), 0);
}

#[tokio::test]
async fn dropping_a_pending_call_or_refresh_retires_before_a_late_reply() {
    for method in ["call", "refresh"] {
        let peer = Peer::new(format!("{}read\ngate accepted\nline {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"tools\":[]}}}}\nwait-eof\n", discovery(catalog())));
        let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
        #[cfg(windows)]
        let exact = watch(&session);
        {
            let mut pending = Box::pin(async {
                if method == "call" {
                    session.call("list_windows", &json!({})).await.map(|_| ())
                } else {
                    session.refresh().await.map(|_| ())
                }
            });
            tokio::select! {
                _ = peer.ready("accepted") => {}
                result = &mut pending => panic!("gated operation completed: {result:?}"),
            }
        }
        assert!(session.inner.is_none());
        peer.release("accepted");
        assert!(session.call("list_windows", &json!({})).await.is_err());
        assert!(session.refresh().await.is_err());
        #[cfg(windows)]
        exited(&exact).await;
        let wire = peer.wire();
        assert_eq!(wire.len(), 4);
        assert_eq!(calls(&wire), usize::from(method == "call"));
    }
}

#[cfg(windows)]
fn watch(session: &TrustedStdioSession) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::BorrowedHandle;
    let Transport::Stdio { child, .. } = &session.inner.as_ref().unwrap().transport else {
        panic!("expected an owned native child")
    };
    // Duplicate this already-owned handle, never reopen or kill a process by PID/name.
    unsafe { BorrowedHandle::borrow_raw(child.raw_handle().unwrap()) }.try_clone_to_owned().unwrap()
}

#[cfg(windows)]
fn has_exited(handle: &std::os::windows::io::OwnedHandle) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT}, System::Threading::WaitForSingleObject};
    let status = unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), 0) };
    assert!(status == WAIT_OBJECT_0 || status == WAIT_TIMEOUT, "owned process wait failed");
    status == WAIT_OBJECT_0
}

#[cfg(windows)]
async fn exited(handle: &std::os::windows::io::OwnedHandle) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !has_exited(handle) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }).await.expect("the exact owned process did not exit");
}

#[cfg(windows)]
#[tokio::test]
async fn bounded_close_reaps_only_the_owned_child_even_when_it_ignores_eof() {
    let unrelated = Peer::new(format!("{}wait-eof\n", discovery(catalog())));
    let mut sibling = TrustedStdioSession::connect(&unrelated.binary).await.unwrap();
    let sibling_handle = watch(&sibling);
    for ending in ["wait-eof", "ignore-eof"] {
        let peer = Peer::new(format!("{}{ending}\n", discovery(catalog())));
        let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
        let exact = watch(&session);
        tokio::time::timeout(Duration::from_secs(5), session.close()).await.unwrap();
        exited(&exact).await;
        assert!(peer.home().join("eof.seen").is_file());
        assert!(!has_exited(&sibling_handle), "cleanup touched the unrelated child");
    }
    sibling.close().await;
    exited(&sibling_handle).await;
}


#[tokio::test]
async fn unsupported_or_malformed_negotiation_never_sends_a_tool_call() {
    for (hello, expected) in [
        (json!({"protocolVersion":"2099-01-01","capabilities":{"tools":{}}}), "Unsupported MCP protocol version"),
        (json!({"capabilities":{"tools":{}}}), "No MCP protocol version"),
        (json!({"protocolVersion":"2025-06-18","capabilities":{"tools":null}}), "MCP server does not offer tools, resources or prompts"),
    ] {
        let answer = json!({"jsonrpc":"2.0","id":1,"result":hello});
        let peer = Peer::new(format!("read\nline {answer}\nwait-eof\n"));
        let error = TrustedStdioSession::connect(peer.binary()).await.err().unwrap();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert_eq!(calls(&peer.wire()), 0);
    }
}


#[tokio::test]
async fn benchmark_peer_serves_real_calls_and_defers_its_trace_until_eof() {
    let refreshed = json!({"jsonrpc":"2.0","id":3,"result":{"tools":catalog()}});
    let peer = Peer::new(format!("{}read\nline {refreshed}\nserve 4\n", discovery(catalog())));
    fs::write(peer.home().join("reply.template"),
        r#"{"jsonrpc":"2.0","id":@ID@,"result":{"opaque":[null,false],"content":[]}}"#).unwrap();
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    session.refresh().await.unwrap();
    for _ in 0..2 {
        assert_eq!(session.call("list_windows", &json!({})).await.unwrap(),
            json!({"opaque":[null,false],"content":[]}));
    }
    // During serve, trace is memory-only; the last durable checkpoint precedes the refresh reply.
    assert_eq!(peer.wire().len(), 4);
    session.close().await;
    let wire = peer.wire();
    assert_eq!(calls(&wire), 2);
    assert_eq!(wire[4], json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_windows","arguments":{}}}));
    assert_eq!(wire[5]["id"], 5);
    assert!(peer.home().join("eof.seen").is_file());
}


#[tokio::test]
async fn an_uncorrelated_reply_hits_the_real_call_deadline_and_is_never_replayed() {
    let peer = Peer::new(format!("{}read\nline {{\"jsonrpc\":\"2.0\",\"id\":999,\"result\":null}}\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(36), session.call("list_windows", &json!({})))
        .await.expect("production call deadline or exact-child cleanup failed").unwrap_err();
    assert!(error.to_string().contains("call timed out; effect may be unknown and was not replayed"));
    assert!(session.inner.is_none());
    assert!(session.call("list_windows", &json!({})).await.is_err());
    assert_eq!(calls(&peer.wire()), 1);
}

#[tokio::test]
async fn a_silent_refresh_hits_the_real_refresh_deadline_and_retires_old_specs() {
    let peer = Peer::new(format!("{}read\nwait-eof\n", discovery(catalog())));
    let mut session = TrustedStdioSession::connect(peer.binary()).await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(16), session.refresh())
        .await.expect("production refresh deadline or exact-child cleanup failed").unwrap_err();
    assert_eq!(error.to_string(), "CUA tools/list refresh timed out; session retired");
    assert!(session.specs().is_empty());
    assert!(session.call("list_windows", &json!({})).await.is_err());
    let wire = peer.wire();
    assert_eq!(wire.len(), 4);
    assert_eq!(wire[3]["method"], "tools/list");
    assert_eq!(calls(&wire), 0);
}
