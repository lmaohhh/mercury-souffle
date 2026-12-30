//! cfg(test)-only matched P1/P3 worker; never a product driver or public API.
use super::*;
use anyhow::{bail, ensure, Context};
use std::{collections::VecDeque, io::{BufRead, Write}, sync::Mutex as StdMutex, time::Instant};
#[path="perf_fixture.rs"] mod fixture;
#[path="perf_peer.rs"] mod peer;
#[path="perf_contract.rs"] mod source_contract;
#[cfg(feature="cua-perf-alloc")]
#[path="perf_alloc.rs"] mod alloc;

const PREFIX: &str = "MERCURY_CUA_BENCH ";
const POOL_LIMIT: usize = 16 * 1024 * 1024;
const LINE_LIMIT: usize = 4096;
const COMMAND_LIMIT: u64 = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request { id:u64, op:String, case:String, iterations:u32 }
impl Request {
    fn validate(&self) -> Result<()> {
        ensure!(fixture::CASES.contains(&self.case.as_str()), "unknown case");
        ensure!(["ping","warm","time","alloc","oracle","close"].contains(&self.op.as_str()), "unknown operation");
        ensure!((1..=64).contains(&self.iterations), "iterations outside 1..64");
        if self.op != "time" && self.op != "ping" { ensure!(self.iterations == 1, "operation requires one iteration"); }
        if self.op == "ping" || self.op == "close" { ensure!(self.case == "W1" && self.iterations == 1, "control request must use W1/one iteration"); }
        Ok(())
    }
}

#[cfg(windows)]
fn cycles() -> Result<u64> {
    use windows_sys::Win32::{Foundation::HANDLE, System::Threading::GetCurrentProcess};
    // windows-sys gates this counter behind WindowsProgramming. Both benchmark
    // arms use the same test-only system ABI without changing Cargo features.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryProcessCycleTime(process: HANDLE, cycles: *mut u64) -> windows_sys::core::BOOL;
    }
    let mut value = 0;
    ensure!(unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut value) } != 0, "QueryProcessCycleTime failed");
    Ok(value)
}
#[cfg(not(windows))]
fn cycles() -> Result<u64> { bail!("matched measurement requires Windows QueryProcessCycleTime") }

fn noop() -> Result<Value> {
    let start = Instant::now();
    let a = cycles()?;
    std::hint::black_box(());
    let b = cycles()?;
    let elapsed = u64::try_from(start.elapsed().as_nanos())?;
    Ok(json!({"elapsed_ns":elapsed,"worker_cycles":b.checked_sub(a).context("cycle counter went backwards")?,"iterations":1}))
}

// Recipe-specific conservative original-input charge, not native allocator/RSS evidence.
// Scalar slots, per-object-entry overhead, string capacities and array capacity are charged.
fn charge(value: &Value) -> usize {
    match value {
        Value::String(s) => 64 + s.capacity(),
        Value::Array(a) => 64 + a.capacity() * 64 + a.iter().map(charge).sum::<usize>(),
        Value::Object(o) => 128 + o.iter().map(|(k,v)| 192 + k.capacity() + charge(v)).sum::<usize>(),
        _ => 64,
    }
}

fn metadata(case: &str) -> Result<Value> {
    let input = fixture::input(case);
    let input_bytes = fixture::bytes(&input);
    let pool_charge = charge(&input).max(input_bytes.len());
    let expected = fixture::expected(case);
    let result_hash = fixture::hash(&expected);
    let input_hash = fixture::hash_bytes(&input_bytes);
    let golden = fixture::golden(case);
    ensure!(golden["input_sha256"] == input_hash && golden["result_sha256"] == result_hash,
        "independent frozen fixture hashes differ");
    ensure!(pool_charge > 0 && pool_charge <= POOL_LIMIT, "single original-input fixture exceeds pool cap");
    let mut meta = json!({"input_sha256":input_hash,"result_sha256":result_hash,"input_bytes":input_bytes.len(),
        "result_bytes":serde_json::to_vec(&expected)?.len(),"pool_charge_bytes":pool_charge,
        "max_iterations":(POOL_LIMIT / pool_charge).min(64),"fixture_sha256":fixture::hash(&golden),
        "source_transition_model":source_contract::model()?});
    if matches!(case, "T1" | "T2") {
        ensure!(golden["native_inputs"].is_object(), "missing frozen native inputs");
        meta["native_inputs"] = golden["native_inputs"].clone();
    } else {
        ensure!(golden.get("native_inputs").is_none(), "unexpected scripted native inputs");
    }
    Ok(meta)
}

