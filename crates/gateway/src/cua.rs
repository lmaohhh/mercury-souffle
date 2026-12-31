//! Profile-owned computer-use policy and the pinned `cua-driver` adapter.
//!
//! This module is deliberately above the engine.  The engine only sees the generic
//! `ExternalTool` callback surface; this module owns the driver contract, target and
//! snapshot fences, approval preview, and the profile lifetime of the stdio child.

use anyhow::Result;
use mercury_engine::{
    CancellationToken, Event, ExternalTool, ExternalToolHandler, ToolCall, TrustedStdioSession,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fmt,
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

mod contract;
mod reliability;
use reliability::{
    acknowledgement_valid, cancelled_outcome, capture_elements, normalized_object,
    parse_driver_token, sanitize_driver_value,
};
use contract::{
    ACTION_FIELDS, BATCH_FIELDS, MAX_ACTIONS, MAX_KEY_BYTES, MAX_TEXT_BYTES, MAX_VALUE_BYTES,
    action_fields, batch_spec, tool_spec,
};
pub(crate) use contract::{COMPUTER_USE_BATCH_TOOL, COMPUTER_USE_TOOL};

pub(crate) const DRIVER_PACKAGE: &str = "cua-driver";
pub(crate) const DRIVER_VERSION: &str = "0.88.2";
const DRIVER_ARCHIVE_SHA256: &str = "e272d0aa91465354887c0b9c6091b972224910341482427486fff2c07d53895b";
const DRIVER_RELEASE_COMMIT: &str = "f5c4e1bfbe292157595242c554881ab4505c30e0";
const REQUIRED_DRIVER_FILES: &[&str] = &[
    "cua-driver.exe", "cua-driver-uia.exe", "cua_driver_sdk.dll",
    "cua_driver_node_runtime.node", "cua_driver_abi.h", "LICENSE", "THIRD_PARTY_NOTICES.md",
];
pub(crate) const COMPUTER_USE_OWNER: &str = "gateway-cua";
const DRIVER_PREFIX: &str = "trusted__";
const MAX_SCHEMA_TOOLS: usize = 64;
const MAX_ELEMENTS: usize = 4096;
const MAX_DRIVER_RESULT_BYTES: usize = 8 * 1024 * 1024;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

const REQUIRED_DRIVER_TOOLS: &[&str] = &[
    "list_windows",
    "get_window_state",
    "click",
    "drag",
    "scroll",
    "type_text",
    "press_key",
    "set_value",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CuaDiagnostic {
    pub(crate) code: String,
    pub(crate) message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub(crate) details: Value,
}

impl CuaDiagnostic {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: Value::Null,
        }
    }

    fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    fn value(&self) -> Value {
        json!({
            "status": "refused",
            "error": {
                "code": self.code,
                "message": self.message,
                "details": self.details,
            }
        })
    }
}

impl fmt::Display for CuaDiagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CuaDiagnostic {}

type CuaResult<T> = std::result::Result<T, CuaDiagnostic>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DriverConfig {
    binary: PathBuf,
    package: String,
    version: String,
    mcp_args: Vec<String>,
}

impl DriverConfig {
    pub(crate) fn metadata(binary: PathBuf, package: &str, version: &str) -> CuaResult<Self> {
        let config = Self {
            binary,
            package: package.to_owned(),
            version: version.to_owned(),
            mcp_args: vec!["mcp".into(), "--legacy-mcp".into()],
        };
        config.validate()?;
        Ok(config)
    }

    fn from_environment() -> CuaResult<Option<Self>> {
        // A packaged Mercury owns the adjacent, hash-verified payload. It wins over inherited
        // environment variables so a normal launch cannot silently switch to an arbitrary binary.
        if let Ok(executable) = env::current_exe()
            && let Some(binary) = bundled_driver_from_executable(&executable)?
        {
            return Ok(Some(Self::metadata(
                binary,
                DRIVER_PACKAGE,
                DRIVER_VERSION,
            )?));
        }
        let Some(binary) = env::var_os("MERCURY_CUA_DRIVER_PATH") else {
            return Ok(None);
        };
        let package = env::var("MERCURY_CUA_DRIVER_PACKAGE").map_err(|_| {
            CuaDiagnostic::new(
                "driver_metadata_missing",
                "MERCURY_CUA_DRIVER_PACKAGE is required when CUA is enabled",
            )
        })?;
        let version = env::var("MERCURY_CUA_DRIVER_VERSION").map_err(|_| {
            CuaDiagnostic::new(
                "driver_metadata_missing",
                "MERCURY_CUA_DRIVER_VERSION is required when CUA is enabled",
            )
        })?;
        Ok(Some(Self::metadata(
            PathBuf::from(binary),
            &package,
            &version,
        )?))
    }

