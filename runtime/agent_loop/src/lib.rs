//! Layer 2: the agent loop. Coordinates model, tools, context and controls, and emits a trace of
//! events that never contain user text, model text, tool input or tool output.

pub mod agent;
pub mod controller;
pub mod loop_guard;
pub mod model;
pub mod ranker;

pub use agent::{
    complete_final, failure_offer, render_plan, Agent, AgentConfig, AgentRun, CheckpointSink, ContextObserver, ContextStep, Inbox, Outcome, PlanSink, StepRecord, TokenObserver, PLAN_TOOL,
};
pub use model::{Delta, DeltaSink, ModelClient, ModelError, ModelReply, ModuleModelClient, NetworkTuning, ToolCallRequest};
