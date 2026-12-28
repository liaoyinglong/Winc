//! `duneagent` 本地守护进程的 WebSocket RPC 客户端、协议类型、斜杠补全、
//! 附件与评审格式化逻辑。
//!
//! 仅与本地回环地址（`127.0.0.1`、`localhost`、`::1`）上的 `duneagent` 守护进程通信，
//! 不包含任何界面逻辑或 Agent/ACP 实现。

pub mod attachments;
pub mod client;
pub mod format;
pub mod protocol;
pub mod slash;

pub use attachments::{
    ImageAttachment, ImageMime, MAX_IMAGE_BYTES, MAX_IMAGE_TOTAL, MAX_IMAGES,
};
pub use client::{DaemonClient, DaemonEventMsg, daemon_url};
pub use format::{ReviewAnchor, ReviewComment, ReviewSide, compact_usage};
pub use protocol::{
    AgentId, CacheDropInfo, ConnectionState, ContextUsage, DaemonConfig, DaemonEvent,
    HistorySessionRef, HistorySessionSummary, KeepaliveStatus, ModelOption,
    PersonalApprovalItem, QuotaWindow, Session, SessionConfig, SlashCommandItem, SlashItemKind,
    ToolCall, ToolDiff, ToolLocation, Turn, TurnImage, TurnRole, TurnSkillRef, UsageQuota,
};
pub use slash::{
    SlashTriggerMatch, apply_slash_insertion, builtin_slash_commands, detect_slash_trigger,
    filter_and_rank_slash_items, format_referenced_skills_block, skill_context,
};
