//! Pure routing logic for the Gate × Calagopus integration.
//!
//! Nothing in this crate performs I/O; the Calagopus extension runs it
//! through `gate-sync`.

pub mod dns;
pub mod gateconfig;
pub mod graph;
pub mod hostname;
pub mod import;
pub mod kind;
pub mod model;
pub mod render;
pub mod route;

#[cfg(test)]
mod tests;
