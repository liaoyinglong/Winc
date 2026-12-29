//! 原生 Dune Chat 右侧面板：状态管理、`duneagent` WebSocket 生命周期与事件处理。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Receiver;
use std::time::{SystemTime, UNIX_EPOCH};

use winc_config::Json;
use winc_dune::attachments::ImageAttachment;
use winc_dune::client::{DaemonClient, DaemonEventMsg};
use winc_dune::format::{ReviewComment, cap_tail};
use winc_dune::protocol::{
    AgentId, ConnectionState, ContextUsage, DaemonEvent, HistorySessionRef, HistorySessionSummary,
    KeepaliveStatus, PersonalApprovalItem, Session, SessionConfig, SlashCommandItem, ToolCall,
    Turn, TurnRole, UsageQuota,
};
use winc_dune::slash::SlashTriggerMatch;
use cpui_render::Rect;
use winc_theme::ISLAND_GAP;

use super::{App, Focus, UserEvent};

mod actions;
mod input;

/// 面板默认宽度（逻辑像素）。
pub(crate) const DUNE_DEFAULT_WIDTH: f32 = 420.0;
/// 面板最小宽度（逻辑像素）。
pub(crate) const DUNE_MIN_WIDTH: f32 = 300.0;
/// 斜杠补全浮层最多同时展示的行数。
pub(crate) const SLASH_VISIBLE_MAX: usize = 8;
/// 模型选择器浮层最多同时展示的模型行数。
pub(crate) const MODEL_PICKER_VISIBLE_MAX: usize = 8;
/// 会话选择器浮层最多同时展示的会话行数。
pub(crate) const SESSION_PICKER_VISIBLE_MAX: usize = 7;

/// Dune 面板当前连接的顶层状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DuneConnStatus {
    /// 未连接。
    #[default]
    Disconnected,
    /// 连接中。
    Connecting,
    /// 已连接。
    Connected,
}

/// Dune 面板主区域当前展示的视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DuneView {
    /// 对话流。
    #[default]
    Chat,
    /// 代码评审中心。
    Review,
    /// Personal Agent 项目派发审批队列。
    Approvals,
}

/// 面板内正在编辑的评论草稿。
#[derive(Debug, Clone)]
pub(crate) struct ReviewDraftState {
    /// 草稿对应的评论元信息。
    pub comment: ReviewComment,
    /// 是否正在编辑已有评论。
    pub editing: bool,
    /// 光标在 `comment.comment` 中的字节偏移。
    pub cursor: usize,
    /// 选区锚点在 `comment.comment` 中的字节偏移。
    pub anchor: usize,
}

/// 排队等待发送的提示词。
#[derive(Debug, Clone)]
pub(crate) struct QueuedPrompt {
    /// 队列项 ID。
    pub id: String,
    /// 目标会话 ID。
    pub session_id: String,
    /// 目标 Agent。
    pub agent: AgentId,
    /// 目标工作区路径。
    pub workspace: String,
    /// 展示文本。
    pub display_prompt: String,
    /// 发给 daemon 的 `prompt` JSON。
    pub prompt_json: Json,
    /// 引用的 Skill。
    pub skill_refs: Vec<winc_dune::protocol::TurnSkillRef>,
    /// 引用的历史会话。
    pub history_refs: Vec<HistorySessionRef>,
}

/// 面板内斜杠/技能联想浮层状态。
#[derive(Debug, Clone, Default)]
pub(crate) struct SlashPopup {
    /// 是否显示浮层。
    pub open: bool,
    /// 触发信息。
    pub trigger: Option<SlashTriggerMatch>,
    /// 排序后的候选项。
    pub items: Vec<SlashCommandItem>,
    /// 当前高亮索引。
    pub selected: usize,
    /// 列表滚动偏移（行）。
    pub scroll_offset: usize,
}

/// 锚定在 Composer 上方的模型与思考强度选择器状态。
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelPickerState {
    /// 是否展开。
    pub open: bool,
    /// 实时搜索模型过滤词。
    pub filter: String,
    /// 键盘高亮的模型索引（指向过滤后的模型列表）。
    pub selected: usize,
    /// 模型列表滚动偏移（行）。
    pub scroll_offset: usize,
}

/// 锚定在顶栏下方的会话列表浮层状态。
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionPickerState {
    /// 是否展开。
    pub open: bool,
    /// 实时搜索会话过滤词。
    pub filter: String,
    /// 键盘高亮的会话索引（指向过滤后的列表）。
    pub selected: usize,
    /// 列表滚动偏移（行）。
    pub scroll_offset: usize,
}

/// 面板内弹出菜单的一项。
#[derive(Debug, Clone)]
pub(crate) struct DuneMenuItem {
    /// 主标题。
    pub label: String,
    /// 副标题 / 说明（可选）。
    pub detail: Option<String>,
    /// 点击后执行的动作（纯展示项为 `None`）。
    pub action: Option<DuneAction>,
}

/// 面板内原生弹出菜单。
#[derive(Debug, Clone)]
pub(crate) struct DuneMenu {
    /// 菜单标题。
    pub title: String,
    /// 菜单项列表。
    pub items: Vec<DuneMenuItem>,
    /// 当前键盘高亮索引（指向过滤后的列表）。
    pub selected: usize,
    /// 实时搜索过滤关键字。
    pub filter: String,
}

