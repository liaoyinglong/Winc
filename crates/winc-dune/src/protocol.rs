//! `duneagent` WebSocket 协议数据类型与 `winc_config::Json` 解析/序列化辅助。

use winc_config::Json;

use crate::format::{cap, pretty_json};

/// 后端 Agent 标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentId {
    /// Antigravity。
    Agy,
    /// Pi。
    Pi,
}

impl AgentId {
    /// 返回协议字符串。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Pi => "pi",
        }
    }

    /// 返回界面展示名称。
    #[must_use]
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Agy => "Antigravity",
            Self::Pi => "Pi",
        }
    }

    /// 返回紧凑简称。
    #[must_use]
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Agy => "AGY",
            Self::Pi => "Pi",
        }
    }

    /// 从协议字符串解析。
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "agy" => Some(Self::Agy),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }
}

/// ACP 后端连接状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionState {
    /// 未连接。
    #[default]
    Disconnected,
    /// 连接中。
    Connecting,
    /// 已就绪。
    Ready,
    /// 错误。
    Error,
}

impl ConnectionState {
    /// 从协议字符串解析。
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "connecting" => Self::Connecting,
            "ready" => Self::Ready,
            "error" => Self::Error,
            _ => Self::Disconnected,
        }
    }
}

/// 斜杠项类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashItemKind {
    /// 内置或后端命令。
    Command,
    /// 技能（Skill）。
    Skill,
}

/// 一条斜杠命令或 Skill 项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandItem {
    /// 命令或 Skill 名（不含前导 `/`）。
    pub name: String,
    /// 描述文案。
    pub description: String,
    /// 类型。
    pub kind: SlashItemKind,
    /// 插入到输入框的文本（可选）。
    pub insert_text: Option<String>,
    /// 来源标识（可选）。
    pub source: Option<String>,
    /// 技能 SKILL.md 路径（仅 Skill）。
    pub file_path: Option<String>,
}

impl SlashCommandItem {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        let name = j.get("name")?.as_str()?.to_owned();
        let kind = match j.get("kind").and_then(Json::as_str) {
            Some("skill") => SlashItemKind::Skill,
            _ => SlashItemKind::Command,
        };
        Some(Self {
            name,
            description: j
                .get("description")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_owned(),
            kind,
            insert_text: j
                .get("insertText")
                .and_then(Json::as_str)
                .map(ToOwned::to_owned),
            source: j
                .get("source")
                .and_then(Json::as_str)
                .map(ToOwned::to_owned),
            file_path: j
                .get("filePath")
                .and_then(Json::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

/// 模型或推理强度选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    /// 选项值。
    pub value: String,
    /// 展示名。
    pub name: String,
}

impl ModelOption {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        let value = j.get("value")?.as_str()?.to_owned();
        let name = j
            .get("name")
            .and_then(Json::as_str)
            .unwrap_or(&value)
            .to_owned();
        Some(Self { value, name })
    }
}

/// 当前会话的模型与推理配置状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionConfig {
    /// 当前模型 ID。
    pub model_id: Option<String>,
    /// 当前模型名称。
    pub model_name: Option<String>,
    /// 模型配置键。
    pub model_config_id: Option<String>,
    /// 可选模型列表。
    pub available_models: Vec<ModelOption>,
    /// 当前推理强度 ID。
    pub effort_id: Option<String>,
    /// 当前推理强度标签。
    pub effort_label: Option<String>,
    /// 推理强度配置键。
    pub effort_config_id: Option<String>,
    /// 可选推理强度列表。
    pub available_efforts: Vec<ModelOption>,
}

impl SessionConfig {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        if j.as_object().is_none() {
            return None;
        }
        let parse_opts = |key: &str| {
            j.get(key)
                .and_then(Json::as_array)
                .map(|arr| arr.iter().filter_map(ModelOption::from_json).collect())
                .unwrap_or_default()
        };
        Some(Self {
            model_id: str_opt(j, "modelId"),
            model_name: str_opt(j, "modelName"),
            model_config_id: str_opt(j, "modelConfigId"),
            available_models: parse_opts("availableModels"),
            effort_id: str_opt(j, "effortId"),
            effort_label: str_opt(j, "effortLabel"),
            effort_config_id: str_opt(j, "effortConfigId"),
            available_efforts: parse_opts("availableEfforts"),
        })
    }
}