struct Script {
    pending: VecDeque<Value>,
    calls: u64,
    valid: bool,
    case: String,
    expected_capture: Value,
    expected_input: Value,
}
#[derive(Clone, Copy)]
enum ExpectedStep { Listing, Capture, Input }

impl Script {
    // Select the authored phase before looking at the observed method or arguments.
    fn sequence(case: &str) -> &'static [ExpectedStep] {
        use ExpectedStep::{Capture, Input, Listing};
        match case {
            "W1" => &[Listing],
            "W2" | "W3" | "W4" => &[Capture],
            "W5" => &[Capture, Input],
            "W6" => &[Listing; 8],
            _ => &[],
        }
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<Value> {
        let step = Self::sequence(&self.case).get(self.calls as usize).copied();
        self.calls += 1;
        let accepted = match step {
            Some(ExpectedStep::Listing) => name == "list_windows" && args.as_object().is_some_and(serde_json::Map::is_empty),
            Some(ExpectedStep::Capture) => name == "get_window_state" && *args == self.expected_capture,
            Some(ExpectedStep::Input) => name == "type_text" && *args == self.expected_input,
            None => false,
        };
        self.valid &= accepted;
        ensure!(self.valid, "unexpected scripted phase, method or arguments");
        self.pending.pop_front().context("scripted result was requested more than once")
    }
}

struct Prepared {
    cua: ProfileCua,
    call: ToolCall,
    args: Value,
    context: CuaContext,
    events: async_channel::Sender<Event>,
    receiver: async_channel::Receiver<Event>,
    cancel: CancellationToken,
    script: Arc<StdMutex<Script>>,
    case: String,
}

fn binding_view(state: &CuaState) -> Value {
    let values: BTreeMap<_,_> = state.tokens.iter().map(|(token,b)| (token.clone(), json!({
        "authority":b.authority,"target":b.target,"capture_serial":b.capture_serial,
        "index":b.index,"driver_token":b.driver_token}))).collect();
    json!(values)
}

async fn check_capture_state(cua: &ProfileCua, case: &str, n: usize) -> Result<()> {
    let state = cua.state.lock().await;
    ensure!(state.connection_generation == 5 && state.capture_serial == fixture::SERIAL, "capture generation/serial mismatch");
    ensure!(state.target == Some(CuaTarget {pid:7,window_id:11}) && state.tokens.len() == n, "capture target/binding count mismatch");
    let bindings = binding_view(&state);
    // Complete authority (including actor), target, raw index, serial and raw driver token.
    ensure!(fixture::hash(&bindings) == fixture::golden(case)["bindings_sha256"], "independent private-binding oracle mismatch");
    ensure!(state.session.is_some(), "successful capture retired session");
    Ok(())
}

