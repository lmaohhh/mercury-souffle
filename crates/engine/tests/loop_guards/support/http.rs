use axum::{Json,Router,body::{Body,Bytes},extract::{State,OriginalUri},http::StatusCode,response::{IntoResponse,Response},routing::post};
use serde_json::{Value,json};
use std::{collections::VecDeque,convert::Infallible,sync::{Arc,Mutex,atomic::{AtomicUsize,Ordering::SeqCst}}};
use tokio::sync::{Notify,Semaphore};

pub struct Frame { pub body: String, pub json: bool, pub width: usize, pub hold: bool }
impl Frame {
    pub fn sse(body: String) -> Self { Self {body,json:false,width:7,hold:false} }
    pub fn json(body: Value) -> Self { Self {body:body.to_string(),json:true,width:7,hold:false} }
    pub fn held(mut self) -> Self { self.hold=true;self }
}
pub struct Script {
    pub frames: Mutex<VecDeque<Frame>>,
    pub requests: Mutex<Vec<Value>>,
    pub effects: Mutex<Vec<Value>>,
    pub calls: AtomicUsize,
    pub closed: AtomicUsize,
    pub started: Notify,
    pub effect_completed: Notify,
    pub release: Semaphore,
}
impl Default for Script {
    fn default() -> Self {Self {frames:Mutex::default(),requests:Mutex::default(),effects:Mutex::default(),calls:AtomicUsize::new(0),closed:AtomicUsize::new(0),started:Notify::new(),effect_completed:Notify::new(),release:Semaphore::new(0)}}
}
impl Script {
    pub fn new(frames: Vec<Frame>) -> Arc<Self> { Arc::new(Self { frames:Mutex::new(frames.into()),release:Semaphore::new(0),..Default::default() }) }
    pub fn sends(&self) -> usize { self.requests.lock().unwrap().len() }
    pub fn push(&self,frame:Frame) { self.frames.lock().unwrap().push_back(frame); }
}
pub struct Peer { pub url:String,pub script:Arc<Script>, task:tokio::task::JoinHandle<()> }
impl Drop for Peer { fn drop(&mut self) { self.task.abort(); } }
impl Peer {
    pub async fn start(script: Arc<Script>) -> Self {
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url=format!("http://{}",listener.local_addr().unwrap());
        let app=Router::new().route("/mcp",post(mcp).delete(||async{StatusCode::NO_CONTENT})).fallback(post(model)).with_state(script.clone());
        let task=tokio::spawn(async move{axum::serve(listener,app).await.unwrap()});
        Self {url,script,task}
    }
}
struct Closed(Arc<Script>);
impl Drop for Closed { fn drop(&mut self) {self.0.closed.fetch_add(1,SeqCst);} }
async fn model(State(script):State<Arc<Script>>,OriginalUri(uri):OriginalUri,Json(body):Json<Value>) -> Response {
    script.requests.lock().unwrap().push(json!({"path":uri.path(),"body":body}));
    let frame=script.frames.lock().unwrap().pop_front().unwrap_or_else(|| Frame::json(json!({"error":{"message":"unexpected-retry"}})));
    if frame.json { return ([("content-type","application/json")],frame.body).into_response(); }
    let chunks:Vec<_>=frame.body.as_bytes().chunks(frame.width).map(Bytes::copy_from_slice).collect();
    let witness=Closed(script.clone());
    let stream=futures_util::stream::unfold((chunks.into_iter(),frame.hold,Some(witness),script),|(mut chunks,hold,witness,script)|async move {
        if let Some(chunk)=chunks.next() { return Some((Ok::<_,Infallible>(chunk),(chunks,hold,witness,script))); }
        if hold { script.started.notify_one(); let _=script.release.acquire().await.unwrap(); }
        None
    });
    Response::builder().header("content-type","text/event-stream").body(Body::from_stream(stream)).unwrap()
}
async fn mcp(State(script):State<Arc<Script>>,Json(request):Json<Value>) -> Response {
    let result=match request["method"].as_str().unwrap_or_default() {
        "initialize"=>json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        "notifications/initialized"=>return StatusCode::ACCEPTED.into_response(),
        "tools/list"=>json!({"tools":[{"name":"effect","inputSchema":{"type":"object"}},{"name":"failure","inputSchema":{"type":"object"}},{"name":"blocked","inputSchema":{"type":"object"}}]}),
        "tools/call"=>{
            let index=script.calls.fetch_add(1,SeqCst);
            let name=&request["params"]["name"];
            if name == "blocked" { script.started.notify_one(); let _=script.release.acquire().await.unwrap(); }
            let value=if name == "failure" {json!({"isError":true,"error":"fixture failure"})} else {json!({"ok":true,"comment_id":index,"created_at":index})};
            script.effects.lock().unwrap().push(json!({"params":request["params"],"result":value}));
            script.effect_completed.notify_one();
            value
        }
        _=>return StatusCode::BAD_REQUEST.into_response(),
    };
    ([("mcp-session-id","guard-fixture")],Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))).into_response()
}