    fn validate(&self) -> CuaResult<()> {
        if self.package != DRIVER_PACKAGE {
            return Err(CuaDiagnostic::new(
                "driver_package_mismatch",
                "The configured CUA package is not the pinned cua-driver package",
            ));
        }
        if self.version != DRIVER_VERSION {
            return Err(CuaDiagnostic::new(
                "driver_version_mismatch",
                "The configured CUA driver is not the pinned 0.88.2 version",
            ));
        }
        if self.mcp_args != ["mcp", "--legacy-mcp"] {
            return Err(CuaDiagnostic::new(
                "driver_invocation_mismatch",
                "The CUA driver must be started with fixed mcp --legacy-mcp stdio arguments",
            ));
        }
        if !self.binary.is_absolute() || !self.binary.is_file() {
            return Err(CuaDiagnostic::new(
                "driver_path_unavailable",
                "The explicitly configured CUA driver path is unavailable",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    fn for_test(binary: PathBuf) -> Self {
        Self {
            binary,
            package: DRIVER_PACKAGE.into(),
            version: DRIVER_VERSION.into(),
            mcp_args: vec!["mcp".into(), "--legacy-mcp".into()],
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BundledDriverReceipt {
    package: String,
    version: String,
    binary: String,
    archive_sha256: String,
    release_commit: String,
    files: BTreeMap<String, String>,
}

fn bundled_driver_from_executable(executable: &Path) -> CuaResult<Option<PathBuf>> {
    let Some(parent) = executable.parent() else {
        return Ok(None);
    };
    let root = parent.join("cua-driver");
    let receipt_path = root.join("mercury-cua-driver.json");
    if !receipt_path.is_file() {
        return Ok(None);
    }
    let receipt: BundledDriverReceipt =
        serde_json::from_slice(&fs::read(&receipt_path).map_err(|_| {
            CuaDiagnostic::new(
                "driver_receipt_unreadable",
                "The bundled CUA driver receipt cannot be read",
            )
        })?)
        .map_err(|_| {
            CuaDiagnostic::new(
                "driver_receipt_invalid",
                "The bundled CUA driver receipt is invalid",
            )
        })?;
    validate_bundled_receipt(&receipt)?;
    let binary = root.join(&receipt.binary);
    if !binary.is_file() {
        return Err(CuaDiagnostic::new(
            "driver_path_unavailable",
            "The pinned bundled cua-driver executable is missing",
        ));
    }
    verify_bundled_files(&root, &receipt)?;
    Ok(Some(binary))
}

fn validate_bundled_receipt(receipt: &BundledDriverReceipt) -> CuaResult<()> {
    if receipt.package != DRIVER_PACKAGE || receipt.version != DRIVER_VERSION {
        return Err(CuaDiagnostic::new(
            "driver_receipt_mismatch",
            "The bundled CUA driver receipt does not name the pinned package and version",
        ));
    }
    if receipt.binary != "cua-driver.exe"
        || !is_sha256(&receipt.archive_sha256)
        || receipt.release_commit.len() != 40
        || !receipt
            .release_commit
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(CuaDiagnostic::new(
            "driver_receipt_invalid",
            "The bundled CUA driver receipt has invalid provenance fields",
        ));
    }
    if receipt.archive_sha256 != DRIVER_ARCHIVE_SHA256
        || receipt.release_commit != DRIVER_RELEASE_COMMIT
    {
        return Err(CuaDiagnostic::new(
            "driver_receipt_mismatch",
            "The bundled CUA driver receipt does not match the pinned archive and source",
        ));
    }
    if REQUIRED_DRIVER_FILES.iter().any(|name| !receipt.files.contains_key(*name)) {
        return Err(CuaDiagnostic::new(
            "driver_payload_incomplete",
            "The bundled CUA driver receipt does not cover every required runtime and notice",
        ));
    }
    Ok(())
}

fn verify_bundled_files(root: &Path, receipt: &BundledDriverReceipt) -> CuaResult<()> {
    let mut verified_binary = false;
    for (relative, expected) in &receipt.files {
        let relative_path = Path::new(relative);
        if relative.is_empty()
            || relative.contains(':')
            || relative.split(['/', '\\']).any(|part| matches!(part, "" | "." | ".."))
            || relative_path.is_absolute()
            || relative_path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
            || !is_sha256(expected)
        {
            return Err(CuaDiagnostic::new(
                "driver_receipt_invalid",
                "The bundled CUA driver receipt contains an invalid file entry",
            ));
        }
        let path = root.join(relative_path);
        if !path.is_file() {
            return Err(CuaDiagnostic::new(
                "driver_payload_incomplete",
                "A file named by the bundled CUA driver receipt is missing",
            )
            .with_details(json!({"file":relative})));
        }
        if REQUIRED_DRIVER_FILES.contains(&relative.as_str())
            && fs::metadata(&path).map(|metadata| metadata.len() == 0).unwrap_or(true)
        {
            return Err(CuaDiagnostic::new("driver_payload_incomplete",
                "A required bundled CUA runtime or notice file is empty")
                .with_details(json!({"file":relative})));
        }
        if sha256_file(&path)? != expected.to_ascii_lowercase() {
            return Err(CuaDiagnostic::new(
                "driver_payload_tampered",
                "A bundled cua-driver file failed its recorded SHA-256 check",
            )
            .with_details(json!({"file":relative})));
        }
        if relative.replace('\\', "/") == receipt.binary {
            verified_binary = true;
        }
    }
    if !verified_binary {
        return Err(CuaDiagnostic::new(
            "driver_receipt_invalid",
            "The bundled CUA driver receipt does not hash its executable",
        ));
    }
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value.bytes().all(|byte| {
            byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || (b'A'..=b'F').contains(&byte)
        })
}

fn sha256_file(path: &Path) -> CuaResult<String> {
    let mut file = File::open(path).map_err(|_| {
        CuaDiagnostic::new(
            "driver_payload_unreadable",
            "A bundled cua-driver file cannot be opened",
        )
    })?;
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|_| {
            CuaDiagnostic::new(
                "driver_payload_unreadable",
                "A bundled cua-driver file cannot be read",
            )
        })?;
        if count == 0 {
            break;
        }
        context.update(&buffer[..count]);
    }
    Ok(context
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct CuaTarget {
    pid: u32,
    window_id: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct CuaAuthority {
    profile_id: String,
    session_id: String,
    actor: String,
    execution_generation: u64,
    route_generation: u64,
    connection_generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ElementBinding {
    authority: CuaAuthority,
    target: CuaTarget,
    capture_serial: u64,
    index: usize,
    driver_token: String,
}

#[cfg(test)]
type ScriptedCall = dyn FnMut(&str, &Value) -> Result<Value> + Send;

#[cfg(test)]
type ScriptedFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>;
#[cfg(test)]
type AsyncScriptedCall = dyn FnMut(&str, &Value) -> ScriptedFuture + Send;

enum CuaSession {
    Trusted(TrustedStdioSession),
    #[cfg(test)]
    Scripted(Box<ScriptedCall>),
    #[cfg(test)]
    AsyncScripted(Box<AsyncScriptedCall>),
}

impl CuaSession {
    async fn call(&mut self, name: &str, arguments: &Value) -> Result<Value> {
        match self {
            Self::Trusted(session) => session.call(name, arguments).await,
            #[cfg(test)]
            Self::Scripted(call) => call(name, arguments),
            #[cfg(test)]
            Self::AsyncScripted(call) => call(name, arguments).await,
        }
    }

    async fn close(&mut self) {
        match self {
            Self::Trusted(session) => session.close().await,
            #[cfg(test)]
            Self::Scripted(_) | Self::AsyncScripted(_) => {}
        }
    }
}

#[derive(Default)]
struct CuaState {
    session: Option<CuaSession>,
    schema: BTreeSet<String>,
    connection_generation: u64,
    target: Option<CuaTarget>,
    capture_authority: Option<CuaAuthority>,
    capture_serial: u64,
    tokens: BTreeMap<String, ElementBinding>,
}

#[derive(Clone, Debug, Serialize)]
struct CuaContext {
    profile_id: String,
    session_id: String,
    actor: String,
    execution_generation: u64,
    route_generation: u64,
    approval_mode: String,
}

impl CuaContext {
    fn authority(&self, connection_generation: u64) -> CuaAuthority {
        CuaAuthority {
            profile_id: self.profile_id.clone(),
            session_id: self.session_id.clone(),
            actor: self.actor.clone(),
            execution_generation: self.execution_generation,
            route_generation: self.route_generation,
            connection_generation,
        }
    }

    fn validate(&self, profile_id: &str) -> CuaResult<()> {
        if self.profile_id != profile_id {
            return Err(CuaDiagnostic::new(
                "foreign_profile",
                "The CUA request belongs to another profile",
            ));
        }
        if self.session_id.is_empty() || self.actor.is_empty() {
            return Err(CuaDiagnostic::new(
                "authority_missing",
                "The CUA request has no bound session or actor",
            ));
        }
        if self.execution_generation == 0 || self.route_generation == 0 {
            return Err(CuaDiagnostic::new(
                "authority_missing",
                "The CUA request has no active execution and route generation",
            ));
        }
        Ok(())
    }
}

/// One long-lived, profile-owned CUA session. A window target is disposable state inside this
/// object; closing a window never closes the profile gateway's driver transport.
pub(crate) struct ProfileCua {
    profile_id: String,
    config: Option<DriverConfig>,
    state: Mutex<CuaState>,
}

impl ProfileCua {
    pub(crate) fn from_environment(profile_id: &str) -> CuaResult<Self> {
        Ok(Self {
            profile_id: profile_id.to_owned(),
            config: DriverConfig::from_environment()?,
            state: Mutex::new(CuaState::default()),
        })
    }

    #[cfg(test)]
    fn for_test(profile_id: &str, config: Option<DriverConfig>) -> Self {
        Self {
            profile_id: profile_id.into(),
            config,
            state: Mutex::new(CuaState::default()),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.config.is_some()
    }

    pub(crate) fn external_tools(
        self: &Arc<Self>,
        session_id: &str,
        actor: &str,
        execution_generation: u64,
        route_generation: u64,
        approval_mode: &str,
    ) -> Vec<ExternalTool> {
        if !self.enabled() {
            return Vec::new();
        }
        let context = CuaContext {
            profile_id: self.profile_id.clone(),
            session_id: session_id.into(),
            actor: actor.into(),
            execution_generation,
            route_generation,
            approval_mode: approval_mode.into(),
        };
        let single = self.handler_for(COMPUTER_USE_TOOL, context.clone());
        let batch = self.handler_for(COMPUTER_USE_BATCH_TOOL, context);
        vec![
            ExternalTool {
                owner: COMPUTER_USE_OWNER.into(),
                spec: tool_spec(),
                handler: single,
            },
            ExternalTool {
                owner: COMPUTER_USE_OWNER.into(),
                spec: batch_spec(),
                handler: batch,
            },
        ]
    }

    fn handler_for(self: &Arc<Self>, name: &str, context: CuaContext) -> ExternalToolHandler {
        let cua = Arc::clone(self);
        let name = name.to_owned();
        Arc::new(move |call: ToolCall, events, cancel| {
            let cua = Arc::clone(&cua);
            let context = context.clone();
            let name = name.clone();
            Box::pin(async move { cua.invoke(&name, &call, &context, events, cancel).await })
        })
    }

    pub(crate) async fn close(&self) {
        let session = {
            let mut state = self.state.lock().await;
            invalidate_capture_state(&mut state);
            state.schema.clear();
            state.session.take()
        };
        if let Some(mut session) = session {
            session.close().await;
        }
    }

    async fn invoke(
        &self,
        tool_name: &str,
        call: &ToolCall,
        context: &CuaContext,
        events: async_channel::Sender<Event>,
        cancel: CancellationToken,
    ) -> Result<(bool, Value)> {
        let result = match self
            .invoke_checked(tool_name, call, context, events, cancel)
            .await
        {
            Ok(value) => value,
            Err(error) => (false, error.value()),
        };
        Ok(result)
    }

    async fn invoke_checked(
        &self,
        tool_name: &str,
        call: &ToolCall,
        context: &CuaContext,
        events: async_channel::Sender<Event>,
        cancel: CancellationToken,
    ) -> CuaResult<(bool, Value)> {
        context.validate(&self.profile_id)?;
        let allowed = if tool_name == COMPUTER_USE_BATCH_TOOL {
            BATCH_FIELDS
        } else {
            ACTION_FIELDS
        };
        let not_an_object = || {
            with_argument_details(
                CuaDiagnostic::new("invalid_arguments", "CUA arguments must be a JSON object"),
                None,
                allowed,
                None,
            )
        };
        let arguments: Value =
            serde_json::from_str(&call.arguments).map_err(|_| not_an_object())?;
        if !arguments.is_object() {
            return Err(not_an_object());
        }
        if tool_name == COMPUTER_USE_BATCH_TOOL {
            self.invoke_batch(&arguments, context, call, events, cancel)
                .await
        } else if tool_name == COMPUTER_USE_TOOL {
            let request = ActionRequest::parse(&arguments, false)?;
            self.invoke_one(request, context, call, events, cancel, false)
                .await
        } else {
            Err(CuaDiagnostic::new(
                "unknown_tool",
                "The requested CUA tool is not part of the fixed semantic surface",
            ))
        }
    }

    async fn invoke_batch(
        &self,
        arguments: &Value,
        context: &CuaContext,
        call: &ToolCall,
        events: async_channel::Sender<Event>,
        cancel: CancellationToken,
    ) -> CuaResult<(bool, Value)> {
        let (actions, requests) = parse_batch(arguments)?;
        if requests.iter().any(ActionRequest::mutates) && context.approval_mode == "off" {
            return Err(CuaDiagnostic::new(
                "approval_required",
                "CUA input is unavailable while approval mode is off",
            ));
        }
        if requests.iter().any(ActionRequest::mutates) {
            let preview = json!({
                "kind": "computer_use_batch",
                "actions": actions,
                "delivery_mode": requests.iter().map(|request| request.delivery_mode.as_str()).collect::<Vec<_>>(),
                "authority": context,
            });
            if !request_approval(call, preview, events.clone(), cancel.clone()).await? {
                return Ok((false, denial("The user denied this CUA batch")));
            }
        }
        let mut results = Vec::with_capacity(requests.len());
        for request in requests {
            let (approved, value) = self
                .invoke_one(request, context, call, events.clone(), cancel.clone(), true)
                .await?;
            if let Some(stopped) = batch_step_result(&mut results, approved, value) {
                return Ok((false, stopped));
            }
            if cancel.is_cancelled() {
                return Ok((false, json!({"status":"cancelled","results":results})));
            }
        }
        Ok((true, json!({"status":"complete","results":results})))
    }

    async fn invoke_one(
        &self,
        request: ActionRequest,
        context: &CuaContext,
        call: &ToolCall,
        events: async_channel::Sender<Event>,
        cancel: CancellationToken,
        already_approved: bool,
    ) -> CuaResult<(bool, Value)> {
        if request.mutates() {
            if context.approval_mode == "off" {
                return Err(CuaDiagnostic::new(
                    "approval_required",
                    "CUA input is unavailable while approval mode is off",
                ));
            }
            if !already_approved {
                let preview = request.preview(context);
                if !request_approval(call, preview, events.clone(), cancel.clone()).await? {
                    return Ok((false, denial("The user denied this CUA action")));
                }
            }
            self.execute_input(request, context, call, cancel).await
        } else {
            self.execute_read(request, context, cancel).await
        }
    }

    async fn ensure_ready(&self, state: &mut CuaState) -> CuaResult<()> {
        let config = self.config.as_ref().ok_or_else(|| {
            CuaDiagnostic::new(
                "disabled",
                "Computer use is disabled; configure the pinned cua-driver metadata explicitly",
            )
        })?;
        if state.session.is_some() {
            return Ok(());
        }
        // A reconnect must not inherit coordinates from the previous stream. This
        // invalidation happens before validation, connect or refresh can fail or suspend.
        invalidate_capture_state(state);
        state.schema.clear();
        config.validate()?;
        let mut session = TrustedStdioSession::connect(&config.binary)
            .await
            .map_err(|_error| {
                CuaDiagnostic::new(
                    "driver_start_failed",
                    "The configured cua-driver MCP session could not be started",
                )
            })?;
        let specs = session.refresh().await.map_err(|_error| {
            CuaDiagnostic::new(
                "driver_schema_failed",
                "The cua-driver tools/list refresh failed; the session was retired",
            )
        })?;
        state.schema = validate_live_schema(&specs)?;
        state.connection_generation = state.connection_generation.saturating_add(1).max(1);
        state.session = Some(CuaSession::Trusted(session));
        Ok(())
    }

    async fn execute_read(
        &self,
        request: ActionRequest,
        context: &CuaContext,
        cancel: CancellationToken,
    ) -> CuaResult<(bool, Value)> {
        let mut state = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(cancelled_outcome()),
            state = self.state.lock() => state,
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(cancelled_outcome()),
            ready = self.ensure_ready(&mut state) => ready?,
        }
        if cancel.is_cancelled() {
            return Ok(cancelled_outcome());
        }
        let authority = context.authority(state.connection_generation);
        match request.action.as_str() {
            "list_windows" => {
                let value = call_read(&mut state, "list_windows", json!({}), &cancel).await?;
                let mut listing = serde_json::Map::new();
                listing.insert("status".into(), "ok".into());
                listing.insert("windows".into(), value);
                listing.insert("authority".into(), json!(authority));
                Ok((true, Value::Object(listing)))
            }
            "capture" | "state" => {
                let target = request.target.clone().ok_or_else(|| {
                    CuaDiagnostic::new("target_required", "capture/state requires exact pid and window_id")
                })?;
                if request.action == "state" {
                    ensure_target(&state, &authority, &target)?;
                }
                let value = call_read(&mut state, "get_window_state",
                    capture_arguments(&target, &request.mode), &cancel).await?;
                let serial = state.capture_serial;
                let mut snapshot = install_snapshot(&mut state, value, &authority, &target, serial)?;
                if request.action == "state" {
                    snapshot["status"] = "state".into();
                }
                Ok((true, snapshot))
            }
            _ => Err(CuaDiagnostic::new(
                "unsupported_action", "The requested CUA read action is not supported")),
        }
    }

    async fn execute_input(
        &self,
        request: ActionRequest,
        context: &CuaContext,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> CuaResult<(bool, Value)> {
        let mut state = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(cancelled_outcome()),
            state = self.state.lock() => state,
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(cancelled_outcome()),
            ready = self.ensure_ready(&mut state) => ready?,
        }
        if cancel.is_cancelled() {
            return Ok(cancelled_outcome());
        }
        let authority = context.authority(state.connection_generation);
        let target = request.target.clone().ok_or_else(|| {
            CuaDiagnostic::new("target_required", "input requires exact pid and window_id")
        })?;
        ensure_target(&state, &authority, &target)?;
        ensure_tokens(&state, &authority, &target, &request)?;
        let (tool, args) = request.driver_call(&target, &state.tokens)?;
        if cancel.is_cancelled() {
            return Ok(cancelled_outcome());
        }
        let mut session = state.session.take().ok_or_else(|| {
            CuaDiagnostic::new("driver_retired",
                "The CUA driver session is retired; capture fresh state")
        })?;
        // No await may separate ownership transfer from binding invalidation.
        // Dropping this future retires the exact owned stream and cannot roll back input.
        invalidate_capture_state(&mut state);
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            result = session.call(tool, &args) => Some(result),
        };
        match result {
            Some(Ok(value)) => {
                let outcome = input_outcome(&request, &target, &call.id, value);
                if outcome.1["status"] != "unknown_effect" {
                    state.session = Some(session);
                } else {
                    state.schema.clear();
                }
                Ok(outcome)
            }
            _ => {
                state.schema.clear();
                Err(CuaDiagnostic::new(
                    "unknown_effect",
                    "The input outcome is unknown; it was not replayed. Capture fresh state before deciding",
                ).with_details(json!({"operation":request.action,"next_step":"fresh_state"})))
            }
        }
    }

}

fn capture_arguments(target: &CuaTarget, mode: &str) -> Value {
    json!({"pid":target.pid,"window_id":target.window_id,
        "include_screenshot":mode == "vision","include_accessibility_tree":true,"tree_format":"elements"})
}

fn batch_step_result(results: &mut Vec<Value>, approved: bool, value: Value) -> Option<Value> {
    results.push(value);
    (!approved).then(|| json!({"status":"batch_stopped","results":results}))
}

fn input_outcome(
    request: &ActionRequest,
    target: &CuaTarget,
    call_id: &str,
    value: Value,
) -> (bool, Value) {
    let malformed = !acknowledgement_valid(&value);
    let structured = &value["structuredContent"];
    let is_tool_error = value["isError"].as_bool() == Some(true);
    let structured_effect = structured["effect"].as_str();
    let explicit_refusal = structured["status"] == "refused"
        || structured_effect == Some("refused")
        || structured["refusal"].is_object();
    let status = if malformed {
        "unknown_effect"
    } else if is_tool_error {
        if explicit_refusal { "refused" } else { "unknown_effect" }
    } else if explicit_refusal {
        "refused"
    } else {
        "applied"
    };
    let effect = if malformed { "unknown" } else {
        structured_effect.unwrap_or(if is_tool_error || explicit_refusal { "unknown" } else { "acknowledged" })
    };
    let verified = if malformed { Value::Null } else {
        structured.get("verified").or_else(|| value.get("verified")).cloned().unwrap_or(Value::Null)
    };
    let mut outcome = serde_json::Map::new();
    outcome.insert("status".into(), status.into());
    outcome.insert("effect".into(), effect.into());
    outcome.insert("verified".into(), verified);
    outcome.insert("target".into(), json!(target));
    outcome.insert("delivery_mode".into(), request.delivery_mode.clone().into());
    outcome.insert("structuredContent".into(), structured.clone());
    outcome.insert("call_id".into(), call_id.into());
    if status != "refused" {
        outcome.insert("verdict".into(), json!({"next_step":"fresh_capture","effect":effect}));
    }
    // Reserve driver before exposing structured fields; a driver-supplied collision
    // must not replace Mercury's raw envelope or its other authoritative fields.
    outcome.insert("driver".into(), Value::Null);
    if let Some(fields) = structured.as_object() {
        for (key, field) in fields {
            if !outcome.contains_key(key) {
                outcome.insert(key.clone(), field.clone());
            }
        }
    }
    if malformed {
        outcome.insert("error".into(), json!({"code":"driver_ack_invalid",
            "message":"The driver acknowledgement is malformed; the effect is unknown and was not replayed"}));
    }
    outcome.insert("driver".into(), value);
    (!malformed && !is_tool_error && !explicit_refusal, Value::Object(outcome))
}

fn validate_live_schema(specs: &[Value]) -> CuaResult<BTreeSet<String>> {
    if specs.is_empty() || specs.len() > MAX_SCHEMA_TOOLS {
        return Err(CuaDiagnostic::new(
            "driver_capabilities_missing",
            "The live cua-driver schema is empty or exceeds the bounded tool limit",
        ));
    }
    let mut names = BTreeSet::new();
    for spec in specs {
        let Some(name) = spec["function"]["name"].as_str() else {
            return Err(CuaDiagnostic::new(
                "driver_schema_invalid",
                "The live cua-driver schema contains a tool without a function name",
            ));
        };
        let Some(name) = name.strip_prefix(DRIVER_PREFIX) else {
            return Err(CuaDiagnostic::new(
                "driver_schema_invalid",
                "The live stdio schema contains a tool outside the trusted prefix",
            ));
        };
        if !spec["function"]["parameters"].is_object() || !names.insert(name.to_owned()) {
            return Err(CuaDiagnostic::new("driver_schema_invalid",
                "The live cua-driver schema has duplicate names or invalid parameters"));
        }
    }
    let missing: Vec<_> = REQUIRED_DRIVER_TOOLS
        .iter()
        .filter(|name| !names.contains(**name))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(CuaDiagnostic::new(
            "driver_capabilities_missing",
            "The pinned cua-driver does not advertise the required semantic capabilities",
        )
        .with_details(json!({"missing":missing})));
    }
    Ok(names)
}

/// A pending read owns the old binding. Only a successful pure listing may restore it.
/// Dropping this owner cannot publish a target, even if a late driver reply exists.
struct CaptureReservation {
    target: Option<CuaTarget>,
    authority: Option<CuaAuthority>,
    serial: u64,
    tokens: BTreeMap<String, ElementBinding>,
}

impl CaptureReservation {
    fn take(state: &mut CuaState) -> Self {
        let saved = Self {
            target: state.target.take(),
            authority: state.capture_authority.take(),
            serial: state.capture_serial,
            tokens: std::mem::take(&mut state.tokens),
        };
        invalidate_capture_state(state);
        saved
    }

    fn restore_after_list(self, state: &mut CuaState) {
        if self.target.is_some()
            && self.authority.as_ref().is_some_and(|authority| {
                authority.connection_generation == state.connection_generation
            })
        {
            state.target = self.target;
            state.capture_authority = self.authority;
            state.capture_serial = self.serial;
            state.tokens = self.tokens;
        }
    }
}

fn invalidate_capture_state(state: &mut CuaState) {
    state.capture_serial = state.capture_serial.saturating_add(1).max(1);
    state.target = None;
    state.capture_authority = None;
    state.tokens.clear();
}

fn checked_read_value(state: &mut CuaState, name: &str, value: Value) -> CuaResult<Value> {
    if value["isError"].as_bool() == Some(true) {
        invalidate_capture_state(state);
        return Err(CuaDiagnostic::new(
            "driver_read_failed",
            "The CUA read returned an MCP tool error; no capture state was retained",
        )
        .with_details(json!({"operation":name,"mcp_tool_error":true})));
    }
    if !normalized_object(&value) {
        invalidate_capture_state(state);
        return Err(CuaDiagnostic::new("driver_schema_invalid",
            "The CUA read returned a malformed result object"));
    }
    Ok(value)
}

fn install_snapshot(
    state: &mut CuaState,
    value: Value,
    authority: &CuaAuthority,
    target: &CuaTarget,
    serial: u64,
) -> CuaResult<Value> {
    let mut tokens = BTreeMap::new();
    let snapshot = match snapshot_value(value, authority, target, serial, &mut tokens) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            invalidate_capture_state(state);
            return Err(error);
        }
    };
    state.capture_serial = serial;
    state.target = Some(target.clone());
    state.capture_authority = Some(authority.clone());
    state.tokens = tokens;
    Ok(snapshot)
}

async fn call_read(
    state: &mut CuaState, name: &str, args: Value, cancel: &CancellationToken,
) -> CuaResult<Value> {
    // The old binding lives only in this future, never in shared state while pending.
    let saved = CaptureReservation::take(state);
    let Some(mut session) = state.session.take() else {
        return Err(CuaDiagnostic::new("driver_retired",
            "The CUA driver session is retired; reconnect and capture fresh state"));
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = session.call(name, &args) => Some(result),
    };
    match result {
        Some(Ok(value)) => {
            if value.to_string().len() > MAX_DRIVER_RESULT_BYTES {
                state.schema.clear();
                return Err(CuaDiagnostic::new("result_bounds",
                    "The CUA driver result exceeds the bounded response size"));
            }
            state.session = Some(session);
            let value = checked_read_value(state, name, value)?;
            if name == "list_windows" {
                saved.restore_after_list(state);
            }
            Ok(value)
        }
        Some(Err(_error)) => {
            state.schema.clear();
            Err(CuaDiagnostic::new("driver_read_failed", "The CUA read failed; no read was replayed")
                .with_details(json!({"operation":name})))
        }
        None => {
            state.schema.clear();
            Err(CuaDiagnostic::new("cancelled",
                "The pending CUA read was cancelled; no capture binding was retained"))
        }
    }
}

fn ensure_target(state: &CuaState, authority: &CuaAuthority, target: &CuaTarget) -> CuaResult<()> {
    if state.target.as_ref() != Some(target) {
        return Err(CuaDiagnostic::new(
            "stale_target",
            "The exact pid and window_id are not the captured target; capture again",
        ));
    }
    if state.connection_generation != authority.connection_generation {
        return Err(CuaDiagnostic::new(
            "stale_connection",
            "The CUA MCP connection changed; capture again",
        ));
    }
    if state.capture_authority.as_ref() != Some(authority) {
        return Err(CuaDiagnostic::new("stale_capture_authority",
            "The captured target belongs to another authority or generation; capture again"));
    }
    Ok(())
}

fn ensure_tokens(
    state: &CuaState,
    authority: &CuaAuthority,
    target: &CuaTarget,
    request: &ActionRequest,
) -> CuaResult<()> {
    for token in request.tokens() {
        let Some(binding) = state.tokens.get(token) else {
            return Err(CuaDiagnostic::new(
                "stale_token",
                "The element token is unknown or expired; capture fresh state",
            ));
        };
        if binding.target != *target
            || binding.authority != *authority
            || binding.capture_serial != state.capture_serial
            || parse_driver_token(&binding.driver_token) != Some(binding.index)
        {
            return Err(CuaDiagnostic::new(
                "stale_token",
                "The element token belongs to another target, generation, capture, or driver snapshot",
            ));
        }
    }
    Ok(())
}

fn snapshot_value(
    mut value: Value,
    authority: &CuaAuthority,
    target: &CuaTarget,
    serial: u64,
    tokens: &mut BTreeMap<String, ElementBinding>,
) -> CuaResult<Value> {
    if value["isError"].as_bool() == Some(true) {
        return Err(CuaDiagnostic::new(
            "driver_read_failed",
            "The CUA capture is an MCP tool error; no element tokens were minted",
        ));
    }
    if value.to_string().len() > MAX_DRIVER_RESULT_BYTES {
        return Err(CuaDiagnostic::new(
            "capture_bounds",
            "The CUA capture exceeds the bounded response size",
        ));
    }
    if !normalized_object(&value) {
        return Err(CuaDiagnostic::new("driver_schema_invalid", "The CUA capture result is malformed"));
    }
    let elements = capture_elements(&value).ok_or_else(|| {
        CuaDiagnostic::new("driver_schema_invalid",
            "The CUA capture has no valid structured elements array; capture fresh state")
    })?;
    let mut pending_tokens = BTreeMap::new();
    if elements.len() > MAX_ELEMENTS {
        return Err(CuaDiagnostic::new(
            "capture_bounds",
            "The CUA accessibility element count exceeds the bounded limit",
        ));
    }
    let mut public_elements = Vec::with_capacity(elements.len());
    for (index, element) in elements.iter().enumerate() {
        let mut public = json!({
            "role": bounded_string(element["role"].as_str().unwrap_or_default(), 1024),
            "label": bounded_string(element["label"].as_str().unwrap_or_default(), 1024),
            "frame": element["frame"].clone(),
        });
        if let Some(raw_token) = element.get("element_token") {
            let raw_token = raw_token.as_str().ok_or_else(|| {
                CuaDiagnostic::new(
                    "driver_schema_invalid",
                    "The CUA capture contained a non-string element token",
                )
            })?;
            let driver_index = parse_driver_token(raw_token).ok_or_else(|| {
                CuaDiagnostic::new(
                    "driver_schema_invalid",
                    "The CUA capture contained an element token outside the pinned format",
                )
            })?;
            let token = element_token(authority, serial, index);
            pending_tokens.insert(
                token.clone(),
                ElementBinding {
                    authority: authority.clone(),
                    target: target.clone(),
                    capture_serial: serial,
                    index: driver_index,
                    driver_token: raw_token.to_owned(),
                },
            );
            public["element_token"] = token.into();
        }
        public_elements.push(public);
    }
    sanitize_driver_value(&mut value);
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("status".into(), "captured".into());
    snapshot.insert("target".into(), json!(target));
    snapshot.insert("capture_serial".into(), serial.into());
    snapshot.insert("elements".into(), Value::Array(public_elements));
    snapshot.insert("driver".into(), value);
    snapshot.insert("authority".into(), json!(authority));
    snapshot.insert("next_step".into(), "use_element_token_or_capture_again".into());
    tokens.extend(pending_tokens);
    Ok(Value::Object(snapshot))
}

fn element_token(authority: &CuaAuthority, serial: u64, index: usize) -> String {
    let source = format!(
        "{}\0{}\0{}\0{}\0{}\0{}\0{}",
        authority.profile_id,
        authority.session_id,
        authority.execution_generation,
        authority.route_generation,
        authority.connection_generation,
        serial,
        index,
    );
    let digest = ring::digest::digest(&ring::digest::SHA256, source.as_bytes());
    let mut token = String::from("som_");
    for byte in digest.as_ref().iter().take(16) {
        use fmt::Write;
        let _ = write!(token, "{byte:02x}");
    }
    token
}

fn bounded_string(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn denial(message: &str) -> Value {
    json!({"status":"denied","error":{"code":"approval_denied","message":message}})
}

async fn request_approval(
    call: &ToolCall,
    preview: Value,
    events: async_channel::Sender<Event>,
    cancel: CancellationToken,
) -> CuaResult<bool> {
    let (answer, receiver) = async_channel::bounded(1);
    let approval_call = ToolCall {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments: preview.to_string(),
    };
    let expires_ms = chrono::Utc::now().timestamp_millis() + APPROVAL_TIMEOUT.as_millis() as i64;
    events
        .send(Event::Approval {
            call: approval_call,
            answer,
            expires_ms,
        })
        .await
        .map_err(|_| {
            CuaDiagnostic::new("approval_unavailable", "The approval channel is closed")
        })?;
    let answer = tokio::time::timeout(APPROVAL_TIMEOUT, async {
        tokio::select! {
            _ = cancel.cancelled() => false,
            result = receiver.recv() => result.unwrap_or(false),
        }
    })
    .await
    .unwrap_or(false);
    Ok(answer)
}

#[derive(Clone, Debug)]
struct ActionRequest {
    action: String,
    target: Option<CuaTarget>,
    mode: String,
    element_token: Option<String>,
    text: Option<String>,
    key: Option<String>,
    modifiers: Option<Vec<String>>,
    value: Option<String>,
    button: String,
    direction: Option<String>,
    by: String,
    amount: i64,
    duration_ms: Option<i64>,
    steps: Option<i64>,
    delivery_mode: String,
    x: Option<f64>,
    y: Option<f64>,
    from_x: Option<f64>,
    from_y: Option<f64>,
    to_x: Option<f64>,
    to_y: Option<f64>,
}

// Attach these details only during preflight, before any driver dispatch.
fn with_argument_details(
    error: CuaDiagnostic,
    action: Option<&str>,
    allowed_fields: &[&str],
    arguments: Option<&Value>,
) -> CuaDiagnostic {
    let received_fields: BTreeSet<_> = arguments
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|fields| fields.keys())
        .collect();
    error.with_details(json!({
        "action": action,
        "allowed_fields": allowed_fields,
        "received_fields": received_fields,
        "retryable": false,
        "driver_called": false,
    }))
}

fn enrich_action_diagnostic(error: CuaDiagnostic, value: &Value) -> CuaDiagnostic {
    let action = value.get("action").and_then(Value::as_str);
    let fields = action.and_then(action_fields);
    // Do not reflect an arbitrary string supplied as an action name.
    with_argument_details(
        error,
        action.filter(|_| fields.is_some()),
        fields.unwrap_or(ACTION_FIELDS),
        Some(value),
    )
}

fn parse_batch(arguments: &Value) -> CuaResult<(&[Value], Vec<ActionRequest>)> {
    let refuse = |code, message| {
        with_argument_details(
            CuaDiagnostic::new(code, message),
            None,
            BATCH_FIELDS,
            Some(arguments),
        )
    };
    let object = arguments.as_object().ok_or_else(|| {
        refuse(
            "invalid_arguments",
            "computer_use_batch arguments must be an object",
        )
    })?;
    if object
        .keys()
        .any(|field| !BATCH_FIELDS.contains(&field.as_str()))
    {
        return Err(refuse(
            "invalid_arguments",
            "computer_use_batch accepts only the actions field",
        ));
    }
    let actions = object
        .get("actions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            refuse(
                "invalid_arguments",
                "computer_use_batch requires an actions array",
            )
        })?;
    if actions.is_empty() || actions.len() > MAX_ACTIONS {
        return Err(refuse(
            "batch_bounds",
            "computer_use_batch accepts 1-8 actions",
        ));
    }

    let mut requests = Vec::with_capacity(actions.len());
    for (action_index, action) in actions.iter().enumerate() {
        let request = ActionRequest::parse(action, true).map_err(|mut error| {
            error.details["action_index"] = json!(action_index);
            error
        })?;
        requests.push(request);
    }
    Ok((actions, requests))
}

struct CuaMotionFields {
    direction: Option<String>,
    by: String,
    amount: i64,
    duration_ms: Option<i64>,
    steps: Option<i64>,
    x: Option<f64>,
    y: Option<f64>,
    from_x: Option<f64>,
    from_y: Option<f64>,
    to_x: Option<f64>,
    to_y: Option<f64>,
}

fn parse_motion_fields(object: &serde_json::Map<String, Value>) -> CuaResult<CuaMotionFields> {
    let direction = object
        .get("direction")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if direction
        .as_deref()
        .is_some_and(|direction| !["up", "down", "left", "right"].contains(&direction))
    {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "direction is invalid",
        ));
    }
    let by = object
        .get("by")
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| CuaDiagnostic::new("invalid_arguments", "by must be a string"))
        })
        .transpose()?
        .unwrap_or("line")
        .to_owned();
    if !["line", "page"].contains(&by.as_str()) {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "by must be line or page",
        ));
    }
    let amount = object
        .get("amount")
        .map(|value| {
            value.as_i64().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "amount must be an integer")
            })
        })
        .transpose()?
        .unwrap_or(3);
    if !(1..=50).contains(&amount) {
        return Err(CuaDiagnostic::new("bounds", "scroll amount must be 1-50"));
    }
    let duration_ms = object
        .get("duration_ms")
        .map(|value| {
            value.as_i64().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "duration_ms must be an integer")
            })
        })
        .transpose()?;
    if duration_ms.is_some_and(|value| !(0..=10_000).contains(&value)) {
        return Err(CuaDiagnostic::new("bounds", "duration_ms must be 0-10000"));
    }
    let steps = object
        .get("steps")
        .map(|value| {
            value.as_i64().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "steps must be an integer")
            })
        })
        .transpose()?;
    if steps.is_some_and(|value| !(1..=200).contains(&value)) {
        return Err(CuaDiagnostic::new("bounds", "steps must be 1-200"));
    }
    let coordinate = |name: &str| {
        object
            .get(name)
            .map(|value| {
                value
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .ok_or_else(|| {
                        CuaDiagnostic::new(
                            "invalid_arguments",
                            format!("{name} must be a finite number"),
                        )
                    })
            })
            .transpose()
    };
    let x = coordinate("x")?;
    let y = coordinate("y")?;
    let from_x = coordinate("from_x")?;
    let from_y = coordinate("from_y")?;
    let to_x = coordinate("to_x")?;
    let to_y = coordinate("to_y")?;
    for value in [x, y, from_x, from_y, to_x, to_y].into_iter().flatten() {
        if !(-100_000.0..=100_000.0).contains(&value) {
            return Err(CuaDiagnostic::new(
                "bounds",
                "coordinates exceed the bounded range",
            ));
        }
    }
    Ok(CuaMotionFields {
        direction,
        by,
        amount,
        duration_ms,
        steps,
        x,
        y,
        from_x,
        from_y,
        to_x,
        to_y,
    })
}

