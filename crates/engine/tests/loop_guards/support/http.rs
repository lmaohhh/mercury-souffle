use axum::{Json,Router,body::{Body,Bytes},extract::{State,OriginalUri,Path},http::{HeaderMap,StatusCode},response::{IntoResponse,Response},routing::{get,post}};
use serde_json::{Value,json};
use std::{collections::{BTreeMap,VecDeque},convert::Infallible,sync::{Arc,Mutex,atomic::{AtomicUsize,Ordering::SeqCst}}};
use tokio::sync::{Notify,Semaphore};

pub struct Frame { pub body: String, pub json: bool, pub width: usize, pub hold: bool, pub status: u16, pub body_witness: Option<Arc<BodyWitness>> }
impl Frame {
    pub fn sse(body: String) -> Self { Self {body,json:false,width:7,hold:false,status:200,body_witness:None} }
    pub fn json(body: Value) -> Self { Self {body:body.to_string(),json:true,width:7,hold:false,status:200,body_witness:None} }
    pub fn status(mut self, status:u16) -> Self { self.status=status;self }
    pub fn held(mut self) -> Self { self.hold=true;self }
    pub fn held_with_witness(mut self) -> (Self,Arc<BodyWitness>) {
        let witness=Arc::new(BodyWitness::default());
        self.hold=true;self.body_witness=Some(witness.clone());
        (self,witness)
    }
}
pub struct BodyWitness {
    pub drops: AtomicUsize,
    pub tail_reads: AtomicUsize,
    pub dropped: Semaphore,
}
impl Default for BodyWitness {
    fn default() -> Self { Self {drops:AtomicUsize::new(0),tail_reads:AtomicUsize::new(0),dropped:Semaphore::new(0)} }
}
pub struct CallGate {
    pub rpc_id: AtomicUsize,
    pub started: Semaphore,
    pub release: Semaphore,
    pub completed: Semaphore,
}
impl CallGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {rpc_id:AtomicUsize::new(0),started:Semaphore::new(0),release:Semaphore::new(0),completed:Semaphore::new(0)})
    }
    pub async fn entered(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(10),self.started.acquire()).await.expect("MCP dispatch deadline").unwrap().forget();
    }
    pub async fn finished(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(10),self.completed.acquire()).await.expect("MCP completion deadline").unwrap().forget();
    }
}
pub struct Script {
    pub trace: bool,
    pub frames: Mutex<VecDeque<Frame>>,
    pub requests: Mutex<Vec<Value>>,
    pub effects: Mutex<Vec<Value>>,
    pub tool_rows: Mutex<Option<Vec<Value>>>,
    pub served_tool_rows: Mutex<Vec<Vec<Value>>>,
    pub helper_requests: Mutex<Vec<Value>>,
    pub helper_completions: Mutex<Vec<String>>,
    pub call_gates: Mutex<BTreeMap<usize,Arc<CallGate>>>,
    pub body_gates: Mutex<BTreeMap<String,Arc<CallGate>>>,
    pub completion_order: Mutex<Vec<usize>>,
    pub workers: Mutex<Vec<tokio::task::AbortHandle>>,
    pub calls: AtomicUsize,
    pub closed: AtomicUsize,
    pub started: Notify,
    pub effect_completed: Notify,
    pub release: Semaphore,
}
impl Default for Script {
    fn default() -> Self {Self {trace:false,frames:Mutex::default(),requests:Mutex::default(),effects:Mutex::default(),tool_rows:Mutex::default(),served_tool_rows:Mutex::default(),helper_requests:Mutex::default(),helper_completions:Mutex::default(),call_gates:Mutex::default(),body_gates:Mutex::default(),completion_order:Mutex::default(),workers:Mutex::default(),calls:AtomicUsize::new(0),closed:AtomicUsize::new(0),started:Notify::new(),effect_completed:Notify::new(),release:Semaphore::new(0)}}
}
impl Script {
    pub fn new(frames: Vec<Frame>) -> Arc<Self> { Arc::new(Self { frames:Mutex::new(frames.into()),release:Semaphore::new(0),..Default::default() }) }
    pub fn traced(frames: Vec<Frame>) -> Arc<Self> { Arc::new(Self {trace:true,frames:Mutex::new(frames.into()),..Default::default()}) }
    pub fn gate(&self,index:usize) -> Arc<CallGate> {
        let gate=CallGate::new();
        assert!(self.call_gates.lock().unwrap().insert(index,gate.clone()).is_none());
        gate
    }
    pub fn gate_body(&self,body:&str) -> Arc<CallGate> {
        let gate=CallGate::new();
        assert!(self.body_gates.lock().unwrap().insert(body.into(),gate.clone()).is_none());
        gate
    }
    pub fn sends(&self) -> usize { self.requests.lock().unwrap().len() }
    pub fn push(&self,frame:Frame) { self.frames.lock().unwrap().push_back(frame); }
}
pub struct Peer { pub url:String,pub script:Arc<Script>, task:tokio::task::JoinHandle<()> }
impl Drop for Peer { fn drop(&mut self) {
    self.task.abort();
    for worker in self.script.workers.lock().unwrap().drain(..) {worker.abort();}
} }
impl Peer {
    pub async fn start(script: Arc<Script>) -> Self {
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url=format!("http://{}",listener.local_addr().unwrap());
        let app=Router::new().route("/mcp",post(mcp).delete(||async{StatusCode::NO_CONTENT})).route("/helper-wait/{slot}",get(helper_wait)).fallback(post(model)).with_state(script.clone());
        let task=tokio::spawn(async move{axum::serve(listener,app).await.unwrap()});
        if script.trace { eprintln!("[output-deadline] peer={:p} stage=listen url={url}",Arc::as_ptr(&script)); }
        Self {url,script,task}
    }
}
struct Closed {
    script: Arc<Script>, body_witness: Option<Arc<BodyWitness>>,
    request: usize, bytes: usize, total: usize, chunks: usize, started: std::time::Instant,
}
impl Closed {
    fn mark(&self,stage:&str) {
        if self.script.trace { eprintln!("[output-deadline] peer={:p} request={} stage={stage} yielded_bytes={} total_bytes={} chunks={} elapsed_ms={}",Arc::as_ptr(&self.script),self.request,self.bytes,self.total,self.chunks,self.started.elapsed().as_millis()); }
    }
    fn yielded(&mut self,bytes:usize) {
        if !self.script.trace { return; }
        self.bytes+=bytes; self.chunks+=1;
        if self.chunks==1 || self.chunks%4096==0 || self.bytes==self.total { self.mark("body-yield"); }
    }
}
impl Drop for Closed {
    fn drop(&mut self) {
        self.script.closed.fetch_add(1,SeqCst);
        if let Some(witness)=&self.body_witness {
            witness.drops.fetch_add(1,SeqCst);
            witness.dropped.add_permits(1);
        }
        self.mark("body-drop");
    }
}
async fn model(State(script):State<Arc<Script>>,OriginalUri(uri):OriginalUri,Json(body):Json<Value>) -> Response {
    let request={let mut requests=script.requests.lock().unwrap();requests.push(json!({"path":uri.path(),"body":body}));requests.len()};
    let frame=script.frames.lock().unwrap().pop_front().unwrap_or_else(|| Frame::json(json!({"error":{"message":"unexpected-retry"}})));
    if script.trace { eprintln!("[output-deadline] peer={:p} request={request} stage=http-accepted path={} body_bytes={} width={} hold={} json={}",Arc::as_ptr(&script),uri.path(),frame.body.len(),frame.width,frame.hold,frame.json); }
    if frame.json { return (StatusCode::from_u16(frame.status).unwrap(),[("content-type","application/json")],frame.body).into_response(); }
    let chunks:Vec<_>=frame.body.as_bytes().chunks(frame.width).map(Bytes::copy_from_slice).collect();
    let witness=Closed {script:script.clone(),body_witness:frame.body_witness,request,bytes:0,total:frame.body.len(),chunks:0,started:std::time::Instant::now()};
    let stream=futures_util::stream::unfold((chunks.into_iter(),frame.hold,Some(witness),script),|(mut chunks,hold,mut witness,script)|async move {
        if let Some(chunk)=chunks.next() {
            if let Some(closed)=witness.as_mut() { closed.yielded(chunk.len()); }
            return Some((Ok::<_,Infallible>(chunk),(chunks,hold,witness,script)));
        }
        if hold {
            if let Some(closed)=witness.as_ref() { closed.mark("held-wait"); }
            script.started.notify_one();
            let _=script.release.acquire().await.unwrap();
            if let Some(body)=witness.as_ref().and_then(|closed|closed.body_witness.as_ref()) {
                body.tail_reads.fetch_add(1,SeqCst);
                return Some((Ok(Bytes::from_static(b"data: HELD_TAIL_MUST_NOT_BE_READ\n\n")),(chunks,false,witness,script)));
            }
        }
        if let Some(closed)=witness.as_ref() { closed.mark("body-eof"); }
        None
    });
    Response::builder().header("content-type","text/event-stream").body(Body::from_stream(stream)).unwrap()
}
async fn mcp(State(script):State<Arc<Script>>,Json(request):Json<Value>) -> Response {
    let result=match request["method"].as_str().unwrap_or_default() {
        "initialize"=>json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        "notifications/initialized"=>return StatusCode::ACCEPTED.into_response(),
        "tools/list"=>{
            let rows=script.tool_rows.lock().unwrap().clone().unwrap_or_else(||vec![
                json!({"name":"effect","inputSchema":{"type":"object"}}),
                json!({"name":"failure","inputSchema":{"type":"object"}}),
                json!({"name":"blocked","inputSchema":{"type":"object"}}),
            ]);
            script.served_tool_rows.lock().unwrap().push(rows.clone());
            json!({"tools":rows})
        },
        "tools/call"=>{
            let index=script.calls.fetch_add(1,SeqCst);
            let body=request["params"]["arguments"]["body"].as_str().unwrap_or_default();
            let gate=script.body_gates.lock().unwrap().get(body).cloned()
                .or_else(||script.call_gates.lock().unwrap().get(&index).cloned());
            // Remote effects may outlive their HTTP waiter. Keep fixture work
            // separately owned so cancellation cannot make the peer falsely safe.
            let worker=tokio::spawn(mcp_effect(script.clone(),request.clone(),index,gate));
            script.workers.lock().unwrap().push(worker.abort_handle());
            worker.await.expect("owned MCP fixture worker")
        }
        _=>return StatusCode::BAD_REQUEST.into_response(),
    };
    ([("mcp-session-id","guard-fixture")],Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))).into_response()
}

