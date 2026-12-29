//! Dune Chat 面板的 RPC 操作、菜单构建与动作分发。

use std::path::PathBuf;

use winc_core::Lines;

use winc_config::Json;
use winc_dune::attachments::{
    InspectedAttachment, append_reference, attach_image, format_path, inspect_attachment,
    make_prompt_json, remove_reference,
};
use winc_dune::format::{
    MAX_REVIEWS, ReviewAnchor, ReviewComment, ReviewSide, cap_tail, compact_usage, project_path,
    review_text,
};
use winc_dune::protocol::{AgentId, HistorySessionRef, SlashItemKind};
use winc_dune::slash::{
    apply_slash_insertion, builtin_slash_commands, format_referenced_skills_block, skill_context,
};

use super::super::{App, Focus};
use super::{
    DuneAction, DuneConnStatus, DuneMenu, DuneMenuItem, DuneView, PendingRpc, QueuedPrompt,
    ReviewDraftState,
};

impl App {
    /// 构建含 cwd 与 agentId 的通用 RPC 参数对象。
    fn dune_base_params(&self, extra: Vec<(&str, Json)>) -> Json {
        let mut items: Vec<(String, Json)> = Vec::with_capacity(extra.len() + 2);
        if let Some(cwd) = &self.dune.cwd {
            items.push(("cwd".to_owned(), Json::String(cwd.clone())));
        }
        items.push((
            "agentId".to_owned(),
            Json::String(self.dune.agent.as_str().to_owned()),
        ));
        for (k, v) in extra {
            items.push((k.to_owned(), v));
        }
        Json::object(items)
    }

    pub(crate) fn dune_load_session(&mut self, id: &str) {
        if id.is_empty() || self.dune.loading || self.dune.busy || self.dune.sending {
            return;
        }
        self.dune.loading = true;
        self.dune.error.clear();
        let params = self.dune_base_params(vec![("sessionId", Json::String(id.to_owned()))]);
        if !self.dune_send_rpc("sessions/load", params, PendingRpc::LoadSession) {
            self.dune.loading = false;
        }
    }

    pub(crate) fn dune_new_session(&mut self) {
        if self.dune.loading || self.dune.busy || self.dune.sending {
            return;
        }
        self.dune.loading = true;
        self.dune.error.clear();
        let params = self.dune_base_params(Vec::new());
        if !self.dune_send_rpc(
            "sessions/create",
            params,
            PendingRpc::CreateSession { then_send: false },
        ) {
            self.dune.loading = false;
        }
    }

    pub(crate) fn dune_sync_sessions(&mut self) {
        if self.dune.loading || self.dune.busy || self.dune.sending {
            return;
        }
        self.dune.loading = true;
        let params = self.dune_base_params(Vec::new());
        if !self.dune_send_rpc("sessions/sync", params, PendingRpc::SyncSessions) {
            self.dune.loading = false;
        }
    }

    pub(crate) fn dune_set_option(&mut self, kind: &str, value: &str) {
        if value.is_empty() || self.dune.loading || self.dune.busy || self.dune.sending {
            return;
        }
        let Some(session_id) = self.dune.session_id.clone() else {
            self.dune.loading = true;
            self.dune.error.clear();
            let params = self.dune_base_params(Vec::new());
            if !self.dune_send_rpc(
                "sessions/create",
                params,
                PendingRpc::CreateSessionAndSetOption {
                    kind: kind.to_owned(),
                    value: value.to_owned(),
                },
            ) {
                self.dune.loading = false;
            }
            return;
        };
        let config_id = match (kind, self.dune.session_config.as_ref()) {
            ("model", Some(cfg)) => cfg.model_config_id.clone(),
            ("effort", Some(cfg)) => cfg.effort_config_id.clone(),
            _ => None,
        };
        let Some(config_id) = config_id else {
            self.dune.error = "The agent did not advertise this configuration option.".to_owned();
            return;
        };
        self.dune.loading = true;
        self.dune.error.clear();
        let params = self.dune_base_params(vec![
            ("sessionId", Json::String(session_id)),
            ("configId", Json::String(config_id)),
            ("value", Json::String(value.to_owned())),
        ]);
        if !self.dune_send_rpc("config/setOption", params, PendingRpc::SetOption) {
            self.dune.loading = false;
        }
    }

