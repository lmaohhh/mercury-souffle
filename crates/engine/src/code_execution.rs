//! Engine-owned persistent CPython execution; separate from the Python plugin host.
use anyhow::{Context, Result, anyhow, ensure};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use ring::{constant_time, rand::{SecureRandom, SystemRandom}};
use serde_json::{Value, json};
use std::{collections::{BTreeMap, BTreeSet}, io::{Read,Write}, path::{Path, PathBuf}, process::Stdio, time::{Duration, Instant}};
use tempfile::{Builder as TempBuilder, TempDir};
use tokio::{io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader}, net::{TcpListener, TcpStream}, process::{ChildStdin, ChildStdout}, sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

pub const NESTED_TOOL_NAMES: [&str; 7] = ["web_search", "web_extract", "read_file", "write_file", "search_files", "patch", "terminal"];
const TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const RPC_BUDGET: usize = 50;
const MAX_RPC_LINE: usize = 64 * 1024;
const MAX_RPC_REPLY: usize = 1024 * 1024;
const MAX_FRAME: usize = 40 * 1024 * 1024; // Covers worst-case JSON escaping of all bounded runner text.
const STDOUT_CAP: usize = 50_000;
const STDERR_CAP: usize = 10_000;
const SPILL_CAP: usize = 5_000_000;
const SESSION_ARTIFACT_CAP:usize = 20_000_000;

#[derive(Clone, Debug)]
pub struct RpcCall { pub id:u64, pub name:String, pub args:Value }

pub(crate) trait RpcDispatcher: Send {
    fn dispatch<'a>(&'a mut self, call: RpcCall) -> impl std::future::Future<Output = Value> + Send + 'a;
}

impl<F> RpcDispatcher for F
where
    F: FnMut(RpcCall) -> Value + Send,
{
    fn dispatch<'a>(&'a mut self, call: RpcCall) -> impl std::future::Future<Output = Value> + Send + 'a {
        async move { self(call) }
    }
}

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

