//! Exact-owned, user-private hosted native peer. No desktop driver or engine private API.
use super::{fixture, Result};
use anyhow::{bail, ensure, Context};
use mercury_engine::TrustedStdioSession;
use serde_json::{Value, json};
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}};

pub(super) struct Peer {
    home: PathBuf,
    binary: PathBuf,
    pub(super) session: Option<TrustedStdioSession>,
    pub(super) image_hash: String,
    case: &'static str,
}

fn new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new().create_new(true).write(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn private_directory(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

#[cfg(windows)]
fn private_directory(path: &Path) -> Result<()> {
    use std::{ffi::c_void, mem::{size_of, zeroed}, os::windows::{ffi::OsStrExt, io::{FromRawHandle, OwnedHandle}}};
    use windows_sys::Win32::{Foundation::LocalFree, Security::{
        GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser, SECURITY_ATTRIBUTES,
        Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1}
    }, System::Threading::{GetCurrentProcess, OpenProcessToken}};
    #[link(name="kernel32")]
    unsafe extern "system" {
        fn CreateDirectoryW(path: *const u16, attributes: *const SECURITY_ATTRIBUTES) -> i32;
    }
    let mut token = std::ptr::null_mut();
    ensure!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } != 0,
        "cannot open current-user token");
    let _owner = unsafe { OwnedHandle::from_raw_handle(token.cast()) };
    let mut needed = 0;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed); }
    ensure!(needed > 0 && needed <= 65536, "invalid current-user token length");
    let mut storage = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    ensure!(unsafe { GetTokenInformation(token, TokenUser, storage.as_mut_ptr().cast(), needed, &mut needed) } != 0,
        "cannot inspect current user");
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = std::ptr::null_mut();
    ensure!(unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) } != 0, "cannot format current user SID");
    let mut len = 0;
    unsafe { while *sid.add(len) != 0 { len += 1; } }
    let sid_text = String::from_utf16(unsafe { std::slice::from_raw_parts(sid, len) })?;
    unsafe { LocalFree(sid.cast()); }
    let descriptor: Vec<u16> = format!("O:{sid_text}D:P(A;OICI;FA;;;{sid_text})\0").encode_utf16().collect();
    let mut sd: *mut c_void = std::ptr::null_mut();
    ensure!(unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(descriptor.as_ptr(), SDDL_REVISION_1,
        &mut sd, std::ptr::null_mut()) } != 0, "cannot build private DACL");
    let mut attributes: SECURITY_ATTRIBUTES = unsafe { zeroed() };
    attributes.nLength = size_of::<SECURITY_ATTRIBUTES>() as u32;
    attributes.lpSecurityDescriptor = sd;
    attributes.bInheritHandle = 0;
    let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let created = unsafe { CreateDirectoryW(path_wide.as_ptr(), &attributes) };
    let error = std::io::Error::last_os_error();
    unsafe { LocalFree(sd); }
    ensure!(created != 0, "private directory create-new failed: {error}");
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn private_directory(_path: &Path) -> Result<()> { bail!("unsupported native peer host") }

fn bounded_read(path: &Path, cap: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(cap + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= cap, "peer evidence exceeds cap");
    Ok(bytes)
}

fn check_native_argv(launch: &Value, expected: &Value) -> Result<()> {
    ensure!(expected.is_array(), "missing reviewed native argv");
    ensure!(launch["args"] == *expected, "unexpected native argv for compiled source");
    Ok(())
}

fn check_native_inputs(case: &str, script: &[u8], reply: &[u8]) -> Result<()> {
    ensure!(matches!(case, "T1" | "T2"), "unexpected native fixture case");
    ensure!(reply.len() < 2 * 1024 * 1024, "transport fixture exceeds unchanged MCP line cap");
    let receipts = json!({
        "peer.script": {"sha256":fixture::hash_bytes(script),"bytes":script.len()},
        "reply.template": {"sha256":fixture::hash_bytes(reply),"bytes":reply.len()}
    });
    ensure!(receipts == fixture::golden(case)["native_inputs"], "frozen native inputs differ");
    Ok(())
}

fn read_input(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_file(), "native input is not a regular file");
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        ensure!(metadata.file_attributes() & 0x400 == 0, "native input is a reparse point");
    }
    bounded_read(path, 2 * 1024 * 1024)
}

impl Peer {
    fn check_input_files(&self) -> Result<()> {
        let script = read_input(&self.home.join("peer.script"))?;
        let reply = read_input(&self.home.join("reply.template"))?;
        check_native_inputs(self.case, &script, &reply)
    }

    fn trace_names(&self) -> Result<(&str, &str)> {
        let instance = self.home.file_name().and_then(|n| n.to_str()).context("missing peer instance")?;
        let suffix = instance.strip_prefix("mercury-cua-perf-").context("invalid peer instance")?;
        let id = uuid::Uuid::parse_str(suffix).context("invalid peer UUID")?;
        ensure!(id.get_version_num() == 4 && suffix == id.to_string(), "noncanonical peer instance");
        let name = self.binary.file_name().and_then(|n| n.to_str()).context("missing peer executable")?;
        ensure!(self.binary.parent() == Some(self.home.as_path()) &&
            name == format!("mercury-mcp-peer{}", std::env::consts::EXE_SUFFIX), "invalid peer executable");
        Ok((instance, name))
    }