impl Prepared {
    async fn new(case: &str) -> Result<Self> {
        let mut replies: VecDeque<_> = fixture::replies(case).into();
        if case == "W5" { replies.push_front(fixture::capture(1,false)); }
        ensure!(Script::sequence(case).len() == replies.len(), "wrong number of scripted replies");
        let mode=if case=="W4" {"vision"} else {"ax"};
        let expected_capture=if source_contract::model()?["capture_wire_flags"]==true {
            json!({"pid":7,"window_id":11,"include_screenshot":mode=="vision",
                "include_accessibility_tree":true,"tree_format":"elements"})
        } else {json!({"pid":7,"window_id":11,"capture_mode":mode})};
        let script = Arc::new(StdMutex::new(Script {pending:replies,calls:0,valid:true,case:case.into(),
            expected_capture,expected_input:fixture::driver_arguments(case)}));
        let share = Arc::clone(&script);
        let cua = ProfileCua::for_test("profile", Some(DriverConfig::for_test(PathBuf::from("scripted-only"))));
        {
            let mut state = cua.state.lock().await;
            *state = CuaState {session:Some(CuaSession::Scripted(Box::new(move |name,args| {
                share.lock().map_err(|_| anyhow::anyhow!("script mutex poisoned"))?.call(name,args)
            }))),connection_generation:5,capture_serial:8,
                schema:REQUIRED_DRIVER_TOOLS.iter().map(|s|s.to_string()).collect(),..Default::default()};
        }
        let (events,receiver) = async_channel::bounded(1);
        let args = fixture::arguments(case);
        let tool = if case == "W6" {COMPUTER_USE_BATCH_TOOL} else {COMPUTER_USE_TOOL};
        let p = Self {cua,call:ToolCall {id:"perf-call".into(),name:tool.into(),arguments:args.to_string()},
            args,context:fixture::context(),events,receiver,cancel:CancellationToken::new(),script,case:case.into()};
        if case == "W5" {
            let capture_call = ToolCall {id:"perf-setup".into(),name:COMPUTER_USE_TOOL.into(),
                arguments:r#"{"action":"capture","pid":7,"window_id":11,"mode":"ax"}"#.into()};
            let (ok,output) = p.cua.invoke(COMPUTER_USE_TOOL,&capture_call,&p.context,p.events.clone(),p.cancel.clone()).await?;
            ensure!(ok && output == setup_expected(), "W5 real untimed capture oracle mismatch");
            check_capture_state(&p.cua,"W5",1).await?;
            let setup = p.script.lock().map_err(|_| anyhow::anyhow!("script mutex poisoned"))?;
            ensure!(setup.valid && setup.calls == 1 && setup.pending.len() == 1,
                "W5 setup must consume only the capture before the measured input");
        }
        Ok(p)
    }

    async fn perform(&self) -> Result<((bool, Value), Option<ToolCall>)> {
        if self.case == "W5" {
            // Authored immediate responder, but the actual preview/channel/approval path is timed.
            let respond = async {
                match self.receiver.recv().await.context("approval channel closed")? {
                    Event::Approval {call,answer,..} => { answer.send(true).await.context("approval answer failed")?; Ok(call) }
                    _ => bail!("unexpected event in approval fixture"),
                }
            };
            let invoke = self.cua.invoke(COMPUTER_USE_TOOL,&self.call,&self.context,self.events.clone(),self.cancel.clone());
            let (result,approval) = tokio::join!(invoke,respond);
            Ok((result?,Some(approval?)))
        } else if self.case == "W6" {
            let result = self.cua.invoke_batch(&self.args,&self.context,&self.call,self.events.clone(),self.cancel.clone()).await?;
            Ok((result,None))
        } else {
            Ok((self.cua.invoke(COMPUTER_USE_TOOL,&self.call,&self.context,self.events.clone(),self.cancel.clone()).await?,None))
        }
    }

    async fn check(&self, outcome: &((bool, Value), Option<ToolCall>), expected: &Value) -> Result<()> {
        ensure!(outcome.0.0 && outcome.0.1 == *expected, "complete independent public-output oracle mismatch");
        ensure!(fixture::hash(&outcome.0.1) == fixture::golden(&self.case)["result_sha256"], "frozen public-output hash mismatch");
        let script = self.script.lock().map_err(|_|anyhow::anyhow!("script mutex poisoned"))?;
        let setup = u64::from(self.case == "W5");
        ensure!(script.valid && script.pending.is_empty() && script.calls == fixture::calls(&self.case)+setup,
            "observed scripted boundary/count mismatch");
        drop(script);
        match self.case.as_str() {
            "W2" => check_capture_state(&self.cua,"W2",64).await?,
            "W3" => check_capture_state(&self.cua,"W3",4096).await?,
            "W4" => check_capture_state(&self.cua,"W4",64).await?,
            "W5" => {
                let approval = outcome.1.as_ref().context("real approval was not observed")?;
                ensure!(approval.id == "perf-call" && approval.name == COMPUTER_USE_TOOL, "approval call identity mismatch");
                let preview: Value = serde_json::from_str(&approval.arguments)?;
                ensure!(preview == fixture::expected_preview(), "independent full approval preview mismatch");
                let state = self.cua.state.lock().await;
                ensure!(state.target.is_none() && state.tokens.is_empty() && state.session.is_some() && state.connection_generation==5 && state.capture_serial==source_contract::after("W5")?,
                    "input did not retire target/tokens while preserving acknowledged session");
            }
            _ => { let state=self.cua.state.lock().await; ensure!(state.target.is_none() && state.tokens.is_empty() && state.connection_generation==5 && state.capture_serial==source_contract::after(&self.case)?,
                "listing installed capture authority"); }
        }
        ensure!(self.receiver.is_empty(), "unexpected extra approval/event");
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.cua.close().await;
        let state = self.cua.state.lock().await;
        ensure!(state.session.is_none() && state.target.is_none() && state.tokens.is_empty() && state.schema.is_empty(), "wrapper teardown incomplete");
        Ok(())
    }
}

fn setup_expected() -> Value {
    // Independent W5 setup golden is the first projected row plus one redacted raw row.
    let mut v = fixture::expected("W2");
    v["elements"].as_array_mut().expect("oracle elements").truncate(1);
    v["driver"]["structuredContent"]["elements"].as_array_mut().expect("oracle raw elements").truncate(1);
    v
}

struct Operation { elapsed:u64, cycles:u64, trace:Value }

async fn execute(case: &str, iterations: u32, timed: bool, expected: &Value,
    #[cfg(feature="cua-perf-alloc")] mut sample: Option<&mut alloc::Sample>) -> Result<Operation> {
    if case.starts_with('T') {
        #[cfg(feature = "cua-perf-alloc")]
        return execute_native(case, iterations, timed, expected, sample).await;
        #[cfg(not(feature = "cua-perf-alloc"))]
        return execute_native(case, iterations, timed, expected).await;
    }
    let mut elapsed = 0u64;
    let mut worker_cycles = 0u64;
    // Every owned scripted response is prepared once before the first operation timer.
    let mut pool=Vec::with_capacity(iterations as usize);
    for _ in 0..iterations {pool.push(Prepared::new(case).await?);}
    for prepared in pool {
        let (start,c0) = if timed {(Some(Instant::now()),cycles()?)} else {(None,0)};
        let outcome=prepared.perform().await;
        let (ns,cy) = if let Some(start)=start {
                let c1=cycles()?;
                (u64::try_from(start.elapsed().as_nanos())?,c1.checked_sub(c0).context("cycle counter went backwards")?)
            } else {(0,0)};
        #[cfg(feature="cua-perf-alloc")] if let Some(s)=sample.as_deref_mut() {s.returned();}
        let outcome=outcome?;
        prepared.check(&outcome,expected).await?;
        elapsed=elapsed.checked_add(ns).context("elapsed sum overflow")?;
        worker_cycles=worker_cycles.checked_add(cy).context("cycle sum overflow")?;
        drop(outcome); // Explicitly outside timer, including approval preview/public duplicated fields.
        prepared.close().await?;
    }
    Ok(Operation {elapsed,cycles:worker_cycles,trace:json!({"scripted_tool_calls":fixture::calls(case)*u64::from(iterations),
        "setup_tool_calls":if case=="W5" {iterations} else {0},"approvals":if case=="W5" {iterations} else {0},
        "owned_wrappers_closed":iterations,"scripted_boundary_oracle":true})})
}

async fn execute_native(case: &str, iterations: u32, timed: bool, expected: &Value,
    #[cfg(feature="cua-perf-alloc")] mut sample: Option<&mut alloc::Sample>) -> Result<Operation> {
    let mut elapsed = 0u64;
    let mut worker_cycles = 0u64;
    let mut native = peer::Peer::open(case).await?;
    let args = json!({});
    for _ in 0..iterations {
        let (start,c0) = if timed {(Some(Instant::now()),cycles()?)} else {(None,0)};
        let output = native.session.as_mut().context("native session missing")?.call("list_windows",&args).await;
        let (ns,cy) = if let Some(start)=start {
            let c1=cycles()?;
            (u64::try_from(start.elapsed().as_nanos())?,c1.checked_sub(c0).context("cycle counter went backwards")?)
        } else {(0,0)};
        #[cfg(feature="cua-perf-alloc")] if let Some(s)=sample.as_deref_mut() {s.returned();}
        let output = output?;
        ensure!(output == *expected && fixture::hash(&output)==fixture::golden(case)["result_sha256"], "independent native output oracle mismatch");
        elapsed=elapsed.checked_add(ns).context("elapsed overflow")?;
        worker_cycles=worker_cycles.checked_add(cy).context("cycle sum overflow")?;
        drop(output);
    }
    let expected_argv = &source_contract::model()?["native_argv"];
    let trace = native.close_checked(iterations, expected_argv).await?;
    native.dispose()?;
    Ok(Operation {elapsed,cycles:worker_cycles,trace})
}

fn read_request(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut bytes=Vec::with_capacity(256);
    loop {
        let available=reader.fill_buf()?;
        if available.is_empty() {ensure!(bytes.is_empty(),"unterminated request");return Ok(None);}
        let count=available.iter().position(|b| *b==b'\n').map_or(available.len(),|i|i+1);
        ensure!(bytes.len()+count<=LINE_LIMIT,"request exceeds 4096 bytes");
        bytes.extend_from_slice(&available[..count]);
        reader.consume(count);
        if bytes.last()==Some(&b'\n') {return Ok(Some(bytes));}
    }
}

fn emit(value: &Value) -> Result<()> {
    let mut out=std::io::stdout().lock();
    out.write_all(b"\n")?;
    out.write_all(PREFIX.as_bytes())?;
    serde_json::to_writer(&mut out,value)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

async fn dispatch(request: &Request) -> Result<(Value,bool)> {
    request.validate()?;
    let meta=metadata(&request.case)?;
    ensure!(u64::from(request.iterations)<=meta["max_iterations"].as_u64().context("missing pool cap")?, "prepared original-input pool exceeds 16 MiB");
    let mut response=json!({"id":request.id,"op":request.op,"case":request.case,"ok":true,"iterations":request.iterations,
        "elapsed_ns":0,"worker_cycles":0,"tool_calls":0,"input_sha256":meta["input_sha256"],
        "result_sha256":meta["result_sha256"],"oracle":true,"diagnostics":{"fixture":meta}});
    if request.op=="close" {return Ok((response,true));}
    if request.op=="ping" {
        let mut cases=serde_json::Map::new();
        for case in fixture::CASES {cases.insert(case.into(),metadata(case)?);}
        response["diagnostics"]["cases"]=Value::Object(cases);
        response["diagnostics"]["noop"]=noop()?;
        response["diagnostics"]["allocation_instrumented"]=json!(cfg!(feature="cua-perf-alloc"));
        response["diagnostics"]["native_session_scope"]=json!("start/refresh/warm outside operation timers; close/count-check before response");
        return Ok((response,false));
    }
    let expected=fixture::expected(&request.case); // Independent reference outside timers/ledger.
    let operation;
    if request.op=="alloc" {
        #[cfg(not(feature="cua-perf-alloc"))] {bail!("allocation command requires separate cua-perf-alloc binary");}
        #[cfg(feature="cua-perf-alloc")] {
            // Prime runtime caches using the same real path; exclude this warm setup from the ledger.
            let prime=execute(&request.case,1,false,&expected,None).await?;
            response["diagnostics"]["allocation_warmup"]=prime.trace;
            let mut sample=alloc::Sample::begin()?;
            let result=execute(&request.case,1,false,&expected,Some(&mut sample)).await?;
            // The result contains only owned evidence. Drop it before testing the live-byte baseline;
            // preserve its bounded trace outside the ledger by regenerating from a frozen byte buffer.
            let mut trace_bytes=[0u8;4096];
            let mut cursor=std::io::Cursor::new(&mut trace_bytes[..]);
            serde_json::to_writer(&mut cursor,&result.trace)?;
            let length=cursor.position() as usize;
            let ns=result.elapsed;let cy=result.cycles;
            drop(cursor);drop(result);
            let ledger=sample.finish()?;
            response["alloc"]=ledger;
            response["diagnostics"]["allocation_scope"]=json!("requested Rust bytes: owned input/setup through one operation return; counters/peak frozen before oracle; final live checked after oracle+teardown; native allocator/RSS excluded");
            operation=Operation {elapsed:ns,cycles:cy,trace:serde_json::from_slice(&trace_bytes[..length])?};
        }
    } else {
        #[cfg(feature="cua-perf-alloc")] {ensure!(request.op!="time","timing command rejects counting allocator binary");}
        #[cfg(feature="cua-perf-alloc")]
        {operation=execute(&request.case,request.iterations,request.op=="time",&expected,None).await?;}
        #[cfg(not(feature="cua-perf-alloc"))]
        {operation=execute(&request.case,request.iterations,request.op=="time",&expected).await?;}
    }
    response["elapsed_ns"]=json!(operation.elapsed);
    response["worker_cycles"]=json!(operation.cycles);
    response["tool_calls"]=json!(fixture::calls(&request.case)*u64::from(request.iterations));
    response["diagnostics"]["trace"]=operation.trace;
    Ok((response,false))
}

async fn worker() -> Result<()> {
    let stdin=std::io::stdin();
    let mut input=stdin.lock();
    let mut commands=0u64;
    let mut lifecycle=ring::digest::Context::new(&ring::digest::SHA256);
    let mut observed_calls=0u64;
    loop {
        let bytes=match read_request(&mut input) {
            Ok(Some(bytes))=>bytes,
            Ok(None)=>{emit(&json!({"id":0,"op":"invalid","case":"W1","ok":false,"error":"EOF before explicit close"}))?;bail!("EOF before close");}
            Err(error)=>{emit(&json!({"id":0,"op":"invalid","case":"W1","ok":false,"error":error.to_string().chars().take(240).collect::<String>()}))?;return Err(error);}
        };
        commands+=1;
        let header: Value=serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let parsed=serde_json::from_slice::<Request>(&bytes).map_err(anyhow::Error::from);
        let result=match parsed {Ok(request) if commands<=COMMAND_LIMIT=>dispatch(&request).await,
            _=>Err(anyhow::anyhow!("invalid/unknown request fields or command cap exceeded"))};
        match result {
            Ok((mut response,close))=>{
                if close {
                    response["diagnostics"]["lifecycle"]=json!({"commands":commands,"tool_calls":observed_calls,
                        "completed_trace_sha256":lifecycle.clone().finish().as_ref().iter().map(|b|format!("{b:02x}")).collect::<String>(),
                        "owned_sessions_remaining":0,"all_native_counts_checked_after_close":true});
                } else {
                    observed_calls=observed_calls.checked_add(response["tool_calls"].as_u64().unwrap_or(0)).context("call total overflow")?;
                    lifecycle.update(&serde_json::to_vec(&response)?);
                }
                emit(&response)?;
                if close {return Ok(());}
            }
            Err(error)=>{
                let id=header["id"].as_u64().unwrap_or(0);
                let op=header["op"].as_str().unwrap_or("invalid").chars().take(32).collect::<String>();
                let case=header["case"].as_str().unwrap_or("W1").chars().take(8).collect::<String>();
                emit(&json!({"id":id,"op":op,"case":case,"ok":false,"error":error.to_string().chars().take(240).collect::<String>()}))?;
                return Err(error);
            }
        }
    }
}

fn fixture_smoke() -> Result<()> {
    ensure!(fixture::token(0)==fixture::TOKEN_GOLDEN,"independent token golden changed");
    let input=fixture::capture(1,false);
    ensure!(input["structuredContent"]["elements"][0]["element_token"]=="sdeadbeef:7", "fixture driver-index drift");
    let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let p=Prepared::new("W1").await?;
        let out=p.perform().await?;
        p.check(&out,&fixture::expected("W1")).await?;
        drop(out);p.close().await?;
        let p=Prepared::new("W5").await?;
        let out=p.perform().await?;
        p.check(&out,&fixture::expected("W5")).await?;
        drop(out);p.close().await
    })
}

