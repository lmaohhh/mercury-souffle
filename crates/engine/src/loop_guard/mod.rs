//! Turn/job-local repetition policy; no persisted counters or tool data.
pub(crate) mod fingerprint;
pub(crate) mod output;
pub(crate) mod tools;
mod receipt;
pub use receipt::{GuardAction, GuardCode, GuardReceipt, GuardLog, OutputChannel, OUTPUT_NOTICE};
#[cfg(test)]
mod tests;
