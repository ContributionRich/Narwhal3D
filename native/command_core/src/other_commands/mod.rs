//! Family-local offline V1 sessions that are not part of the C ABI
//! catalog (#713). Each sibling module owns only its own command
//! family's session, plan and admission logic.
pub mod plane;
