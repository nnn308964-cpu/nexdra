//! Request runtime (layer between the host and the agent loop): the authoritative contracts and the deterministic cores of
//! request management. Only `journal` does I/O (through a fault-injectable trait); nothing here starts threads of its own: time comes from an injectable [`clock::Clock`],
//! so every rule is testable without waiting. See docs/architecture/REQUEST_RUNTIME.md.
pub mod admission;
pub mod clock;
pub mod contracts;
pub mod journal;
pub mod lifecycle;
pub mod protocol_v2;
pub mod scheduler;