// Additional regressions use real wrapper entry points; no native peer or actual driver.
#[test]
fn owned_capture_matches_independent_oracle() {
    let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let p=Prepared::new("W2").await.unwrap();
        let out=p.perform().await.unwrap();
        p.check(&out,&fixture::expected("W2")).await.unwrap();
        drop(out);p.close().await.unwrap();
    });
}

#[test]
fn unicode_truncation_and_top_level_fallback_are_independent() {
    let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let p=Prepared::new("W2").await.unwrap();
        let long=format!("{}🦀x","雪".repeat(1023));
        let mut raw=fixture::capture(1,false);
        raw["structuredContent"]["elements"][0]["label"]=long.clone().into();
        p.script.lock().unwrap().pending=VecDeque::from([raw]);
        let mut expected=setup_expected();
        expected["elements"][0]["label"]=format!("{}🦀","雪".repeat(1023)).into();
        expected["driver"]["structuredContent"]["elements"][0]["label"]=long.into();
        let out=p.perform().await.unwrap();
        assert!(out.0.0);assert_eq!(out.0.1,expected);
        check_capture_state(&p.cua,"W5",1).await.unwrap();
        drop(out);p.close().await.unwrap();

        let p=Prepared::new("W2").await.unwrap();
        let raw=json!({"content":[],"structuredContent":{"keep":[null,"雪"]},
            "elements":[null,7,"string",{"role":"button","frame":null,"element_token":"sdeadbeef:99"}]});
        p.script.lock().unwrap().pending=VecDeque::from([raw]);
        let empty=json!({"role":"","label":"","frame":null});
        let expected=json!({"status":"captured","target":{"pid":7,"window_id":11},"capture_serial":9,
            "elements":[empty,empty,empty,{"role":"button","label":"","frame":null,"element_token":fixture::token(3)}],
            "driver":{"content":[],"structuredContent":{"keep":[null,"雪"]},
                "elements":[null,7,"string",{"role":"button","frame":null}]},
            "authority":fixture::authority(),"next_step":"use_element_token_or_capture_again"});
        let out=p.perform().await.unwrap();
        assert!(out.0.0);assert_eq!(out.0.1,expected);
        let state=p.cua.state.lock().await;
        let mut expected_bindings=serde_json::Map::new();
        expected_bindings.insert(fixture::token(3),json!({"authority":fixture::authority(),
            "target":{"pid":7,"window_id":11},"capture_serial":9,"index":99,"driver_token":"sdeadbeef:99"}));
        assert_eq!(binding_view(&state),Value::Object(expected_bindings));
        drop(state);drop(out);p.close().await.unwrap();
    });
}

