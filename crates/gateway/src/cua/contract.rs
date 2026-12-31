//! Model-facing CUA schemas and the gateway parser's per-action field allowlist.

use serde_json::{Map, Value, json};

pub(crate) const COMPUTER_USE_TOOL: &str = "computer_use";
pub(crate) const COMPUTER_USE_BATCH_TOOL: &str = "computer_use_batch";
pub(super) const MAX_ACTIONS: usize = 8;
pub(super) const MAX_TEXT_BYTES: usize = 16 * 1024;
pub(super) const MAX_KEY_BYTES: usize = 256;
pub(super) const MAX_VALUE_BYTES: usize = 4096;
pub(super) const ACTION_FIELDS: &[&str] = &["action"];
pub(super) const BATCH_FIELDS: &[&str] = &["actions"];

const CAPTURE_FIELDS: &[&str] = &["action", "pid", "window_id", "mode"];
const CLICK_FIELDS: &[&str] = &[
    "action",
    "pid",
    "window_id",
    "element_token",
    "x",
    "y",
    "button",
    "modifiers",
    "delivery_mode",
];
const ACTIONS: &[(&str, &[&str])] = &[
    ("list_windows", ACTION_FIELDS),
    ("capture", CAPTURE_FIELDS),
    ("state", CAPTURE_FIELDS),
    ("click", CLICK_FIELDS),
    ("right_click", CLICK_FIELDS),
    ("middle_click", CLICK_FIELDS),
    (
        "double_click",
        &[
            "action",
            "pid",
            "window_id",
            "element_token",
            "x",
            "y",
            "modifiers",
            "delivery_mode",
        ],
    ),
    (
        "drag",
        &[
            "action",
            "pid",
            "window_id",
            "from_x",
            "from_y",
            "to_x",
            "to_y",
            "duration_ms",
            "steps",
            "button",
            "modifiers",
            "delivery_mode",
        ],
    ),
    (
        "scroll",
        &[
            "action",
            "pid",
            "window_id",
            "element_token",
            "direction",
            "by",
            "amount",
            "x",
            "y",
            "delivery_mode",
        ],
    ),
    (
        "type",
        &[
            "action",
            "pid",
            "window_id",
            "element_token",
            "text",
            "x",
            "y",
            "delivery_mode",
        ],
    ),
    (
        "key",
        &[
            "action",
            "pid",
            "window_id",
            "element_token",
            "key",
            "modifiers",
            "x",
            "y",
            "delivery_mode",
        ],
    ),
    (
        "set_value",
        &[
            "action",
            "pid",
            "window_id",
            "element_token",
            "value",
            "delivery_mode",
        ],
    ),
];

pub(super) fn action_fields(action: &str) -> Option<&'static [&'static str]> {
    ACTIONS
        .iter()
        .find_map(|&(name, fields)| (action == name).then_some(fields))
}

fn field_schema(action: &str, field: &str) -> Value {
    match field {
        "action" => json!({"type":"string","const":action}),
        "pid" => json!({"type":"integer","minimum":1,"maximum":u32::MAX}),
        "window_id" => json!({"type":"integer","minimum":1,"maximum":u64::MAX}),
        "mode" => json!({"type":"string","enum":["vision","ax"],"default":"vision"}),
        "element_token" => json!({"type":"string","pattern":"^som_[0-9a-f]+$"}),
        "text" => json!({"type":"string","maxLength":MAX_TEXT_BYTES}),
        "key" => json!({"type":"string","maxLength":MAX_KEY_BYTES}),
        "value" => json!({"type":"string","maxLength":MAX_VALUE_BYTES}),
        "modifiers" => json!({"type":"array","items":{"type":"string"},"maxItems":8}),
        "button" => button_schema(action),
        "direction" => json!({"type":"string","enum":["up","down","left","right"]}),
        "by" => json!({"type":"string","enum":["line","page"],"default":"line"}),
        "amount" => json!({"type":"integer","minimum":1,"maximum":50}),
        "duration_ms" => json!({"type":"integer","minimum":0,"maximum":10000}),
        "steps" => json!({"type":"integer","minimum":1,"maximum":200}),
        "delivery_mode" => {
            json!({"type":"string","enum":["background","foreground"],"default":"background"})
        }
        "x" | "y" | "from_x" | "from_y" | "to_x" | "to_y" => {
            json!({"type":"number","minimum":-100000,"maximum":100000})
        }
        _ => unreachable!("missing model-facing CUA field schema"),
    }
}

fn button_schema(action: &str) -> Value {
    match action {
        "right_click" => json!({"type":"string","const":"right"}),
        "middle_click" => json!({"type":"string","const":"middle"}),
        _ => json!({"type":"string","enum":["left","right","middle"]}),
    }
}