/// 缓存命中率下跌告警。
#[derive(Debug, Clone, PartialEq)]
pub struct CacheDropInfo {
    /// 上轮命中率百分比。
    pub prev_hit_percent: f64,
    /// 本轮命中率百分比。
    pub hit_percent: f64,
    /// 未命中 token 数。
    pub missed_tokens: f64,
    /// 总 prompt token 数。
    pub prompt_tokens: f64,
    /// 严重程度（`warn` 或 `danger`）。
    pub severity: String,
}

/// 上下文用量统计。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextUsage {
    /// 已用 token。
    pub used_tokens: f64,
    /// 上下文窗口上限。
    pub context_window: f64,
    /// 输入 token。
    pub input_tokens: f64,
    /// 输出 token。
    pub output_tokens: f64,
    /// 缓存读取 token。
    pub cache_read_tokens: Option<f64>,
    /// 上轮缓存命中率。
    pub last_cache_hit_percent: Option<f64>,
    /// 生成速度（token/s）。
    pub tokens_per_second: Option<f64>,
    /// 上轮耗时（毫秒）。
    pub last_turn_duration_ms: Option<f64>,
    /// 估算费用（USD）。
    pub cost_usd: Option<f64>,
    /// 缓存命中下跌信息。
    pub last_cache_drop: Option<CacheDropInfo>,
}

impl ContextUsage {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        if j.as_object().is_none() {
            return None;
        }
        let drop = j.get("lastCacheDrop").and_then(|d| {
            Some(CacheDropInfo {
                prev_hit_percent: d.get("prevHitPercent")?.as_number()?,
                hit_percent: d.get("hitPercent")?.as_number()?,
                missed_tokens: d
                    .get("missedTokens")
                    .and_then(Json::as_number)
                    .unwrap_or(0.0),
                prompt_tokens: d
                    .get("promptTokens")
                    .and_then(Json::as_number)
                    .unwrap_or(0.0),
                severity: str_opt(d, "severity").unwrap_or_else(|| "warn".to_owned()),
            })
        });
        Some(Self {
            used_tokens: num_or(j, "usedTokens", 0.0),
            context_window: num_or(j, "contextWindow", 0.0),
            input_tokens: num_or(j, "inputTokens", 0.0),
            output_tokens: num_or(j, "outputTokens", 0.0),
            cache_read_tokens: j.get("cacheReadTokens").and_then(Json::as_number),
            last_cache_hit_percent: j.get("lastCacheHitPercent").and_then(Json::as_number),
            tokens_per_second: j.get("tokensPerSecond").and_then(Json::as_number),
            last_turn_duration_ms: j.get("lastTurnDurationMs").and_then(Json::as_number),
            cost_usd: j.get("costUsd").and_then(Json::as_number),
            last_cache_drop: drop,
        })
    }
}

/// 配额窗口。
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    /// 窗口 ID。
    pub id: String,
    /// 标签。
    pub label: String,
    /// 已用百分比。
    pub used_percent: f64,
    /// 重置时间文本（可选）。
    pub resets_at: Option<String>,
}

/// 使用配额状态。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageQuota {
    /// 分组名。
    pub group_name: Option<String>,
    /// 各窗口状态。
    pub windows: Vec<QuotaWindow>,
    /// 查询时间戳。
    pub checked_at: String,
    /// 错误信息（可选）。
    pub error: Option<String>,
}

