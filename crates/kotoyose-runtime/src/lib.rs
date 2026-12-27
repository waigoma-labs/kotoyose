//! 外部 agent、承認、provider 配布物を扱う Rust runtime。
pub mod advisor;
pub mod anthropic_bridge;
pub mod approvals;
pub mod cli_binary;
pub mod drivers;
pub mod env_file;
pub mod error;
pub mod files;
pub mod folders;
pub mod home;
mod host_acp;
pub mod installer;
pub mod isolation;
pub mod login;
pub mod marked;
pub mod mcp_bridge;
pub mod official_installer;
pub mod paths;
pub mod powershell;
pub mod quota;
pub mod rate_limits;
pub mod redact;
pub mod sandbox_prompt;
pub mod secure_files;
pub mod session_store;
pub mod skills;
pub mod steer;
pub mod types;
#[cfg(windows)]
pub mod windows_process;
pub use advisor::{Advice, AdviceRequest, Advisory, ApprovalAdvisor};
pub use approvals::{ApprovalRegistry, TurnApprovals};
pub use drivers::{
    acp::AcpDriver,
    acp_discovery::{AgentCatalog, AgentChoice, DISCOVERY_TIMEOUT},
    child_command_approval_title,
    claude::ClaudeDriver,
    codex::CodexDriver,
    command_approval_title,
    openai::OpenAiDriver,
};
pub use error::RuntimeError;
pub use kotoyose_domain::{ApprovalDecision, TurnEvent};
pub use rate_limits::{RateLimitSink, RateLimitSnapshot, RateLimitWindow};
pub use steer::{
    NotSteerable, SteerAck, SteerFailure, SteerHandle, SteerInbox, SteerInput, SteerProgress,
    SteerReceiver, SteerRequest, SteerTicket, Steerable,
};
pub use types::{
    AgentDriver, FORGOTTEN_HISTORY, FileDirs, OneShotControl, RuntimeDispatcher, SessionReport,
    SessionStateCache, TurnReference, TurnRequest, TurnStream,
};

pub mod handoff_file;
pub mod worktree;