#[test]
fn compact_bound_is_exact_before_redaction() {
    let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        for (extra,tool_error) in [(-1i64,false),(0,false),(1,false),(1,true)] {
            let p=Prepared::new("W2").await.unwrap();
            let mut raw=json!({"content":[],"structuredContent":{"elements":[]},"isError":tool_error,
                "element_token":"","unknown":42});
            let fixed=raw.to_string().len();
            let length=(MAX_DRIVER_RESULT_BYTES as i64+extra) as usize;
            raw["element_token"]="x".repeat(length-fixed).into();
            assert_eq!(raw.to_string().len(),length);
            p.script.lock().unwrap().pending=VecDeque::from([raw]);
            let out=p.perform().await.unwrap();
            if extra<=0 {
                assert!(out.0.0);
                assert_eq!(out.0.1,json!({"status":"captured","target":{"pid":7,"window_id":11},"capture_serial":9,
                    "elements":[],"driver":{"content":[],"structuredContent":{"elements":[]},"isError":false,"unknown":42},
                    "authority":fixture::authority(),"next_step":"use_element_token_or_capture_again"}));
            } else {
                assert!(!out.0.0);
                assert_eq!(out.0.1,json!({"status":"refused","error":{"code":"result_bounds",
                    "message":"The CUA driver result exceeds the bounded response size","details":null}}));
                let state=p.cua.state.lock().await;
                assert!(state.target.is_none() && state.tokens.is_empty() && state.session.is_none());
            }
            let script=p.script.lock().unwrap();
            assert!(script.valid && script.pending.is_empty());assert_eq!(script.calls,1);
            drop(script);drop(out);p.close().await.unwrap();
        }
    });
}