    /// 构造 `(prompt_json, display_prompt, skill_refs, history_refs)`。
    fn dune_prepare_prompt(
        &self,
        raw: &str,
    ) -> (
        Json,
        String,
        Vec<winc_dune::protocol::TurnSkillRef>,
        Vec<HistorySessionRef>,
    ) {
        let review = review_text(&self.dune.review_comments);
        let display_prompt = match (review.is_empty(), raw.is_empty()) {
            (true, _) => raw.to_owned(),
            (false, true) => review,
            (false, false) => format!("{review}\n\n{raw}"),
        };
        let skill_refs = if self.dune.agent == AgentId::Agy {
            skill_context(raw, &self.dune.slash_commands)
        } else {
            Vec::new()
        };
        let skills_block = format_referenced_skills_block(&skill_refs);
        let full_text = if skills_block.is_empty() {
            display_prompt.clone()
        } else {
            format!("{display_prompt}\n\n{skills_block}")
        };
        let prompt_json = make_prompt_json(raw, &self.dune.images, &full_text);
        let history_refs = self.dune.history_refs.clone();
        (prompt_json, display_prompt, skill_refs, history_refs)
    }

    pub(crate) fn dune_send(&mut self) {
        if self.dune.loading
            || self.dune.sending
            || self.dune.conn_status != DuneConnStatus::Connected
        {
            return;
        }
        if self.dune.review_draft.is_some() {
            self.dune.error = "Save or cancel the review comment before sending.".to_owned();
            return;
        }
        let trimmed = self.dune.draft.trim().to_owned();
        if trimmed == "/new" && self.dune.review_comments.is_empty() && !self.dune.busy {
            self.dune.draft.clear();
            self.dune.draft_cursor = 0;
            self.dune.draft_anchor = 0;
            self.dune.slash_popup.open = false;
            self.dune_new_session();
            return;
        }
        let prompt = if !trimmed.is_empty() {
            trimmed
        } else if !self.dune.review_comments.is_empty() {
            "Please address these review comments.".to_owned()
        } else {
            return;
        };

        if self.dune.busy {
            self.dune_queue_prompt(&prompt);
            return;
        }

        self.dune.busy = true;
        self.dune.sending = true;
        self.dune.error.clear();
        self.dune.slash_popup.open = false;
        if self.dune.session_id.is_none() {
            let params = self.dune_base_params(Vec::new());
            if !self.dune_send_rpc(
                "sessions/create",
                params,
                PendingRpc::CreateSession { then_send: true },
            ) {
                self.dune.busy = false;
                self.dune.sending = false;
            }
            return;
        }
        self.dune_finish_send_with_session();
    }

    pub(crate) fn dune_finish_send_with_session(&mut self) {
        let Some(session_id) = self.dune.session_id.clone() else {
            self.dune.busy = false;
            self.dune.sending = false;
            return;
        };
        let trimmed = self.dune.draft.trim().to_owned();
        let prompt = if !trimmed.is_empty() {
            trimmed
        } else {
            "Please address these review comments.".to_owned()
        };
        let (prompt_json, display_prompt, skill_refs, history_refs) =
            self.dune_prepare_prompt(&prompt);
        let mut extra = vec![
            ("sessionId", Json::String(session_id)),
            ("prompt", prompt_json),
            ("displayPrompt", Json::String(display_prompt)),
        ];
        if !skill_refs.is_empty() {
            extra.push((
                "skillRefs",
                Json::Array(
                    skill_refs
                        .into_iter()
                        .map(|s| {
                            Json::object([
                                ("name", Json::String(s.name)),
                                ("filePath", Json::String(s.file_path)),
                            ])
                        })
                        .collect(),
                ),
            ));
        }
        if !history_refs.is_empty() {
            extra.push((
                "historyRefs",
                Json::Array(history_refs.iter().map(HistorySessionRef::to_json).collect()),
            ));
        }
        let params = self.dune_base_params(extra);
        if !self.dune_send_rpc(
            "prompt/send",
            params,
            PendingRpc::SendPrompt {
                submitted_draft: prompt,
            },
        ) {
            self.dune.busy = false;
            self.dune.sending = false;
        }
    }

    fn dune_queue_prompt(&mut self, text: &str) {
        let (Some(session_id), Some(cwd)) = (self.dune.session_id.clone(), self.dune.cwd.clone())
        else {
            return;
        };
        if self.dune.queue.len() >= 10 {
            return;
        }
        let (prompt_json, display_prompt, skill_refs, history_refs) =
            self.dune_prepare_prompt(text);
        let id = self.dune.next_uid("q");
        self.dune.queue.push(QueuedPrompt {
            id,
            session_id,
            agent: self.dune.agent,
            workspace: cwd,
            display_prompt,
            prompt_json,
            skill_refs,
            history_refs,
        });
        self.dune.draft.clear();
        self.dune.draft_cursor = 0;
        self.dune.draft_anchor = 0;
        self.dune.images.clear();
        self.dune.review_comments.clear();
        self.dune.history_refs.clear();
        self.dune.slash_popup.open = false;
    }

