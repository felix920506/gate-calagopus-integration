//! Pure routing logic for the Gate × Calagopus integration.
//!
//! Nothing in this crate performs I/O; it is shared by the prototype CLI
//! (`gatectl`) and, later, the Calagopus extension.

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
