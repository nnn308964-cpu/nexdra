//! UIRE: the one system-wide intent and routing engine (docs/architecture/UIRE_RAL_AUDIT.md).
//!
//! The model proposes, trusted code decides. UIRE
//! * sends explicit `/commands` straight to their existing handlers (no model call, no interpretation),
//! * lets an optional [`Interpreter`] (a model) PROPOSE a structured [`Intent`], and validates it strictly,
//! * resolves every target through the destination's [`Handler`], which consults the trusted registry: an id the
//!   registry does not know is refused, whatever confidence the proposal claims,
//! * asks the user when a target is ambiguous or information is missing, and never invents a route,
//! * executes NOTHING. Execution, authorization and verification stay in the Agent Loop, Executor, Rules Engine and ACS.
//!   Handlers are integrations with existing subsystems; none of them owns an intent model of its own.

pub mod contract;
pub mod log;
pub mod router;

pub use contract::{Candidate, Destination, Intent, MAX_TEXT};
pub use router::{record, route_name, Handler, Interpreter, Match, Proposal, Resolution, Route, Routed, Router};
