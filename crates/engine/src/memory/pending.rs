//! Pending agent proposals. They are not notes and never enter model context.
//! All accesses take the same settings -> target lock order as private review.
use super::*;
use serde::{Deserialize, Serialize};

const MAX_PENDING: usize = 32;
const MAX_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Proposal {
    revision: String,
    review: Value,
}
impl Proposal {
    fn id(&self) -> Result<String> {
        Ok(review::digest(&serde_json::to_vec(self)?))
    }
}
fn name(target: Target) -> String {
    format!("pending-{}.json", target.name())
}
fn load(store: &MemoryStore, target: Target) -> Result<Vec<Proposal>> {
    let raw = persistence::read(&store.dir, &name(target))?;
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(raw.len() <= MAX_BYTES, "Invalid pending review file");
    let items: Vec<Proposal> = serde_json::from_str(&raw)?;
    ensure!(items.len() <= MAX_PENDING, "Invalid pending review count");
    Ok(items)
}
fn save(store: &MemoryStore, target: Target, items: &[Proposal]) -> Result<()> {
    let body = serde_json::to_string(items)?;
    ensure!(
        items.len() <= MAX_PENDING && body.len() <= MAX_BYTES,
        "Memory review queue full; resolve pending proposals first"
    );
    persistence::write(&store.dir, &name(target), &body)
}
fn checked_operations(
    store: &MemoryStore,
    target: Target,
    raw: &str,
    review: &Value,
) -> Result<Vec<Operation>> {
    ensure!(review["target"] == target.name(), "Wrong review target");
    let (mut operations, _) = parse_operations(review, target).map_err(tool_error)?;
    // Never accept a stored matched_entry as a pin. Resolve it again while locked.
    store
        .plan(target, &parse_entries(raw), &mut operations, true, false)
        .map_err(tool_error)?;
    for (i, op) in operations.iter().enumerate() {
        ensure!(
            op.matched_entry.as_deref() == review["operations"][i]["matched_entry"].as_str(),
            "Note changed since review"
        );
    }
    Ok(operations)
}

pub(super) fn stage(
    store: &MemoryStore,
    write: PreparedWrite,
    generation: u64,
    protected: &[String],
) -> Result<Value> {
    let target = write.target;
    let _lock = persistence::lock(&store.dir, target.filename())?;
    let raw = store.read(target)?;
    let revision = review::revision(store, target, &raw, generation)?;
    checked_operations(store, target, &raw, &write.review)?;
    let protected: Vec<_> = protected.iter().map(String::as_str).collect();
    for op in &write.operations {
        for text in [
            op.content.as_str(),
            op.old_text.as_str(),
            op.matched_entry.as_deref().unwrap_or_default(),
        ] {
            ensure!(
                crate::privacy::redact_capture(text, &protected) == text,
                "Cannot stage sensitive note content"
            );
        }
    }
    let mut items = load(store, target)?;
    let proposal = Proposal {
        revision,
        review: write.review,
    };
    let id = proposal.id()?;
    if !items
        .iter()
        .any(|p| p.revision == proposal.revision && p.review == proposal.review)
    {
        items.push(proposal);
        save(store, target, &items)?;
    }
    Ok(
        json!({"success":true,"staged":true,"pending_id":id,"target":target.name(),"message":"Pending private review. Nothing was written to the notes; do not repeat this request."}),
    )
}

pub(super) fn list(store: &MemoryStore, target: Target, current: &str) -> Result<Value> {
    let mut rows = Vec::new();
    for item in load(store, target)? {
        let mut review = item.review.clone();
        if let Some(ops) = review["operations"].as_array_mut() {
            for op in ops {
                for field in ["content", "old_text", "matched_entry"] {
                    if let Some(text) = op[field].as_str() {
                        op[field] = json!(crate::privacy::redact_capture(text, &[]));
                    }
                }
            }
        }
        rows.push(json!({"id":item.id()?,"stale":item.revision!=current,"review":review}));
    }
    Ok(json!({"target":target.name(),"pending":rows}))
}

pub(super) fn resolve(
    store: &mut MemoryStore,
    target: Target,
    raw: String,
    current: &str,
    id: &str,
    approve: bool,
) -> Result<Value> {
    let mut items = load(store, target)?;
    let index = items
        .iter()
        .position(|p| p.id().is_ok_and(|key| key == id))
        .ok_or_else(|| anyhow::anyhow!("Unknown memory proposal"))?;
    let item = items.remove(index);
    if approve {
        ensure!(
            item.revision == current,
            "Stale memory proposal; reject it and request a new edit"
        );
        let mut ops = checked_operations(store, target, &raw, &item.review)?;
        let result = store.apply_locked(target, raw, &mut ops, false, &mut Vec::new())?;
        ensure!(
            result["success"] == true,
            "Note validation failed; proposal retained"
        );
    }
    // A crash after applying leaves a stale revision, not a replayable edit.
    save(store, target, &items)?;
    Ok(json!({"success":true,"approved":approve,"id":id}))
}
