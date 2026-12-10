//! Host (Phase 9): the part that wires everything into a session. It owns no policy: permissions
//! stay in the kernel, tools in the Executor, intelligence in the Python module.

pub mod acs_admin;
pub mod acs_styles;
pub mod adapters_admin;
pub mod admission;
pub mod attachments;
pub mod builtin_hooks;
pub mod compact;
pub mod complete;
pub mod compression_cfg;
pub mod conv_admin;
pub mod create;
pub mod ctxcmd;
pub mod deps_admin;
pub mod doctor;
pub mod features_admin;
pub mod github_install;
pub mod harness_tool;
pub mod helpfiles;
pub mod hooks_admin;
pub mod inspect;
pub mod intel;
pub mod intent_model;
pub mod introspect;
pub mod limits;
pub mod lock;
pub mod model_assist;
pub mod models;
pub mod persist;
pub mod preset;
pub mod pyfind;
pub mod request_track;
pub mod resourcecmd;
pub mod route_handlers;
pub mod rules_admin;
pub mod session;
pub mod smalltalk;
pub mod storage;
pub mod system_files;
pub mod trust;
pub mod userconfig;
pub mod usermem_cmd;
pub mod workspace_mgr;

pub use inspect::{inspect_session, list_conversations, list_sessions, open_conversation, recovery_report};
pub use session::{run_session, ApprovalAsk, ApprovalScope, RunOptions, Ui};