#[cfg(feature="cua-perf-alloc")]
#[test]
fn allocation_ledger_accounts_existing_frees() {
    // Execute this exact selector single-threaded for instrumented diagnostics.
    alloc::selftest().unwrap();
}

#[test]
fn matched_worker() {
    match std::env::var("MERCURY_CUA_PERF_MODE") {
        Err(std::env::VarError::NotPresent)=>fixture_smoke().expect("small deterministic fixture/oracle smoke"),
        Ok(mode) if mode=="worker"=>{
            #[cfg(feature="cua-perf-alloc")] alloc::selftest().expect("always-live allocation selftest");
            let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().expect("current-thread benchmark runtime");
            runtime.block_on(worker()).expect("bounded matched worker protocol");
        }
        _=>panic!("unknown/non-Unicode MERCURY_CUA_PERF_MODE"),
    }
}


// Independently authored sequences. These tests call the actual Script::call boundary.
fn boundary_script(case: &str, flags: bool) -> Script {
    let mode=if case=="W4" {"vision"} else {"ax"};
    let expected_capture=if flags {
        json!({"pid":7,"window_id":11,"include_screenshot":mode=="vision",
            "include_accessibility_tree":true,"tree_format":"elements"})
    } else {json!({"pid":7,"window_id":11,"capture_mode":mode})};
    let count=match case {"W5"=>2,"W6"=>8,_=>1};
    Script {pending:vec![Value::Null;count].into(),calls:0,valid:true,case:case.into(),
        expected_capture,expected_input:fixture::driver_arguments("W5")}
}