fn parse_action_target(object: &serde_json::Map<String, Value>) -> CuaResult<Option<CuaTarget>> {
    match (object.get("pid"), object.get("window_id")) {
        (None, None) => Ok(None),
        (Some(pid), Some(window_id)) => Ok(Some(CuaTarget {
            pid: positive_u32(pid, "pid")?,
            window_id: positive_u64(window_id, "window_id")?,
        })),
        _ => Err(CuaDiagnostic::new(
            "target_required",
            "pid and window_id must be supplied together",
        )),
    }
}

fn parse_action_mode(object: &serde_json::Map<String, Value>) -> CuaResult<String> {
    let mode = object
        .get("mode")
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| CuaDiagnostic::new("invalid_arguments", "mode must be a string"))
        })
        .transpose()?
        .unwrap_or("vision")
        .to_owned();
    if !["vision", "ax"].contains(&mode.as_str()) {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "mode must be vision or ax; capture_mode is deprecated by cua-driver",
        ));
    }
    Ok(mode)
}

fn parse_action_delivery_mode(object: &serde_json::Map<String, Value>) -> CuaResult<String> {
    let delivery_mode = object
        .get("delivery_mode")
        .map(|value| {
            value.as_str().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "delivery_mode must be a string")
            })
        })
        .transpose()?
        .unwrap_or("background")
        .to_owned();
    if !["background", "foreground"].contains(&delivery_mode.as_str()) {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "delivery_mode must be background or foreground",
        ));
    }
    Ok(delivery_mode)
}