/// Generate stable Mercury tool signatures for exactly this cell's grant.
pub fn generate_tools_module(enabled: &BTreeSet<String>) -> String {
    let mut out = String::from(r##""""Auto-generated Mercury-compatible tool stubs."""
import contextvars, json, shlex, socket, threading, time
_authority = contextvars.ContextVar("mercury_execute_code_authority", default=None)
_lock = threading.Lock()
_sequence = 0

# Authority is a ContextVar value set only in the kernel's cell thread. Each
# background thread gets either no authority or the immutable value copied when
# it was created; later cells cannot upgrade an older thread's capability.
def _set_cell(endpoint, token, generation):
    _authority.set((endpoint, token, generation))

def _call(tool, args):
    global _sequence
    authority = _authority.get()
    if authority is None:
        raise RuntimeError("No execute_code cell authority is active in this thread")
    endpoint, token, generation = authority
    with _lock:
        _sequence += 1
        request_id = _sequence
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

"##);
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
pub struct KernelRegistry { kernels: BTreeMap<KernelKey, Kernel>, artifacts: Option<TempDir>, artifact_bytes:usize, #[cfg(test)] timeout_override:Option<Duration> }
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct KernelKey { owner: String, interpreter: String, tools: Vec<String> }

impl KernelRegistry {
    /// Compatibility wrapper for callers with no provider credentials to protect.
    pub async fn execute<D: RpcDispatcher>(&mut self, owner: &str, code: &str, reset: bool, enabled: BTreeSet<String>, cancel: &CancellationToken, dispatch:D) -> Value {
        self.execute_with_protected(owner,code,reset,enabled,&[],cancel,dispatch).await
    }

    /// The dispatcher is the owning turn's normal Mercury tool path, never a plugin-host shortcut.
    /// Exact active-provider credential values are passed only to the in-memory output redactor.
    pub async fn execute_with_protected<D: RpcDispatcher>(&mut self, owner: &str, code: &str, reset: bool, enabled: BTreeSet<String>, protected:&[String], cancel: &CancellationToken, mut dispatch:D) -> Value {
        if code.trim().is_empty() { return json!({"status":"error","error":"No Python source was provided"}); }
        if code.len() > 1024 * 1024 { return json!({"status":"error","error":"Python source exceeds 1 MiB"}); }
        let interpreter = interpreter_name();
        let key = KernelKey { owner:owner.to_owned(), interpreter:interpreter.clone(), tools:enabled.iter().cloned().collect() };
        let changed_grants:Vec<_>=self.kernels.keys().filter_map(|candidate|{
            if candidate.owner==owner&&candidate!=&key{Some(candidate.clone())}else{None}
        }).collect();
        let grant_changed=!changed_grants.is_empty();
        for retired in changed_grants{if let Some(mut old)=self.kernels.remove(&retired){old.stop().await;}}
        let state_reset=grant_changed||reset;
        if reset{if let Some(mut old)=self.kernels.remove(&key){old.stop().await;}}
        #[cfg(test)]
        let cell_timeout = self.timeout_override.unwrap_or(TIMEOUT);
        #[cfg(not(test))]
        let cell_timeout = TIMEOUT;
        if !self.kernels.contains_key(&key) {
            if self.kernels.len() >= 4 {
                if let Some(oldest)=self.kernels.iter().min_by_key(|(_,kernel)|kernel.last_used).map(|(key,_)|key.clone()) {
                    if let Some(mut old)=self.kernels.remove(&oldest){old.stop().await;}
                }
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
            let outcome=kernel.run_cell(code,&enabled,cancel,cell_timeout,&mut dispatch).await;
            kernel.last_used=Instant::now();
            (reused,outcome)
        };
        match outcome {
            Ok((status, mut payload)) => {
                let calls = payload["tool_calls_made"].as_u64().unwrap_or(0);
                let ended = payload["status"] == "exit";
                let dead = status == "dead";
                if let Some(kernel) = self.kernels.get_mut(&key) { kernel.execution_count = payload["execution_count"].as_u64().unwrap_or(kernel.execution_count+1); }
                let result = self.finish_result(&status,&mut payload,reused,state_reset,started.elapsed().as_secs_f64(),calls,cell_timeout,protected);
                if matches!(status.as_str(),"timeout"|"interrupted"|"dead") || ended {
                    if let Some(mut kernel) = self.kernels.remove(&key) { kernel.stop().await; }
                }
                if dead { return json!({"status":"error","error":"CPython kernel died while running the cell","kernel":{"state_lost":true},"duration_seconds":started.elapsed().as_secs_f64()}); }
                result
            }
            Err(error) => {
                if let Some(mut kernel)=self.kernels.remove(&key){kernel.stop().await;}
                json!({"status":"error","error":format!("CPython kernel protocol failed: {error:#}"),"kernel":{"state_lost":true},"duration_seconds":started.elapsed().as_secs_f64()})
            }
        }
    }

    fn finish_result(&mut self,status:&str,payload:&mut Value,reused:bool,state_reset:bool,duration:f64,calls:u64,cell_timeout:Duration,protected:&[String])->Value {
        // The complete bounded stream arrives over the private pipe; redact it in memory before
        // either the inline response or an artifact is written to disk.
        let stdout=sanitize_with_protected(payload["stdout"].as_str().unwrap_or_default(),protected);
        let tail=sanitize_with_protected(payload["stdout_tail"].as_str().unwrap_or_default(),protected);
        let stdout_total=payload["stdout_bytes_total"].as_u64().unwrap_or(stdout.len() as u64).min(usize::MAX as u64) as usize;
        let stdout_clipped=payload["stdout_clipped"]==true;
        let stderr=sanitize_with_protected(payload["stderr"].as_str().unwrap_or_default(),protected);
        let stderr_total=payload["stderr_bytes_total"].as_u64().unwrap_or(stderr.len() as u64).min(usize::MAX as u64) as usize;
        let inline_stdout=if stdout_clipped{head_tail_with_tail(&stdout,&tail,stdout_total,STDOUT_CAP)}else{head_tail(&stdout,STDOUT_CAP)};
        let mut result=json!({"status":status,"output":inline_stdout,"stderr":head_tail(&stderr,STDERR_CAP),
            "stdout_bytes_total":stdout_total,"stdout_bytes_captured":stdout_total.min(STDOUT_CAP),
            "stdout_bytes_omitted":stdout_total.saturating_sub(STDOUT_CAP),"stdout_truncated":stdout_total>STDOUT_CAP,
            "stderr_bytes_total":stderr_total,"stderr_bytes_captured":stderr_total.min(STDERR_CAP),
            "stderr_bytes_omitted":stderr_total.saturating_sub(STDERR_CAP),"stderr_truncated":stderr_total>STDERR_CAP,
            "tool_calls_made":calls,"duration_seconds":duration,
            "kernel":{"mode":"session","reused":reused,"execution_count":payload["execution_count"],"state_reset":state_reset}});
        if !stderr.is_empty(){result["output"]=json!(format!("{}\n--- stderr ---\n{}",result["output"].as_str().unwrap_or_default(),head_tail(&stderr,STDERR_CAP)));}
        if stdout.len()>STDOUT_CAP{
            let artifact_size=stdout.len().min(SPILL_CAP);
            if artifact_size>SESSION_ARTIFACT_CAP.saturating_sub(self.artifact_bytes){
                result["warning"]=json!("The session's private output-artifact budget is exhausted; this output was redacted and clipped inline, but omitted bytes were not retained.");
            }else{
                if self.artifacts.is_none(){self.artifacts=create_private_tempdir("mercury-code-artifacts-").ok();}
                if let Some(dir)=self.artifacts.as_ref(){
                    match write_artifact(dir,&stdout){
                        Ok(handle)=>{self.artifact_bytes+=artifact_size;result["stdout_spill_handle"]=json!(handle);result["warning"]=json!("Output was redacted before the inline byte cap and stored in a private session artifact. Use code_output_read(handle, offset, limit) to page it; the handle is removed when this conversation closes.");}
                        Err(_)=>result["warning"]=json!("Output was redacted before the inline byte cap; spill publication failed and omitted bytes are unavailable.")
                    }
                }else{result["warning"]=json!("Output was redacted before the inline byte cap; private spill creation failed and omitted bytes are unavailable.");}
            }
        }
        if stdout_clipped{
            result["runner_output_capped"]=json!(true);
            let notice="The CPython runner retained at most 5,000,000 UTF-8 bytes in memory; output beyond that cap is unavailable. Output was redacted before publication.";
            let warning=result["warning"].as_str().map_or_else(||notice.to_owned(),|old|format!("{old} {notice}"));
            result["warning"]=json!(warning);
        }
        if status=="timeout"{
            let elapsed=if cell_timeout.as_secs_f64()<1.0{format!("{}ms",cell_timeout.as_millis())}else{format!("{}s",cell_timeout.as_secs())};
            let message=format!("Cell timed out after {elapsed}; its CPython kernel was terminated and state was lost. The next call starts fresh.");
            result["error"]=json!(message);result["output"]=json!(format!("⏰ {message}"));result["kernel"]["state_lost"]=json!(true);
        }
        if status=="interrupted"{result["error"]=json!("Interrupted; the CPython kernel was terminated and state was lost.");result["output"]=json!("[execution interrupted]");result["kernel"]["state_lost"]=json!(true);}
        if payload["status"]!="exit"{if let Some(trace)=payload["traceback"].as_str().filter(|text|!text.is_empty()){let trace=head_tail(&sanitize_with_protected(trace,protected),STDERR_CAP);result["error"]=json!(trace);result["status"]=json!("error");result["output"]=json!(format!("{}\n--- traceback ---\n{}",result["output"].as_str().unwrap_or_default(),trace));}}
        if payload["status"]=="exit"{result["kernel"]["ended"]=json!(true);result["kernel"]["state_lost"]=json!(true);}
        result
    }

    /// Page an owner-scoped sanitized stdout artifact by opaque handle.
    pub fn read_artifact(&self, handle:&str, offset:usize, limit:usize)->Result<Value>{
        ensure!(handle.starts_with("artifact-") && handle.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'),"Invalid code-output artifact handle");
        ensure!((1..=50_000).contains(&limit),"Artifact page limit must be between 1 and 50,000 bytes");
        let dir=self.artifacts.as_ref().context("No code-output artifacts are available in this session")?;
        let path=dir.path().join(format!("{handle}.txt"));
        let metadata=std::fs::symlink_metadata(&path)?;
        ensure!(metadata.is_file()&&!metadata.file_type().is_symlink()&&metadata.len()<=SPILL_CAP as u64,"Artifact is not a bounded regular file");
        #[cfg(windows)]{use std::os::windows::fs::MetadataExt;ensure!(metadata.file_attributes()&0x400==0,"Artifact cannot be a Windows reparse point");}
        let mut options=std::fs::OpenOptions::new();options.read(true);
        #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.custom_flags(libc::O_NOFOLLOW);}
        #[cfg(windows)]{use std::os::windows::fs::OpenOptionsExt;options.custom_flags(0x0020_0000);}
        let file=options.open(path)?;let opened=file.metadata()?;
        ensure!(opened.is_file()&&opened.len()<=SPILL_CAP as u64,"Artifact changed during secure open");
        #[cfg(windows)]{use std::os::windows::fs::MetadataExt;ensure!(opened.file_attributes()&0x400==0,"Artifact is a Windows reparse point");}
        let mut bytes=Vec::new();file.take(SPILL_CAP as u64+1).read_to_end(&mut bytes)?;
        ensure!(bytes.len()<=SPILL_CAP,"Artifact exceeds the read byte cap");let text=String::from_utf8(bytes)?;
        let mut start=offset.min(text.len());while !text.is_char_boundary(start){start-=1;}
        let mut end=start.saturating_add(limit).min(text.len());while !text.is_char_boundary(end){end-=1;}
        Ok(json!({"handle":handle,"content":&text[start..end],"offset":start,"next_offset":if end<text.len(){json!(end)}else{Value::Null},"total_bytes":text.len()}))
    }

    pub async fn shutdown(&mut self) {
        let kernels=std::mem::take(&mut self.kernels);
        for (_,mut kernel) in kernels { kernel.stop().await; }
        self.artifacts.take();
        self.artifact_bytes=0;
    }
}

enum CellWait<T>{Ready(T),Cancelled,TimedOut}
enum CellEvent{Cancelled,TimedOut,Frame(Option<Result<Value,String>>),Rpc(std::io::Result<TcpStream>)}

struct Kernel { child:Box<dyn ChildWrapper>, stdin:ChildStdin, frames:mpsc::Receiver<Result<Value,String>>, reader:tokio::task::JoinHandle<()>, staging:TempDir, execution_count:u64, last_used:Instant }
impl Kernel {
    async fn spawn(interpreter:&str,enabled:&BTreeSet<String>)->Result<Self>{
        let staging=create_private_tempdir("mercury-code-kernel-")?;
        write_private(&staging.path().join("hermes_tools.py"),generate_tools_module(enabled).as_bytes())?;
        let runner_path=staging.path().join("mercury_kernel_runner.py");write_private(&runner_path,RUNNER.as_bytes())?;
        let sentinel=random_token("MERCURY-KERNEL-")?;
        let mut command=CommandWrap::with_new(interpreter,|cmd|{
            cmd.arg(&runner_path).current_dir(staging.path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).env_clear();
            for (key,value) in child_environment(){cmd.env(key,value);}
            cmd.env("MERCURY_KERNEL_SENTINEL",&sentinel);
        });
        crate::processes::wrap_process_group(&mut command);
        let mut child=command.spawn().context("Could not spawn CPython")?;
        let pid=child.id().context("CPython process did not expose a process-group ID")?;
        let marker=format!("{}\n{pid}",std::process::id());
        std::fs::write(staging.path().join("owner.pid"),marker).context("Could not record CPython process ownership for stale scratch cleanup")?;
        let stdin=child.stdin().take().context("CPython stdin was not piped")?;
        let stdout=child.stdout().take().context("CPython stdout was not piped")?;
        let (send,frames)=mpsc::channel(1);
        let reader=tokio::spawn(read_frames(stdout,sentinel,send));
        Ok(Self{child,stdin,frames,reader,staging,execution_count:0,last_used:Instant::now()})
    }
    async fn run_cell<D:RpcDispatcher>(&mut self,code:&str,allowed:&BTreeSet<String>,cancel:&CancellationToken,cell_timeout:Duration,dispatch:&mut D)->Result<(String,Value)> {
        let generation=self.execution_count.checked_add(1).context("Kernel generation exhausted")?;
        let token=random_token("cell-")?;
        let listener=TcpListener::bind(("127.0.0.1",0)).await.context("Could not bind authenticated cell RPC")?;
        let addr=listener.local_addr()?;
        let request=json!({"id":generation,"generation":generation,"token":token,"code":code,
            "rpc_endpoint":format!("{}:{}",addr.ip(),addr.port())});
        let bytes=serde_json::to_vec(&request)?;
        ensure!(bytes.len()<=MAX_FRAME,"Cell request exceeds protocol bound");
        let deadline=tokio::time::Instant::now()+cell_timeout;
        match self.write_cell_request(&bytes,cancel,deadline).await? {
            CellWait::Ready(())=>{},
            CellWait::Cancelled=>return Ok(cell_status("interrupted",generation,0)),
            CellWait::TimedOut=>return Ok(cell_status("timeout",generation,0)),
        }
        let mut calls=0usize;
        loop {
            match self.wait_for_cell_event(&listener,cancel,deadline).await {
                CellEvent::Cancelled=>return Ok(cell_status("interrupted",generation,calls)),
                CellEvent::TimedOut=>return Ok(cell_status("timeout",generation,calls)),
                CellEvent::Frame(frame)=>return finish_cell_frame(frame,generation,calls),
                CellEvent::Rpc(accepted)=>{
                    let stream=accepted.context("RPC listener failed")?;
                    match self.handle_cell_rpc(stream,generation,&token,allowed,&mut calls,cancel,deadline,dispatch).await? {
                        CellWait::Ready(())=>{},
                        CellWait::Cancelled=>return Ok(cell_status("interrupted",generation,calls)),
                        CellWait::TimedOut=>return Ok(cell_status("timeout",generation,calls)),
                    }
                }
            }
        }
    }
    async fn write_cell_request(&mut self,bytes:&[u8],cancel:&CancellationToken,deadline:tokio::time::Instant)->Result<CellWait<()>> {
        let result=tokio::select!{biased;
            _=cancel.cancelled()=>CellWait::Cancelled,
            _=tokio::time::sleep_until(deadline)=>CellWait::TimedOut,
            result=async {self.stdin.write_all(bytes).await?;self.stdin.write_all(b"\n").await?;self.stdin.flush().await}=>{result?;CellWait::Ready(())},
        };
        Ok(result)
    }
    async fn wait_for_cell_event(&mut self,listener:&TcpListener,cancel:&CancellationToken,deadline:tokio::time::Instant)->CellEvent {
        tokio::select!{biased;
            _=cancel.cancelled()=>CellEvent::Cancelled,
            _=tokio::time::sleep_until(deadline)=>CellEvent::TimedOut,
            frame=self.frames.recv()=>CellEvent::Frame(frame),
            accepted=listener.accept()=>CellEvent::Rpc(accepted.map(|(stream,_)|stream)),
        }
    }
    async fn handle_cell_rpc<D:RpcDispatcher>(&mut self,mut stream:TcpStream,generation:u64,token:&str,allowed:&BTreeSet<String>,calls:&mut usize,cancel:&CancellationToken,deadline:tokio::time::Instant,dispatch:&mut D)->Result<CellWait<()>> {
        let request=match read_rpc_until(&mut stream,cancel,deadline).await {
            CellWait::Ready(request)=>request,
            CellWait::Cancelled=>return Ok(CellWait::Cancelled),
            CellWait::TimedOut=>return Ok(CellWait::TimedOut),
        };
        let (id,response)=match rpc_response(request,generation,token,allowed,calls,cancel,deadline,dispatch).await {
            CellWait::Ready(reply)=>reply,
            CellWait::Cancelled=>return Ok(CellWait::Cancelled),
            CellWait::TimedOut=>return Ok(CellWait::TimedOut),
        };
        let mut bytes=encode_rpc_reply(id,response);
        bytes.push(b'\n');
        match write_rpc_until(&mut stream,&bytes,cancel,deadline).await {
            CellWait::Ready(())=>Ok(CellWait::Ready(())),
            CellWait::Cancelled=>Ok(CellWait::Cancelled),
            CellWait::TimedOut=>Ok(CellWait::TimedOut),
        }
    }
    async fn stop(&mut self){let _=self.child.start_kill();let _=timeout(Duration::from_secs(5),self.child.wait()).await;self.reader.abort();}
}
fn cell_status(status:&str,generation:u64,calls:usize)->(String,Value){
    (status.to_owned(),json!({"status":status,"execution_count":generation,"tool_calls_made":calls}))
}
fn finish_cell_frame(frame:Option<Result<Value,String>>,generation:u64,calls:usize)->Result<(String,Value)>{
    match frame {
        Some(Ok(mut payload)) if payload["id"].as_u64()==Some(generation)=>{
            payload["tool_calls_made"]=json!(calls);
            let status=match payload["status"].as_str().unwrap_or("error"){"ok"|"exit"=>"success","error"=>"error",_=>"error"}.to_owned();
            Ok((status,payload))
        }
        Some(Ok(_))=>Err(anyhow!("Mismatched CPython response generation")),
        Some(Err(error))=>Ok(("dead".into(),json!({"status":"dead","error":error,"execution_count":generation,"tool_calls_made":calls}))),
        None=>Ok(cell_status("dead",generation,calls)),
    }
}
async fn read_rpc_until(stream:&mut TcpStream,cancel:&CancellationToken,deadline:tokio::time::Instant)->CellWait<Result<Value>>{
    tokio::select!{biased;
        _=cancel.cancelled()=>CellWait::Cancelled,
        _=tokio::time::sleep_until(deadline)=>CellWait::TimedOut,
        result=read_rpc(stream)=>CellWait::Ready(result),
    }
}
async fn write_rpc_until(stream:&mut TcpStream,bytes:&[u8],cancel:&CancellationToken,deadline:tokio::time::Instant)->CellWait<()>{
    tokio::select!{biased;
        _=cancel.cancelled()=>CellWait::Cancelled,
        _=tokio::time::sleep_until(deadline)=>CellWait::TimedOut,
        _=stream.write_all(bytes)=>CellWait::Ready(()),
    }
}
async fn rpc_response<D:RpcDispatcher>(request:Result<Value>,generation:u64,token:&str,allowed:&BTreeSet<String>,calls:&mut usize,cancel:&CancellationToken,deadline:tokio::time::Instant,dispatch:&mut D)->CellWait<(u64,Value)>{
    let id=request.as_ref().ok().and_then(|value|value["id"].as_u64()).unwrap_or(0);
    let response=match request {
        Ok(request)=>{
            let authentic=request["token"].as_str().is_some_and(|value|constant_time::verify_slices_are_equal(value.as_bytes(),token.as_bytes()).is_ok());
            let current=request["generation"].as_u64()==Some(generation);
            let name=request["tool"].as_str().unwrap_or_default();
            if !authentic||!current {json!({"error":"Unauthorized or stale execute_code cell RPC"})}
            else if !allowed.contains(name){json!({"error":format!("Tool '{name}' is not enabled for this cell")})}
            else if *calls>=RPC_BUDGET {json!({"error":format!("Tool call limit reached ({RPC_BUDGET})")})}
            else if !request["args"].is_object(){json!({"error":"Tool arguments must be an object"})}
            else {
                *calls+=1;
                let call=RpcCall{id:request["id"].as_u64().unwrap_or_default(),name:name.to_owned(),args:request["args"].clone()};
                tokio::select!{biased;
                    _=cancel.cancelled()=>return CellWait::Cancelled,
                    _=tokio::time::sleep_until(deadline)=>return CellWait::TimedOut,
                    value=dispatch.dispatch(call)=>value,
                }
            }
        }
        Err(error)=>json!({"error":format!("Invalid RPC request: {error:#}")}),
    };
    CellWait::Ready((id,response))
}

impl Drop for Kernel { fn drop(&mut self){let _=self.child.start_kill();self.reader.abort();} }

struct RpcReplyWriter<'a>{bytes:&'a mut Vec<u8>,limit:usize}
impl Write for RpcReplyWriter<'_>{
    fn write(&mut self,buffer:&[u8])->std::io::Result<usize>{
        if self.bytes.len().saturating_add(buffer.len())>self.limit{return Err(std::io::Error::new(std::io::ErrorKind::Other,"RPC reply exceeds byte limit"));}
        self.bytes.extend_from_slice(buffer);Ok(buffer.len())
    }
    fn flush(&mut self)->std::io::Result<()>{Ok(())}
}
fn encode_rpc_reply(id:u64,result:Value)->Vec<u8>{
    let mut bytes=Vec::with_capacity(4096);
    let encoded={let mut writer=RpcReplyWriter{bytes:&mut bytes,limit:MAX_RPC_REPLY-1};serde_json::to_writer(&mut writer,&json!({"id":id,"result":result}))};
    if encoded.is_ok(){bytes}else{json!({"id":id,"result":{"error":"Nested tool result exceeds 1 MiB"}}).to_string().into_bytes()}
}
async fn read_rpc(stream:&mut TcpStream)->Result<Value>{
    let mut line=Vec::with_capacity(1024);let mut bytes=[0u8;4096];loop{let n=stream.read(&mut bytes).await?;ensure!(n>0,"RPC client disconnected");if let Some(i)=bytes[..n].iter().position(|b|*b==b'\n'){ensure!(line.len()+i+1<=MAX_RPC_LINE,"RPC request exceeds 64 KiB");line.extend_from_slice(&bytes[..i]);break;}ensure!(line.len()+n<=MAX_RPC_LINE,"RPC request exceeds 64 KiB");line.extend_from_slice(&bytes[..n]);}Ok(serde_json::from_slice(&line)?)
}
async fn read_bounded_header<R:tokio::io::AsyncRead+Unpin>(reader:&mut BufReader<R>)->Result<Option<Vec<u8>>>{
    const MAX_HEADER:usize=4096;
    let mut header=Vec::with_capacity(128);let mut oversized=false;
    loop{
        let (consumed,ended)= {
            let chunk=reader.fill_buf().await?;
            if chunk.is_empty(){return Ok(None);}
            let newline=chunk.iter().position(|byte|*byte==b'\n');
            let consumed=newline.map_or(chunk.len(),|index|index+1);
            let content_len=newline.unwrap_or(consumed);
            if !oversized {
                if header.len().saturating_add(content_len)<=MAX_HEADER{header.extend_from_slice(&chunk[..content_len]);}
                else{oversized=true;header.clear();}
            }
            (consumed,newline.is_some())
        };
        reader.consume(consumed);
        if ended{ensure!(!oversized,"CPython stdout header exceeds 4 KiB");return Ok(Some(header));}
    }
}
async fn read_frames(mut stdout:ChildStdout,sentinel:String,sender:mpsc::Sender<Result<Value,String>>){
    let mut reader=BufReader::new(&mut stdout);
    loop{
        let line=match read_bounded_header(&mut reader).await{Ok(Some(line))=>line,Ok(None)=>{let _=sender.send(Err("CPython exited before a cell frame".into())).await;return;},Err(error)=>{let _=sender.send(Err(error.to_string())).await;return}};
        let text=String::from_utf8_lossy(&line);let Some(length)=text.strip_prefix(&sentinel).and_then(|value|value.trim().parse::<usize>().ok()) else {continue};
        if length>MAX_FRAME{let _=sender.send(Err(format!("CPython response exceeds the {MAX_FRAME}-byte frame limit"))).await;return;}
        let mut body=vec![0;length];if let Err(error)=reader.read_exact(&mut body).await{let _=sender.send(Err(error.to_string())).await;return;}
        match serde_json::from_slice(&body){Ok(value)=>if sender.send(Ok(value)).await.is_err(){return},Err(error)=>{let _=sender.send(Err(error.to_string())).await;return}}
    }
}
fn interpreter_name()->String{std::env::var("MERCURY_CODE_PYTHON").ok().filter(|s|!s.trim().is_empty()).unwrap_or_else(||if cfg!(windows){"python.exe".into()}else{"python3".into()})}
fn child_environment()->Vec<(String,String)>{
    const SAFE:&[&str]=&["PATH","HOME","USER","LOGNAME","LANG","LC_ALL","LC_CTYPE","TMP","TEMP","TMPDIR","SYSTEMROOT","SYSTEMDRIVE","WINDIR","COMSPEC","PATHEXT","OS","PROCESSOR_ARCHITECTURE","NUMBER_OF_PROCESSORS","PUBLIC","ALLUSERSPROFILE","PROGRAMDATA","PROGRAMFILES","PROGRAMFILES(X86)","PROGRAMW6432","APPDATA","LOCALAPPDATA","USERPROFILE","USERDOMAIN","USERNAME","HOMEDRIVE","HOMEPATH"];
    std::env::vars().filter(|(name,_)|SAFE.contains(&name.to_ascii_uppercase().as_str())).filter(|(name,_)|!["KEY","TOKEN","SECRET","PASSWORD","PASSWD","AUTH","CREDENTIAL","COOKIE","DSN"].iter().any(|part|name.to_ascii_uppercase().contains(part))).collect()
}
fn random_token(prefix:&str)->Result<String>{let mut bytes=[0u8;24];SystemRandom::new().fill(&mut bytes).map_err(|_|anyhow!("System random unavailable"))?;let mut value=prefix.to_owned();for byte in bytes{use std::fmt::Write;write!(&mut value,"{byte:02x}")?;}Ok(value)}
fn write_private(path:&Path,bytes:&[u8])->Result<()>{let mut options=std::fs::OpenOptions::new();options.write(true).create_new(true);#[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}let mut file=options.open(path)?;file.write_all(bytes)?;file.sync_all()?;Ok(())}
fn scratch_root()->Result<PathBuf>{Ok(crate::native_root::application_dir()?.join("code-execution-scratch"))}
fn create_private_tempdir(prefix:&str)->Result<TempDir>{
    let root=scratch_root()?;
    std::fs::create_dir_all(&root).context("Could not create Mercury-owned code scratch root")?;
    secure_scratch_dir(&root)?;
    create_private_tempdir_in(&root,prefix)
}
fn create_private_tempdir_in(root:&Path,prefix:&str)->Result<TempDir>{
    let _=cleanup_stale_scratch_in(root);
    let dir=TempBuilder::new().prefix(prefix).tempdir_in(root).context("Could not create Mercury-managed disposable scratch")?;
    secure_scratch_dir(dir.path())?;
    write_private(&dir.path().join("owner.pid"),std::process::id().to_string().as_bytes())?;
    Ok(dir)
}
fn secure_scratch_dir(path:&Path)->Result<()>{
    let metadata=std::fs::symlink_metadata(path).context("Could not inspect Mercury code scratch directory")?;
    ensure!(metadata.is_dir()&&!metadata.file_type().is_symlink(),"Mercury code scratch path is not a real directory");
    #[cfg(windows)]{
        use std::os::windows::fs::MetadataExt;
        ensure!(metadata.file_attributes()&0x400==0,"Mercury code scratch path is a Windows reparse point");
    }
    #[cfg(unix)]{use std::os::unix::fs::PermissionsExt;std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o700))?;}
    #[cfg(windows)]{
        let user=std::env::var("USERNAME").context("Windows code scratch requires the current username for its private DACL")?;
        let domain=std::env::var("USERDOMAIN").ok().filter(|value|!value.is_empty());
        let principal=domain.map(|domain|format!("{domain}\\{user}")).unwrap_or(user);
        let entry=format!("{principal}:(OI)(CI)F");
        let result=std::process::Command::new("icacls").arg(path).arg("/inheritance:r").arg("/grant:r").arg(entry)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().context("Could not apply a private Windows DACL to code scratch")?;
        ensure!(result.success(),"Could not apply a private Windows DACL to code scratch");
    }
    Ok(())
}
fn cleanup_stale_scratch_in(root:&Path)->Result<usize>{
    let mut removed=0;
    for entry in std::fs::read_dir(root)?{
        let entry=entry?;let name=entry.file_name();let name=name.to_string_lossy();
        if !name.starts_with("mercury-code-kernel-")&&!name.starts_with("mercury-code-artifacts-"){continue;}
        let path=entry.path();let metadata=std::fs::symlink_metadata(&path)?;
        if !metadata.is_dir()||metadata.file_type().is_symlink(){continue;}
        #[cfg(windows)]{
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes()&0x400!=0{continue;}
        }
        let marker=path.join("owner.pid");
        let Ok(marker_metadata)=std::fs::symlink_metadata(&marker) else{continue;};
        if !marker_metadata.is_file()||marker_metadata.file_type().is_symlink(){continue;}
        let Ok(owners)=read_owner_marker(&marker)else{continue;};
        let mut owners=owners.split_whitespace();
        let Some(parent_text)=owners.next()else{continue;};
        let Ok(parent_pid)=parent_text.parse::<u32>()else{continue;};
        let child_pid=if let Some(child_text)=owners.next(){let Ok(pid)=child_text.parse::<u32>()else{continue;};pid}else{parent_pid};
        // Out-of-range ownership IDs are untrusted metadata, not proof that an owner died.
        if parent_pid>i32::MAX as u32||child_pid>i32::MAX as u32{continue;}
        if parent_pid==0||child_pid==0||process_group_alive(parent_pid)||process_group_alive(child_pid){continue;}
        if std::fs::remove_dir_all(&path).is_ok(){removed+=1;}
    }
    Ok(removed)
}
fn read_owner_marker(path:&Path)->Result<String>{
    let mut options=std::fs::OpenOptions::new();options.read(true);
    #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.custom_flags(libc::O_NOFOLLOW);}
    #[cfg(windows)]{use std::os::windows::fs::OpenOptionsExt;options.custom_flags(0x0020_0000);}
    let file=options.open(path)?;let metadata=file.metadata()?;
    ensure!(metadata.is_file(),"Scratch ownership marker is not a regular file");
    #[cfg(windows)]{use std::os::windows::fs::MetadataExt;ensure!(metadata.file_attributes()&0x400==0,"Scratch ownership marker is a reparse point");}
    let mut contents=String::new();file.take(128).read_to_string(&mut contents)?;Ok(contents)
}
#[cfg(unix)]
fn process_group_alive(pid:u32)->bool{
    let Ok(process)=libc::pid_t::try_from(pid)else{return true;};
    let alive=|target|{let result=unsafe{libc::kill(target,0)};result==0||std::io::Error::last_os_error().raw_os_error()==Some(libc::EPERM)};
    alive(process)||alive(-process)
}
#[cfg(windows)]
fn process_group_alive(pid:u32)->bool{
    use windows::Win32::{Foundation::{CloseHandle,WAIT_OBJECT_0},System::Threading::{OpenProcess,PROCESS_SYNCHRONIZE,WaitForSingleObject}};
    let Ok(handle)=(unsafe{OpenProcess(PROCESS_SYNCHRONIZE,false,pid)}) else{return false;};
    let alive=unsafe{WaitForSingleObject(handle,0)}!=WAIT_OBJECT_0;
    let _=unsafe{CloseHandle(handle)};
    alive
}
fn write_artifact(dir:&TempDir,text:&str)->Result<String>{let handle=random_token("artifact-")?;let path=dir.path().join(format!("{handle}.txt"));let mut options=std::fs::OpenOptions::new();options.write(true).create_new(true);#[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}let mut file=options.open(path)?;let mut end=text.len().min(SPILL_CAP);while !text.is_char_boundary(end){end-=1;}file.write_all(&text.as_bytes()[..end])?;file.sync_all()?;Ok(handle)}
// Fail closed if a complexity-limited capture rule cannot finish; never publish raw output.
fn sanitize_with_protected(text:&str,protected:&[String])->String{use std::sync::LazyLock;static ANSI:LazyLock<regex::Regex>=LazyLock::new(||regex::Regex::new(r"(?:\x1B\[[0-?]*[ -/]*[@-~]|\x1B\][^\x07]*(?:\x07|\x1B\\))").unwrap());let protected:Vec<_>=protected.iter().map(String::as_str).collect();std::panic::catch_unwind(std::panic::AssertUnwindSafe(||crate::privacy::redact_capture(&ANSI.replace_all(text,""),&protected))).unwrap_or_else(|_|"[output suppressed: credential redaction exceeded its safety bound]".to_owned())}
fn head_tail(text:&str,cap:usize)->String{if text.len()<=cap{return text.to_owned();}let head_budget=cap*2/5;let tail_budget=cap-head_budget;let mut head=head_budget.min(text.len());while !text.is_char_boundary(head){head-=1;}let mut tail=text.len().saturating_sub(tail_budget);while !text.is_char_boundary(tail){tail+=1;}format!("{}\n[… {} bytes omitted …]\n{}",&text[..head],text.len().saturating_sub(head+text.len()-tail),&text[tail..])}
fn head_tail_with_tail(prefix:&str,tail_source:&str,total_bytes:usize,cap:usize)->String{
    let head_budget=cap*2/5;let tail_budget=cap-head_budget;
    let mut head=head_budget.min(prefix.len());while !prefix.is_char_boundary(head){head-=1;}
    let mut tail=tail_source.len().saturating_sub(tail_budget);while !tail_source.is_char_boundary(tail){tail+=1;}
    let head=&prefix[..head];let tail=&tail_source[tail..];
    format!("{head}\n[… {} bytes omitted …]\n{tail}",total_bytes.saturating_sub(head.len()+tail.len()))
}

const RUNNER:&str=r#"import contextlib, importlib, io, json, os, sys, traceback
_SENTINEL=os.environ["MERCURY_KERNEL_SENTINEL"]
_PROTOCOL_STDIN=sys.stdin
_CAP=5000000
_TAIL_CHARS=12500
_GLOBALS={"__name__":"__main__","__builtins__":__builtins__}
class _Capture:
    def __init__(self,cap): self.cap,self.parts,self.size,self.clipped,self.total_bytes,self.tail=cap,io.StringIO(),0,False,0,""
    def write(self,text):
        self.total_bytes += len(text.encode("utf-8",errors="replace"))
        self.tail = (self.tail + text[-_TAIL_CHARS:])[-_TAIL_CHARS:]
        remaining=self.cap-self.size;used,end=0,0
        for char in text:
            cost=len(char.encode("utf-8",errors="replace"))
            if used+cost>remaining: self.clipped=True;break
            used+=cost;end+=1
        if end: self.parts.write(text[:end]);self.size+=used
        if end<len(text): self.clipped=True
        return len(text)
    def flush(self): pass
    def getvalue(self): return self.parts.getvalue()
def _bounded_trace(text):
    data=text.encode("utf-8",errors="replace")
    if len(data)<=1000000: return text
    return data[:1000000].decode("utf-8",errors="ignore")+"\n[traceback truncated]"
def _reply(payload):
    body=json.dumps(payload,ensure_ascii=False).encode("utf-8",errors="replace")
    sys.__stdout__.buffer.write(("\n"+_SENTINEL+" "+str(len(body))+"\n").encode("utf-8"));sys.__stdout__.buffer.write(body);sys.__stdout__.buffer.flush()
for line in _PROTOCOL_STDIN.buffer:
    request={}
    try:
        request=json.loads(line);out,err=_Capture(_CAP),_Capture(10000);status,trace="ok",""
        tools=importlib.import_module("hermes_tools");tools._set_cell(request["rpc_endpoint"],request["token"],request["generation"])
        try:
            with contextlib.redirect_stdout(out),contextlib.redirect_stderr(err):
                old_stdin,old_dunder_stdin=sys.stdin,sys.__stdin__;sys.stdin=io.StringIO();sys.__stdin__=sys.stdin
                try: exec(compile(request["code"],"<execute_code-cell>","exec"),_GLOBALS)
                finally: sys.stdin,sys.__stdin__=old_stdin,old_dunder_stdin
        except SystemExit as error: status,trace="exit",_bounded_trace("SystemExit: "+repr(error.code))
        except BaseException: status,trace="error",_bounded_trace(traceback.format_exc())
        stdout,stderr=out.getvalue(),err.getvalue()
        _reply({"id":request["id"],"status":status,"stdout":stdout,"stdout_tail":out.tail if out.total_bytes>50000 else "","stdout_bytes_total":out.total_bytes,"stderr":stderr,"stderr_bytes_total":err.total_bytes,"stderr_clipped":err.clipped,"traceback":trace,"stdout_clipped":out.clipped,"execution_count":request["generation"],"tool_calls_made":0})
        if status=="exit": break
    except BaseException: _reply({"id":request.get("id",0),"status":"error","stdout":"","stdout_bytes_total":0,"stderr":"","stderr_bytes_total":0,"traceback":_bounded_trace(traceback.format_exc()),"execution_count":request.get("generation",0),"tool_calls_made":0})
"#;

#[cfg(test)]
mod tests{
    use super::*;
    use std::sync::{Arc,atomic::{AtomicUsize,Ordering}};

    #[test]
    fn generated_surface_is_deterministic_and_empty_allowlist_denies(){
        let empty=BTreeSet::new();let module=generate_tools_module(&empty);
        assert!(module.contains("def json_parse("));assert!(module.contains("def shell_quote("));assert!(module.contains("def retry("));
        for name in NESTED_TOOL_NAMES{assert!(!module.contains(&format!("def {name}(")));}
        assert_eq!(allowed_tools(Some(&empty)).len(),0);assert_eq!(allowed_tools(None).len(),7);
        let all=allowed_tools(None);assert_eq!(generate_tools_module(&all),generate_tools_module(&all));
        assert!(generate_tools_module(&all).contains("def terminal(command: str, timeout: int = None, workdir: str = None):"));
    }

    #[test]
    fn schema_is_real_function_with_reset(){
        let schema=spec();assert_eq!(schema["function"]["name"],"execute_code");
        assert_eq!(schema["function"]["parameters"]["required"],json!(["code"]));
        assert_eq!(schema["function"]["parameters"]["properties"]["reset"]["type"],"boolean");
    }

    #[test]
    fn clipping_keeps_both_utf8_ends(){
        let text=format!("{}{}","a".repeat(30),"🧭".repeat(20));let clipped=head_tail(&text,24);
        assert!(clipped.starts_with('a'));assert!(clipped.contains("bytes omitted"));assert!(clipped.ends_with("🧭"));
    }

    #[test]
    fn rpc_replies_are_serialized_with_a_hard_byte_ceiling(){
        let reply=encode_rpc_reply(7,json!("x".repeat(MAX_RPC_REPLY*2)));
        assert!(reply.len()<MAX_RPC_REPLY);
        let decoded:Value=serde_json::from_slice(&reply).unwrap();
        assert_eq!(decoded["result"]["error"],"Nested tool result exceeds 1 MiB");
    }

    #[tokio::test]
    async fn synchronous_rpc_dispatch_is_deferred_until_after_cancellation_selection(){
        let calls=Arc::new(AtomicUsize::new(0));let observed=calls.clone();
        let mut dispatcher=move |_|{observed.fetch_add(1,Ordering::SeqCst);json!(null)};
        let cancel=CancellationToken::new();cancel.cancel();
        let dispatched=tokio::select!{biased;
            _=cancel.cancelled()=>false,
            _=dispatcher.dispatch(RpcCall{id:1,name:"read_file".into(),args:json!({})})=>true,
        };
        assert!(!dispatched);
        assert_eq!(calls.load(Ordering::SeqCst),0,"a canceled call must not invoke the synchronous dispatcher");
    }

    #[tokio::test]
    async fn bounded_headers_reject_untrusted_long_lines(){
        let(mut writer,stream)=tokio::io::duplex(16_384);
        writer.write_all(&vec![b'x';8192]).await.unwrap();writer.write_all(b"\n").await.unwrap();drop(writer);
        let mut reader=BufReader::new(stream);
        assert!(read_bounded_header(&mut reader).await.unwrap_err().to_string().contains("4 KiB"));
    }

    #[test]
    fn stale_scratch_cleanup_is_scoped_and_keeps_live_or_reparse_entries()->Result<()>{
        let root=TempBuilder::new().prefix("mercury-code-cleanup-test-").tempdir()?;
        let owned=create_private_tempdir_in(root.path(),"mercury-code-kernel-created-")?;
        assert!(owned.path().starts_with(root.path()));
        drop(owned);
        let stale=root.path().join("mercury-code-kernel-stale");std::fs::create_dir(&stale)?;
        std::fs::write(stale.join("owner.pid"),format!("{} {}",i32::MAX,i32::MAX))?;
        let unknown=root.path().join("mercury-code-kernel-unknown");std::fs::create_dir(&unknown)?;
        std::fs::write(unknown.join("owner.pid"),format!("{} {}",u32::MAX,u32::MAX))?;
        let live=root.path().join("mercury-code-artifacts-live");std::fs::create_dir(&live)?;
        std::fs::write(live.join("owner.pid"),format!("{} {}",std::process::id(),std::process::id()))?;
        let marker_link=root.path().join("mercury-code-kernel-marker-link");std::fs::create_dir(&marker_link)?;
        #[cfg(unix)]std::os::unix::fs::symlink(live.join("owner.pid"),marker_link.join("owner.pid"))?;
        let unrelated=root.path().join("user-workspace");std::fs::create_dir(&unrelated)?;
        #[cfg(unix)]let reparse={let link=root.path().join("mercury-code-kernel-link");std::os::unix::fs::symlink(&live,&link)?;link};
        assert_eq!(cleanup_stale_scratch_in(root.path())?,1);
        assert!(!stale.exists());assert!(unknown.exists());assert!(live.exists());assert!(unrelated.exists());
        #[cfg(unix)]assert!(std::fs::symlink_metadata(&reparse).is_ok());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_tempdirs_and_artifact_files_have_owner_only_modes()->Result<()>{
        use std::os::unix::fs::PermissionsExt;
        let root=TempBuilder::new().prefix("mercury-code-permissions-test-").tempdir()?;
        let dir=create_private_tempdir_in(root.path(),"mercury-code-kernel-test-")?;
        assert_eq!(std::fs::metadata(dir.path())?.permissions().mode()&0o777,0o700);
        let artifact=write_artifact(&dir,"private")?;
        assert_eq!(std::fs::metadata(dir.path().join(format!("{artifact}.txt")))?.permissions().mode()&0o777,0o600);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_private_scratch_dacl_is_explicit_and_noninherited()->Result<()>{
        let dir=TempBuilder::new().prefix("mercury-code-acl-test-").tempdir()?;secure_scratch_dir(dir.path())?;
        let output=std::process::Command::new("icacls").arg(dir.path()).output()?;
        assert!(output.status.success());let acl=String::from_utf8_lossy(&output.stdout);
        assert!(acl.contains(&std::env::var("USERNAME")?));
        assert!(!acl.contains("BUILTIN\\Users"));assert!(!acl.contains("Everyone"));
        Ok(())
    }

    #[tokio::test]
    async fn bounded_control_character_output_stays_within_its_json_frame(){
        let cancel=CancellationToken::new();let mut registry=KernelRegistry::default();
        let output=registry.execute("control-output-owner","print(chr(0)*5_000_000)",false,BTreeSet::new(),&cancel,|_|json!(null)).await;
        assert_eq!(output["status"],"success");
        assert_eq!(output["stdout_bytes_total"],5_000_001);
        assert_eq!(output["stdout_truncated"],true);
        assert_eq!(output["runner_output_capped"],true);
        assert!(output.get("error").is_none());
        assert!(output["output"].as_str().unwrap().contains("redaction exceeded its safety bound"));
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn cpython_persists_globals_after_errors_and_reset_discards_them(){
        let cancel=CancellationToken::new();let mut registry=KernelRegistry::default();let empty=BTreeSet::new();
        let first=registry.execute("test-owner","value=41\nprint(value)",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(first["output"],"41\n");assert_eq!(first["kernel"]["reused"],false);
        let failed=registry.execute("test-owner","value += 1\nraise RuntimeError('kept')",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(failed["status"],"error");assert!(failed["error"].as_str().unwrap().contains("kept"));
        let after=registry.execute("test-owner","print(value)",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(after["output"],"42\n");assert_eq!(after["kernel"]["reused"],true);
        let reset=registry.execute("test-owner","print(value)",true,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(reset["status"],"error");assert_eq!(reset["kernel"]["state_reset"],true);
        let seed=registry.execute("test-owner","value=99",false,empty,&cancel,|_|json!(null)).await;
        assert_eq!(seed["status"],"success");
        let changed=registry.execute("test-owner","print(value)",false,BTreeSet::from(["read_file".to_owned()]),&cancel,|_|json!(null)).await;
        assert_eq!(changed["kernel"]["state_reset"],true);assert_eq!(changed["status"],"error");
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_reaps_the_interpreter_and_removes_kernel_scratch(){
        let cancel=CancellationToken::new();let mut registry=KernelRegistry::default();
        let result=registry.execute("shutdown-owner","print('alive')",false,BTreeSet::new(),&cancel,|_|json!(null)).await;
        assert_eq!(result["output"],"alive\n");
        let kernel=registry.kernels.values().next().expect("kernel remains live");
        let scratch=kernel.staging.path().to_path_buf();let pid=kernel.child.id().expect("kernel exposes child PID");
        assert!(scratch.exists());assert!(process_group_alive(pid));
        registry.shutdown().await;
        assert!(!scratch.exists());assert!(!process_group_alive(pid));
    }

    #[tokio::test]
    async fn system_exit_interrupt_timeout_and_death_all_lose_state(){
        let empty=BTreeSet::new();let cancel=CancellationToken::new();let mut registry=KernelRegistry::default();
        let exited=registry.execute("exit-owner","value=7\nraise SystemExit(3)",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(exited["kernel"]["ended"],true);assert_eq!(exited["kernel"]["state_lost"],true);
        let fresh=registry.execute("exit-owner","print('fresh')",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(fresh["output"],"fresh\n");assert_eq!(fresh["kernel"]["reused"],false);

        let interrupted_token=CancellationToken::new();let mut interrupted=KernelRegistry::default();interrupted_token.cancel();
        let result=interrupted.execute("interrupt-owner","import time; time.sleep(10)",false,empty.clone(),&interrupted_token,|_|json!(null)).await;
        assert_eq!(result["status"],"interrupted");assert_eq!(result["kernel"]["state_lost"],true);
        interrupted.shutdown().await;

        let mut timeout_registry=KernelRegistry::default();
        let seeded=timeout_registry.execute("timeout-owner","timeout_value=41",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(seeded["status"],"success");
        let (timed_scratch,timed_pid)={
            let kernel=timeout_registry.kernels.values().next().expect("seeded timeout kernel remains live");
            (kernel.staging.path().to_path_buf(),kernel.child.id().expect("timeout kernel exposes child PID"))
        };
        assert!(timed_scratch.exists());assert!(process_group_alive(timed_pid));
        timeout_registry.timeout_override=Some(Duration::from_millis(100));
        let timed=timeout_registry.execute("timeout-owner","import time; time.sleep(5)",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(timed["status"],"timeout");assert_eq!(timed["kernel"]["state_lost"],true);
        assert!(timeout_registry.kernels.is_empty());
        assert!(!timed_scratch.exists());assert!(!process_group_alive(timed_pid));
        // Only the forced sleeper has a 100ms deadline, not fresh startup or process death.
        timeout_registry.timeout_override=None;
        assert!(timeout_registry.timeout_override.is_none());
        let after_timeout=timeout_registry.execute("timeout-owner","assert 'timeout_value' not in globals()\nprint('fresh')",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(after_timeout["status"],"success");
        assert_eq!(after_timeout["output"],"fresh\n");assert_eq!(after_timeout["kernel"]["reused"],false);
        assert_eq!(after_timeout["kernel"]["execution_count"],1);

        let dead=timeout_registry.execute("death-owner","import os; os._exit(7)",false,empty.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(dead["status"],"error");assert_eq!(dead["kernel"]["state_lost"],true);
        timeout_registry.shutdown().await;
    }

    #[tokio::test]
    async fn rpc_is_authenticated_generation_bound_and_budgeted(){
        let enabled=BTreeSet::from(["read_file".to_owned()]);let cancel=CancellationToken::new();
        let calls=Arc::new(AtomicUsize::new(0));let denied_count=calls.clone();let mut registry=KernelRegistry::default();
        let saved=registry.execute("rpc-owner","import hermes_tools\nold_authority=hermes_tools._authority.get()\nprint('saved')",false,enabled.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(saved["output"],"saved\n");
        let denied=registry.execute("rpc-owner","import hermes_tools\nhermes_tools._authority.set(old_authority)\nprint(hermes_tools.read_file('x'))",false,enabled.clone(),&cancel,move |_|{denied_count.fetch_add(1,Ordering::SeqCst);json!("unexpected")}).await;
        assert_eq!(denied["status"],"error");
        assert_eq!(denied["tool_calls_made"],0);
        assert!(!denied["output"].as_str().unwrap().contains("unexpected"));
        assert_eq!(calls.load(Ordering::SeqCst),0);
        let stale=registry.execute("rpc-owner","import hermes_tools\nauthority=hermes_tools._authority.get()\nhermes_tools._authority.set((authority[0],authority[1],authority[2]-1))\nprint(hermes_tools.read_file('x'))",false,enabled.clone(),&cancel,|_|json!("unexpected")).await;
        assert!(stale["output"].as_str().unwrap().contains("stale"));
        let budget_count=calls.clone();
        let many=registry.execute("rpc-owner","from hermes_tools import read_file\nfor i in range(50): read_file('x')\nprint(read_file('x'))",false,enabled,&cancel,move |_|{budget_count.fetch_add(1,Ordering::SeqCst);json!("ok")}).await;
        assert!(many["output"].as_str().unwrap().contains("Tool call limit reached (50)"));
        assert_eq!(many["tool_calls_made"],50);assert_eq!(calls.load(Ordering::SeqCst),50);
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn copied_prior_cell_context_cannot_borrow_next_cell_rpc_authority(){
        let enabled=BTreeSet::from(["read_file".to_owned()]);let cancel=CancellationToken::new();
        let calls=Arc::new(AtomicUsize::new(0));let mut registry=KernelRegistry::default();
        let first=registry.execute("authority-owner","import contextvars\nfrom hermes_tools import read_file\nlate_context=contextvars.copy_context()",false,enabled.clone(),&cancel,|_|json!(null)).await;
        assert_eq!(first["status"],"success");
        let next_calls=calls.clone();
        let second=registry.execute("authority-owner","try:\n    late_result=late_context.run(read_file,'old-cell')\nexcept Exception as error:\n    late_result='raised:'+str(error)\nprint('late-result:',repr(late_result))\nprint('current-result:',repr(read_file('current-cell')))",false,enabled,&cancel,move |_|{next_calls.fetch_add(1,Ordering::SeqCst);json!("current-ok")}).await;
        let output=second["output"].as_str().unwrap();
        assert!(output.contains("current-result: 'current-ok'"),"the current cell must retain its own RPC authority: {second}");
        assert!(!output.contains("late-result: 'current-ok'"),"a copied prior-cell context must not borrow the next cell's capability: {second}");
        assert_eq!(second["tool_calls_made"],1);
        assert_eq!(calls.load(Ordering::SeqCst),1,"only the explicit current-cell call may be dispatched");
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn output_is_redacted_bounded_and_paged_as_private_artifact()->Result<()>{
        let cancel=CancellationToken::new();let mut registry=KernelRegistry::default();
        let protected=vec!["owner_custom_credential_value_without_a_known_token_prefix_2026".to_owned()];
        let code=format!("print({:?})\nprint('x'*60000)",protected[0]);
        let output=registry.execute_with_protected("output-owner",&code,false,BTreeSet::new(),&protected,&cancel,|_|json!(null)).await;
        assert_eq!(output["stdout_truncated"],true);assert!(output["output"].as_str().unwrap().contains("bytes omitted"));
        assert!(!output.to_string().contains(&protected[0]));
        let kernel=registry.kernels.values().next().expect("kernel remains live");
        assert!(!std::fs::read_dir(kernel.staging.path())?.filter_map(std::result::Result::ok).any(|entry|entry.file_name().to_string_lossy().starts_with("cell-")),"raw cell-output spills must not be written to kernel staging");
        let handle=output["stdout_spill_handle"].as_str().expect("large output should spill");
        let page=registry.read_artifact(handle,0,128).unwrap();assert!(!page["content"].as_str().unwrap().contains(&protected[0]));
        assert!(registry.read_artifact("../escape",0,10).is_err());
        registry.artifact_bytes=SESSION_ARTIFACT_CAP;
        let exhausted=registry.execute("output-owner","print('z'*60000)",false,BTreeSet::new(),&cancel,|_|json!(null)).await;
        assert!(exhausted.get("stdout_spill_handle").is_none());
        assert!(exhausted["warning"].as_str().unwrap().contains("budget is exhausted"));
        #[cfg(unix)]{
            let dir=registry.artifacts.as_ref().unwrap();let artifact=dir.path().join(format!("{handle}.txt"));
            let outside=dir.path().join("outside.txt");std::fs::write(&outside,"not private")?;std::fs::remove_file(&artifact)?;
            std::os::unix::fs::symlink(&outside,&artifact)?;assert!(registry.read_artifact(handle,0,10).is_err());
        }
        registry.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn nested_tool_module_imports_and_explicit_empty_grant_denies_tools(){
        let cancel=CancellationToken::new();let mut registry=KernelRegistry::default();
        let empty=registry.execute("empty-owner","import hermes_tools\nprint(hasattr(hermes_tools,'read_file'))",false,BTreeSet::new(),&cancel,|_|json!(null)).await;
        assert_eq!(empty["output"],"False\n");
        let allowed=BTreeSet::from(["read_file".to_owned()]);
        let called=registry.execute("allowed-owner","from hermes_tools import read_file\nprint(read_file('unused'))",false,allowed,&cancel,|rpc:RpcCall|json!({"tool":rpc.name,"args":rpc.args})).await;
        assert!(called["output"].as_str().unwrap().contains("'tool': 'read_file'"));
        registry.shutdown().await;
    }
}