impl UsageQuota {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        if j.as_object().is_none() {
            return None;
        }
        let windows = j
            .get("windows")
            .and_then(Json::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|w| {
                        Some(QuotaWindow {
                            id: str_opt(w, "id").unwrap_or_default(),
                            label: str_opt(w, "label")?,
                            used_percent: num_or(w, "usedPercent", 0.0),
                            resets_at: str_opt(w, "resetsAt"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            group_name: str_opt(j, "groupName"),
            windows,
            checked_at: str_opt(j, "checkedAt").unwrap_or_default(),
            error: str_opt(j, "error"),
        })
    }
}

/// 会话保活状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepaliveStatus {
    /// 是否启用。
    pub enabled: bool,
    /// 是否暂停。
    pub paused: bool,
    /// 已发送次数。
    pub count: u32,
    /// 上限次数。
    pub max_count: u32,
    /// 最长时长（分钟）。
    pub max_duration_minutes: u32,
    /// 是否已触顶。
    pub capped: bool,
    /// 是否正在发送。
    pub sending: bool,
    /// 最近错误（可选）。
    pub last_error: Option<String>,
}

impl KeepaliveStatus {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        if j.as_object().is_none() {
            return None;
        }
        Some(Self {
            enabled: bool_or(j, "enabled", false),
            paused: bool_or(j, "paused", false),
            count: num_or(j, "count", 0.0).max(0.0) as u32,
            max_count: num_or(j, "maxCount", 0.0).max(0.0) as u32,
            max_duration_minutes: num_or(j, "maxDurationMinutes", 0.0).max(0.0) as u32,
            capped: bool_or(j, "capped", false),
            sending: bool_or(j, "sending", false),
            last_error: str_opt(j, "lastError"),
        })
    }
}

/// 持久化轮次图片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnImage {
    /// 图片占位标记（如 `[#image1]`）。
    pub token: String,
    /// MIME 类型。
    pub mime_type: String,
    /// `data:...;base64,...`。
    pub data_url: String,
    /// 文件名（可选）。
    pub name: Option<String>,
}

impl TurnImage {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            token: str_opt(j, "token")?,
            mime_type: str_opt(j, "mimeType")?,
            data_url: str_opt(j, "dataUrl")?,
            name: str_opt(j, "name"),
        })
    }
}

/// 引用的 Skill 记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSkillRef {
    /// 名称。
    pub name: String,
    /// `SKILL.md` 文件路径。
    pub file_path: String,
}

/// 引用的历史会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySessionRef {
    /// 会话 ID。
    pub session_id: String,
    /// Agent ID。
    pub agent_id: AgentId,
    /// 标题。
    pub title: String,
}

impl HistorySessionRef {
    /// 序列化为 JSON。
    #[must_use]
    pub fn to_json(&self) -> Json {
        Json::object([
            ("sessionId", Json::String(self.session_id.clone())),
            ("agentId", Json::String(self.agent_id.as_str().to_owned())),
            ("title", Json::String(self.title.clone())),
        ])
    }
}

/// 历史会话摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySessionSummary {
    /// 会话 ID。
    pub session_id: String,
    /// Agent ID。
    pub agent_id: AgentId,
    /// 标题。
    pub title: String,
    /// 最近更新时间（毫秒）。
    pub updated_at: i64,
    /// 轮次数量。
    pub turn_count: usize,
}

impl HistorySessionSummary {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        let session_id = str_opt(j, "sessionId")?;
        let agent_id = AgentId::parse(j.get("agentId")?.as_str()?)?;
        let title = str_opt(j, "title").unwrap_or_else(|| session_id.clone());
        Some(Self {
            session_id,
            agent_id,
            title,
            updated_at: num_or(j, "updatedAt", 0.0) as i64,
            turn_count: num_or(j, "turnCount", 0.0).max(0.0) as usize,
        })
    }
}

/// 工具调用关联的文件位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolLocation {
    /// 文件路径。
    pub path: String,
    /// 1-indexed 行号（可选）。
    pub line: Option<usize>,
}

/// 工具调用附带的 diff 快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDiff {
    /// 文件路径。
    pub path: String,
    /// 修改前文本。
    pub old_text: String,
    /// 修改后文本。
    pub new_text: String,
}