impl DuneMenu {
    /// 返回匹配当前过滤词的原始菜单项索引。
    pub(crate) fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_lowercase();
        if q.is_empty() {
            return (0..self.items.len()).collect();
        }
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.label.to_lowercase().contains(&q)
                    || item
                        .detail
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }
}

/// 待处理的 RPC 回调类型。
#[derive(Debug, Clone)]
pub(crate) enum PendingRpc {
    WorkspaceInit { resume: Option<String> },
    LoadSession,
    CreateSession { then_send: bool },
    CreateSessionAndSetOption { kind: String, value: String },
    SendPrompt { submitted_draft: String },
    CancelPrompt,
    SyncSessions,
    DeleteSession { session_id: String },
    ListAll { reference: bool },
    SetOption,
    RefreshQuota { reopen_usage: bool },
    ToggleKeepalive,
    RefreshApprovals,
    DecideApproval { id: String },
    GetSlashCommands { open_menu: bool },
}

/// 绘制帧记录的面板可点击动作。
#[derive(Debug, Clone)]
pub(crate) enum DuneAction {
    ClosePanel,
    Retry,
    NewSession,
    ToggleReview,
    ToggleSessionPicker,
    DeleteSessionById(String),
    ReferenceSessionById(String),
    ToggleModelPicker,
    SelectModel(String),
    SelectEffort(String),
    Noop,
    OpenMoreMenu,
    OpenQueueMenu,
    ResumeQueue,
    DismissError,
    CloseMenu,
    MenuSelect(usize),
    SwitchAgent(AgentId),
    OpenSessionOnAgent {
        agent: AgentId,
        session_id: String,
    },
    CopyText(String),
    SelectSession(String),
    DeleteCurrentSession,
    ConfirmDeleteSession,
    SyncSessions,
    OpenHistory { reference: bool },
    RefreshQuota { reopen_usage: bool },
    ToggleKeepalive,
    OpenUsageMenu,
    OpenSlashMenu,
    RefreshApprovals,
    HideApprovals,
    ConfirmApproval { id: String, approve: bool },
    DecideApproval { id: String, approve: bool },
    Send,
    Stop,
    Attach,
    SlashSelect(usize),
    RemoveImage(String),
    RemoveHistoryRef(usize),
    ToggleExpanded(String),
    OpenDiff {
        title: String,
        path: String,
        old_text: String,
        new_text: String,
    },
    OpenFile {
        path: String,
        line: Option<usize>,
    },
    ReviewBack,
    ReviewAddSelection,
    ReviewSave,
    ReviewCancel,
    ReviewSend,
    ReviewJump(String),
    ReviewEdit(String),
    ReviewRemove(String),
    RemoveQueued(String),
    InsertSlash(SlashCommandItem),
    AddHistoryRef(HistorySessionRef),
}

/// 一帧中的命中矩形。
#[derive(Debug, Clone)]
pub(crate) struct DuneHit {
    /// 窗口逻辑坐标矩形。
    pub rect: Rect,
    /// 命中动作。
    pub action: DuneAction,
}

/// 原生 Dune Chat 面板完整状态。
pub(crate) struct DuneState {
    /// 面板是否展开。
    pub open: bool,
    /// 用户拖动过的宽度（0 表示默认宽度）。
    pub width: f32,
    /// 当前面板区域（由 `place_dune_panel` 计算）。
    pub rect: Rect,
    /// 左侧可拖动分隔间距。
    pub divider: Rect,
    /// 当前面板内部子视图。
    pub view: DuneView,
    /// 面板内弹出菜单（会话、更多、用量、历史、确认等）。
    pub menu: Option<DuneMenu>,
    /// 锚定在 Composer 上方的模型/Agent/Thinking Level 选择器。
    pub model_picker: ModelPickerState,
    /// 锚定在顶栏下方的会话选择器。
    pub session_picker: SessionPickerState,
    /// 本帧绘制记录的命中区（顺序即绘制顺序，点击时倒序查找）。
    pub hits: Vec<DuneHit>,
    /// 本帧记录的对话框/对话流滚动区矩形。
    pub transcript_rect: Rect,
    /// 对话流滚动偏移（逻辑像素，从底部向上算 `0.0` 为贴底）。
    pub scroll_from_bottom: f32,
    /// 是否正在流式输出或等待响应。
    pub busy: bool,
    /// 正在发送请求。
    pub sending: bool,
    /// 正在加载会话或选项。
    pub loading: bool,
    /// 错误提示。
    pub error: String,

    // 连接与 RPC 状态
    pub client: Option<DaemonClient>,
    pub rx: Option<Receiver<DaemonEventMsg>>,
    pub pending: BTreeMap<String, PendingRpc>,
    pub conn_status: DuneConnStatus,
    pub backend_state: ConnectionState,
    pub panel_id: String,
    pub epoch: u64,

    // 工作区与会话数据
    pub cwd: Option<String>,
    pub workspace_key: Option<String>,
    pub agent: AgentId,
    pub sessions: Vec<Session>,
    pub session_id: Option<String>,
    pub turns: Vec<Turn>,
    pub session_config: Option<SessionConfig>,
    pub usage: Option<ContextUsage>,
    pub quota: Option<UsageQuota>,
    pub keepalive_paused: bool,
    pub keepalive_status: Option<KeepaliveStatus>,
    pub slash_commands: Vec<SlashCommandItem>,
    pub approvals: Vec<PersonalApprovalItem>,
    pub approvals_loaded: bool,