    pub(crate) fn dune_send_queued(&mut self) {
        if self.dune.busy
            || self.dune.sending
            || self.dune.loading
            || self.dune.conn_status != DuneConnStatus::Connected
        {
            return;
        }
        let Some(first) = self.dune.queue.first().cloned() else {
            return;
        };
        if self.dune.session_id.as_deref() != Some(first.session_id.as_str())
            || self.dune.agent != first.agent
            || self.dune.cwd.as_deref() != Some(first.workspace.as_str())
        {
            self.dune.queue_paused = true;
            self.dune.error =
                "Queued prompts belong to another session. Switch back or remove them.".to_owned();
            return;
        }
        self.dune.queue.remove(0);
        self.dune.queue_paused = false;
        self.dune.busy = true;
        self.dune.sending = true;
        let mut extra = vec![
            ("sessionId", Json::String(first.session_id)),
            ("prompt", first.prompt_json),
            ("displayPrompt", Json::String(first.display_prompt)),
        ];
        if !first.skill_refs.is_empty() {
            extra.push((
                "skillRefs",
                Json::Array(
                    first
                        .skill_refs
                        .into_iter()
                        .map(|s| {
                            Json::object([
                                ("name", Json::String(s.name)),
                                ("filePath", Json::String(s.file_path)),
                            ])
                        })
                        .collect(),
                ),
            ));
        }
        if !first.history_refs.is_empty() {
            extra.push((
                "historyRefs",
                Json::Array(first.history_refs.iter().map(HistorySessionRef::to_json).collect()),
            ));
        }
        let params = self.dune_base_params(extra);
        if !self.dune_send_rpc(
            "prompt/send",
            params,
            PendingRpc::SendPrompt {
                submitted_draft: String::new(),
            },
        ) {
            self.dune.busy = false;
            self.dune.sending = false;
            self.dune.queue_paused = true;
        }
    }

    pub(crate) fn dune_cancel(&mut self) {
        if !self.dune.busy || self.dune.loading {
            return;
        }
        let Some(session_id) = self.dune.session_id.clone() else {
            return;
        };
        if !self.dune.queue.is_empty() {
            self.dune.queue_paused = true;
        }
        let params = self.dune_base_params(vec![("sessionId", Json::String(session_id))]);
        self.dune_send_rpc("prompt/cancel", params, PendingRpc::CancelPrompt);
    }

    pub(crate) fn dune_refresh_quota(&mut self, reopen_usage: bool) {
        let Some(cwd) = self.dune.cwd.clone() else {
            return;
        };
        let mut items = vec![
            ("cwd", Json::String(cwd)),
            ("force", Json::Bool(true)),
        ];
        if let Some(model_id) = self
            .dune
            .session_config
            .as_ref()
            .and_then(|c| c.model_id.clone())
        {
            items.push(("modelId", Json::String(model_id)));
        }
        self.dune_send_rpc(
            "quota/get",
            Json::object(items),
            PendingRpc::RefreshQuota { reopen_usage },
        );
    }

    pub(crate) fn dune_toggle_keepalive(&mut self) {
        let Some(cwd) = self.dune.cwd.clone() else {
            return;
        };
        let params = Json::object([
            ("cwd", Json::String(cwd)),
            ("paused", Json::Bool(!self.dune.keepalive_paused)),
        ]);
        self.dune_send_rpc("keepalive/togglePause", params, PendingRpc::ToggleKeepalive);
    }

    pub(crate) fn dune_refresh_approvals(&mut self) {
        self.dune_send_rpc(
            "personalAgent/get",
            Json::object(Vec::<(&str, Json)>::new()),
            PendingRpc::RefreshApprovals,
        );
    }