fn parse_action_modifiers(object: &serde_json::Map<String, Value>) -> CuaResult<Option<Vec<String>>> {
    match object.get("modifiers") {
        None => Ok(None),
        Some(value) => {
            let values = value.as_array().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "modifiers must be an array of strings")
            })?;
            if values.len() > 8 {
                return Err(CuaDiagnostic::new(
                    "bounds",
                    "modifiers exceeds its bounded size",
                ));
            }
            Ok(Some(
                values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            CuaDiagnostic::new(
                                "invalid_arguments",
                                "modifiers must be an array of strings",
                            )
                        })
                    })
                    .collect::<CuaResult<Vec<_>>>()?,
            ))
        }
    }
}

fn parse_action_button(object: &serde_json::Map<String, Value>, action: &str) -> CuaResult<String> {
    let default_button = match action {
        "right_click" => "right",
        "middle_click" => "middle",
        _ => "left",
    };
    let button = object
        .get("button")
        .map(|value| {
            value.as_str().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "button must be a string")
            })
        })
        .transpose()?
        .unwrap_or(default_button)
        .to_owned();
    if !["left", "right", "middle"].contains(&button.as_str()) {
        return Err(CuaDiagnostic::new("invalid_arguments", "button is invalid"));
    }
    if object.contains_key("button")
        && !matches!(
            action,
            "click" | "right_click" | "middle_click" | "drag"
        )
    {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "button is valid only for click and drag actions",
        ));
    }
    if matches!(action, "right_click" | "middle_click") && button != default_button {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "button conflicts with the selected click action",
        ));
    }
    Ok(button)
}