fn required_fields(action: &str) -> Vec<&'static str> {
    if action == "list_windows" {
        return ACTION_FIELDS.to_vec();
    }
    let mut required = vec!["action", "pid", "window_id"];
    required.extend_from_slice(match action {
        "drag" => &["from_x", "from_y", "to_x", "to_y"],
        "scroll" => &["direction"],
        "type" => &["text"],
        "key" => &["key"],
        "set_value" => &["element_token", "value"],
        _ => &[],
    });
    required
}

fn pointing_shapes(action: &str) -> Option<Value> {
    let token_only = || json!({"required":["element_token"],"not":{"anyOf":[{"required":["x"]},{"required":["y"]}]}});
    let coordinates_only = || json!({"required":["x","y"],"not":{"required":["element_token"]}});
    match action {
        "click" | "right_click" | "middle_click" | "double_click" => {
            Some(json!([token_only(), coordinates_only()]))
        }
        "type" | "key" => Some(json!([
            token_only(),
            coordinates_only(),
            {"not":{"anyOf":[{"required":["element_token"]},{"required":["x"]},{"required":["y"]}]}}
        ])),
        "scroll" => Some(json!([
            {"required":["x","y"]},
            {"not":{"anyOf":[{"required":["x"]},{"required":["y"]}]}}
        ])),
        _ => None,
    }
}

fn action_variant(action: &str, fields: &[&str]) -> Value {
    let properties: Map<String, Value> = fields
        .iter()
        .map(|&field| (field.to_owned(), field_schema(action, field)))
        .collect();
    let mut variant = json!({
        "type":"object",
        "properties":properties,
        "required":required_fields(action),
        "additionalProperties":false,
    });
    if let Some(shapes) = pointing_shapes(action) {
        variant["anyOf"] = shapes;
    }
    variant
}

fn action_schema() -> Value {
    let names: Vec<_> = ACTIONS.iter().map(|&(action, _)| action).collect();
    let variants: Vec<_> = ACTIONS
        .iter()
        .map(|&(action, fields)| action_variant(action, fields))
        .collect();
    json!({
        "type":"object",
        "properties":{"action":{"type":"string","enum":names}},
        "required":ACTION_FIELDS,
        "oneOf":variants,
    })
}

fn function_spec(name: &str, description: &str, parameters: Value) -> Value {
    json!({"type":"function","function":{
        "name":name,
        "description":description,
        "parameters":parameters,
    }})
}

pub(super) fn tool_spec() -> Value {
    function_spec(
        COMPUTER_USE_TOOL,
        concat!(
            "Run one gateway computer-use action. If you need the target IDs, call ",
            r#"{"action":"list_windows"} with no other fields. Capture the exact target first: "#,
            r#"{"action":"capture","pid":7,"window_id":11,"mode":"vision"}. "#,
            "Wait for the capture result before requesting input. For a click, use either an ",
            "element_token from that capture or both x and y, not both forms. ",
            r#"After a fresh capture, {"action":"scroll","pid":7,"window_id":11,"direction":"down","amount":2} "#,
            r#"is valid; {"action":"capture","pid":7,"window_id":11,"amount":2} and {"action":"list_windows","amount":2} are invalid. "#,
            "Use only the selected action's fields. Input needs approval; delivery defaults to background. ",
            "Capture again after input; old tokens no longer work. ",
            "Capture/state mode vision returns image plus structured accessibility tokens; ",
            "mode ax returns structured accessibility tokens without an image."
        ),
        action_schema(),
    )
}

pub(super) fn batch_spec() -> Value {
    function_spec(
        COMPUTER_USE_BATCH_TOOL,
        concat!(
            "Run 1–8 fixed computer-use actions in order. Capture the exact target in a separate ",
            "call and wait for its result before composing input steps; do not guess target IDs or ",
            "element tokens from earlier batch steps. Each step accepts only its own action's fields. ",
            r#"Valid read-only batch with known target IDs: {"actions":[{"action":"capture","pid":7,"window_id":11}]}. "#,
            r#"Invalid batch: {"actions":[{"action":"list_windows","amount":2}]} (amount is scroll-only). "#,
            "An invalid step blocks the entire batch before approval or any driver call. ",
            "Input needs approval. A failed or unknown action stops execution; Mercury never replays it."
        ),
        json!({
            "type":"object",
            "properties":{"actions":{"type":"array","minItems":1,"maxItems":MAX_ACTIONS,"items":action_schema()}},
            "required":BATCH_FIELDS,
            "additionalProperties":false,
        }),
    )
}