fn boundary_sequence(case: &str, flags: bool) -> Vec<(&'static str,Value)> {
    let capture=if flags {
        json!({"include_accessibility_tree":true,"tree_format":"elements","pid":7,
            "window_id":11,"include_screenshot":case=="W4"})
    } else {
        json!({"window_id":11,"pid":7,"capture_mode":if case=="W4" {"vision"} else {"ax"}})
    };
    match case {
        "W1"=>vec![("list_windows",json!({}))],
        "W2"|"W3"|"W4"=>vec![("get_window_state",capture)],
        "W5"=>vec![("get_window_state",capture),("type_text",json!({"pid":7,"window_id":11,
            "element_token":"sdeadbeef:7","text":"t".repeat(16384),"delivery_mode":"background"}))],
        "W6"=>vec![("list_windows",json!({}));8],
        _=>panic!("not a scripted regression case"),
    }
}

fn boundary_admitted(case: &str, flags: bool, sequence: Vec<(&str,Value)>) -> bool {
    let mut script=boundary_script(case,flags);
    for (method,args) in sequence {
        if script.call(method,&args).is_err() {return false;}
    }
    let count=match case {"W5"=>2,"W6"=>8,_=>1};
    script.valid && script.pending.is_empty() && script.calls==count
}

#[test]
fn scripted_sequence_rejects_eight_reviewed_substitutions() {
    for flags in [false,true] {
        for case in ["W2","W3","W4","W5"] {
            let sequence=boundary_sequence(case,flags);
            assert!(boundary_admitted(case,flags,sequence.clone()),"positive {case}/{flags}");
            let mut wrong=sequence;
            if case=="W5" {
                // Setup was real capture; a capture in the measured input phase must fail.
                wrong[1]=wrong[0].clone();
            } else {wrong[0]=("list_windows",json!({}));}
            assert!(!boundary_admitted(case,flags,wrong),"wrong phase/method admitted {case}/{flags}");
        }
    }
}

