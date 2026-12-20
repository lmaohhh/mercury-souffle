//! Engine-owned persistent CPython execution; separate from the Python plugin host.
use anyhow::{Context, Result, anyhow, ensure};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use ring::{constant_time, rand::{SecureRandom, SystemRandom}};
use serde_json::{Value, json};
use std::{collections::{BTreeMap, BTreeSet}, io::Write, path::{Path, PathBuf}, process::Stdio, time::{Duration, Instant}};
use tempfile::{Builder as TempBuilder, TempDir};
use tokio::{io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader}, net::{TcpListener, TcpStream}, process::{ChildStdin, ChildStdout}, sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

pub const NESTED_TOOL_NAMES: [&str; 7] = ["web_search", "web_extract", "read_file", "write_file", "search_files", "patch", "terminal"];
const TIMEOUT: Duration = Duration::from_secs(300);
const RPC_BUDGET: usize = 50;
const MAX_RPC_LINE: usize = 64 * 1024;
const MAX_RPC_REPLY: usize = 1024 * 1024;
const MAX_FRAME: usize = 24 * 1024 * 1024;
const STDOUT_CAP: usize = 50_000;
const STDERR_CAP: usize = 10_000;
const SPILL_CAP: usize = 5_000_000;

#[derive(Clone, Debug)]
pub struct RpcCall { pub name: String, pub args: Value }

/// OpenAI-compatible tool exposed by the engine catalog.
pub fn spec() -> Value { json!({"type":"function","function":{
    "name":"execute_code",
    "description":"Run Python in a persistent CPython session kernel. Variables and imports survive ordinary cells; reset=true, timeout, interruption, SystemExit, or kernel death loses state. Each cell may call enabled Mercury tools through authenticated, budgeted RPC. This is not an isolation jail: Python can use the local user's filesystem and processes, so Mercury requests ordinary execute_code approval before running source. Nested terminal calls are foreground only.",
    "parameters":{"type":"object","additionalProperties":false,"properties":{
        "code":{"type":"string","minLength":1,"description":"Python source to execute"},
        "reset":{"type":"boolean","default":false,"description":"Discard persistent state before running this cell"}},"required":["code"]}}}) }

pub fn output_spec() -> Value { json!({"type":"function","function":{
    "name":"code_output_read",
    "description":"Page a private, redacted execute_code stdout artifact by its opaque handle. Handles belong to this conversation and are removed when it closes.",
    "parameters":{"type":"object","additionalProperties":false,"properties":{
        "handle":{"type":"string","description":"stdout_spill_handle returned by execute_code"},
        "offset":{"type":"integer","minimum":0,"default":0,"description":"UTF-8 byte offset returned as next_offset"},
        "limit":{"type":"integer","minimum":1,"maximum":50000,"default":20000}},"required":["handle"]}}}) }

/// `None` means legacy defaults. An explicit empty grant denies every nested tool.
pub fn allowed_tools(enabled: Option<&BTreeSet<String>>) -> BTreeSet<String> {
    match enabled {
        None => NESTED_TOOL_NAMES.iter().map(|v| (*v).to_owned()).collect(),
        Some(names) => NESTED_TOOL_NAMES.iter().filter(|v| names.contains(**v)).map(|v| (*v).to_owned()).collect(),
    }
}