    // 输入与草稿
    pub draft: String,
    pub draft_cursor: usize,
    pub draft_anchor: usize,
    pub draft_input_rect: Rect,
    pub draft_line_ranges: Vec<(usize, usize)>,
    pub slash_popup: SlashPopup,
    pub images: Vec<ImageAttachment>,
    pub history_refs: Vec<HistorySessionRef>,
    pub queue: Vec<QueuedPrompt>,
    pub queue_paused: bool,

    // 评审批注
    pub review_comments: Vec<ReviewComment>,
    pub review_draft: Option<ReviewDraftState>,

    // 展开状态集合（思考块、工具组、单个工具、原始 JSON、长消息、图片预览）
    pub expanded: BTreeSet<String>,
    pub expanded_images: BTreeSet<String>,

    // 悬停位置（用于按钮高亮）
    pub hovered_hit: Option<usize>,
    /// 当前是否处于已请求连接的待初始化状态（握手完成后自动发 `workspace/init`）。
    pending_init_resume: Option<String>,
}

impl Default for DuneState {
    fn default() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self {
            open: false,
            width: 0.0,
            rect: Rect::default(),
            divider: Rect::default(),
            view: DuneView::Chat,
            menu: None,
            model_picker: ModelPickerState::default(),
            session_picker: SessionPickerState::default(),
            hits: Vec::new(),
            transcript_rect: Rect::default(),
            scroll_from_bottom: 0.0,
            busy: false,
            sending: false,
            loading: false,
            error: String::new(),
            client: None,
            rx: None,
            pending: BTreeMap::new(),
            conn_status: DuneConnStatus::Disconnected,
            backend_state: ConnectionState::Disconnected,
            panel_id: format!("winc-native-{now}"),
            epoch: 0,
            cwd: None,
            workspace_key: None,
            agent: AgentId::Agy,
            sessions: Vec::new(),
            session_id: None,
            turns: Vec::new(),
            session_config: None,
            usage: None,
            quota: None,
            keepalive_paused: false,
            keepalive_status: None,
            slash_commands: Vec::new(),
            approvals: Vec::new(),
            approvals_loaded: false,
            draft: String::new(),
            draft_cursor: 0,
            draft_anchor: 0,
            draft_input_rect: Rect::default(),
            draft_line_ranges: Vec::new(),
            slash_popup: SlashPopup::default(),
            images: Vec::new(),
            history_refs: Vec::new(),
            queue: Vec::new(),
            queue_paused: false,
            review_comments: Vec::new(),
            review_draft: None,
            expanded: BTreeSet::new(),
            expanded_images: BTreeSet::new(),
            hovered_hit: None,
            pending_init_resume: None,
        }
    }
}

impl DuneState {
    /// 返回匹配当前模型选择器搜索词的 `available_models` 索引列表。
    pub(crate) fn filtered_model_indices(&self) -> Vec<usize> {
        let Some(cfg) = &self.session_config else {
            return Vec::new();
        };
        let q = self.model_picker.filter.trim().to_lowercase();
        if q.is_empty() {
            return (0..cfg.available_models.len()).collect();
        }
        cfg.available_models
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.name.to_lowercase().contains(&q) || m.value.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// 返回匹配当前会话选择器搜索词的 `sessions` 索引列表。
    pub(crate) fn filtered_session_indices(&self) -> Vec<usize> {
        let q = self.session_picker.filter.trim().to_lowercase();
        if q.is_empty() {
            return (0..self.sessions.len()).collect();
        }
        self.sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.title.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }
}

impl DuneState {
    /// 重置连接并丢弃挂起的 RPC。
    pub(crate) fn reset_connection(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if let Some(client) = self.client.take() {
            client.unsubscribe(&self.panel_id);
            client.close();
        }
        self.rx = None;
        self.pending.clear();
        self.pending_init_resume = None;
        self.workspace_key = None;
        self.conn_status = DuneConnStatus::Disconnected;
        self.loading = false;
        self.busy = false;
        self.sending = false;
        if !self.queue.is_empty() {
            self.queue_paused = true;
        }
    }

    /// 获取当前选中的会话引用。
    pub(crate) fn current_session(&self) -> Option<&Session> {
        let id = self.session_id.as_deref()?;
        self.sessions.iter().find(|s| s.id == id)
    }

    /// 发送 `subscribe`。
    pub(crate) fn subscribe(&self) {
        if let (Some(client), Some(cwd)) = (&self.client, self.cwd.as_deref()) {
            let _ = client.subscribe(&self.panel_id, cwd, self.agent, self.session_id.as_deref());
        }
    }

    /// 生成一个简单的唯一字符串 ID。
    pub(crate) fn next_uid(&self, prefix: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{prefix}-{nanos}-{}", self.epoch)
    }
}

impl App {
    /// 切换 Dune Chat 右侧原生面板的开关。
    pub(crate) fn toggle_dune_panel(&mut self) {
        if self.dune.open {
            self.close_dune_panel();
        } else {
            self.open_dune_panel();
        }
    }