    pub(crate) fn dune_add_review_from_editor(&mut self) {
        let Some(doc) = self.editor.active() else {
            self.dune.error = "Select a local editor file first.".to_owned();
            return;
        };
        let Some(path) = doc.path.as_ref().filter(|p| p.is_absolute()) else {
            self.dune.error = "Select a saved local editor file first.".to_owned();
            return;
        };
        let path_str = path.to_string_lossy().into_owned();
        let checked = match project_path(self.dune.cwd.as_deref(), &path_str) {
            Ok(p) => p,
            Err(err) => {
                self.dune.error = err;
                return;
            }
        };
        if self.dune.review_comments.len() >= MAX_REVIEWS {
            self.dune.error = "Send or remove existing review comments first.".to_owned();
            return;
        }
        let text = doc.text();
        let (start_row, _) = text.pos_to_line_col(doc.selection.from());
        let (end_row, end_col) = text.pos_to_line_col(doc.selection.to());
        let start_line = start_row + 1;
        let mut end_line = end_row + 1;
        if end_line > start_line && end_col == 0 {
            end_line -= 1;
        }
        let max_line = start_line.saturating_add(99).min(end_line);
        let mut lines = Vec::new();
        for l in start_line..=max_line {
            let line = text.line_content(l - 1).slice().to_string();
            lines.push(line.trim_end_matches(['\r', '\n']).to_owned());
        }
        let snippet = cap_tail(&lines.join("\n"), 10_000);
        let id = self.dune.next_uid("rev");
        self.dune.review_draft = Some(ReviewDraftState {
            comment: ReviewComment {
                id,
                path: checked,
                start_line,
                end_line,
                code_snippet: snippet,
                comment: String::new(),
                anchor: Some(ReviewAnchor {
                    document: doc.id.0,
                    revision: doc.revision,
                    side_revision: 0,
                    side: ReviewSide::Editor,
                    line: start_line,
                }),
            },
            editing: false,
            cursor: 0,
            anchor: 0,
        });
        self.dune.view = DuneView::Review;
        self.dune.error.clear();
        self.set_focus(Focus::DuneReviewDraft);
    }

    pub(crate) fn dune_save_review_draft(&mut self) {
        let Some(draft) = self.dune.review_draft.take() else {
            return;
        };
        let trimmed = draft.comment.comment.trim().to_owned();
        if trimmed.is_empty() {
            self.dune.review_draft = Some(draft);
            self.dune.error = "Enter a comment before saving.".to_owned();
            return;
        }
        let mut saved = draft.comment;
        saved.comment = cap_tail(&trimmed, 2_000);
        if draft.editing {
            if let Some(slot) = self
                .dune
                .review_comments
                .iter_mut()
                .find(|c| c.id == saved.id)
            {
                *slot = saved;
            }
        } else if self.dune.review_comments.len() < MAX_REVIEWS {
            self.dune.review_comments.push(saved);
        }
        self.dune.error.clear();
        self.set_focus(Focus::DuneComposer);
    }