/// Generate stable Hermes-style Python signatures for exactly this cell's grant.
pub fn generate_tools_module(enabled: &BTreeSet<String>) -> String {
    let mut out = String::from(r#"""Auto-generated Hermes-compatible Mercury tool stubs."""
import json, shlex, socket, threading, time
_endpoint = ""
_token = ""
_generation = 0
_lock = threading.Lock()
_sequence = 0

def _set_cell(endpoint, token, generation):
    global _endpoint, _token, _generation
    with _lock:
        _endpoint, _token, _generation = endpoint, token, generation

def _call(tool, args):
    global _sequence
    with _lock:
        _sequence += 1
        request_id = _sequence
        endpoint, token, generation = _endpoint, _token, _generation
    host, port = endpoint.rsplit(":", 1)
    request = json.dumps({"id":request_id,"tool":tool,"args":args,"token":token,"generation":generation}, ensure_ascii=False).encode("utf-8") + b"\n"
    if len(request) > 65536: raise ValueError("execute_code RPC request exceeds 64 KiB")
    with socket.create_connection((host, int(port)), timeout=300) as conn:
        conn.sendall(request)
        buf = bytearray()
        while not buf.endswith(b"\n"):
            chunk = conn.recv(min(65536, 1048576 - len(buf)))
            if not chunk: raise RuntimeError("Mercury tool dispatcher disconnected")
            buf.extend(chunk)
            if len(buf) > 1048576: raise ValueError("execute_code RPC response exceeds 1 MiB")
    reply = json.loads(buf.decode("utf-8"))
    if reply.get("id") != request_id: raise RuntimeError("execute_code RPC response id mismatch")
    return reply.get("result")

def json_parse(text):
    """Parse JSON tolerating raw control characters and a UTF-8 BOM."""
    if isinstance(text, str) and text.startswith("\ufeff"): text = text[1:]
    return json.loads(text, strict=False)

def shell_quote(value):
    """Quote a string for shell interpolation."""
    return shlex.quote(value)

def retry(fn, max_attempts=3, delay=2):
    """Retry a function with exponential backoff."""
    last_error = None
    for attempt in range(max_attempts):
        try: return fn()
        except Exception as error:
            last_error = error
            if attempt + 1 < max_attempts: time.sleep(delay * (2 ** attempt))
    raise last_error

"#);
    let stubs = [
        ("web_search", "query: str, limit: int = 5", "Search the web; returns a dict.", "{'query':query,'limit':limit}"),
        ("web_extract", "urls: list, char_limit: int = None", "Extract text from URLs; returns a dict.", "{'urls':urls,'char_limit':char_limit}"),
        ("read_file", "path: str, offset: int = 1, limit: int = 2000", "Read a paginated text file; lines are 1-indexed.", "{'path':path,'offset':offset,'limit':limit}"),
        ("write_file", "path: str, content: str, cross_profile: bool = False", "Create or replace a text file after approval.", "{'path':path,'content':content,'cross_profile':cross_profile}"),
        ("search_files", "pattern: str, target: str = 'content', path: str = None, file_glob: str = None, limit: int = 50, offset: int = 0, output_mode: str = 'content', context: int = 0, order: str = 'discovery'", "Search file contents or names.", "{'pattern':pattern,'target':target,'path':path,'file_glob':file_glob,'limit':limit,'offset':offset,'output_mode':output_mode,'context':context,'order':order}"),
        ("patch", "path: str = None, old_string: str = None, new_string: str = None, replace_all: bool = False, mode: str = None, patch: str = None, cross_profile: bool = False", "Targeted find-and-replace or V4A patch.", "{'path':path,'old_string':old_string,'new_string':new_string,'replace_all':replace_all,'mode':mode,'patch':patch,'cross_profile':cross_profile}"),
        ("terminal", "command: str, timeout: int = None, workdir: str = None", "Run a foreground shell command only.", "{'command':command,'timeout':timeout,'workdir':workdir}"),
    ];
    for (name, signature, doc, args) in stubs {
        if enabled.contains(name) { out.push_str(&format!("def {name}({signature}):\n    \"\"\"{doc}\"\"\"\n    return _call({name:?}, {args})\n\n")); }
    }
    out
}

#[derive(Default)]
pub struct KernelRegistry { kernels: BTreeMap<KernelKey, Kernel>, artifacts: Option<TempDir> }
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct KernelKey { owner: String, interpreter: String, tools: Vec<String> }

impl KernelRegistry {
    /// The callback is the owning turn's normal Mercury dispatcher, never a plugin-host shortcut.
    pub async fn execute<F>(&mut self, owner: &str, code: &str, reset: bool, enabled: BTreeSet<String>, cancel: &CancellationToken, mut dispatch:F) -> Value
    where F: std::ops::AsyncFnMut(RpcCall) -> Value {
        if code.trim().is_empty() { return json!({"status":"error","error":"No Python source was provided"}); }
        if code.len() > 1024 * 1024 { return json!({"status":"error","error":"Python source exceeds 1 MiB"}); }
        let interpreter = interpreter_name();
        let key = KernelKey { owner:owner.to_owned(), interpreter:interpreter.clone(), tools:enabled.iter().cloned().collect() };
        let state_reset = reset && self.kernels.remove(&key).is_some();
        if !self.kernels.contains_key(&key) {
            if self.kernels.len() >= 4 {
                if let Some(oldest)=self.kernels.iter().min_by_key(|(_,kernel)|kernel.last_used).map(|(key,_)|key.clone()) { self.kernels.remove(&oldest); }
            }
            match Kernel::spawn(&interpreter, &enabled).await {
                Ok(kernel) => { self.kernels.insert(key.clone(),kernel); }
                Err(error) => return json!({"status":"error","error":format!("Could not start CPython kernel: {error:#}")}),
            }
        }
        let started = Instant::now();
        let (reused, outcome) = {
            let kernel = self.kernels.get_mut(&key).expect("kernel inserted");
            let reused=kernel.execution_count>0;
            let outcome=kernel.run_cell(code,&enabled,cancel,&mut dispatch).await;
            kernel.last_used=Instant::now();
            (reused,outcome)
        };
        match outcome {
            Ok((status, mut payload)) => {
                let calls = payload["tool_calls_made"].as_u64().unwrap_or(0);
                let ended = payload["status"] == "exit";
                let dead = status == "dead";
                if let Some(kernel) = self.kernels.get_mut(&key) { kernel.execution_count = payload["execution_count"].as_u64().unwrap_or(kernel.execution_count+1); }
                let result = self.finish_result(&key,&status,&mut payload,reused,state_reset,started.elapsed().as_secs_f64(),calls);
                if matches!(status.as_str(),"timeout"|"interrupted"|"dead") || ended { self.kernels.remove(&key); }
                if dead { return json!({"status":"error","error":"CPython kernel died while running the cell","kernel":{"state_lost":true},"duration_seconds":started.elapsed().as_secs_f64()}); }
                result
            }
            Err(error) => {
                self.kernels.remove(&key);
                json!({"status":"error","error":format!("CPython kernel protocol failed: {error:#}"),"kernel":{"state_lost":true},"duration_seconds":started.elapsed().as_secs_f64()})
            }
        }
    }

    fn finish_result(&mut self,key:&KernelKey,status:&str,payload:&mut Value,reused:bool,state_reset:bool,duration:f64,calls:u64)->Value {
        let mut stdout = payload["stdout"].as_str().unwrap_or_default().to_owned();
        if let Some(name)=payload["spill_name"].as_str() {
            if let Some(kernel)=self.kernels.get(key) { if let Ok(full)=read_cell_spill(&kernel.staging,name) { stdout=full; } }
            if let Some(kernel)=self.kernels.get(key) { remove_cell_spill(&kernel.staging,name); }
        }
        let stderr=sanitize(payload["stderr"].as_str().unwrap_or_default());
        stdout=sanitize(&stdout);
        let mut result=json!({"status":status,"output":head_tail(&stdout,STDOUT_CAP),"stderr":head_tail(&stderr,STDERR_CAP),
            "stdout_bytes_total":stdout.len(),"stdout_bytes_captured":stdout.len().min(STDOUT_CAP),
            "stdout_bytes_omitted":stdout.len().saturating_sub(STDOUT_CAP),"stdout_truncated":stdout.len()>STDOUT_CAP,
            "tool_calls_made":calls,"duration_seconds":duration,
            "kernel":{"mode":"session","reused":reused,"execution_count":payload["execution_count"],"state_reset":state_reset}});
        if !stderr.is_empty() { result["output"]=json!(format!("{}\n--- stderr ---\n{}",result["output"].as_str().unwrap_or_default(),head_tail(&stderr,STDERR_CAP))); }
        if stdout.len()>STDOUT_CAP {
            if self.artifacts.is_none(){ self.artifacts=TempBuilder::new().prefix("mercury-code-artifacts-").tempdir().ok(); }
            if let Some(dir)=self.artifacts.as_ref(){
                match write_artifact(dir,&stdout){
                    Ok(handle)=>{result["stdout_spill_handle"]=json!(handle);result["warning"]=json!("Output was redacted before the inline byte cap and stored in a private session artifact. Use code_output_read(handle, offset, limit) to page it; the handle is removed when this conversation closes.");}
                    Err(_)=>result["warning"]=json!("Output was redacted before the inline byte cap; spill publication failed and omitted bytes are unavailable.")
                }
            }
        }
        if payload["stdout_clipped"]==true {
            result["runner_output_capped"]=json!(true);
            let cap_notice="The CPython runner retained at most 1,250,000 characters (maximum 5,000,000 UTF-8 bytes) for this cell; output was redacted before the inline cap.";
            let combined=result["warning"].as_str().map_or_else(||cap_notice.to_owned(),|old|format!("{old} {cap_notice}"));
            result["warning"]=json!(combined);
        }
        if status=="timeout" {let message="Cell timed out after 300s; its CPython kernel was terminated and state was lost. The next call starts fresh.";result["error"]=json!(message);result["output"]=json!(format!("⏰ {message}"));}
        if status=="interrupted" {result["error"]=json!("Interrupted; the CPython kernel was terminated and state was lost.");result["output"]=json!("[execution interrupted]");}
        if payload["status"]!="exit" { if let Some(trace)=payload["traceback"].as_str().filter(|s|!s.is_empty()) { result["error"]=json!(sanitize(trace)); result["status"]=json!("error");result["output"]=json!(format!("{}\n--- traceback ---\n{}",result["output"].as_str().unwrap_or_default(),sanitize(trace))); } }
        if payload["status"]=="exit" { result["kernel"]["ended"]=json!(true); }
        result
    }

    /// Page an owner-scoped sanitized stdout artifact by opaque handle.
    pub fn read_artifact(&self, handle:&str, offset:usize, limit:usize)->Result<Value>{
        ensure!(handle.starts_with("artifact-") && handle.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'),"Invalid code-output artifact handle");
        ensure!((1..=50_000).contains(&limit),"Artifact page limit must be between 1 and 50,000 bytes");
        let dir=self.artifacts.as_ref().context("No code-output artifacts are available in this session")?;
        let path=dir.path().join(format!("{handle}.txt"));
        let metadata=std::fs::symlink_metadata(&path)?;
        ensure!(metadata.is_file()&&metadata.len()<=SPILL_CAP as u64,"Artifact is not a bounded regular file");
        let text=std::fs::read_to_string(path)?;
        let mut start=offset.min(text.len());while !text.is_char_boundary(start){start-=1;}
        let mut end=start.saturating_add(limit).min(text.len());while !text.is_char_boundary(end){end-=1;}
        Ok(json!({"handle":handle,"content":&text[start..end],"offset":start,"next_offset":if end<text.len(){json!(end)}else{Value::Null},"total_bytes":text.len()}))
    }

    pub async fn shutdown(&mut self) {
        let kernels=std::mem::take(&mut self.kernels);
        for (_,mut kernel) in kernels { kernel.stop().await; }
        self.artifacts.take();
    }
}

struct Kernel { child:Box<dyn ChildWrapper>, stdin:ChildStdin, frames:mpsc::Receiver<Result<Value,String>>, reader:tokio::task::JoinHandle<()>, staging:TempDir, execution_count:u64, last_used:Instant }
impl Kernel {
    async fn spawn(interpreter:&str,enabled:&BTreeSet<String>)->Result<Self>{
        let staging=TempBuilder::new().prefix("mercury-code-kernel-").tempdir().context("Could not create Mercury-managed CPython scratch")?;
        #[cfg(unix)] { use std::os::unix::fs::PermissionsExt;std::fs::set_permissions(staging.path(),std::fs::Permissions::from_mode(0o700))?; }
        write_private(&staging.path().join("hermes_tools.py"),generate_tools_module(enabled).as_bytes())?;
        let runner_path=staging.path().join("mercury_kernel_runner.py");write_private(&runner_path,RUNNER.as_bytes())?;
        let sentinel=random_token("MERCURY-KERNEL-")?;
        let mut command=CommandWrap::with_new(interpreter,|cmd|{
            cmd.arg(&runner_path).current_dir(staging.path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).env_clear();
            for (key,value) in child_environment(){cmd.env(key,value);}
            cmd.env("MERCURY_KERNEL_SENTINEL",&sentinel).env("MERCURY_KERNEL_SPILL_DIR",staging.path());
        });
        crate::processes::wrap_process_group(&mut command);
        let mut child=command.spawn().context("Could not spawn CPython")?;
        let stdin=child.stdin().take().context("CPython stdin was not piped")?;
        let stdout=child.stdout().take().context("CPython stdout was not piped")?;
        let (send,frames)=mpsc::channel(1);
        let reader=tokio::spawn(read_frames(stdout,sentinel,send));
        Ok(Self{child,stdin,frames,reader,staging,execution_count:0,last_used:Instant::now()})
    }
    async fn run_cell<F>(&mut self,code:&str,allowed:&BTreeSet<String>,cancel:&CancellationToken,dispatch:&mut F)->Result<(String,Value)>
    where F: std::ops::AsyncFnMut(RpcCall)->Value {
        let generation=self.execution_count.checked_add(1).context("Kernel generation exhausted")?;
        let token=random_token("cell-")?;let spill_name=format!("cell-{generation}-{}.txt",random_token("")?);
        let listener=TcpListener::bind(("127.0.0.1",0)).await.context("Could not bind authenticated cell RPC")?;let addr=listener.local_addr()?;
        let request=json!({"id":generation,"generation":generation,"token":token,"code":code,
            "rpc_endpoint":format!("{}:{}",addr.ip(),addr.port()),"spill_name":spill_name});
        let bytes=serde_json::to_vec(&request)?;ensure!(bytes.len()<=MAX_FRAME,"Cell request exceeds protocol bound");
        self.stdin.write_all(&bytes).await?;self.stdin.write_all(b"\n").await?;self.stdin.flush().await?;
        let deadline=tokio::time::Instant::now()+TIMEOUT;let mut calls=0usize;
        loop { tokio::select!{biased;
            _=cancel.cancelled()=>return Ok(("interrupted".into(),json!({"status":"interrupted","execution_count":generation,"tool_calls_made":calls}))),
            _=tokio::time::sleep_until(deadline)=>return Ok(("timeout".into(),json!({"status":"timeout","execution_count":generation,"tool_calls_made":calls}))),
            frame=self.frames.recv()=>match frame {
                Some(Ok(mut payload)) if payload["id"].as_u64()==Some(generation)=>{
                    payload["tool_calls_made"]=json!(calls);
                    let status=match payload["status"].as_str().unwrap_or("error"){"ok"|"exit"=>"success","error"=>"error",_=>"error"}.to_owned();return Ok((status,payload));
                },
                Some(Ok(_))=>return Err(anyhow!("Mismatched CPython response generation")),
                Some(Err(error))=>return Ok(("dead".into(),json!({"status":"dead","error":error,"execution_count":generation,"tool_calls_made":calls}))),
                None=>return Ok(("dead".into(),json!({"status":"dead","execution_count":generation,"tool_calls_made":calls}))),
            },
            accepted=listener.accept()=>{
                let(mut stream,_)=accepted.context("RPC listener failed")?;
                let request=read_rpc(&mut stream).await;
                let id=request.as_ref().ok().and_then(|value|value["id"].as_u64()).unwrap_or(0);
                let response=match request {
                    Ok(request)=>{
                        let authentic=request["token"].as_str().is_some_and(|s|constant_time::verify_slices_are_equal(s.as_bytes(),token.as_bytes()).is_ok());
                        let current=request["generation"].as_u64()==Some(generation);let name=request["tool"].as_str().unwrap_or_default();
                        if !authentic||!current {json!({"error":"Unauthorized or stale execute_code cell RPC"})}
                        else if !allowed.contains(name){json!({"error":format!("Tool '{name}' is not enabled for this cell")})}
                        else if calls>=RPC_BUDGET {json!({"error":format!("Tool call limit reached ({RPC_BUDGET})")})}
                        else if !request["args"].is_object(){json!({"error":"Tool arguments must be an object"})}
                        else {calls+=1;tokio::select!{biased;
                            _=cancel.cancelled()=>return Ok(("interrupted".into(),json!({"status":"interrupted","execution_count":generation,"tool_calls_made":calls}))),
                            _=tokio::time::sleep_until(deadline)=>return Ok(("timeout".into(),json!({"status":"timeout","execution_count":generation,"tool_calls_made":calls}))),
                            value=dispatch(RpcCall{name:name.to_owned(),args:request["args"].clone()})=>value,
                        }}
                    },Err(error)=>json!({"error":format!("Invalid RPC request: {error:#}")})
                };
                let bytes=serde_json::to_vec(&json!({"id":id,"result":response})).unwrap_or_else(|_|b"{\"id\":0,\"result\":{\"error\":\"RPC encode failed\"}}".to_vec());
                if bytes.len()<=MAX_RPC_REPLY {let _=stream.write_all(&bytes).await;let _=stream.write_all(b"\n").await;} else {let limited=json!({"id":id,"result":{"error":"Nested tool result exceeds 1 MiB"}}).to_string();let _=stream.write_all(limited.as_bytes()).await;let _=stream.write_all(b"\n").await;}
            }
        }}
    }
    async fn stop(&mut self){let _=self.child.start_kill();let _=timeout(Duration::from_secs(5),self.child.wait()).await;self.reader.abort();}
}
impl Drop for Kernel { fn drop(&mut self){let _=self.child.start_kill();self.reader.abort();} }

async fn read_rpc(stream:&mut TcpStream)->Result<Value>{
    let mut line=Vec::with_capacity(1024);let mut bytes=[0u8;4096];loop{let n=stream.read(&mut bytes).await?;ensure!(n>0,"RPC client disconnected");if let Some(i)=bytes[..n].iter().position(|b|*b==b'\n'){ensure!(line.len()+i<=MAX_RPC_LINE,"RPC request exceeds 64 KiB");line.extend_from_slice(&bytes[..i]);break;}ensure!(line.len()+n<=MAX_RPC_LINE,"RPC request exceeds 64 KiB");line.extend_from_slice(&bytes[..n]);}Ok(serde_json::from_slice(&line)?)
}
async fn read_frames(mut stdout:ChildStdout,sentinel:String,sender:mpsc::Sender<Result<Value,String>>){
    let mut reader=BufReader::new(&mut stdout);let mut line=Vec::new();loop{line.clear();match reader.read_until(b'\n',&mut line).await{Ok(0)=>{let _=sender.send(Err("CPython exited before a cell frame".into())).await;return},Ok(_)=>{},Err(error)=>{let _=sender.send(Err(error.to_string())).await;return}}
        let text=String::from_utf8_lossy(&line);let Some(length)=text.strip_prefix(&sentinel).and_then(|s|s.trim().parse::<usize>().ok()) else {continue};
        if length>MAX_FRAME{let _=sender.send(Err("CPython response exceeds 24 MiB".into())).await;return;}let mut body=vec![0;length];if let Err(error)=reader.read_exact(&mut body).await{let _=sender.send(Err(error.to_string())).await;return;}match serde_json::from_slice(&body){Ok(value)=>if sender.send(Ok(value)).await.is_err(){return},Err(error)=>{let _=sender.send(Err(error.to_string())).await;return}}
    }
}
fn interpreter_name()->String{std::env::var("MERCURY_CODE_PYTHON").ok().filter(|s|!s.trim().is_empty()).unwrap_or_else(||if cfg!(windows){"python.exe".into()}else{"python3".into()})}
fn child_environment()->Vec<(String,String)>{
    const SAFE:&[&str]=&["PATH","HOME","USER","LOGNAME","LANG","LC_ALL","LC_CTYPE","TMP","TEMP","TMPDIR","SYSTEMROOT","SYSTEMDRIVE","WINDIR","COMSPEC","PATHEXT","OS","PROCESSOR_ARCHITECTURE","NUMBER_OF_PROCESSORS","PUBLIC","ALLUSERSPROFILE","PROGRAMDATA","PROGRAMFILES","PROGRAMFILES(X86)","PROGRAMW6432","APPDATA","LOCALAPPDATA","USERPROFILE","USERDOMAIN","USERNAME","HOMEDRIVE","HOMEPATH"];
    std::env::vars().filter(|(name,_)|SAFE.contains(&name.to_ascii_uppercase().as_str())).filter(|(name,_)|!["KEY","TOKEN","SECRET","PASSWORD","PASSWD","AUTH","CREDENTIAL","COOKIE","DSN"].iter().any(|part|name.to_ascii_uppercase().contains(part))).collect()
}
fn random_token(prefix:&str)->Result<String>{let mut bytes=[0u8;24];SystemRandom::new().fill(&mut bytes).map_err(|_|anyhow!("System random unavailable"))?;let mut value=prefix.to_owned();for byte in bytes{use std::fmt::Write;write!(&mut value,"{byte:02x}")?;}Ok(value)}
fn write_private(path:&Path,bytes:&[u8])->Result<()>{let mut options=std::fs::OpenOptions::new();options.write(true).create_new(true);#[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}let mut file=options.open(path)?;file.write_all(bytes)?;file.sync_all()?;Ok(())}
fn read_cell_spill(staging:&TempDir,name:&str)->Result<String>{ensure!(!name.is_empty()&&Path::new(name).file_name().is_some_and(|leaf|leaf==name),"Invalid spill name");let path=staging.path().join(name);let metadata=std::fs::symlink_metadata(&path)?;ensure!(metadata.is_file()&&metadata.len()<=SPILL_CAP as u64,"Cell spill is not a bounded regular file");let data=std::fs::read(path)?;ensure!(data.len()<=SPILL_CAP,"Cell spill exceeds byte cap");Ok(String::from_utf8_lossy(&data).into_owned())}
fn remove_cell_spill(staging:&TempDir,name:&str){if Path::new(name).file_name().is_some_and(|leaf|leaf==name){let _=std::fs::remove_file(staging.path().join(name));}}
fn write_artifact(dir:&TempDir,text:&str)->Result<String>{let handle=random_token("artifact-")?;let path=dir.path().join(format!("{handle}.txt"));let mut options=std::fs::OpenOptions::new();options.write(true).create_new(true);#[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}let mut file=options.open(path)?;let mut end=text.len().min(SPILL_CAP);while !text.is_char_boundary(end){end-=1;}file.write_all(&text.as_bytes()[..end])?;file.sync_all()?;Ok(handle)}
fn sanitize(text:&str)->String{use std::sync::LazyLock;static ANSI:LazyLock<regex::Regex>=LazyLock::new(||regex::Regex::new(r"(?:\x1B\[[0-?]*[ -/]*[@-~]|\x1B\][^\x07]*(?:\x07|\x1B\\))").unwrap());crate::privacy::redact_capture(&ANSI.replace_all(text,""),&[])}
fn head_tail(text:&str,cap:usize)->String{if text.len()<=cap{return text.to_owned();}let head_budget=cap*2/5;let tail_budget=cap-head_budget;let mut head=head_budget.min(text.len());while !text.is_char_boundary(head){head-=1;}let mut tail=text.len().saturating_sub(tail_budget);while !text.is_char_boundary(tail){tail+=1;}format!("{}\n[… {} bytes omitted …]\n{}",&text[..head],text.len().saturating_sub(head+text.len()-tail),&text[tail..])}

const RUNNER:&str=r#"import contextlib, importlib, io, json, os, sys, traceback
_SENTINEL=os.environ["MERCURY_KERNEL_SENTINEL"]
_SPILL_DIR=os.environ["MERCURY_KERNEL_SPILL_DIR"]
_CAP=1250000
_GLOBALS={"__name__":"__main__","__builtins__":__builtins__}
class _Capture:
    def __init__(self,cap): self.cap,self.parts,self.size,self.clipped=cap,[],0,False
    def write(self,text):
        keep=text[:max(0,self.cap-self.size)]
        if keep: self.parts.append(keep);self.size+=len(keep)
        if len(keep)<len(text): self.clipped=True
        return len(text)
    def flush(self): pass
    def getvalue(self): return "".join(self.parts)
def _spill(text,name):
    path=os.path.join(_SPILL_DIR,name)
    fd=os.open(path,os.O_WRONLY|os.O_CREAT|os.O_EXCL|getattr(os,"O_NOFOLLOW",0),0o600)
    with os.fdopen(fd,"w",encoding="utf-8",errors="replace") as stream: stream.write(text[:_CAP])
    return path
def _reply(payload):
    body=json.dumps(payload,ensure_ascii=False).encode("utf-8")
    sys.__stdout__.buffer.write(("\n"+_SENTINEL+" "+str(len(body))+"\n").encode("utf-8"));sys.__stdout__.buffer.write(body);sys.__stdout__.buffer.flush()
for line in sys.stdin:
    request={}
    try:
        request=json.loads(line);out,err=_Capture(_CAP),_Capture(100000);status,trace="ok",""
        tools=importlib.import_module("hermes_tools");tools._set_cell(request["rpc_endpoint"],request["token"],request["generation"])
        try:
            with contextlib.redirect_stdout(out),contextlib.redirect_stderr(err): exec(compile(request["code"],"<execute_code-cell>","exec"),_GLOBALS)
        except SystemExit as error: status,trace="exit","SystemExit: "+repr(error.code)
        except BaseException: status,trace="error",traceback.format_exc()
        stdout,stderr=out.getvalue(),err.getvalue();clipped=out.clipped
        spill=""
        if stdout:
            try: spill=_spill(stdout,request["spill_name"])
            except OSError: pass
        _reply({"id":request["id"],"status":status,"stdout":stdout[:50000],"stderr":stderr[:100000],"traceback":trace,"spill_name":request["spill_name"] if spill else "","stdout_clipped":clipped,"execution_count":request["generation"],"tool_calls_made":0})
        if status=="exit": break
    except BaseException: _reply({"id":request.get("id",0),"status":"error","stdout":"","stderr":"","traceback":traceback.format_exc(),"execution_count":request.get("generation",0),"tool_calls_made":0})
"#;

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn generated_surface_is_deterministic_and_empty_allowlist_denies(){let empty=BTreeSet::new();let module=generate_tools_module(&empty);assert!(module.contains("def json_parse("));assert!(module.contains("def shell_quote("));assert!(module.contains("def retry("));for name in NESTED_TOOL_NAMES{assert!(!module.contains(&format!("def {name}(")));}assert_eq!(allowed_tools(Some(&empty)).len(),0);assert_eq!(allowed_tools(None).len(),7);let all=allowed_tools(None);assert_eq!(generate_tools_module(&all),generate_tools_module(&all));assert!(generate_tools_module(&all).contains("def terminal(command: str, timeout: int = None, workdir: str = None):"));}
    #[test]fn schema_is_real_function_with_reset(){let schema=spec();assert_eq!(schema["function"]["name"],"execute_code");assert_eq!(schema["function"]["parameters"]["required"],json!(["code"]));assert_eq!(schema["function"]["parameters"]["properties"]["reset"]["type"],"boolean");}
    #[test]fn clipping_keeps_both_utf8_ends(){let text=format!("{}{}","a".repeat(30),"🧭".repeat(20));let clipped=head_tail(&text,24);assert!(clipped.starts_with('a'));assert!(clipped.contains("bytes omitted"));assert!(clipped.ends_with("🧭"));}
}