/// 工具调用状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// 工具调用 ID。
    pub tool_call_id: String,
    /// 标题。
    pub title: String,
    /// 状态（如 `pending` / `in_progress` / `completed` / `failed`）。
    pub status: String,
    /// 类型。
    pub kind: String,
    /// 原始输入（格式化文本）。
    pub raw_input: Option<String>,
    /// 原始输出（格式化文本）。
    pub raw_output: Option<String>,
    /// 文件位置列表。
    pub locations: Vec<ToolLocation>,
    /// Diff 快照（可选）。
    pub diff: Option<ToolDiff>,
}

impl ToolCall {
    /// 从 JSON 增量合并到可选的旧记录。
    #[must_use]
    pub fn merge_json(prev: Option<&Self>, j: &Json) -> Option<Self> {
        let id = str_opt(j, "toolCallId").or_else(|| prev.map(|p| p.tool_call_id.clone()))?;
        let title = str_opt(j, "title")
            .or_else(|| prev.map(|p| p.title.clone()))
            .unwrap_or_else(|| "Tool".to_owned());
        let status = str_opt(j, "status")
            .or_else(|| prev.map(|p| p.status.clone()))
            .unwrap_or_default();
        let kind = str_opt(j, "kind")
            .or_else(|| prev.map(|p| p.kind.clone()))
            .unwrap_or_default();
        let raw_input = match j.get("rawInput") {
            Some(v) if !matches!(v, Json::Null) => Some(pretty_json(v, 120_000)),
            _ => prev.and_then(|p| p.raw_input.clone()),
        };
        let raw_output = match j.get("rawOutput") {
            Some(v) if !matches!(v, Json::Null) => Some(pretty_json(v, 120_000)),
            _ => prev.and_then(|p| p.raw_output.clone()),
        };
        let locations = match j.get("locations").and_then(Json::as_array) {
            Some(arr) => arr
                .iter()
                .take(20)
                .filter_map(|l| {
                    let path = cap(str_opt(l, "path")?.as_str(), 4096);
                    let line = l
                        .get("line")
                        .and_then(Json::as_number)
                        .and_then(|n| (n >= 1.0 && n.fract() == 0.0).then_some(n as usize));
                    Some(ToolLocation { path, line })
                })
                .collect(),
            None => prev.map(|p| p.locations.clone()).unwrap_or_default(),
        };
        let diff = match j.get("diff") {
            Some(d) if d.as_object().is_some() => Some(ToolDiff {
                path: cap(str_opt(d, "path").unwrap_or_default().as_str(), 4096),
                old_text: cap(str_opt(d, "oldText").unwrap_or_default().as_str(), 250_000),
                new_text: cap(str_opt(d, "newText").unwrap_or_default().as_str(), 250_000),
            }),
            _ => prev.and_then(|p| p.diff.clone()),
        };
        Some(Self {
            tool_call_id: cap(&id, 300),
            title: cap(&title, 500),
            status: cap(&status, 100),
            kind: cap(&kind, 100),
            raw_input,
            raw_output,
            locations,
            diff,
        })
    }

    /// 序列化为展示用的 JSON。
    #[must_use]
    pub fn to_json(&self) -> Json {
        let locs = Json::Array(
            self.locations
                .iter()
                .map(|l| {
                    Json::object([
                        ("path", Json::String(l.path.clone())),
                        (
                            "line",
                            l.line.map_or(Json::Null, |n| Json::Number(n as f64)),
                        ),
                    ])
                })
                .collect(),
        );
        let diff = self.diff.as_ref().map_or(Json::Null, |d| {
            Json::object([
                ("path", Json::String(d.path.clone())),
                ("oldText", Json::String(d.old_text.clone())),
                ("newText", Json::String(d.new_text.clone())),
            ])
        });
        Json::object([
            ("toolCallId", Json::String(self.tool_call_id.clone())),
            ("title", Json::String(self.title.clone())),
            ("status", Json::String(self.status.clone())),
            ("kind", Json::String(self.kind.clone())),
            (
                "rawInput",
                self.raw_input
                    .as_ref()
                    .map_or(Json::Null, |s| Json::String(s.clone())),
            ),
            (
                "rawOutput",
                self.raw_output
                    .as_ref()
                    .map_or(Json::Null, |s| Json::String(s.clone())),
            ),
            ("locations", locs),
            ("diff", diff),
        ])
    }
}