impl ActionRequest {
    fn parse(value: &Value, nested: bool) -> CuaResult<Self> {
        Self::parse_inner(value, nested).map_err(|error| enrich_action_diagnostic(error, value))
    }

    fn parse_inner(value: &Value, nested: bool) -> CuaResult<Self> {
        let object = value.as_object().ok_or_else(|| {
            CuaDiagnostic::new("invalid_arguments", "Each CUA action must be an object")
        })?;
        let action = object
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| CuaDiagnostic::new("invalid_arguments", "CUA action is required"))?
            .to_owned();
        if nested && action == COMPUTER_USE_BATCH_TOOL {
            return Err(CuaDiagnostic::new(
                "unsupported_action",
                "CUA batches cannot be nested",
            ));
        }
        let allowed = action_fields(&action).ok_or_else(|| {
            CuaDiagnostic::new(
                "unsupported_action",
                "The requested action is outside the fixed CUA semantic surface",
            )
        })?;
        if object
            .keys()
            .any(|field| !allowed.contains(&field.as_str()))
        {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                format!("One or more fields are not supported for the {action} action"),
            ));
        }
        Self::parse_fields(object, action)
    }

    fn parse_fields(object: &serde_json::Map<String, Value>, action: String) -> CuaResult<Self> {
        let target = parse_action_target(object)?;
        let mode = parse_action_mode(object)?;
        let delivery_mode = parse_action_delivery_mode(object)?;
        let text = bounded_optional(object.get("text"), MAX_TEXT_BYTES, "text")?;
        let key = bounded_optional(object.get("key"), MAX_KEY_BYTES, "key")?;
        let value_arg = bounded_optional(object.get("value"), MAX_VALUE_BYTES, "value")?;
        let element_token = bounded_optional(object.get("element_token"), 256, "element_token")?;
        let modifiers = parse_action_modifiers(object)?;
        let button = parse_action_button(object, action.as_str())?;
        if modifiers.is_some()
            && !matches!(
                action.as_str(),
                "click" | "right_click" | "middle_click" | "double_click" | "drag" | "key"
            )
        {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "modifiers are valid only for click, double_click, drag, and key actions",
            ));
        }
        let motion = parse_motion_fields(object)?;
        let direction = motion.direction;
        let by = motion.by;
        let amount = motion.amount;
        let duration_ms = motion.duration_ms;
        let steps = motion.steps;
        let x = motion.x;
        let y = motion.y;
        let from_x = motion.from_x;
        let from_y = motion.from_y;
        let to_x = motion.to_x;
        let to_y = motion.to_y;
        let request = Self {
            action,
            target,
            mode,
            element_token,
            text,
            key,
            modifiers,
            value: value_arg,
            button,
            direction,
            by,
            amount,
            duration_ms,
            steps,
            delivery_mode,
            x,
            y,
            from_x,
            from_y,
            to_x,
            to_y,
        };
        request.validate_requirements()?;
        Ok(request)
    }

    fn validate_requirements(&self) -> CuaResult<()> {
        let action = self.action.as_str();
        let coordinates = [self.from_x, self.from_y, self.to_x, self.to_y];
        self.validate_geometry(action, coordinates)?;
        self.validate_action_requirements(action, coordinates)
    }

    fn validate_geometry(&self, action: &str, coordinates: [Option<f64>; 4]) -> CuaResult<()> {
        if self.x.is_some() != self.y.is_some() {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "x and y must be supplied together",
            ));
        }
        if self.element_token.is_some()
            && self.x.is_some()
            && matches!(
                action,
                "click" | "double_click" | "right_click" | "middle_click" | "type" | "key"
            )
        {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "provide either element_token or x and y, not both",
            ));
        }
        if coordinates.iter().any(Option::is_some) && coordinates.iter().any(Option::is_none) {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "drag coordinates must be supplied as from_x, from_y, to_x, and to_y",
            ));
        }
        if action != "list_windows" && self.target.is_none() {
            return Err(CuaDiagnostic::new(
                "target_required",
                "Every desktop action requires exact pid and window_id",
            ));
        }
        Ok(())
    }

    fn validate_action_requirements(
        &self,
        action: &str,
        coordinates: [Option<f64>; 4],
    ) -> CuaResult<()> {
        if !matches!(
            action,
            "click"
                | "double_click"
                | "right_click"
                | "middle_click"
                | "drag"
                | "scroll"
                | "type"
                | "key"
                | "set_value"
        ) && self.delivery_mode != "background"
        {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "delivery_mode is valid only for desktop input",
            ));
        }
        if action == "capture" && self.element_token.is_some() {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "capture accepts no input-only fields",
            ));
        }
        if action == "drag" {
            if coordinates.iter().any(Option::is_none) {
                return Err(CuaDiagnostic::new(
                    "invalid_arguments",
                    "drag requires from_x, from_y, to_x, and to_y",
                ));
            }
            if self.element_token.is_some() {
                return Err(CuaDiagnostic::new(
                    "invalid_arguments",
                    "drag uses the pinned coordinate arguments, not element_token",
                ));
            }
        }
        if action == "scroll" && self.direction.is_none() {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "scroll requires direction",
            ));
        }
        if action == "type" && self.text.is_none() {
            return Err(CuaDiagnostic::new(
                "invalid_arguments",
                "type requires text",
            ));
        }
        if action == "key" && self.key.is_none() {
            return Err(CuaDiagnostic::new("invalid_arguments", "key requires key"));
        }
        if action == "set_value" && (self.value.is_none() || self.element_token.is_none()) {
            return Err(CuaDiagnostic::new(
                "target_required",
                "set_value requires element_token and value",
            ));
        }
        if matches!(
            action,
            "click" | "double_click" | "right_click" | "middle_click"
        ) && self.element_token.is_none()
            && self.x.is_none()
        {
            return Err(CuaDiagnostic::new(
                "target_required",
                "pointer input requires an opaque element_token or explicit coordinates",
            ));
        }
        Ok(())
    }

    fn mutates(&self) -> bool {
        matches!(
            self.action.as_str(),
            "click"
                | "double_click"
                | "right_click"
                | "middle_click"
                | "drag"
                | "scroll"
                | "type"
                | "key"
                | "set_value"
        )
    }

    fn tokens(&self) -> Vec<&str> {
        self.element_token.iter().map(String::as_str).collect()
    }

    fn preview(&self, context: &CuaContext) -> Value {
        json!({
            "kind":"computer_use",
            "action":self.action,
            "target":self.target,
            "element_token":self.element_token,
            "text":self.text,
            "key":self.key,
            "modifiers":self.modifiers,
            "value":self.value,
            "button":self.button,
            "direction":self.direction,
            "amount":self.amount,
            "by":self.by,
            "duration_ms":self.duration_ms,
            "steps":self.steps,
            "x":self.x,
            "y":self.y,
            "from_x":self.from_x,
            "from_y":self.from_y,
            "to_x":self.to_x,
            "to_y":self.to_y,
            "delivery_mode":self.delivery_mode,
            "authority":context,
        })
    }

    fn bound_driver_element(
        &self,
        bindings: &BTreeMap<String, ElementBinding>,
    ) -> CuaResult<Option<String>> {
        self.element_token
            .as_deref()
            .map(|public| {
                let binding = bindings.get(public).ok_or_else(|| {
                    CuaDiagnostic::new(
                        "stale_token",
                        "The element token is unknown or expired; capture fresh state",
                    )
                })?;
                if parse_driver_token(&binding.driver_token) != Some(binding.index) {
                    return Err(CuaDiagnostic::new(
                        "stale_token",
                        "The bound driver token is outside the pinned format",
                    ));
                }
                Ok(binding.driver_token.clone())
            })
            .transpose()
    }

    fn driver_tool(&self) -> &str {
        match self.action.as_str() {
            "right_click" | "middle_click" | "double_click" => "click",
            "type" => "type_text",
            "key" => "press_key",
            "capture" | "state" => "get_window_state",
            action => action,
        }
    }

    fn add_driver_pointer_args(&self, args: &mut Value, driver_element: Option<&str>) {
        if let Some(token) = driver_element {
            args["element_token"] = token.into();
        } else if let (Some(x), Some(y)) = (self.x, self.y) {
            args["x"] = x.into();
            args["y"] = y.into();
        }
    }

    fn add_driver_click_args(&self, args: &mut Value, driver_element: Option<&str>) {
        self.add_driver_pointer_args(args, driver_element);
        args["button"] = match self.action.as_str() {
            "right_click" => "right",
            "middle_click" => "middle",
            _ => self.button.as_str(),
        }
        .into();
        args["delivery_mode"] = self.delivery_mode.clone().into();
        if let Some(modifiers) = &self.modifiers {
            args["modifier"] = modifiers.clone().into();
        }
    }

    fn add_driver_drag_args(&self, args: &mut Value) {
        args["from_x"] = self.from_x.unwrap().into();
        args["from_y"] = self.from_y.unwrap().into();
        args["to_x"] = self.to_x.unwrap().into();
        args["to_y"] = self.to_y.unwrap().into();
        if let Some(duration_ms) = self.duration_ms {
            args["duration_ms"] = duration_ms.into();
        }
        if let Some(steps) = self.steps {
            args["steps"] = steps.into();
        }
        if let Some(modifiers) = &self.modifiers {
            args["modifier"] = modifiers.clone().into();
        }
        args["button"] = self.button.clone().into();
        args["delivery_mode"] = self.delivery_mode.clone().into();
    }

    fn driver_call(
        &self,
        target: &CuaTarget,
        bindings: &BTreeMap<String, ElementBinding>,
    ) -> CuaResult<(&str, Value)> {
        let driver_element = self.bound_driver_element(bindings)?;
        let tool = self.driver_tool();
        let mut args = json!({"pid":target.pid,"window_id":target.window_id});
        match self.action.as_str() {
            "capture" | "state" => {
                args = capture_arguments(target, &self.mode);
            }
            "click" | "right_click" | "middle_click" => {
                self.add_driver_click_args(&mut args, driver_element.as_deref());
            }
            "double_click" => {
                self.add_driver_click_args(&mut args, driver_element.as_deref());
                args["count"] = 2.into();
            }
            "drag" => self.add_driver_drag_args(&mut args),
            "scroll" => {
                if let Some(token) = &driver_element {
                    args["element_token"] = token.clone().into();
                }
                if let (Some(x), Some(y)) = (self.x, self.y) {
                    args["x"] = x.into();
                    args["y"] = y.into();
                }
                args["direction"] = self.direction.as_deref().unwrap().into();
                args["amount"] = self.amount.into();
                args["by"] = self.by.clone().into();
                args["delivery_mode"] = self.delivery_mode.clone().into();
            }
            "type" => {
                self.add_driver_pointer_args(&mut args, driver_element.as_deref());
                args["text"] = self.text.as_deref().unwrap().into();
                args["delivery_mode"] = self.delivery_mode.clone().into();
            }
            "key" => {
                self.add_driver_pointer_args(&mut args, driver_element.as_deref());
                args["key"] = self.key.as_deref().unwrap().into();
                if let Some(modifiers) = &self.modifiers {
                    args["modifiers"] = modifiers.clone().into();
                }
                args["delivery_mode"] = self.delivery_mode.clone().into();
            }
            "set_value" => {
                args["element_token"] = driver_element
                    .ok_or_else(|| {
                        CuaDiagnostic::new(
                            "stale_token",
                            "set_value requires a bound element token",
                        )
                    })?
                    .into();
                args["value"] = self.value.as_deref().unwrap().into();
                args["delivery_mode"] = self.delivery_mode.clone().into();
            }
            "list_windows" => {}
            _ => {
                return Err(CuaDiagnostic::new(
                    "unsupported_action",
                    "The requested action is outside the fixed CUA semantic surface",
                ));
            }
        }
        Ok((tool, args))
    }
}