#[test]
fn scripted_sequence_rejects_method_arguments_missing_extra_and_reordered() {
    for flags in [false,true] {
        for case in ["W1","W2","W3","W4","W5","W6"] {
            let sequence=boundary_sequence(case,flags);
            assert!(boundary_admitted(case,flags,sequence.clone()));
            let mut wrong=sequence.clone();wrong[0].0="not_the_authored_method";
            assert!(!boundary_admitted(case,flags,wrong),"wrong method {case}/{flags}");
            let mut wrong=sequence.clone();wrong[0].1=json!({"unexpected":true});
            assert!(!boundary_admitted(case,flags,wrong),"wrong arguments {case}/{flags}");
            let mut wrong=sequence.clone();wrong.pop();
            assert!(!boundary_admitted(case,flags,wrong),"missing call {case}/{flags}");
            let mut wrong=sequence.clone();wrong.push(sequence[0].clone());
            assert!(!boundary_admitted(case,flags,wrong),"extra call {case}/{flags}");
        }
        let mut wrong=boundary_sequence("W5",flags);wrong.reverse();
        assert!(!boundary_admitted("W5",flags,wrong),"measured input before setup {flags}");
    }
}

#[test]
fn scripted_sequence_rejects_cross_model_and_late_substitutions() {
    for flags in [false,true] {
        for case in ["W2","W3","W4","W5"] {
            let mut wrong=boundary_sequence(case,flags);
            wrong[0]=boundary_sequence(case,!flags)[0].clone();
            assert!(!boundary_admitted(case,flags,wrong),"wrong capture schema {case}/{flags}");
        }
        for case in ["W1","W6"] {
            let mut wrong=boundary_sequence(case,flags);
            *wrong.last_mut().unwrap()=boundary_sequence("W2",flags)[0].clone();
            assert!(!boundary_admitted(case,flags,wrong),"capture instead of listing {case}/{flags}");
        }
        let mut wrong=boundary_sequence("W5",flags);
        wrong[1].1["element_token"]=json!("sdeadbeef:0");
        assert!(!boundary_admitted("W5",flags,wrong),"wrong private token {flags}");
        let mut wrong=boundary_sequence("W6",flags);
        wrong[7].1=json!({"pid":7});
        assert!(!boundary_admitted("W6",flags,wrong),"wrong eighth listing {flags}");
    }
}

#[test]
fn metadata_commits_only_native_inputs_and_full_fixture_identity() {
    for case in fixture::CASES {
        let meta=metadata(case).expect("metadata");
        let golden=fixture::golden(case);
        assert_eq!(meta["fixture_sha256"],fixture::hash(&golden));
        if matches!(case,"T1"|"T2") {
            assert!(meta["native_inputs"].is_object(),"native receipts missing for {case}");
            assert_eq!(meta["native_inputs"],golden["native_inputs"]);
        } else {
            assert!(meta.get("native_inputs").is_none());
        }
    }
}