    pub(crate) fn dune_attach_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths.into_iter().take(16) {
            let p_str = path.to_string_lossy().into_owned();
            match inspect_attachment(&p_str) {
                Ok(InspectedAttachment::Image {
                    mime,
                    data,
                    name,
                    size,
                }) => {
                    match attach_image(&self.dune.images, &self.dune.draft, mime, data, name, size) {
                        Ok(att) => {
                            let new_draft = append_reference(&self.dune.draft, &att.token);
                            self.dune.draft_cursor = new_draft.len();
                            self.dune.draft_anchor = new_draft.len();
                            self.dune.draft = new_draft;
                            self.dune.images.push(att);
                        }
                        Err(err) => self.dune.error = err,
                    }
                }
                Ok(InspectedAttachment::Path(p)) => {
                    let formatted = format_path(&p);
                    let new_draft = append_reference(&self.dune.draft, &formatted);
                    self.dune.draft_cursor = new_draft.len();
                    self.dune.draft_anchor = new_draft.len();
                    self.dune.draft = new_draft;
                }
                Err(err) => self.dune.error = err,
            }
        }
        self.dune_update_slash_popup();
    }

    pub(crate) fn dune_toggle_session_picker(&mut self) {
        if self.dune.session_picker.open {
            self.dune.session_picker.open = false;
            return;
        }
        self.dune.menu = None;
        self.dune.model_picker.open = false;
        self.dune.slash_popup.open = false;
        self.dune.session_picker.open = true;
        self.dune.session_picker.filter.clear();
        let current_idx = self
            .dune
            .session_id
            .as_deref()
            .and_then(|sid| self.dune.sessions.iter().position(|s| s.id == sid))
            .unwrap_or(0);
        self.dune.session_picker.selected = current_idx;
        self.dune.session_picker.scroll_offset =
            current_idx.saturating_sub(super::SESSION_PICKER_VISIBLE_MAX / 2);
        self.set_focus(Focus::DuneComposer);
    }

    pub(crate) fn dune_toggle_model_picker(&mut self) {
        if self.dune.model_picker.open {
            self.dune.model_picker.open = false;
            return;
        }
        self.dune.menu = None;
        self.dune.session_picker.open = false;
        self.dune.slash_popup.open = false;
        self.dune.model_picker.open = true;
        self.dune.model_picker.filter.clear();
        let current_idx = self
            .dune
            .session_config
            .as_ref()
            .and_then(|cfg| {
                let cur = cfg.model_id.as_deref()?;
                cfg.available_models.iter().position(|m| m.value == cur)
            })
            .unwrap_or(0);
        self.dune.model_picker.selected = current_idx;
        self.dune.model_picker.scroll_offset =
            current_idx.saturating_sub(super::MODEL_PICKER_VISIBLE_MAX / 2);
        self.set_focus(Focus::DuneComposer);
    }

    pub(crate) fn dune_open_more_menu(&mut self) {
        let idle = !self.dune.busy && !self.dune.sending && !self.dune.loading;
        let mut items = Vec::new();
        let sep = || DuneMenuItem {
            label: "---".to_owned(),
            detail: None,
            action: None,
        };
        if idle {
            items.push(DuneMenuItem {
                label: "Search all history…".to_owned(),
                detail: None,
                action: Some(DuneAction::OpenHistory { reference: false }),
            });
            items.push(DuneMenuItem {
                label: "Sync sessions".to_owned(),
                detail: None,
                action: Some(DuneAction::SyncSessions),
            });
            items.push(sep());
            items.push(DuneMenuItem {
                label: "Commands & skills".to_owned(),
                detail: None,
                action: Some(DuneAction::OpenSlashMenu),
            });
            items.push(DuneMenuItem {
                label: "Review editor selection".to_owned(),
                detail: None,
                action: Some(DuneAction::ReviewAddSelection),
            });
            items.push(DuneMenuItem {
                label: "Reference another session…".to_owned(),
                detail: None,
                action: Some(DuneAction::OpenHistory { reference: true }),
            });
            items.push(sep());
        }
        items.push(DuneMenuItem {
            label: "Usage & keep-alive".to_owned(),
            detail: None,
            action: Some(DuneAction::OpenUsageMenu),
        });
        items.push(DuneMenuItem {
            label: "Project approvals".to_owned(),
            detail: None,
            action: Some(DuneAction::RefreshApprovals),
        });
        if idle {
            items.push(DuneMenuItem {
                label: "Reconnect".to_owned(),
                detail: None,
                action: Some(DuneAction::Retry),
            });
            if self.dune.session_id.is_some() {
                items.push(sep());
                items.push(DuneMenuItem {
                    label: "Delete current session…".to_owned(),
                    detail: None,
                    action: Some(DuneAction::DeleteCurrentSession),
                });
            }
        }
        self.dune.menu = Some(DuneMenu {
            title: String::new(),
            items,
            selected: 0,
            filter: String::new(),
        });
    }

    pub(crate) fn dune_open_usage_menu(&mut self) {
        let mut items = Vec::new();
        let lines = compact_usage(self.dune.usage.as_ref());
        if lines.is_empty() {
            items.push(DuneMenuItem {
                label: "No usage reported yet".to_owned(),
                detail: None,
                action: None,
            });
        } else {
            for line in lines {
                items.push(DuneMenuItem {
                    label: line,
                    detail: None,
                    action: None,
                });
            }
        }
        if let Some(q) = &self.dune.quota {
            for w in &q.windows {
                let reset = w
                    .resets_at
                    .as_deref()
                    .map(|r| format!(" · {r}"))
                    .unwrap_or_default();
                items.push(DuneMenuItem {
                    label: w.label.clone(),
                    detail: Some(format!("{}% used{reset}", w.used_percent)),
                    action: None,
                });
            }
            if let Some(err) = &q.error {
                items.push(DuneMenuItem {
                    label: err.clone(),
                    detail: None,
                    action: None,
                });
            }
        }
        items.push(DuneMenuItem {
            label: "Refresh quota".to_owned(),
            detail: None,
            action: Some(DuneAction::RefreshQuota { reopen_usage: true }),
        });
        let ka_detail = self.dune.keepalive_status.as_ref().map(|k| {
            format!(
                "{} pings · {}",
                k.count,
                if k.enabled { "enabled" } else { "off" }
            )
        });
        items.push(DuneMenuItem {
            label: if self.dune.keepalive_paused {
                "Resume keep-alive".to_owned()
            } else {
                "Pause keep-alive".to_owned()
            },
            detail: ka_detail,
            action: Some(DuneAction::ToggleKeepalive),
        });
        self.dune.menu = Some(DuneMenu {
            title: "Usage and quota".to_owned(),
            items,
            selected: 0,
            filter: String::new(),
        });
    }

    pub(crate) fn dune_open_queue_menu(&mut self) {
        let mut items = Vec::new();
        if self.dune.queue_paused && !self.dune.busy {
            items.push(DuneMenuItem {
                label: "Send next queued prompt".to_owned(),
                detail: None,
                action: Some(DuneAction::ResumeQueue),
            });
        }
        for q in &self.dune.queue {
            items.push(DuneMenuItem {
                label: cap_tail(&q.display_prompt, 80),
                detail: Some("Remove from queue".to_owned()),
                action: Some(DuneAction::RemoveQueued(q.id.clone())),
            });
        }
        self.dune.menu = Some(DuneMenu {
            title: "Queued prompts".to_owned(),
            items,
            selected: 0,
            filter: String::new(),
        });
    }

    pub(crate) fn dune_open_slash_menu_from_cache(&mut self) {
        let mut all = builtin_slash_commands();
        all.extend(self.dune.slash_commands.iter().cloned());
        if all.is_empty() {
            self.dune.error = "No slash commands advertised.".to_owned();
            return;
        }
        let items = all
            .into_iter()
            .take(120)
            .map(|item| {
                let kind_tag = if item.kind == SlashItemKind::Skill {
                    "Skill · "
                } else {
                    ""
                };
                DuneMenuItem {
                    label: format!("/{}", item.name.trim_start_matches('/')),
                    detail: Some(format!("{kind_tag}{}", item.description)),
                    action: Some(DuneAction::InsertSlash(item)),
                }
            })
            .collect();
        self.dune.menu = Some(DuneMenu {
            title: "Commands and skills".to_owned(),
            items,
            selected: 0,
            filter: String::new(),
        });
    }

    /// 执行面板动作。
    pub(crate) fn dune_dispatch_action(&mut self, action: DuneAction) {
        // 除了菜单/选择器内部交互之外，执行动作前先关闭弹出层。
        if !matches!(
            action,
            DuneAction::MenuSelect(_)
                | DuneAction::CloseMenu
                | DuneAction::ToggleSessionPicker
                | DuneAction::DeleteSessionById(_)
                | DuneAction::ToggleModelPicker
                | DuneAction::SelectModel(_)
                | DuneAction::SelectEffort(_)
                | DuneAction::SwitchAgent(_)
                | DuneAction::Noop
        ) {
            self.dune.menu = None;
            self.dune.model_picker.open = false;
            self.dune.session_picker.open = false;
        }
        match action {
            DuneAction::ClosePanel => self.close_dune_panel(),
            DuneAction::Retry => self.dune_connect(self.dune.agent, self.dune.session_id.clone()),
            DuneAction::NewSession => self.dune_new_session(),
            DuneAction::ToggleReview => {
                self.dune.view = if self.dune.view == DuneView::Review {
                    DuneView::Chat
                } else {
                    DuneView::Review
                };
            }
            DuneAction::ToggleSessionPicker => self.dune_toggle_session_picker(),
            DuneAction::DeleteSessionById(id) => {
                let params = self.dune_base_params(vec![("sessionId", Json::String(id.clone()))]);
                self.dune_send_rpc(
                    "sessions/delete",
                    params,
                    PendingRpc::DeleteSession { session_id: id },
                );
            }
            DuneAction::ReferenceSessionById(id) => {
                if let Some(s) = self.dune.sessions.iter().find(|s| s.id == id) {
                    let item = HistorySessionRef {
                        session_id: s.id.clone(),
                        title: s.title.clone(),
                        agent_id: self.dune.agent,
                    };
                    if !self
                        .dune
                        .history_refs
                        .iter()
                        .any(|r| r.session_id == item.session_id)
                    {
                        self.dune.history_refs.push(item);
                    }
                }
            }
            DuneAction::ToggleModelPicker => self.dune_toggle_model_picker(),
            DuneAction::SelectModel(val) => {
                self.dune_set_option("model", &val);
                self.dune.model_picker.open = false;
            }
            DuneAction::SelectEffort(val) => {
                self.dune_set_option("effort", &val);
            }
            DuneAction::Noop => {}
            DuneAction::OpenMoreMenu => self.dune_open_more_menu(),
            DuneAction::OpenQueueMenu => self.dune_open_queue_menu(),
            DuneAction::ResumeQueue => self.dune_send_queued(),
            DuneAction::DismissError => self.dune.error.clear(),
            DuneAction::CloseMenu => self.dune.menu = None,
            DuneAction::MenuSelect(idx) => {
                if let Some(menu) = self.dune.menu.take()
                    && let Some(item) = menu.items.get(idx)
                    && let Some(next) = item.action.clone()
                {
                    self.dune_dispatch_action(next);
                }
            }
            DuneAction::SwitchAgent(agent) => {
                if agent != self.dune.agent {
                    self.dune.model_picker.filter.clear();
                    self.dune.model_picker.selected = 0;
                    self.dune.model_picker.scroll_offset = 0;
                    self.dune_connect(agent, None);
                }
            }
            DuneAction::OpenSessionOnAgent { agent, session_id } => {
                if agent != self.dune.agent {
                    self.dune_connect(agent, Some(session_id));
                } else {
                    self.dune_load_session(&session_id);
                }
            }
            DuneAction::CopyText(text) => {
                if !text.is_empty() {
                    self.set_clipboard(text, false);
                }
            }
            DuneAction::SelectSession(id) => self.dune_load_session(&id),
            DuneAction::DeleteCurrentSession => {
                self.dune.menu = Some(DuneMenu {
                    title: "Delete this session? This cannot be undone.".to_owned(),
                    items: vec![
                        DuneMenuItem {
                            label: "Cancel".to_owned(),
                            detail: None,
                            action: Some(DuneAction::CloseMenu),
                        },
                        DuneMenuItem {
                            label: "Delete session".to_owned(),
                            detail: None,
                            action: Some(DuneAction::ConfirmDeleteSession),
                        },
                    ],
                    selected: 0,
                    filter: String::new(),
                });
            }
            DuneAction::ConfirmDeleteSession => {
                if let Some(id) = self.dune.session_id.clone() {
                    let params =
                        self.dune_base_params(vec![("sessionId", Json::String(id.clone()))]);
                    self.dune_send_rpc(
                        "sessions/delete",
                        params,
                        PendingRpc::DeleteSession { session_id: id },
                    );
                }
            }
            DuneAction::SyncSessions => self.dune_sync_sessions(),
            DuneAction::OpenHistory { reference } => {
                if let Some(cwd) = self.dune.cwd.clone() {
                    let params = Json::object([("cwd", Json::String(cwd))]);
                    self.dune_send_rpc(
                        "sessions/listAll",
                        params,
                        PendingRpc::ListAll { reference },
                    );
                }
            }
            DuneAction::RefreshQuota { reopen_usage } => self.dune_refresh_quota(reopen_usage),
            DuneAction::ToggleKeepalive => self.dune_toggle_keepalive(),
            DuneAction::OpenUsageMenu => self.dune_open_usage_menu(),
            DuneAction::OpenSlashMenu => {
                let params = self.dune_base_params(Vec::new());
                if !self.dune_send_rpc(
                    "slashCommands/get",
                    params,
                    PendingRpc::GetSlashCommands { open_menu: true },
                ) {
                    self.dune_open_slash_menu_from_cache();
                }
            }
            DuneAction::RefreshApprovals => self.dune_refresh_approvals(),
            DuneAction::HideApprovals => self.dune.view = DuneView::Chat,
            DuneAction::ConfirmApproval { id, approve } => {
                let title = self
                    .dune
                    .approvals
                    .iter()
                    .find(|a| a.id == id)
                    .map(|a| a.title.clone())
                    .unwrap_or_default();
                let verb = if approve { "Approve" } else { "Reject" };
                self.dune.menu = Some(DuneMenu {
                    title: format!("{verb} project dispatch: {}", cap_tail(&title, 60)),
                    items: vec![
                        DuneMenuItem {
                            label: "Cancel".to_owned(),
                            detail: None,
                            action: Some(DuneAction::CloseMenu),
                        },
                        DuneMenuItem {
                            label: if approve {
                                "Approve and dispatch".to_owned()
                            } else {
                                "Reject".to_owned()
                            },
                            detail: None,
                            action: Some(DuneAction::DecideApproval { id, approve }),
                        },
                    ],
                    selected: 0,
                    filter: String::new(),
                });
            }
            DuneAction::DecideApproval { id, approve } => {
                let params = Json::object([
                    ("id", Json::String(id.clone())),
                    (
                        "decision",
                        Json::String(if approve { "approve" } else { "reject" }.to_owned()),
                    ),
                    ("force", Json::Bool(false)),
                ]);
                self.dune_send_rpc(
                    "personalAgent/approvals/decide",
                    params,
                    PendingRpc::DecideApproval { id },
                );
            }
            DuneAction::Send => self.dune_send(),
            DuneAction::Stop => self.dune_cancel(),
            DuneAction::Attach => {
                // 使用 macOS / 系统文件选择框或提示用户粘贴路径。
                if let Some(doc) = self.editor.active()
                    && let Some(path) = doc.path.clone()
                {
                    self.dune_attach_paths(vec![path]);
                } else {
                    self.dune.error = "Open a local file or paste an image/file path.".to_owned();
                }
            }
            DuneAction::SlashSelect(idx) => {
                if let (Some(trigger), Some(item)) = (
                    self.dune.slash_popup.trigger.clone(),
                    self.dune.slash_popup.items.get(idx).cloned(),
                ) {
                    let (new_draft, new_caret) =
                        apply_slash_insertion(&self.dune.draft, &trigger, &item);
                    self.dune.draft = new_draft;
                    self.dune.draft_cursor = new_caret;
                    self.dune.draft_anchor = new_caret;
                    self.dune.slash_popup.open = false;
                    self.set_focus(Focus::DuneComposer);
                }
            }
            DuneAction::InsertSlash(item) => {
                let inserted = item
                    .insert_text
                    .unwrap_or_else(|| format!("/{}", item.name.trim_start_matches('/')));
                let new_draft = append_reference(&self.dune.draft, &inserted);
                self.dune.draft_cursor = new_draft.len();
                self.dune.draft_anchor = new_draft.len();
                self.dune.draft = new_draft;
                self.dune_update_slash_popup();
                self.set_focus(Focus::DuneComposer);
            }
            DuneAction::RemoveImage(token) => {
                self.dune.images.retain(|i| i.token != token);
                self.dune.draft = remove_reference(&self.dune.draft, &token);
                self.dune.draft_cursor = self.dune.draft_cursor.min(self.dune.draft.len());
                self.dune.draft_anchor = self.dune.draft_anchor.min(self.dune.draft.len());
                self.dune_update_slash_popup();
            }
            DuneAction::RemoveHistoryRef(idx) => {
                if idx < self.dune.history_refs.len() {
                    self.dune.history_refs.remove(idx);
                }
            }
            DuneAction::AddHistoryRef(r) => {
                if !self
                    .dune
                    .history_refs
                    .iter()
                    .any(|x| x.session_id == r.session_id && x.agent_id == r.agent_id)
                {
                    self.dune.history_refs.push(r);
                }
            }
            DuneAction::ToggleExpanded(id) => {
                if let Some(val) = id.strip_prefix("__set_model:") {
                    self.dune_set_option("model", val);
                } else if let Some(val) = id.strip_prefix("__set_effort:") {
                    self.dune_set_option("effort", val);
                } else if !self.dune.expanded.remove(&id) {
                    self.dune.expanded.insert(id);
                }
            }
            DuneAction::OpenDiff {
                title,
                path,
                old_text,
                new_text,
            } => {
                let label = if path.is_empty() { title } else { path };
                let lang = winc_syntax::detect(&label);
                let old_side =
                    winc_editor::diff_view::DiffSide::new("Before", &old_text, None, lang);
                let new_side =
                    winc_editor::diff_view::DiffSide::new("After", &new_text, None, lang);
                let view = winc_editor::diff_view::DiffView::new_with(
                    old_side,
                    new_side,
                    self.config.diff_indent_heuristic.unwrap_or(true),
                );
                let _ = self.show_compare(&label, view);
            }
            DuneAction::OpenFile { path, line } => {
                let p = PathBuf::from(path);
                if p.is_absolute() {
                    self.open_path(&p);
                    if let Some(l) = line
                        && let Some(doc) = self.editor.active_mut()
                    {
                        let row = l.saturating_sub(1);
                        let pos = doc.text().line_col_to_pos(row, 0);
                        doc.selection = winc_core::Selection::point(pos);
                    }
                }
            }
            DuneAction::ReviewBack => self.dune.view = DuneView::Chat,
            DuneAction::ReviewAddSelection => self.dune_add_review_from_editor(),
            DuneAction::ReviewSave => self.dune_save_review_draft(),
            DuneAction::ReviewCancel => {
                self.dune.review_draft = None;
                self.set_focus(Focus::DuneComposer);
            }
            DuneAction::ReviewSend => self.dune_send(),
            DuneAction::ReviewJump(id) => {
                if let Some(item) = self.dune.review_comments.iter().find(|c| c.id == id).cloned() {
                    let p = PathBuf::from(&item.path);
                    self.open_path(&p);
                    if let Some(doc) = self.editor.active_mut() {
                        let row = item.start_line.saturating_sub(1);
                        let pos = doc.text().line_col_to_pos(row, 0);
                        doc.selection = winc_core::Selection::point(pos);
                    }
                }
            }
            DuneAction::ReviewEdit(id) => {
                if self.dune.review_draft.is_some() {
                    return;
                }
                if let Some(item) = self.dune.review_comments.iter().find(|c| c.id == id).cloned() {
                    let cursor = item.comment.len();
                    self.dune.review_draft = Some(ReviewDraftState {
                        comment: item,
                        editing: true,
                        cursor,
                        anchor: cursor,
                    });
                    self.set_focus(Focus::DuneReviewDraft);
                }
            }
            DuneAction::ReviewRemove(id) => {
                self.dune.review_comments.retain(|c| c.id != id);
                if self
                    .dune
                    .review_draft
                    .as_ref()
                    .is_some_and(|d| d.comment.id == id)
                {
                    self.dune.review_draft = None;
                }
            }
            DuneAction::RemoveQueued(id) => {
                self.dune.queue.retain(|q| q.id != id);
            }
        }
        self.request_redraw();
    }
}