/// 轮次角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnRole {
    /// 用户。
    User,
    /// 助手。
    Assistant,
}

/// 一轮对话消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// 轮次 ID。
    pub id: String,
    /// 角色。
    pub role: TurnRole,
    /// 正文。
    pub text: String,
    /// 思考过程（可选）。
    pub thought: String,
    /// 工具调用列表。
    pub tool_calls: Vec<ToolCall>,
    /// 持久化图片。
    pub images: Vec<TurnImage>,
    /// 图片是否等待会话同步。
    pub images_pending: bool,
    /// 是否正在流式输出。
    pub is_streaming: bool,
    /// 结束原因（可选）。
    pub stop_reason: Option<String>,
    /// 错误文本（可选）。
    pub error: Option<String>,
    /// 创建时间戳（毫秒）。
    pub created_at: i64,
}

impl Turn {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        let role = match j.get("role")?.as_str()? {
            "user" => TurnRole::User,
            "assistant" => TurnRole::Assistant,
            _ => return None,
        };
        let tool_calls = j
            .get("toolCalls")
            .and_then(Json::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| ToolCall::merge_json(None, t))
                    .collect()
            })
            .unwrap_or_default();
        let images = j
            .get("images")
            .and_then(Json::as_array)
            .map(|arr| arr.iter().filter_map(TurnImage::from_json).collect())
            .unwrap_or_default();
        Some(Self {
            id: str_opt(j, "id").unwrap_or_default(),
            role,
            text: str_opt(j, "text").unwrap_or_default(),
            thought: str_opt(j, "thought").unwrap_or_default(),
            tool_calls,
            images,
            images_pending: false,
            is_streaming: bool_or(j, "isStreaming", false),
            stop_reason: str_opt(j, "stopReason"),
            error: str_opt(j, "error"),
            created_at: num_or(j, "createdAt", 0.0) as i64,
        })
    }
}

/// 一个持久化会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// 会话 ID。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 轮次列表。
    pub turns: Vec<Turn>,
    /// 创建时间戳（毫秒）。
    pub created_at: i64,
    /// 更新时间戳（毫秒）。
    pub updated_at: i64,
}

impl Session {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        let id = str_opt(j, "id")?;
        let title = str_opt(j, "title").unwrap_or_else(|| "Chat".to_owned());
        let turns = j
            .get("turns")
            .and_then(Json::as_array)
            .map(|arr| arr.iter().filter_map(Turn::from_json).collect())
            .unwrap_or_default();
        Some(Self {
            id,
            title,
            turns,
            created_at: num_or(j, "createdAt", 0.0) as i64,
            updated_at: num_or(j, "updatedAt", 0.0) as i64,
        })
    }
}

/// 守护进程配置摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DaemonConfig {
    /// 默认 Agent。
    pub default_agent: Option<AgentId>,
    /// 默认模型。
    pub default_model: String,
    /// 默认推理强度。
    pub default_effort: String,
}

/// Personal Agent 审批项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalApprovalItem {
    /// 审批 ID。
    pub id: String,
    /// 审批类型（如 `project_session_dispatch`）。
    pub kind: String,
    /// 标题。
    pub title: String,
    /// 摘要。
    pub summary: String,
    /// 状态（`pending` / `approved` / `rejected` / `dispatched` / `executed` / `failed`）。
    pub status: String,
    /// 目标工作区目录（来自 `payload.workspaceCwd`）。
    pub workspace_cwd: Option<String>,
    /// 待派发的 prompt 文本（来自 `payload.prompt`）。
    pub prompt: Option<String>,
}

