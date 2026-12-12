//! Command families outside the shared protocol.
//!
//! Each sibling owns a family-local session with its own typed states. These
//! modules are offline foundations: they are not `CommandId`s, are not in the
//! catalog and are not reachable from the C ABI. Production activation is
//! deferred until a separately qualified host route exists.
pub mod edgesrf;