    /// 展开 Dune Chat 面板并确保连接到本地 `duneagent` 守护进程。
    pub(crate) fn open_dune_panel(&mut self) {
        self.dune.open = true;
        self.dune_sync_workspace();
        self.relayout();
        if self.dune.rect.w > 0.0 {
            self.set_focus(Focus::DuneComposer);
        }
        if self.dune.cwd.is_some() && self.dune.conn_status == DuneConnStatus::Disconnected {
            self.dune_connect(self.dune.agent, self.dune.session_id.clone());
        }
        self.request_redraw();
    }

    /// 收起 Dune Chat 面板并将焦点还给编辑区。
    pub(crate) fn close_dune_panel(&mut self) {
        self.dune.open = false;
        self.dune.menu = None;
        self.dune.slash_popup.open = false;
        if matches!(self.focus, Focus::DuneComposer | Focus::DuneReviewDraft) {
            self.set_focus(Focus::Editor);
        }
        self.relayout();
        self.request_redraw();
    }

    /// 拖动分隔间距调整 Dune Chat 面板宽度。
    pub(in crate::app) fn drag_dune_panel(&mut self, wanted: f32) {
        self.dune.width = wanted.round();
        self.relayout();
        let drawn = self.dune.rect.w;
        if drawn > 0.0 {
            self.dune.width = drawn;
        }
        self.request_redraw();
    }

    /// 在右侧为 Dune Chat 面板划出空间（位于编辑区右侧、插件面板左侧）。
    pub(in crate::app) fn place_dune_panel(&mut self) {
        if !self.dune.open {
            self.dune.rect = Rect::default();
            self.dune.divider = Rect::default();
            return;
        }
        let room = self.layout.editor.w - crate::app::terminal::EDITOR_MIN_WIDTH - ISLAND_GAP;
        if room < DUNE_MIN_WIDTH {
            self.dune.rect = Rect::default();
            self.dune.divider = Rect::default();
            if matches!(self.focus, Focus::DuneComposer | Focus::DuneReviewDraft) {
                self.set_focus(Focus::Editor);
            }
            return;
        }
        let desired = if self.dune.width > 0.0 {
            self.dune.width
        } else {
            DUNE_DEFAULT_WIDTH
        };
        let w = desired.clamp(DUNE_MIN_WIDTH, room);
        let shrink = (w + ISLAND_GAP).round();
        let l = &mut self.layout;
        for rect in [&mut l.top_bar, &mut l.tabs, &mut l.editor, &mut l.text] {
            rect.w = (rect.w - shrink).max(0.0);
        }
        l.search.x -= shrink;
        let top = l.top_bar.y;
        let h = l.editor.bottom() - top;
        self.dune.rect = Rect::new(l.editor.right() + ISLAND_GAP, top, w, h);
        self.dune.divider = Rect::new(l.editor.right(), top, ISLAND_GAP, h);
    }

    /// 同步当前工作区目录到 Dune 状态；切换目录时重置会话并重连。
    pub(crate) fn dune_sync_workspace(&mut self) {
        let local_root = self
            .editor
            .root()
            .filter(|p| p.is_absolute())
            .map(|p| p.to_string_lossy().into_owned());
        if local_root == self.dune.cwd {
            return;
        }
        self.dune.reset_connection();
        self.dune.cwd = local_root;
        self.dune.session_id = None;
        self.dune.sessions.clear();
        self.dune.turns.clear();
        self.dune.draft.clear();
        self.dune.draft_cursor = 0;
        self.dune.draft_anchor = 0;
        self.dune.draft_line_ranges.clear();
        self.dune.slash_popup = SlashPopup::default();
        self.dune.images.clear();
        self.dune.history_refs.clear();
        self.dune.review_comments.clear();
        self.dune.review_draft = None;
        self.dune.view = DuneView::Chat;
        self.dune.session_config = None;
        self.dune.usage = None;
        self.dune.quota = None;
        self.dune.keepalive_status = None;
        self.dune.slash_commands.clear();
        self.dune.approvals.clear();
        self.dune.approvals_loaded = false;
        self.dune.queue.clear();
        self.dune.queue_paused = false;
        self.dune.expanded.clear();
        self.dune.expanded_images.clear();
        self.dune.error.clear();
        self.dune.menu = None;
        if self.dune.open && self.dune.cwd.is_some() {
            self.dune_connect(self.dune.agent, None);
        }
    }

    /// 发起连接本地 `duneagent` 守护进程。
    pub(crate) fn dune_connect(&mut self, agent: AgentId, resume: Option<String>) {
        self.dune_sync_workspace();
        let Some(_cwd) = self.dune.cwd.clone() else {
            self.dune.conn_status = DuneConnStatus::Disconnected;
            self.dune.error.clear();
            self.request_redraw();
            return;
        };
        self.dune.reset_connection();
        self.dune.agent = agent;
        self.dune.conn_status = DuneConnStatus::Connecting;
        self.dune.loading = true;
        self.dune.error.clear();
        self.dune.pending_init_resume = resume;
        let proxy = self.link.proxy.clone();
        let (client, rx) = DaemonClient::connect(move || {
            if let Some(p) = &proxy {
                let _ = p.send_event(UserEvent::Dune);
            }
        });
        self.dune.client = Some(client);
        self.dune.rx = Some(rx);
        self.request_redraw();
    }