impl PersonalApprovalItem {
    /// 从 JSON 解析。
    #[must_use]
    pub fn from_json(j: &Json) -> Option<Self> {
        let payload = j.get("payload");
        Some(Self {
            id: str_opt(j, "id")?,
            kind: str_opt(j, "kind").unwrap_or_default(),
            title: str_opt(j, "title").unwrap_or_default(),
            summary: str_opt(j, "summary").unwrap_or_default(),
            status: str_opt(j, "status").unwrap_or_default(),
            workspace_cwd: payload.and_then(|p| str_opt(p, "workspaceCwd")),
            prompt: payload.and_then(|p| str_opt(p, "prompt")),
        })
    }
}

/// 守护进程广播事件。
#[derive(Debug, Clone)]
pub enum DaemonEvent {
    /// 连接状态变更。
    ConnectionState {
        /// 新状态。
        state: ConnectionState,
        /// 错误说明（可选）。
        error: Option<String>,
    },
    /// 可用斜杠命令更新。
    AvailableCommands(Vec<SlashCommandItem>),
    /// 会话配置变更。
    SessionConfig {
        /// 目标会话 ID（可选）。
        session_id: Option<String>,
        /// 新配置。
        config: SessionConfig,
    },
    /// 上下文用量更新。
    UsageUpdate {
        /// 会话 ID。
        session_id: String,
        /// 新用量。
        usage: ContextUsage,
    },
    /// 助手正文增量。
    AgentMessageChunk {
        /// 会话 ID。
        session_id: String,
        /// 增量文本。
        text: String,
    },
    /// 助手思考增量。
    AgentThoughtChunk {
        /// 会话 ID。
        session_id: String,
        /// 增量文本。
        text: String,
    },
    /// 工具调用增量或更新。
    ToolCall {
        /// 会话 ID。
        session_id: String,
        /// 原始 JSON（用于合并）。
        raw: Json,
    },
    /// 本轮输出结束。
    TurnFinished {
        /// 会话 ID。
        session_id: String,
        /// 停止原因。
        stop_reason: String,
    },
    /// ACP 错误。
    Error {
        /// 会话 ID（可选）。
        session_id: Option<String>,
        /// 错误信息。
        message: String,
    },
    /// 会话列表全量更新。
    SessionsUpdated(Vec<Session>),
    /// 追加了用户消息轮次。
    UserTurnAppended {
        /// 会话 ID。
        session_id: String,
        /// 显示文本。
        prompt: String,
        /// 时间戳（毫秒）。
        timestamp: i64,
    },
    /// 会话保活状态更新。
    KeepaliveStatus {
        /// 会话 ID。
        session_id: String,
        /// 新状态。
        status: KeepaliveStatus,
    },
    /// 保活触顶。
    KeepaliveCapped {
        /// 会话 ID。
        session_id: String,
    },
    /// 配额更新。
    QuotaUpdated(Vec<UsageQuota>),
    /// Personal Agent 状态变更。
    PersonalAgentUpdated {
        /// 变更原因。
        reason: String,
    },
    /// 忽略的未知事件。
    Other(String),
}