    pub(super) async fn open(case: &str) -> Result<Self> {
        let case = match case {
            "T1" => "T1",
            "T2" => "T2",
            _ => bail!("unknown native case"),
        };
        let source = PathBuf::from(std::env::var_os("MERCURY_MCP_NATIVE_PEER").context("missing hosted native peer")?);
        ensure!(source.is_absolute() && source.is_file(), "native peer must be an absolute existing executable");
        let home = std::env::temp_dir().join(format!("mercury-cua-perf-{}", uuid::Uuid::new_v4()));
        private_directory(&home)?; // Atomic create-new with owner-only inheritable DACL on Windows.
        let binary = home.join(format!("mercury-mcp-peer{}", std::env::consts::EXE_SUFFIX));
        let mut peer = Self { home, binary, session:None, image_hash:String::new(), case };
        let mut src = fs::File::open(&source)?;
        let mut dst = fs::OpenOptions::new().create_new(true).write(true).open(&peer.binary)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        drop(dst);
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&peer.binary, fs::Permissions::from_mode(0o700))?;
        }
        peer.image_hash = super::super::sha256_file(&peer.binary)?.to_string();
        ensure!(super::super::sha256_file(&source)? == peer.image_hash, "native peer copy changed bytes");
        let catalog = json!({"tools":[{"name":"list_windows","inputSchema":{"type":"object","additionalProperties":false}}]});
        let hello = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}"#;
        let mut list2 = json!({"jsonrpc":"2.0","id":2,"result":catalog});
        let mut list3 = json!({"jsonrpc":"2.0","id":3,"result":catalog});
        // Match frozen compact key order even if another dependency enables preserve_order.
        list2.sort_all_objects();
        list3.sort_all_objects();
        let script = format!("read\nline {hello}\nread\nread\nline {list2}\nread\nline {list3}\nserve 4\n");
        // @ID@ is the peer's published template placeholder. All fixture data are authored.
        let reply = {
            let mut result = fixture::transport(case == "T2");
            result.sort_all_objects();
            format!("{{\"jsonrpc\":\"2.0\",\"id\":@ID@,\"result\":{}}}", result)
        };
        // Check both authored byte streams before creating either static input.
        check_native_inputs(case,script.as_bytes(),reply.as_bytes())?;
        new_file(&peer.home.join("peer.script"), script.as_bytes())?;
        new_file(&peer.home.join("reply.template"), reply.as_bytes())?;
        let mut session = TrustedStdioSession::connect(&peer.binary).await?;
        let specs = session.specs();
        ensure!(specs.len() == 1 && specs[0]["function"]["name"] == "trusted__list_windows", "native catalog mismatch");
        ensure!(session.refresh().await? == specs, "second tools/list differs");
        let warm = session.call("list_windows", &json!({})).await?;
        ensure!(warm == fixture::expected(case), "native untimed warm oracle mismatch");
        peer.session = Some(session);
        Ok(peer)
    }

    pub(super) fn dispose(mut self) -> Result<()> {
        ensure!(self.session.is_none(), "peer dispose attempted before exact-session close");
        self.check_input_files()?;
        fs::remove_dir_all(&self.home)?;
        ensure!(!self.home.try_exists()?, "owned peer directory survived teardown");
        // Drop's fallback now sees an absent exact-owned directory.
        self.home = PathBuf::new();
        Ok(())
    }

    pub(super) async fn close_checked(&mut self, measured_calls: u32, expected_argv: &Value) -> Result<Value> {
        // Even a changed static input must not bypass the exact-session close.
        let inputs_before_close = self.check_input_files();
        if let Some(mut session) = self.session.take() {
            session.close().await;
            ensure!(session.specs().is_empty(), "closed native session still advertises tools");
        } else { bail!("native session already retired"); }
        inputs_before_close?;
        let (peer_instance, peer_executable_name) = self.trace_names()?;
        ensure!(bounded_read(&self.home.join("eof.seen"), 3)? == b"EOF", "native peer did not observe EOF");
        let launch: Value = serde_json::from_slice(&bounded_read(&self.home.join("launch.json"), 16384)?)?;
        check_native_argv(&launch, expected_argv)?;
        ensure!(launch["environment_names"] == json!([]), "native environment was inherited");
        for (key, expected) in [("cwd", &self.home), ("executable", &self.binary)] {
            let got = Path::new(launch[key].as_str().context("native launch path missing")?).canonicalize()?;
            ensure!(got == expected.canonicalize()?, "native launch path mismatch");
        }
        let bytes = bounded_read(&self.home.join("wire.jsonl"), 8 * 1024 * 1024)?;
        ensure!(bytes.last() == Some(&b'\n'), "native trace lacks final newline");
        let mut lines=bytes.split(|b| *b == b'\n').collect::<Vec<_>>();
        ensure!(lines.pop()==Some(&b""[..]) && lines.iter().all(|s|!s.is_empty()), "native blank/truncated framing");
        let wire: Vec<Value> = lines.iter().map(|line|serde_json::from_slice(line))
            .collect::<std::result::Result<_,_>>()?;
        for (line,row) in lines.iter().zip(&wire) {
            ensure!(*line == serde_json::to_vec(row)?.as_slice(), "native request bytes are not exact compact JSON");
        }
        ensure!(wire.len() == 5 + measured_calls as usize, "native trace count mismatch");
        ensure!(wire[0] == json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mercury","version":env!("CARGO_PKG_VERSION")}}}), "initialize mismatch");
        ensure!(wire[1] == json!({"jsonrpc":"2.0","method":"notifications/initialized"}), "initialized mismatch");
        for i in 2..4 { ensure!(wire[i] == json!({"jsonrpc":"2.0","id":i,"method":"tools/list","params":{}}), "discovery order mismatch"); }
        for (i,row) in wire.iter().enumerate().skip(4) {
            ensure!(*row == json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":"list_windows","arguments":{}}}), "tool request mismatch");
        }
        Ok(json!({"initialize":1,"initialized":1,"tools_list":2,"setup_tool_calls":1,
            "tool_calls":measured_calls,"all_tool_calls":measured_calls + 1,"close":1,"eof":true,
            "request_lines":wire.len(),"newline_frames":wire.len(),"expected_response_flushes":measured_calls+4,
            "responses_observed":measured_calls+4,"exact_compact_request_bytes":true,
            "wire_sha256":fixture::hash_bytes(&bytes),"launch_sha256":fixture::hash(&launch),
            "peer_instance":peer_instance,"peer_executable_name":peer_executable_name,
            "peer_image_sha256":self.image_hash,"peer_cycles_scope":"supervisor-exact-job-members"}))
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // Session kill_on_drop remains the failure fence; only this create-new directory is removed.
        drop(self.session.take());
        if !self.home.as_os_str().is_empty() { let _ = fs::remove_dir_all(&self.home); }
    }
}


#[test]
fn native_argv_rejects_the_opposite_source_model() {
    for (expected,opposite) in [(json!(["mcp"]),json!(["mcp","--legacy-mcp"])),
        (json!(["mcp","--legacy-mcp"]),json!(["mcp"]))] {
        assert!(check_native_argv(&json!({"args":expected}),&expected).is_ok());
        assert!(check_native_argv(&json!({"args":opposite}),&expected).is_err(),"opposite source argv admitted");
        assert!(check_native_argv(&json!({"args":["mcp","unexpected"]}),&expected).is_err());
        assert!(check_native_argv(&json!({}),&expected).is_err());
    }
}

#[test]
fn native_static_input_receipts_match_independently_authored_bytes() {
    for case in ["T1","T2"] {
        let catalog=json!({"tools":[{"name":"list_windows","inputSchema":{"type":"object","additionalProperties":false}}]});
        let hello=r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}"#;
        let compact=|v:Value| String::from_utf8(fixture::bytes(&v)).unwrap();
        let list2=compact(json!({"jsonrpc":"2.0","id":2,"result":catalog}));
        let list3=compact(json!({"jsonrpc":"2.0","id":3,"result":catalog}));
        let script=format!("read\nline {hello}\nread\nread\nline {list2}\nread\nline {list3}\nserve 4\n");
        let template=format!("{{\"jsonrpc\":\"2.0\",\"id\":@ID@,\"result\":{}}}",compact(fixture::transport(case=="T2")));
        let golden=fixture::golden(case);
        let receipts=golden["native_inputs"].as_object().expect("frozen exact native receipts");
        assert_eq!(receipts.len(),2);
        for (name,bytes) in [("peer.script",script.as_bytes()),("reply.template",template.as_bytes())] {
            assert_eq!(receipts[name],json!({"bytes":bytes.len(),"sha256":fixture::hash_bytes(bytes)}));
        }

        check_native_inputs(case,script.as_bytes(),template.as_bytes()).unwrap();
        let mut altered=script.as_bytes().to_vec();
        altered[0]^=1;
        assert!(check_native_inputs(case,&altered,template.as_bytes()).is_err(),"changed script");
        let mut altered=template.as_bytes().to_vec();
        altered[0]^=1;
        assert!(check_native_inputs(case,script.as_bytes(),&altered).is_err(),"changed template");
        assert!(check_native_inputs(case,script.as_bytes(),&altered[1..]).is_err(),"short template");
        let other=if case=="T1" {"T2"} else {"T1"};
        assert!(check_native_inputs(other,script.as_bytes(),template.as_bytes()).is_err(),"wrong case");
        assert!(check_native_inputs("W1",script.as_bytes(),template.as_bytes()).is_err(),"scripted case");
    }
}