async fn mcp_effect(script:Arc<Script>,request:Value,index:usize,gate:Option<Arc<CallGate>>)->Value {
    let name=&request["params"]["name"];
    if let Some(gate)=&gate {
        gate.rpc_id.store(request["id"].as_u64().expect("native numeric MCP id") as usize,SeqCst);
        gate.started.add_permits(1);
        gate.release.acquire().await.unwrap().forget();
    } else if name == "blocked" {
        script.started.notify_one();script.release.acquire().await.unwrap().forget();
    }
    let mut value=if name == "failure" {json!({"isError":true,"error":"fixture failure"})}
        else if name.as_str().is_some_and(|name|name.starts_with("policy_")) {json!({"ok":true,"fixture":"stable native policy result"})}
        else {json!({"ok":true,"comment_id":index,"created_at":index})};
    if name == "failure" && gate.is_some() {value["fixture_request_id"]=request["id"].clone();}
    script.effects.lock().unwrap().push(json!({"params":request["params"],"result":value}));
    script.completion_order.lock().unwrap().push(index);
    script.effect_completed.notify_one();
    if let Some(gate)=gate {gate.completed.add_permits(1);}
    value
}

async fn helper_wait(State(script):State<Arc<Script>>,Path(slot):Path<String>,headers:HeaderMap)->Response {
    let gate=script.body_gates.lock().unwrap().get(&format!("http:{slot}")).cloned().expect("owned helper HTTP gate");
    let kernel=headers.get("x-fixture-kernel").unwrap().to_str().unwrap().parse::<u32>().unwrap();
    let process=headers.get("x-fixture-process").unwrap().to_str().unwrap().parse::<u32>().unwrap();
    script.helper_requests.lock().unwrap().push(json!({"slot":slot,"kernel_pid":kernel,"process_pid":process}));
    // This worker owns accepted remote work independently of a killed terminal
    // process/disconnected HTTP waiter. Peer::drop aborts the exact owned worker.
    let state=script.clone();let worker=tokio::spawn(async move {
        gate.started.add_permits(1);gate.release.acquire().await.unwrap().forget();
        state.helper_completions.lock().unwrap().push(slot.clone());gate.completed.add_permits(1);
        format!("completed-{slot}\n")
    });
    script.workers.lock().unwrap().push(worker.abort_handle());
    worker.await.expect("owned helper HTTP completion").into_response()
}