fn parse_modifiers(value: Option<&Value>) -> CuaResult<Option<Vec<String>>> {
    Ok(match value {
        None => None,
        Some(value) => {
            let values = value.as_array().ok_or_else(|| {
                CuaDiagnostic::new("invalid_arguments", "modifiers must be an array of strings")
            })?;
            if values.len() > 8 {
                return Err(CuaDiagnostic::new(
                    "bounds",
                    "modifiers exceeds its bounded size",
                ));
            }
            Some(
                values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            CuaDiagnostic::new(
                                "invalid_arguments",
                                "modifiers must be an array of strings",
                            )
                        })
                    })
                    .collect::<CuaResult<Vec<_>>>()?,
            )
        }
    })
}

fn parse_button(value: Option<&Value>, action: &str) -> CuaResult<String> {
    let default_button = match action {
        "right_click" => "right",
        "middle_click" => "middle",
        _ => "left",
    };
    let button = value
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| CuaDiagnostic::new("invalid_arguments", "button must be a string"))
        })
        .transpose()?
        .unwrap_or(default_button)
        .to_owned();
    if !["left", "right", "middle"].contains(&button.as_str()) {
        return Err(CuaDiagnostic::new("invalid_arguments", "button is invalid"));
    }
    if matches!(action, "right_click" | "middle_click") && button != default_button {
        return Err(CuaDiagnostic::new(
            "invalid_arguments",
            "button conflicts with the selected click action",
        ));
    }
    Ok(button)
}

