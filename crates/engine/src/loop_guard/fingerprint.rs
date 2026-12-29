//! Bounded canonical identities. No argument or result bytes survive this module.
use ring::digest::{Context, SHA256};
use serde_json::Value;

pub(crate) type Digest = [u8; 32];
pub(crate) const MAX_BYTES: usize = 8 * 1_048_576;
const MAX_NODES: usize = 65_536;
const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy)]
enum Projection { Exact, Container, Effect }

struct Hash {
    context: Context,
    bytes: usize,
    nodes: usize,
}

impl Hash {
    fn new() -> Self { Self { context: Context::new(&SHA256), bytes: 0, nodes: 0 } }

    fn frame(&mut self, bytes: &[u8]) -> Option<()> {
        self.bytes = self.bytes.checked_add(bytes.len())?;
        if self.bytes > MAX_BYTES { return None; }
        self.context.update(&(bytes.len() as u64).to_be_bytes());
        self.context.update(bytes);
        Some(())
    }

    fn visit(&mut self, value: &Value, projection: Projection, depth: usize, kernel: bool) -> Option<()> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES { return None; }
        match value {
            Value::Object(object) => {
                self.frame(b"object")?;
                let mut keys: Vec<_> = object.keys().collect();
                keys.sort_unstable();
                for key in keys {
                    if omitted(key, projection, depth, kernel) { continue; }
                    self.frame(key.as_bytes())?;
                    self.visit(&object[key], projection, depth + 1, depth == 0 && key == "kernel")?;
                }
                self.frame(b"end")
            }
            Value::Array(array) => {
                self.frame(b"array")?;
                for item in array { self.visit(item, projection, depth + 1, false)?; }
                self.frame(b"end")
            }
            Value::String(text) => { self.frame(b"string")?; self.frame(text.as_bytes()) }
            other => {
                self.frame(b"scalar")?;
                self.frame(serde_json::to_string(other).ok()?.as_bytes())
            }
        }
    }

    fn finish(self) -> Digest { self.context.finish().as_ref().try_into().expect("SHA256 size") }
}

fn omitted(key: &str, projection: Projection, depth: usize, kernel: bool) -> bool {
    match projection {
        Projection::Exact => false,
        Projection::Container => (depth == 0 && key == "duration_seconds") || (depth == 1 && kernel && key == "execution_count"),
        Projection::Effect => identifier(key),
    }
}

fn identifier(key: &str) -> bool {
    const KEYS: &[&str] = &["id", "ids", "uuid", "guid", "url", "uri", "href", "link", "etag", "timestamp", "created", "updated"];
    const SUFFIXES: &[&str] = &["_id", "_ids", "_url", "_uri", "_at", "_ts", "Id", "Ids", "Url", "At"];
    KEYS.iter().any(|known| key.eq_ignore_ascii_case(known)) || SUFFIXES.iter().any(|suffix| key.ends_with(suffix))
}

pub(crate) fn arguments(owner: &str, name: &str, args: &Value) -> Option<Digest> {
    let mut hash = Hash::new();
    hash.frame(owner.as_bytes())?;
    hash.frame(name.as_bytes())?;
    hash.visit(args, Projection::Exact, 0, false)?;
    Some(hash.finish())
}

pub(crate) fn value(value: &Value) -> Option<Digest> { projected(value, Projection::Exact) }

fn projected(value: &Value, projection: Projection) -> Option<Digest> {
    let mut hash = Hash::new();
    hash.visit(value, projection, 0, false)?;
    Some(hash.finish())
}

pub(crate) fn result(name: &str, value: &Value) -> Option<Digest> {
    let projection = if name == "execute_code" { Projection::Container } else { Projection::Exact };
    if let Value::String(text) = value {
        if text.len() > MAX_BYTES { return None; }
        if let Ok(parsed) = serde_json::from_str::<Value>(text) { return projected(&parsed, projection); }
    }
    projected(value, projection)
}

pub(crate) fn effect(value: &Value) -> Option<Digest> {
    if let Value::String(text) = value {
        if text.len() > MAX_BYTES { return None; }
        if let Ok(parsed) = serde_json::from_str::<Value>(text) { return projected(&parsed, Projection::Effect); }
    }
    projected(value, Projection::Effect)
}
