//! 场景 1 多 Agent 群聊数据模型 (`~/.pi-kitsune/rooms/<room-id>/`)。

use crate::backends::{AgentKind, MessageUsage};
use crate::runtime::invoker::ToolCountSummary;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoomRoutingMode {
    #[default]
    LastOrModerator,
    AllParallel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomRoutingConfig {
    #[serde(default)]
    pub default_mode: RoomRoutingMode,
    #[serde(default)]
    pub moderator_member_id: Option<String>,
    #[serde(default)]
    pub last_target_member_id: Option<String>,
    /// 默认 false：回复中出现 @他人 时先展示「建议接力」芯片由用户确认
    #[serde(default)]
    pub auto_relay: bool,
    #[serde(default = "default_max_hops")]
    pub max_hops: u8,
}

fn default_max_hops() -> u8 {
    2
}

impl Default for RoomRoutingConfig {
    fn default() -> Self {
        Self {
            default_mode: RoomRoutingMode::LastOrModerator,
            moderator_member_id: None,
            last_target_member_id: None,
            auto_relay: false,
            max_hops: default_max_hops(),
        }
    }
}

impl RoomRoutingConfig {
    pub fn normalize(mut self) -> Self {
        self.max_hops = self.max_hops.clamp(1, 5);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomMember {
    pub member_id: String,
    pub agent_kind: AgentKind,
    pub alias: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub persona: String,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub native_session_path: Option<String>,
    #[serde(default)]
    pub native_remote_session_id: Option<String>,
    pub worker_session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomMeta {
    #[serde(default = "default_room_version")]
    pub version: u32,
    pub room_id: String,
    pub title: String,
    pub cwd: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub routing: RoomRoutingConfig,
    pub members: Vec<RoomMember>,
}

fn default_room_version() -> u32 {
    1
}

/// 群聊转录日志单条记录（单写者分配单调自增 `seq`）。
/// 成员游标 `last_seen_seq` 唯一来源于 `MemberDelivery.up_to_seq`，绝不双写进 `meta.json`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptRecord {
    #[serde(rename_all = "camelCase")]
    UserMessage {
        seq: u64,
        ts: u64,
        text: String,
        #[serde(default)]
        mentions: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    AgentMessage {
        seq: u64,
        ts: u64,
        member_id: String,
        alias: String,
        agent_kind: AgentKind,
        worker_session_id: String,
        reply_to_seq: u64,
        hop: u8,
        read_only: bool,
        text: String,
        #[serde(default)]
        tool_summary: Vec<ToolCountSummary>,
        #[serde(default)]
        usage: Option<MessageUsage>,
        #[serde(default)]
        duration_ms: u64,
        status: String,
        #[serde(default)]
        error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    SystemNotice {
        seq: u64,
        ts: u64,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    MemberDelivery {
        seq: u64,
        ts: u64,
        member_id: String,
        up_to_seq: u64,
        trigger_seq: u64,
    },
}

impl TranscriptRecord {
    pub fn seq(&self) -> u64 {
        match self {
            Self::UserMessage { seq, .. }
            | Self::AgentMessage { seq, .. }
            | Self::SystemNotice { seq, .. }
            | Self::MemberDelivery { seq, .. } => *seq,
        }
    }

    pub fn set_seq(&mut self, next: u64) {
        match self {
            Self::UserMessage { seq, .. }
            | Self::AgentMessage { seq, .. }
            | Self::SystemNotice { seq, .. }
            | Self::MemberDelivery { seq, .. } => *seq = next,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomMemberBadge {
    pub member_id: String,
    pub agent_kind: AgentKind,
    pub alias: String,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSummary {
    pub room_id: String,
    pub title: String,
    pub cwd: String,
    pub updated_at: u64,
    pub members: Vec<RoomMemberBadge>,
    pub last_preview: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRoomMemberInput {
    pub agent_kind: AgentKind,
    pub alias: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub persona: String,
}