fn positive_u32(value: &Value, name: &str) -> CuaResult<u32> {
    value
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            CuaDiagnostic::new(
                "invalid_arguments",
                format!("{name} must be a positive integer"),
            )
        })
}

fn positive_u64(value: &Value, name: &str) -> CuaResult<u64> {
    value.as_u64().filter(|value| *value > 0).ok_or_else(|| {
        CuaDiagnostic::new(
            "invalid_arguments",
            format!("{name} must be a positive integer"),
        )
    })
}

fn bounded_optional(value: Option<&Value>, max: usize, name: &str) -> CuaResult<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.as_str().ok_or_else(|| {
        CuaDiagnostic::new("invalid_arguments", format!("{name} must be a string"))
    })?;
    if value.len() > max {
        return Err(CuaDiagnostic::new(
            "bounds",
            format!("{name} exceeds its bounded size"),
        ));
    }
    Ok(Some(value.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn packaged_receipt_selects_and_verifies_the_owned_driver_tree() {
        let root = std::env::temp_dir().join(format!("mercury-cua-receipt-{}", std::process::id()));
        let driver_dir = root.join("cua-driver");
        fs::create_dir_all(&driver_dir).unwrap();
        let executable = root.join("Mercury.exe");
        let binary = driver_dir.join("cua-driver.exe");
        fs::write(&executable, b"launcher").unwrap();
        fs::write(&binary, b"pinned driver fixture").unwrap();
        let binary_hash = sha256_file(&binary).unwrap();
        let mut file_hashes = BTreeMap::from([("cua-driver.exe".to_owned(), binary_hash)]);
        for name in REQUIRED_DRIVER_FILES.iter().filter(|name| **name != "cua-driver.exe") {
            let path = driver_dir.join(name);
            fs::write(&path, format!("synthetic fixture {name}")).unwrap();
            file_hashes.insert((*name).to_owned(), sha256_file(&path).unwrap());
        }
        let receipt = json!({
            "package": DRIVER_PACKAGE,
            "version": DRIVER_VERSION,
            "binary": "cua-driver.exe",
            "archive_sha256": DRIVER_ARCHIVE_SHA256,
            "release_commit": DRIVER_RELEASE_COMMIT,
            "files": file_hashes,
        });
        fs::write(
            driver_dir.join("mercury-cua-driver.json"),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();

        assert_eq!(
            bundled_driver_from_executable(&executable).unwrap(),
            Some(binary.clone())
        );
        fs::write(&binary, b"tampered driver fixture").unwrap();
        assert_eq!(
            bundled_driver_from_executable(&executable)
                .unwrap_err()
                .code,
            "driver_payload_tampered"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pinned_metadata_rejects_wrong_version_and_arbitrary_invocation() {
        let path = std::env::temp_dir().join("cua-driver-fixture.exe");
        fs::write(&path, b"fixture").unwrap();
        let wrong = DriverConfig::metadata(path.clone(), DRIVER_PACKAGE, "0.82.1");
        assert_eq!(wrong.unwrap_err().code, "driver_version_mismatch");
        let right = DriverConfig::metadata(path, DRIVER_PACKAGE, DRIVER_VERSION).unwrap();
        assert_eq!(right.mcp_args, ["mcp", "--legacy-mcp"]);
    }

    #[test]
    fn schema_and_action_contracts_are_bounded_and_exact() {
        let spec = tool_spec();
        assert_eq!(spec["function"]["name"], COMPUTER_USE_TOOL);
        let valid =
            ActionRequest::parse(&json!({"action":"capture","pid":7,"window_id":11}), false)
                .unwrap();
        assert_eq!(
            valid.target,
            Some(CuaTarget {
                pid: 7,
                window_id: 11
            })
        );
        assert!(ActionRequest::parse(&json!({"action":"capture","pid":7}), false).is_err());
        assert!(
            ActionRequest::parse(&json!({"action":"click","pid":7,"window_id":11}), false).is_err()
        );
        assert!(
            ActionRequest::parse(
                &json!({"action":"click","pid":7,"window_id":11,"element_token":"som_x"}),
                false
            )
            .is_ok()
        );
        assert!(
            ActionRequest::parse(
                &json!({"action":"type","pid":7,"window_id":11,"text":"x"}),
                false
            )
            .is_ok()
        );
    }

    #[test]
    fn opaque_tokens_bind_profile_generation_target_and_capture_serial() {
        let authority = CuaAuthority {
            profile_id: "profile".into(),
            session_id: "session".into(),
            actor: "actor".into(),
            execution_generation: 3,
            route_generation: 4,
            connection_generation: 5,
        };
        let first = element_token(&authority, 1, 0);
        let second = element_token(&authority, 2, 0);
        assert!(first.starts_with("som_"));
        assert_ne!(first, second);
        assert!(!first.contains("profile"));
    }

    #[test]
    fn driver_schema_requires_the_fixed_semantic_capabilities() {
        let specs = REQUIRED_DRIVER_TOOLS
            .iter()
            .map(|name| json!({"function":{"name":format!("{DRIVER_PREFIX}{name}"),"parameters":{}}}))
            .collect::<Vec<_>>();
        let schema = validate_live_schema(&specs).unwrap();
        assert!(schema.contains("list_windows"));
        assert!(validate_live_schema(&[json!({"function":{"name":"other__click"}})]).is_err());
    }

    #[test]
    fn capture_keeps_driver_tokens_private_and_records_the_authentic_binding() {
        let authority = CuaAuthority {
            profile_id: "profile".into(),
            session_id: "session".into(),
            actor: "actor".into(),
            execution_generation: 3,
            route_generation: 4,
            connection_generation: 5,
        };
        let target = CuaTarget {
            pid: 7,
            window_id: 11,
        };
        let driver_token = "s0000002a:7";
        let mut tokens = BTreeMap::new();
        let snapshot = snapshot_value(
            json!({"structuredContent":{"elements":[{"element_token":driver_token,"role":"button","label":"Save"}]}}),
            &authority,
            &target,
            9,
            &mut tokens,
        ).unwrap();
        let public_token = snapshot["elements"][0]["element_token"].as_str().unwrap();
        assert!(public_token.starts_with("som_"));
        assert_ne!(public_token, driver_token);
        assert!(!snapshot.to_string().contains(driver_token));
        assert_eq!(tokens[public_token].driver_token, driver_token);
        assert_eq!(parse_driver_token(driver_token), Some(7));
        assert!(parse_driver_token("S0000002a:7").is_none());
        assert!(parse_driver_token("s0000002a").is_none());
        assert!(parse_driver_token("som_authority").is_none());
    }

    #[test]
    fn token_translation_requires_the_bound_authority_and_target_first() {
        let authority = CuaAuthority {
            profile_id: "profile".into(),
            session_id: "session".into(),
            actor: "actor".into(),
            execution_generation: 3,
            route_generation: 4,
            connection_generation: 5,
        };
        let target = CuaTarget {
            pid: 7,
            window_id: 11,
        };
        let public_token = "som_authority";
        let mut tokens = BTreeMap::new();
        tokens.insert(
            public_token.into(),
            ElementBinding {
                authority: authority.clone(),
                target: target.clone(),
                capture_serial: 9,
                index: 7,
                driver_token: "s0000002a:7".into(),
            },
        );
        let request = ActionRequest::parse(
            &json!({"action":"click","pid":7,"window_id":11,"element_token":public_token}),
            false,
        )
        .unwrap();
        let state = CuaState {
            connection_generation: 5,
            target: Some(target.clone()),
            capture_authority: Some(authority.clone()),
            capture_serial: 9,
            tokens: tokens.clone(),
            ..Default::default()
        };
        assert!(ensure_target(&state, &authority, &target).is_ok());
        assert!(ensure_tokens(&state, &authority, &target, &request).is_ok());
        let (tool, args) = request.driver_call(&target, &tokens).unwrap();
        assert_eq!(tool, "click");
        assert_eq!(args["element_token"], "s0000002a:7");

        let foreign = CuaAuthority {
            actor: "other-actor".into(),
            ..authority.clone()
        };
        assert!(ensure_tokens(&state, &foreign, &target, &request).is_err());
        let stale_connection = CuaAuthority {
            connection_generation: 6,
            ..authority.clone()
        };
        assert!(ensure_tokens(&state, &stale_connection, &target, &request).is_err());
        let other_target = CuaTarget {
            window_id: 12,
            ..target.clone()
        };
        assert!(ensure_target(&state, &authority, &other_target).is_err());
        let mut malformed_tokens = tokens.clone();
        malformed_tokens.get_mut(public_token).unwrap().driver_token = "som_wrong".into();
        let malformed_state = CuaState {
            tokens: malformed_tokens,
            ..state
        };
        assert!(ensure_tokens(&malformed_state, &authority, &target, &request).is_err());
    }

    #[test]
    fn explicit_tool_refusal_stops_the_batch_and_unverifiable_is_not_confirmed() {
        let request = ActionRequest::parse(
            &json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2}),
            false,
        )
        .unwrap();
        let target = CuaTarget {
            pid: 7,
            window_id: 11,
        };
        let (approved, outcome) = input_outcome(
            &request,
            &target,
            "call-1",
            json!({"content":[{"type":"text","text":"stale"}],"isError":true,"structuredContent":{"status":"refused","refusal":{"code":"stale_element_token","message":"refresh"},"effect":"refused","verified":false}}),
        );
        assert!(!approved);
        assert_eq!(outcome["status"], "refused");
        assert_eq!(outcome["effect"], "refused");
        assert_eq!(outcome["verified"], false);
        assert_eq!(outcome["driver"]["isError"], true);
        assert_eq!(
            outcome["structuredContent"]["refusal"]["code"],
            "stale_element_token"
        );
        let mut results = Vec::new();
        let stopped = batch_step_result(&mut results, approved, outcome).unwrap();
        assert_eq!(stopped["status"], "batch_stopped");
        assert_eq!(stopped["results"].as_array().unwrap().len(), 1);

        let (applied, unverifiable) = input_outcome(
            &request,
            &target,
            "call-2",
            json!({"isError":false,"structuredContent":{"effect":"unverifiable","verified":false,"detail":"read-back unavailable"}}),
        );
        assert!(applied);
        assert_eq!(unverifiable["status"], "applied");
        assert_eq!(unverifiable["effect"], "unverifiable");
        assert_eq!(unverifiable["verified"], false);
        assert_eq!(unverifiable["detail"], "read-back unavailable");
        assert_ne!(unverifiable["status"], "confirmed");
        assert_eq!(unverifiable["verdict"]["effect"], "unverifiable");
    }
}

#[cfg(test)]
#[path = "cua/followup_tests.rs"]
mod followup_tests;

#[cfg(test)]
#[path = "cua/contract_tests.rs"]
mod contract_tests;

#[cfg(test)]
#[path = "cua/migration_tests.rs"]
mod migration_tests;

#[cfg(test)]
#[path = "cua/reliability_tests.rs"]
mod reliability_tests;

#[cfg(test)]
#[path = "cua/receipt_tests.rs"]
mod receipt_tests;

#[cfg(test)]
#[path = "cua/owned_tests.rs"]
mod owned_tests;

#[cfg(test)]
mod perf_tests;
