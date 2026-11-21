//! Model provider clients for Odin.
//!
//! Every provider stream is decoded here and normalized into one event type,
//! so the agent loop never sees provider-specific wire formats.

pub mod sse;
