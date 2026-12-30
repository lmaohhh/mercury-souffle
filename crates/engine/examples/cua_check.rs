//! Hosted metadata-only compatibility probe using the candidate engine's real trusted API.
//! No desktop tools are invoked; the supervisor owns the complete process tree and deadline.
use anyhow::{Context, Result, ensure};
use mercury_engine::TrustedStdioSession;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

const REQUIRED: [&str; 8] = [
    "list_windows", "get_window_state", "click", "drag", "scroll", "type_text", "press_key", "set_value",
];

fn catalog(specs: &[Value]) -> Result<BTreeMap<String, Value>> {
    ensure!(!specs.is_empty() && specs.len() <= 128, "Missing/oversized live catalog");
    let mut tools = BTreeMap::new();
    for spec in specs {
        let function = &spec["function"];
        let name = function["name"].as_str().context("Non-string live tool name")?;
        let raw = name.strip_prefix("trusted__").context("Unexpected trusted tool prefix")?;
        let schema = &function["parameters"];
        ensure!(schema["type"] == "object", "Invalid live tool schema: {raw}");
        ensure!(tools.insert(raw.to_owned(), schema.clone()).is_none(), "Duplicate live tool name");
    }
    for name in REQUIRED {
        let schema = tools.get(name).with_context(|| format!("Missing required legacy tool: {name}"))?;
        ensure!(schema["properties"].is_object(), "Missing required tool property map: {name}");
    }
    let state = &tools["get_window_state"]["properties"];
    ensure!(state["include_screenshot"]["type"] == "boolean", "Missing screenshot boolean");
    ensure!(state["include_accessibility_tree"]["type"] == "boolean", "Missing tree boolean");
    ensure!(state["tree_format"]["enum"].as_array().is_some_and(|values| values.iter().any(|v| v == "elements")),
        "Missing structured elements format");
    ensure!(tools["click"]["properties"]["count"]["type"] == "integer", "Missing multi-click count");
    Ok(tools)
}

async fn check(binary: PathBuf) -> Result<Value> {
    // connect performs actual initialize, initialized notification and the first real tools/list.
    let mut session = TrustedStdioSession::connect(&binary).await?;
    let result = async {
        let first = catalog(&session.specs())?;
        let refreshed = catalog(&session.refresh().await?)?; // Deliberately retain second real tools/list.
        ensure!(first == refreshed, "Live catalog changed during metadata-only compatibility check");
        Ok::<_, anyhow::Error>(json!({"required_tool_count":8,"first_tool_count":first.len(),
            "refreshed_tool_count":refreshed.len(),"refreshed":true,"tools_call_count":0}))
    }.await;
    session.close().await;
    let mut result = result?;
    result["closed"] = Value::Bool(true);
    Ok(result)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let binary = PathBuf::from(args.next().context("Expected an absolute pinned driver path")?);
    ensure!(args.next().is_none(), "Unexpected arguments");
    ensure!(cfg!(windows) && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true"),
        "Real CUA probing is hosted-Windows-only");
    let summary = tokio::time::timeout(Duration::from_secs(55), check(binary))
        .await.context("Candidate engine metadata-only probe timed out")??;
    println!("{}", serde_json::to_string(&summary)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn specs() -> Vec<Value> {
        let names = ["list_windows", "get_window_state", "click", "drag", "scroll", "type_text", "press_key", "set_value"];
        names.iter().map(|name| json!({"type":"function","function":{
            "name":format!("trusted__{name}"),"parameters":{"type":"object","properties":{
                "include_screenshot":{"type":"boolean"},"include_accessibility_tree":{"type":"boolean"},
                "tree_format":{"enum":["elements","markdown"]},"count":{"type":"integer"}}}}})).collect()
    }

    #[test]
    fn literal_legacy_catalog_and_double_click_replacement_are_required() {
        let valid = specs();
        assert_eq!(catalog(&valid).unwrap().len(), 8);
        let mut missing = valid.clone();
        missing[2]["function"]["name"] = json!("trusted__double_click");
        assert!(catalog(&missing).unwrap_err().to_string().contains("click"));
        let mut wrong = valid;
        wrong[1]["function"]["parameters"]["properties"]["include_screenshot"]["type"] = json!("string");
        assert!(catalog(&wrong).unwrap_err().to_string().contains("screenshot"));
    }

    #[test]
    fn malformed_missing_duplicate_and_unsupported_formats_are_refused() {
        assert!(catalog(&[]).is_err());
        let mut duplicate = specs();
        duplicate.push(duplicate[0].clone());
        assert!(catalog(&duplicate).is_err());
        let mut wrong = specs();
        wrong[1]["function"]["parameters"]["properties"]["tree_format"]["enum"] = json!(["markdown"]);
        assert!(catalog(&wrong).is_err());
        wrong = specs();
        wrong[2]["function"]["parameters"]["properties"]["count"]["type"] = Value::Null;
        assert!(catalog(&wrong).is_err());
    }
}