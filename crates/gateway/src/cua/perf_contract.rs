//! Source-bound state expectations. Never infer an oracle from the observed output/state.
use super::{fixture, Result};
use anyhow::{ensure, Context};
use serde_json::Value;

// Pin the vector to the full normalized engine source, not to a run label or a launch observation.
fn reviewed_argv(digest: &str) -> Result<Value> {
    match digest {
        "bcb6d775ba6b9ef8124ca217cd67375ab109c1bebc9904d2c41c4996b71b3165" => Ok(serde_json::json!(["mcp"])),
        "4973a8781050d385dbc162114c0fb31a6c5194e62a0f1b299afad6f39cb0ed3c" => Ok(serde_json::json!(["mcp", "--legacy-mcp"])),
        _ => anyhow::bail!("unreviewed trusted MCP source"),
    }
}

fn derive() -> Result<Value> {
    let mcp = include_str!("../../../engine/src/mcp.rs").replace("\r\n", "\n");
    let mcp_hash = fixture::hash_bytes(mcp.as_bytes());
    let argv = reviewed_argv(&mcp_hash)?;
    let source=include_str!("../cua.rs").replace("\r\n","\n");
    let table: Value=serde_json::from_str(include_str!("perf_source_contracts.json"))?;
    let mut identities=Vec::new();
    for (start,end) in [
        ("    async fn ensure_ready(","    async fn execute_read("),
        ("    async fn execute_read(","    async fn execute_input("),
        ("    async fn execute_input(","fn input_outcome("),
        ("fn invalidate_capture_state(","fn checked_read_value(")
    ] {
        let a=source.find(start).context("source-bound start marker missing")?;
        let b=source[a+start.len()..].find(end).map(|i|a+start.len()+i).context("source-bound end marker missing")?;
        identities.push(fixture::hash_bytes(source[a..b].as_bytes()));
    }
    let mut selected=None;
    for row in table["models"].as_array().context("missing source models")? {
        if row["seam_sha256"]==serde_json::json!(identities) {
            ensure!(selected.is_none(),"ambiguous source-bound transition model");
            let expected = &row["expected"];
            ensure!(expected["mcp_source_sha256"] == mcp_hash && expected["native_argv"] == argv,
                "CUA seams and trusted MCP source/argv do not match the same reviewed model");
            selected=Some(expected.clone());
        }
    }
    selected.context("production seams do not match a reviewed independent transition model")
}

pub(super) fn model() -> Result<&'static Value> {
    static MODEL: std::sync::OnceLock<std::result::Result<Value,String>> = std::sync::OnceLock::new();
    match MODEL.get_or_init(|| derive().map_err(|error|error.to_string())) {
        Ok(value)=>Ok(value),
        Err(message)=>anyhow::bail!("{message}"),
    }
}

pub(super) fn after(case: &str) -> Result<u64> {
    let m=model()?;
    let key=match case {"W5"=>"warm_input_after_serial","W6"=>"warm_batch_after_serial",
        "W2"|"W3"|"W4"=>"warm_capture_serial",_=>"warm_listing_after_serial"};
    m[key].as_u64().context("missing independent serial expectation")
}


#[test]
fn source_model_binds_exact_mcp_and_native_argv() {
    let source=include_str!("../../../engine/src/mcp.rs").replace("\r\n","\n");
    let model=model().unwrap();
    assert_eq!(model["mcp_source_sha256"],fixture::hash_bytes(source.as_bytes()));
    let start=source.find("impl TrustedStdioSession").unwrap();
    let constructor=&source[start..source[start..].find("pub fn specs").unwrap()+start];
    let expected=if constructor.contains("args: vec![\"mcp\".into(), \"--legacy-mcp\".into()]") {
        serde_json::json!(["mcp","--legacy-mcp"])
    } else {
        assert!(constructor.contains("args: vec![\"mcp\".into()]"));
        serde_json::json!(["mcp"])
    };
    assert_eq!(model["native_argv"],expected);
}