    /// 排空后台 WS 线程送来的所有事件（由 [`UserEvent::Dune`] 触发）。
    pub(crate) fn poll_dune(&mut self) {
        let mut drained = Vec::new();
        if let Some(rx) = &self.dune.rx {
            while let Ok(msg) = rx.try_recv() {
                drained.push(msg);
            }
        }
        if drained.is_empty() {
            return;
        }
        for msg in drained {
            match msg {
                DaemonEventMsg::Connected => {
                    let Some(cwd) = self.dune.cwd.clone() else {
                        continue;
                    };
                    let params = Json::object([
                        ("cwd", Json::String(cwd)),
                        ("agentId", Json::String(self.dune.agent.as_str().to_owned())),
                    ]);
                    let resume = self.dune.pending_init_resume.take();
                    self.dune_send_rpc("workspace/init", params, PendingRpc::WorkspaceInit { resume });
                }
                DaemonEventMsg::RpcResponse { id, result } => {
                    if let Some(kind) = self.dune.pending.remove(&id) {
                        self.dune_handle_rpc_response(kind, result);
                    }
                }
                DaemonEventMsg::Event {
                    workspace_key,
                    agent_id,
                    event,
                } => {
                    self.dune_handle_event(workspace_key, agent_id, event);
                }
                DaemonEventMsg::Disconnected(reason) => {
                    self.dune.client = None;
                    self.dune.rx = None;
                    self.dune.pending.clear();
                    self.dune.conn_status = DuneConnStatus::Disconnected;
                    self.dune.loading = false;
                    self.dune.busy = false;
                    self.dune.sending = false;
                    if !self.dune.queue.is_empty() {
                        self.dune.queue_paused = true;
                    }
                    self.dune.error = cap_tail(&reason, 500);
                }
            }
        }
        self.request_redraw();
    }

    pub(crate) fn dune_send_rpc(&mut self, method: &str, params: Json, kind: PendingRpc) -> bool {
        let Some(client) = &self.dune.client else {
            self.dune.error = "Connect to Dune first.".to_owned();
            return false;
        };
        match client.rpc(method, params) {
            Ok(id) => {
                self.dune.pending.insert(id, kind);
                true
            }
            Err(err) => {
                self.dune.error = cap_tail(&err, 500);
                false
            }
        }
    }