impl DaemonEvent {
    /// 从事件类型名与 payload JSON 解析。
    #[must_use]
    pub fn from_json(event_type: &str, payload: &Json) -> Self {
        match event_type {
            "acp/connectionState" => Self::ConnectionState {
                state: ConnectionState::parse(
                    payload
                        .get("state")
                        .and_then(Json::as_str)
                        .unwrap_or("disconnected"),
                ),
                error: str_opt(payload, "error"),
            },
            "acp/availableCommands" => {
                let items = payload
                    .get("items")
                    .and_then(Json::as_array)
                    .map(|arr| arr.iter().filter_map(SlashCommandItem::from_json).collect())
                    .unwrap_or_default();
                Self::AvailableCommands(items)
            }
            "acp/sessionConfig" => match payload.get("config").and_then(SessionConfig::from_json) {
                Some(config) => Self::SessionConfig {
                    session_id: str_opt(payload, "sessionId"),
                    config,
                },
                None => Self::Other(event_type.to_owned()),
            },
            "acp/usageUpdate" => match (
                str_opt(payload, "sessionId"),
                payload.get("usage").and_then(ContextUsage::from_json),
            ) {
                (Some(session_id), Some(usage)) => Self::UsageUpdate { session_id, usage },
                _ => Self::Other(event_type.to_owned()),
            },
            "acp/agentMessageChunk" => match (str_opt(payload, "sessionId"), str_opt(payload, "text"))
            {
                (Some(session_id), Some(text)) => Self::AgentMessageChunk { session_id, text },
                _ => Self::Other(event_type.to_owned()),
            },
            "acp/agentThoughtChunk" => match (str_opt(payload, "sessionId"), str_opt(payload, "text"))
            {
                (Some(session_id), Some(text)) => Self::AgentThoughtChunk { session_id, text },
                _ => Self::Other(event_type.to_owned()),
            },
            "acp/toolCall" => match str_opt(payload, "sessionId") {
                Some(session_id) => Self::ToolCall {
                    session_id,
                    raw: payload.clone(),
                },
                None => Self::Other(event_type.to_owned()),
            },
            "acp/turnFinished" => match str_opt(payload, "sessionId") {
                Some(session_id) => Self::TurnFinished {
                    session_id,
                    stop_reason: str_opt(payload, "stopReason").unwrap_or_default(),
                },
                None => Self::Other(event_type.to_owned()),
            },
            "acp/error" => Self::Error {
                session_id: str_opt(payload, "sessionId"),
                message: str_opt(payload, "message").unwrap_or_else(|| "ACP error".to_owned()),
            },
            "daemon/sessionsUpdated" => {
                let sessions = payload
                    .get("sessions")
                    .and_then(Json::as_array)
                    .map(|arr| arr.iter().filter_map(Session::from_json).collect())
                    .unwrap_or_default();
                Self::SessionsUpdated(sessions)
            }
            "daemon/userTurnAppended" => match str_opt(payload, "sessionId") {
                Some(session_id) => Self::UserTurnAppended {
                    session_id,
                    prompt: str_opt(payload, "prompt").unwrap_or_default(),
                    timestamp: num_or(payload, "timestamp", 0.0) as i64,
                },
                None => Self::Other(event_type.to_owned()),
            },
            "daemon/keepaliveStatus" => match (
                str_opt(payload, "sessionId"),
                payload.get("status").and_then(KeepaliveStatus::from_json),
            ) {
                (Some(session_id), Some(status)) => Self::KeepaliveStatus { session_id, status },
                _ => Self::Other(event_type.to_owned()),
            },
            "daemon/keepaliveCapped" => match str_opt(payload, "sessionId") {
                Some(session_id) => Self::KeepaliveCapped { session_id },
                None => Self::Other(event_type.to_owned()),
            },
            "daemon/quotaUpdated" => {
                let mut quotas = Vec::new();
                if let Some(map) = payload.get("quotas").and_then(Json::as_object) {
                    for value in map.values() {
                        if let Some(q) = UsageQuota::from_json(value) {
                            quotas.push(q);
                        }
                    }
                }
                Self::QuotaUpdated(quotas)
            }
            "daemon/personalAgentUpdated" => Self::PersonalAgentUpdated {
                reason: str_opt(payload, "reason").unwrap_or_default(),
            },
            _ => Self::Other(event_type.to_owned()),
        }
    }
}

/// 从 JSON 对象中提取可选字符串字段。
#[must_use]
pub fn str_opt(j: &Json, key: &str) -> Option<String> {
    j.get(key).and_then(Json::as_str).map(ToOwned::to_owned)
}

/// 从 JSON 对象中提取数字字段，缺失时返回 `default`。
#[must_use]
pub fn num_or(j: &Json, key: &str, default: f64) -> f64 {
    j.get(key).and_then(Json::as_number).unwrap_or(default)
}

/// 从 JSON 对象中提取布尔字段，缺失时返回 `default`。
#[must_use]
pub fn bool_or(j: &Json, key: &str, default: bool) -> bool {
    j.get(key).and_then(Json::as_bool).unwrap_or(default)
}
