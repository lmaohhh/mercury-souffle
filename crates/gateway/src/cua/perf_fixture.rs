//! Synthetic recipe and independent output oracle. No production rendering helpers.
use serde_json::{Map, Value, json};

pub(super) const CASES: [&str; 8] = ["W1", "W2", "W3", "W4", "W5", "W6", "T1", "T2"];
pub(super) const IMAGE_BYTES: usize = 1024 * 1024;
pub(super) const TEXT_BYTES: usize = 16 * 1024;
pub(super) const SERIAL: u64 = 9;
pub(super) const TOKEN_GOLDEN: &str = "som_6ddbc153d1b71d42ba469a184efea89d";
const LABEL: &str = "雪\"\\\n🦀";

pub(super) fn hash_bytes(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter()
        .map(|byte| format!("{byte:02x}")).collect()
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let sorted: std::collections::BTreeMap<_,_> = fields.iter().map(|(k,v)|(k.clone(),canonical(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        _ => value.clone(),
    }
}

pub(super) fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(&canonical(value)).expect("fixture JSON")
}

pub(super) fn hash(value: &Value) -> String { hash_bytes(&bytes(value)) }

pub(super) fn authority() -> Value {
    json!({"profile_id":"profile","session_id":"session","actor":"actor",
        "execution_generation":3,"route_generation":4,"connection_generation":5})
}

pub(super) fn target() -> Value { json!({"pid":7,"window_id":11}) }

pub(super) fn context() -> super::CuaContext {
    super::CuaContext { profile_id:"profile".into(), session_id:"session".into(),
        actor:"actor".into(), execution_generation:3, route_generation:4, approval_mode:"ask".into() }
}

// Deliberately not a call to the product token helper. Python pins the source bytes/hash too.
pub(super) fn token(position: usize) -> String {
    let mut bytes = b"profile\0session\x003\x004\x005\x009\0".to_vec();
    bytes.extend_from_slice(position.to_string().as_bytes());
    format!("som_{}", &hash_bytes(&bytes)[..32])
}

pub(super) fn driver_token(position: usize) -> String { format!("sdeadbeef:{}", position + 7) }

fn image() -> String { "A".repeat(IMAGE_BYTES) }
fn text() -> String { "t".repeat(TEXT_BYTES) }

pub(super) fn windows() -> Value {
    let records: Vec<_> = (0..16).map(|i| json!({"pid":i+7,"window_id":i+11,
        "title":format!("window-{i}-雪\"\\\n"),"unknown":[null,false,i]})).collect();
    json!({"content":[],"structuredContent":{"windows":records},"opaque":{"keep":"literal element_token text"}})
}

pub(super) fn capture(count: usize, with_image: bool) -> Value {
    let rows: Vec<_> = (0..count).map(|i| json!({"role":"button","label":format!("{LABEL}-{i}"),
        "frame":{"x":i,"y":2,"width":3,"height":4},"element_token":driver_token(i),
        "unknown":{"element_token":"private-nested","retain":[null,true,"element_token"]}})).collect();
    let content = if with_image { json!([{"type":"image","mimeType":"image/png","data":image(),
        "unknown":{"element_token":"private-image","retain":17}}]) } else { json!([]) };
    json!({"content":content,"structuredContent":{"elements":rows,"extra":{"element_token":"private-root",
        "keep":[1,"雪",{"element_token":"private-deep","ok":false}]}},
        "elements":[{"role":"fallback-must-not-win","element_token":"s00000000:99"}],
        "isError":false,"unknown":42,"opaque":"literal element_token text"})
}

pub(super) fn acknowledgement() -> Value {
    let mut fields = Map::new();
    // Exactly 128 fields, including reserved-key collisions and public duplicated fields.
    fields.insert("effect".into(), json!("acknowledged"));
    fields.insert("verified".into(), Value::Null);
    for key in ["status","target","delivery_mode","driver","structuredContent","call_id","verdict"] {
        fields.insert(key.into(), json!(format!("collision-{key}")));
    }
    for i in 0..119 { fields.insert(format!("field_{i:03}"), json!([i,"雪\"\\\n",null])); }
    // status must remain a valid non-refusal string; all collisions remain observable raw.
    json!({"content":[],"structuredContent":Value::Object(fields),"verified":true,"opaque":{"keep":[1,false]}})
}

pub(super) fn transport(large: bool) -> Value {
    if large { json!({"content":[{"type":"image","mimeType":"image/png","data":image()}],
        "unknown":{"escaped":"雪\"\\\n","null":null,"bool":false}}) }
    else { json!({"content":[],"unknown":{"escaped":"雪\"\\\n","null":null,"bool":false}}) }
}

pub(super) fn arguments(case: &str) -> Value {
    match case {
        "W2"|"W3" => json!({"action":"capture","pid":7,"window_id":11,"mode":"ax"}),
        "W4" => json!({"action":"capture","pid":7,"window_id":11,"mode":"vision"}),
        "W5" => json!({"action":"type","pid":7,"window_id":11,"element_token":token(0),"text":text()}),
        "W6" => json!({"actions":(0..8).map(|_| json!({"action":"list_windows"})).collect::<Vec<_>>()}),
        "T1"|"T2" => json!({}),
        _ => json!({"action":"list_windows"}),
    }
}

pub(super) fn replies(case: &str) -> Vec<Value> {
    match case {
        "W2" => vec![capture(64,false)],
        "W3" => vec![capture(4096,false)],
        "W4" => vec![capture(64,true)],
        "W5" => vec![acknowledgement()],
        "W6" => (0..8).map(|_| windows()).collect(),
        "T1" => vec![transport(false)],
        "T2" => vec![transport(true)],
        _ => vec![windows()],
    }
}

pub(super) fn input(case: &str) -> Value {
    json!({"case":case,"arguments":arguments(case),"responses":replies(case),
        "setup":if case == "W5" { capture(1,false) } else { Value::Null }})
}

pub(super) fn calls(case: &str) -> u64 { if case == "W6" {8} else {1} }

fn expected_listing() -> Value { json!({"status":"ok","windows":windows(),"authority":authority()}) }

// Independent construction from the fixture recipe, not a copied sanitizer/read algorithm.
fn expected_capture(n: usize, big: bool) -> Value {
    let projected: Vec<_> = (0..n).map(|i| json!({"role":"button","label":format!("雪\"\\\n🦀-{i}"),
        "frame":{"x":i,"y":2,"width":3,"height":4},"element_token":token(i)})).collect();
    let redacted_rows: Vec<_> = (0..n).map(|i| json!({"role":"button","label":format!("雪\"\\\n🦀-{i}"),
        "frame":{"x":i,"y":2,"width":3,"height":4},"unknown":{"retain":[null,true,"element_token"]}})).collect();
    let content = if big { json!([{"type":"image","mimeType":"image/png","data":"A".repeat(1048576),
        "unknown":{"retain":17}}]) } else { json!([]) };
    json!({"status":"captured","target":{"pid":7,"window_id":11},"capture_serial":9,
        "elements":projected,"driver":{"content":content,"isError":false,"unknown":42,
        "opaque":"literal element_token text","elements":[{"role":"fallback-must-not-win"}],
        "structuredContent":{"elements":redacted_rows,"extra":{"keep":[1,"雪",{"ok":false}]}}},
        "authority":authority(),"next_step":"use_element_token_or_capture_again"})
}

fn expected_input() -> Value {
    let raw = acknowledgement();
    let mut out = Map::new();
    out.insert("status".into(),json!("applied"));
    out.insert("effect".into(),json!("acknowledged"));
    out.insert("verified".into(),Value::Null);
    out.insert("target".into(),json!({"pid":7,"window_id":11}));
    out.insert("delivery_mode".into(),json!("background"));
    out.insert("call_id".into(),json!("perf-call"));
    out.insert("verdict".into(),json!({"next_step":"fresh_capture","effect":"acknowledged"}));
    out.insert("structuredContent".into(),raw["structuredContent"].clone());
    out.insert("driver".into(),raw);
    for i in 0..119 { out.insert(format!("field_{i:03}"),json!([i,"雪\"\\\n",null])); }
    Value::Object(out)
}

pub(super) fn expected(case: &str) -> Value {
    match case {
        "W2"=>expected_capture(64,false), "W3"=>expected_capture(4096,false),
        "W4"=>expected_capture(64,true), "W5"=>expected_input(),
        "W6"=>json!({"status":"complete","results":(0..8).map(|_|expected_listing()).collect::<Vec<_>>()}),
        "T1"=>transport(false), "T2"=>transport(true), _=>expected_listing(),
    }
}

pub(super) fn expected_preview() -> Value {
    json!({"kind":"computer_use","action":"type","target":target(),"element_token":token(0),
        "text":text(),"key":null,"modifiers":null,"value":null,"button":"left","direction":null,
        "amount":3,"by":"line","duration_ms":null,"steps":null,"x":null,"y":null,
        "from_x":null,"from_y":null,"to_x":null,"to_y":null,"delivery_mode":"background",
        "authority":{"profile_id":"profile","session_id":"session","actor":"actor",
            "execution_generation":3,"route_generation":4,"approval_mode":"ask"}})
}

pub(super) fn driver_arguments(case: &str) -> Value {
    match case {
        "W5"=>json!({"pid":7,"window_id":11,"element_token":"sdeadbeef:7","text":text(),"delivery_mode":"background"}),
        _=>json!({}),
    }
}

pub(super) fn golden(case: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!("perf_goldens.json")).expect("frozen independent goldens");
    all["cases"][case].clone()
}