    fn dune_handle_rpc_response(&mut self, kind: PendingRpc, result: Result<Json, String>) {
        match kind {
            PendingRpc::WorkspaceInit { resume } => {
                self.dune.loading = false;
                match result {
                    Ok(data) => {
                        self.dune.workspace_key =
                            winc_dune::protocol::str_opt(&data, "workspaceKey");
                        if let Some(agent) = data
                            .get("agentId")
                            .and_then(Json::as_str)
                            .and_then(AgentId::parse)
                        {
                            self.dune.agent = agent;
                        }
                        self.dune.sessions = data
                            .get("sessions")
                            .and_then(Json::as_array)
                            .map(|arr| arr.iter().filter_map(Session::from_json).collect())
                            .unwrap_or_default();
                        self.dune.backend_state = ConnectionState::parse(
                            data.get("connectionState")
                                .and_then(Json::as_str)
                                .unwrap_or("disconnected"),
                        );
                        self.dune.session_config =
                            data.get("sessionConfig").and_then(SessionConfig::from_json);
                        self.dune.slash_commands = data
                            .get("slashCommands")
                            .and_then(Json::as_array)
                            .map(|arr| arr.iter().filter_map(SlashCommandItem::from_json).collect())
                            .unwrap_or_default();
                        self.dune.keepalive_paused =
                            winc_dune::protocol::bool_or(&data, "keepalivePaused", false);
                        self.dune.usage = None;
                        self.dune.quota = None;
                        self.dune.keepalive_status = None;
                        if let Some(err) = winc_dune::protocol::str_opt(&data, "connectionError") {
                            self.dune.error = cap_tail(&err, 500);
                        }
                        self.dune.session_id = None;
                        self.dune.turns.clear();
                        self.dune.conn_status = DuneConnStatus::Connected;
                        self.dune.subscribe();
                        self.dune_update_slash_popup();
                        if let Some(id) = resume {
                            self.dune_load_session(&id);
                        }
                    }
                    Err(err) => {
                        self.dune.reset_connection();
                        self.dune.error = cap_tail(&err, 500);
                    }
                }
            }
            PendingRpc::LoadSession => {
                self.dune.loading = false;
                match result {
                    Ok(data) => {
                        let Some(session) = data.get("session").and_then(Session::from_json) else {
                            self.dune.error = "Session is unavailable.".to_owned();
                            return;
                        };
                        self.dune.session_id = Some(session.id.clone());
                        self.dune.turns = session.turns;
                        self.dune.session_config =
                            data.get("sessionConfig").and_then(SessionConfig::from_json);
                        self.dune.usage = data.get("usage").and_then(ContextUsage::from_json);
                        self.dune.keepalive_status =
                            data.get("keepaliveStatus").and_then(KeepaliveStatus::from_json);
                        if let Some(cmds) = data.get("slashCommands").and_then(Json::as_array) {
                            self.dune.slash_commands = cmds
                                .iter()
                                .filter_map(SlashCommandItem::from_json)
                                .collect();
                        }
                        self.dune.busy = self.dune.turns.iter().any(|t| t.is_streaming);
                        self.dune.scroll_from_bottom = 0.0;
                        self.dune.subscribe();
                        self.dune_update_slash_popup();
                    }
                    Err(err) => self.dune.error = cap_tail(&err, 500),
                }
            }
            PendingRpc::CreateSession { then_send } => {
                self.dune.loading = false;
                match result {
                    Ok(data) => {
                        if let Some(cfg) = data.get("sessionConfig").and_then(SessionConfig::from_json) {
                            self.dune.session_config = Some(cfg);
                        }
                        if let Some(cmds) = data.get("slashCommands").and_then(Json::as_array) {
                            self.dune.slash_commands = cmds
                                .iter()
                                .filter_map(SlashCommandItem::from_json)
                                .collect();
                        }
                        self.dune.usage = None;
                        self.dune.keepalive_status = None;
                        if let Some(session) = data.get("session").and_then(Session::from_json) {
                            self.dune.use_session(session);
                            if then_send {
                                self.dune_finish_send_with_session();
                            }
                        } else {
                            self.dune.sending = false;
                            self.dune.busy = false;
                            self.dune.error = "Dune returned an invalid session.".to_owned();
                        }
                    }
                    Err(err) => {
                        self.dune.sending = false;
                        self.dune.busy = false;
                        self.dune.error = cap_tail(&err, 500);
                    }
                }
            }
            PendingRpc::CreateSessionAndSetOption { kind, value } => {
                self.dune.loading = false;
                match result {
                    Ok(data) => {
                        if let Some(cfg) = data.get("sessionConfig").and_then(SessionConfig::from_json) {
                            self.dune.session_config = Some(cfg);
                        }
                        if let Some(cmds) = data.get("slashCommands").and_then(Json::as_array) {
                            self.dune.slash_commands = cmds
                                .iter()
                                .filter_map(SlashCommandItem::from_json)
                                .collect();
                        }
                        self.dune.usage = None;
                        self.dune.keepalive_status = None;
                        if let Some(session) = data.get("session").and_then(Session::from_json) {
                            self.dune.use_session(session);
                            self.dune_set_option(&kind, &value);
                        } else {
                            self.dune.error = "Dune returned an invalid session.".to_owned();
                        }
                    }
                    Err(err) => {
                        self.dune.error = cap_tail(&err, 500);
                    }
                }
            }
            PendingRpc::SendPrompt { submitted_draft } => {
                self.dune.sending = false;
                match result {
                    Ok(data) => {
                        let ok = winc_dune::protocol::bool_or(&data, "ok", true);
                        if !ok {
                            self.dune.busy = false;
                            self.dune.error = "Dune did not accept the prompt.".to_owned();
                            return;
                        }
                        if self.dune.draft.trim() == submitted_draft {
                            self.dune.draft.clear();
                            self.dune.draft_cursor = 0;
                            self.dune.draft_anchor = 0;
                            self.dune.images.clear();
                            self.dune.expanded_images.clear();
                            self.dune.slash_popup = SlashPopup::default();
                        }
                        self.dune.review_comments.clear();
                        self.dune.history_refs.clear();
                        if self.dune.view == DuneView::Review {
                            self.dune.view = DuneView::Chat;
                        }
                        self.dune.scroll_from_bottom = 0.0;
                    }
                    Err(err) => {
                        self.dune.busy = false;
                        self.dune.queue_paused = true;
                        self.dune.error = cap_tail(&err, 500);
                    }
                }
            }
            PendingRpc::CancelPrompt => {
                if let Err(err) = result {
                    self.dune.error = cap_tail(&err, 500);
                }
            }
            PendingRpc::SyncSessions => {
                self.dune.loading = false;
                match result {
                    Ok(data) => {
                        if let Some(arr) = data.get("sessions").and_then(Json::as_array) {
                            self.dune.sessions =
                                arr.iter().filter_map(Session::from_json).collect();
                        }
                    }
                    Err(err) => self.dune.error = cap_tail(&err, 500),
                }
            }
            PendingRpc::DeleteSession { session_id } => match result {
                Ok(data) => {
                    if let Some(arr) = data.get("sessions").and_then(Json::as_array) {
                        self.dune.sessions = arr.iter().filter_map(Session::from_json).collect();
                    } else {
                        self.dune.sessions.retain(|s| s.id != session_id);
                    }
                    if self.dune.session_id.as_deref() == Some(session_id.as_str()) {
                        self.dune.session_id = None;
                        self.dune.turns.clear();
                        self.dune.usage = None;
                        self.dune.keepalive_status = None;
                        self.dune.subscribe();
                    }
                }
                Err(err) => self.dune.error = cap_tail(&err, 500),
            },
            PendingRpc::ListAll { reference } => match result {
                Ok(data) => {
                    let list: Vec<HistorySessionSummary> = data
                        .get("sessions")
                        .and_then(Json::as_array)
                        .map(|arr| {
                            arr.iter()
                                .take(100)
                                .filter_map(HistorySessionSummary::from_json)
                                .collect()
                        })
                        .unwrap_or_default();
                    if list.is_empty() {
                        self.dune.error = "No historical sessions.".to_owned();
                        return;
                    }
                    let items = list
                        .into_iter()
                        .map(|s| {
                            let detail = format!("{} · {} turns", s.agent_id.as_str(), s.turn_count);
                            let action = if reference {
                                DuneAction::AddHistoryRef(HistorySessionRef {
                                    session_id: s.session_id,
                                    agent_id: s.agent_id,
                                    title: s.title.clone(),
                                })
                            } else if s.agent_id == self.dune.agent {
                                DuneAction::SelectSession(s.session_id)
                            } else {
                                DuneAction::OpenSessionOnAgent {
                                    agent: s.agent_id,
                                    session_id: s.session_id,
                                }
                            };
                            DuneMenuItem {
                                label: cap_tail(&s.title, 80),
                                detail: Some(detail),
                                action: Some(action),
                            }
                        })
                        .collect();
                    self.dune.menu = Some(DuneMenu {
                        title: if reference {
                            "Reference history".to_owned()
                        } else {
                            "Open session history".to_owned()
                        },
                        items,
                        selected: 0,
                        filter: String::new(),
                    });
                }
                Err(err) => self.dune.error = cap_tail(&err, 500),
            },
            PendingRpc::SetOption => {
                self.dune.loading = false;
                match result {
                    Ok(data) => {
                        if let Some(cfg) = data.get("sessionConfig").and_then(SessionConfig::from_json) {
                            self.dune.session_config = Some(cfg);
                        }
                        self.dune.quota = None;
                    }
                    Err(err) => self.dune.error = cap_tail(&err, 500),
                }
            }
            PendingRpc::RefreshQuota { reopen_usage } => {
                match result {
                    Ok(data) => {
                        self.dune.quota = data.get("quota").and_then(UsageQuota::from_json);
                        if reopen_usage {
                            self.dune_open_usage_menu();
                        }
                    }
                    Err(err) => self.dune.error = cap_tail(&err, 500),
                }
            }
            PendingRpc::ToggleKeepalive => match result {
                Ok(data) => {
                    self.dune.keepalive_paused =
                        winc_dune::protocol::bool_or(&data, "paused", !self.dune.keepalive_paused);
                }
                Err(err) => self.dune.error = cap_tail(&err, 500),
            },
            PendingRpc::RefreshApprovals => match result {
                Ok(data) => {
                    let cwd = self.dune.cwd.clone().unwrap_or_default();
                    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_owned();
                    let target = norm(&cwd);
                    self.dune.approvals = data
                        .get("approvals")
                        .and_then(Json::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(PersonalApprovalItem::from_json)
                                .filter(|item| {
                                    item.kind == "project_session_dispatch"
                                        && item
                                            .workspace_cwd
                                            .as_deref()
                                            .is_some_and(|w| norm(w) == target)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.dune.approvals_loaded = true;
                    self.dune.view = DuneView::Approvals;
                }
                Err(err) => self.dune.error = cap_tail(&err, 500),
            },
            PendingRpc::DecideApproval { id } => match result {
                Ok(data) => {
                    if let Some(warn) = winc_dune::protocol::str_opt(&data, "conflictWarning") {
                        self.dune.error = cap_tail(&warn, 500);
                    }
                    if let Some(updated) = data
                        .get("approval")
                        .and_then(PersonalApprovalItem::from_json)
                    {
                        for item in &mut self.dune.approvals {
                            if item.id == id {
                                *item = updated.clone();
                            }
                        }
                    }
                }
                Err(err) => self.dune.error = cap_tail(&err, 500),
            },
            PendingRpc::GetSlashCommands { open_menu } => match result {
                Ok(data) => {
                    if let Some(arr) = data.get("commands").and_then(Json::as_array) {
                        self.dune.slash_commands = arr
                            .iter()
                            .filter_map(SlashCommandItem::from_json)
                            .collect();
                    }
                    self.dune_update_slash_popup();
                    if open_menu {
                        self.dune_open_slash_menu_from_cache();
                    }
                }
                Err(err) => self.dune.error = cap_tail(&err, 500),
            },
        }
    }

    fn dune_handle_event(&mut self, workspace_key: String, agent_id: AgentId, event: DaemonEvent) {
        if self.dune.workspace_key.as_deref() != Some(workspace_key.as_str())
            || agent_id != self.dune.agent
        {
            return;
        }
        match event {
            DaemonEvent::SessionsUpdated(sessions) => {
                if let Some(id) = self.dune.session_id.as_deref()
                    && let Some(active) = sessions.iter().find(|s| s.id == id)
                {
                    self.dune.turns = active.turns.clone();
                    self.dune.busy =
                        self.dune.sending || self.dune.turns.iter().any(|t| t.is_streaming);
                }
                self.dune.sessions = sessions;
                if !self.dune.busy
                    && !self.dune.sending
                    && !self.dune.queue.is_empty()
                    && !self.dune.queue_paused
                {
                    self.dune_send_queued();
                }
            }
            DaemonEvent::ConnectionState { state, error } => {
                self.dune.backend_state = state;
                if let Some(err) = error {
                    self.dune.error = cap_tail(&err, 500);
                }
            }
            DaemonEvent::AvailableCommands(items) => {
                self.dune.slash_commands = items;
                self.dune_update_slash_popup();
            }
            DaemonEvent::SessionConfig { session_id, config } => {
                if session_id.is_none() || session_id == self.dune.session_id {
                    self.dune.session_config = Some(config);
                }
            }
            DaemonEvent::QuotaUpdated(quotas) => {
                if let Some(cur) = self.dune.quota.as_ref().and_then(|q| q.group_name.clone())
                    && let Some(matched) = quotas.iter().find(|q| q.group_name.as_deref() == Some(&cur))
                {
                    self.dune.quota = Some(matched.clone());
                } else if let Some(first) = quotas.into_iter().next() {
                    self.dune.quota = Some(first);
                }
            }
            DaemonEvent::UsageUpdate { session_id, usage }
                if self.dune.session_id.as_deref() == Some(session_id.as_str()) =>
            {
                self.dune.usage = Some(usage);
            }
            DaemonEvent::KeepaliveStatus { session_id, status }
                if self.dune.session_id.as_deref() == Some(session_id.as_str()) =>
            {
                self.dune.keepalive_status = Some(status);
            }
            DaemonEvent::KeepaliveCapped { session_id }
                if self.dune.session_id.as_deref() == Some(session_id.as_str()) =>
            {
                self.dune.error = "Keep-alive reached its limit.".to_owned();
            }
            DaemonEvent::UserTurnAppended {
                session_id,
                prompt,
                timestamp,
            } if self.dune.session_id.as_deref() == Some(session_id.as_str()) => {
                let images_pending = prompt.contains("[#image");
                self.dune.turns.push(Turn {
                    id: self.dune.next_uid("user"),
                    role: TurnRole::User,
                    text: prompt,
                    thought: String::new(),
                    tool_calls: Vec::new(),
                    images: Vec::new(),
                    images_pending,
                    is_streaming: false,
                    stop_reason: None,
                    error: None,
                    created_at: timestamp,
                });
                self.dune.busy = true;
            }
            DaemonEvent::AgentMessageChunk { session_id, text }
                if self.dune.session_id.as_deref() == Some(session_id.as_str()) =>
            {
                let turn = self.ensure_streaming_turn();
                turn.text.push_str(&text);
                if turn.text.len() > 250_000 {
                    turn.text = cap_tail(&turn.text, 250_000);
                }
                self.dune.busy = true;
            }
            DaemonEvent::AgentThoughtChunk { session_id, text }
                if self.dune.session_id.as_deref() == Some(session_id.as_str()) =>
            {
                let turn = self.ensure_streaming_turn();
                turn.thought.push_str(&text);
                if turn.thought.len() > 100_000 {
                    turn.thought = cap_tail(&turn.thought, 100_000);
                }
                self.dune.busy = true;
            }
            DaemonEvent::ToolCall { session_id, raw }
                if self.dune.session_id.as_deref() == Some(session_id.as_str()) =>
            {
                let turn = self.ensure_streaming_turn();
                let id = winc_dune::protocol::str_opt(&raw, "toolCallId");
                if let Some(existing_idx) = id
                    .as_deref()
                    .and_then(|tid| turn.tool_calls.iter().position(|t| t.tool_call_id == tid))
                {
                    if let Some(merged) =
                        ToolCall::merge_json(Some(&turn.tool_calls[existing_idx]), &raw)
                    {
                        turn.tool_calls[existing_idx] = merged;
                    }
                } else if let Some(merged) = ToolCall::merge_json(None, &raw) {
                    turn.tool_calls.push(merged);
                }
                self.dune.busy = true;
            }
            DaemonEvent::TurnFinished {
                session_id,
                stop_reason,
            } if self.dune.session_id.as_deref() == Some(session_id.as_str()) => {
                self.dune.busy = false;
                if let Some(last) = self.dune.turns.last_mut()
                    && last.role == TurnRole::Assistant
                {
                    last.is_streaming = false;
                    if !stop_reason.is_empty() {
                        last.stop_reason = Some(stop_reason);
                    }
                }
                if !self.dune.queue.is_empty() && !self.dune.queue_paused {
                    self.dune_send_queued();
                }
            }
            DaemonEvent::Error {
                session_id,
                message,
            } if session_id.is_none() || session_id == self.dune.session_id => {
                self.dune.busy = false;
                self.dune.queue_paused = true;
                if let Some(last) = self.dune.turns.last_mut()
                    && last.role == TurnRole::Assistant
                {
                    last.is_streaming = false;
                }
                self.dune.error = cap_tail(&message, 500);
            }
            _ => {}
        }
    }

    fn ensure_streaming_turn(&mut self) -> &mut Turn {
        let need_new = self
            .dune
            .turns
            .last()
            .is_none_or(|t| t.role != TurnRole::Assistant || !t.is_streaming);
        if need_new {
            let id = self.dune.next_uid("asst");
            self.dune.turns.push(Turn {
                id,
                role: TurnRole::Assistant,
                text: String::new(),
                thought: String::new(),
                tool_calls: Vec::new(),
                images: Vec::new(),
                images_pending: false,
                is_streaming: true,
                stop_reason: None,
                error: None,
                created_at: 0,
            });
        }
        self.dune.turns.last_mut().expect("streaming turn pushed")
    }
}

impl DuneState {
    pub(crate) fn use_session(&mut self, session: Session) {
        let id = session.id.clone();
        self.sessions.retain(|s| s.id != id);
        self.turns = session.turns.clone();
        self.sessions.insert(0, session);
        self.session_id = Some(id);
        self.scroll_from_bottom = 0.0;
        if !self.queue.is_empty() {
            self.queue_paused = true;
        }
        self.subscribe();
    }
}
