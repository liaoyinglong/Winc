//! Dune Chat 面板的键盘输入、选区、IME 提交、图片粘贴、斜杠补全导航、点击与滚轮处理。

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};

use winc_dune::attachments::{append_reference, attach_image, base64_encode, image_mime, MAX_IMAGE_BYTES};
use winc_dune::slash::{
    apply_slash_insertion, builtin_slash_commands, detect_slash_trigger,
    filter_and_rank_slash_items,
};

use super::super::{App, Focus};
use super::{DuneAction, MODEL_PICKER_VISIBLE_MAX, SESSION_PICKER_VISIBLE_MAX, SLASH_VISIBLE_MAX};

fn clamp_boundary(s: &str, pos: usize) -> usize {
    let mut p = pos.min(s.len());
    while p > 0 && !s.is_char_boundary(p) {
        p -= 1;
    }
    p
}

fn prev_char_boundary(s: &str, pos: usize) -> usize {
    let mut p = clamp_boundary(s, pos);
    if p == 0 {
        return 0;
    }
    p -= 1;
    while p > 0 && !s.is_char_boundary(p) {
        p -= 1;
    }
    p
}

fn next_char_boundary(s: &str, pos: usize) -> usize {
    let mut p = clamp_boundary(s, pos);
    if p >= s.len() {
        return s.len();
    }
    p += 1;
    while p < s.len() && !s.is_char_boundary(p) {
        p += 1;
    }
    p
}

fn sel_range(s: &str, anchor: usize, cursor: usize) -> (usize, usize) {
    let a = clamp_boundary(s, anchor);
    let c = clamp_boundary(s, cursor);
    if a <= c { (a, c) } else { (c, a) }
}

fn delete_selection(s: &mut String, anchor: &mut usize, cursor: &mut usize) -> bool {
    let (lo, hi) = sel_range(s, *anchor, *cursor);
    if lo == hi {
        return false;
    }
    s.drain(lo..hi);
    *anchor = lo;
    *cursor = lo;
    true
}

fn delete_prev_char(s: &mut String, anchor: &mut usize, cursor: &mut usize) {
    if delete_selection(s, anchor, cursor) {
        return;
    }
    let cur = clamp_boundary(s, *cursor);
    if cur == 0 {
        return;
    }
    let prev = prev_char_boundary(s, cur);
    s.drain(prev..cur);
    *cursor = prev;
    *anchor = prev;
}

fn delete_next_char(s: &mut String, anchor: &mut usize, cursor: &mut usize) {
    if delete_selection(s, anchor, cursor) {
        return;
    }
    let cur = clamp_boundary(s, *cursor);
    if cur >= s.len() {
        return;
    }
    let next = next_char_boundary(s, cur);
    s.drain(cur..next);
    *anchor = cur;
    *cursor = cur;
}

fn replace_sel_with(s: &mut String, anchor: &mut usize, cursor: &mut usize, text: &str) {
    let (lo, hi) = sel_range(s, *anchor, *cursor);
    s.replace_range(lo..hi, text);
    let next = lo + text.len();
    *cursor = next;
    *anchor = next;
}

impl App {
    /// 根据当前草稿与光标重新计算 `/` 和 `$` 联想浮层内容。
    pub(crate) fn dune_update_slash_popup(&mut self) {
        if self.dune.sending {
            self.dune.slash_popup.open = false;
            return;
        }
        let Some(trigger) = detect_slash_trigger(&self.dune.draft, self.dune.draft_cursor) else {
            self.dune.slash_popup.open = false;
            self.dune.slash_popup.trigger = None;
            self.dune.slash_popup.items.clear();
            self.dune.slash_popup.selected = 0;
            self.dune.slash_popup.scroll_offset = 0;
            return;
        };
        let mut all = builtin_slash_commands();
        all.extend(self.dune.slash_commands.iter().cloned());
        let items = filter_and_rank_slash_items(&all, &trigger, 20);
        if items.is_empty() {
            self.dune.slash_popup.open = false;
            self.dune.slash_popup.trigger = Some(trigger);
            self.dune.slash_popup.items.clear();
            self.dune.slash_popup.selected = 0;
            self.dune.slash_popup.scroll_offset = 0;
            return;
        }
        let prev_sel = self.dune.slash_popup.selected;
        let selected = prev_sel.min(items.len() - 1);
        let scroll = self
            .dune
            .slash_popup
            .scroll_offset
            .min(items.len().saturating_sub(SLASH_VISIBLE_MAX));
        self.dune.slash_popup.open = true;
        self.dune.slash_popup.trigger = Some(trigger);
        self.dune.slash_popup.items = items;
        self.dune.slash_popup.selected = selected;
        self.dune.slash_popup.scroll_offset = scroll;
    }

    fn dune_slash_move(&mut self, delta: isize) {
        let len = self.dune.slash_popup.items.len();
        if len == 0 {
            return;
        }
        let cur = self.dune.slash_popup.selected as isize;
        let next = (cur + delta).rem_euclid(len as isize) as usize;
        self.dune.slash_popup.selected = next;
        if next < self.dune.slash_popup.scroll_offset {
            self.dune.slash_popup.scroll_offset = next;
        } else if next >= self.dune.slash_popup.scroll_offset + SLASH_VISIBLE_MAX {
            self.dune.slash_popup.scroll_offset = next + 1 - SLASH_VISIBLE_MAX;
        }
    }

    fn dune_accept_selected_slash(&mut self) -> bool {
        let selected = self.dune.slash_popup.selected;
        let (Some(trigger), Some(item)) = (
            self.dune.slash_popup.trigger.clone(),
            self.dune.slash_popup.items.get(selected).cloned(),
        ) else {
            return false;
        };
        let (new_draft, new_caret) = apply_slash_insertion(&self.dune.draft, &trigger, &item);
        self.dune.draft = new_draft;
        self.dune.draft_cursor = new_caret;
        self.dune.draft_anchor = new_caret;
        self.dune.slash_popup.open = false;
        self.dune.slash_popup.items.clear();
        true
    }

    /// 接收来自系统 IME 或原生文本输入的提交字符串。
    pub(in crate::app) fn dune_commit_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let cleaned = text.replace("\r\n", "\n").replace('\r', "\n");
        if let Some(menu) = self.dune.menu.as_mut() {
            menu.filter.push_str(&cleaned.replace('\n', ""));
            menu.selected = 0;
            self.request_redraw();
            return;
        }
        if self.focus == Focus::DuneReviewDraft {
            if let Some(d) = self.dune.review_draft.as_mut() {
                replace_sel_with(&mut d.comment.comment, &mut d.anchor, &mut d.cursor, &cleaned);
            }
        } else {
            replace_sel_with(
                &mut self.dune.draft,
                &mut self.dune.draft_anchor,
                &mut self.dune.draft_cursor,
                &cleaned,
            );
            self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
            self.dune_update_slash_popup();
        }
        self.request_redraw();
    }

    fn dune_move_vertical(&mut self, delta: isize, extend: bool) {
        let ranges = &self.dune.draft_line_ranges;
        if ranges.len() <= 1 {
            let next = if delta < 0 { 0 } else { self.dune.draft.len() };
            self.dune.draft_cursor = next;
            if !extend {
                self.dune.draft_anchor = next;
            }
            return;
        }
        let cur = clamp_boundary(&self.dune.draft, self.dune.draft_cursor);
        let line_idx = ranges
            .iter()
            .position(|&(s, e)| cur >= s && cur <= e)
            .unwrap_or(ranges.len() - 1);
        let target_idx = (line_idx as isize + delta).clamp(0, ranges.len() as isize - 1) as usize;
        if target_idx == line_idx {
            let next = if delta < 0 { 0 } else { self.dune.draft.len() };
            self.dune.draft_cursor = next;
            if !extend {
                self.dune.draft_anchor = next;
            }
            return;
        }
        let (ls, _) = ranges[line_idx];
        let col_chars = self.dune.draft[ls..cur].chars().count();
        let (ts, te) = ranges[target_idx];
        let next = self.dune.draft[ts..te]
            .char_indices()
            .nth(col_chars)
            .map_or(te, |(off, _)| ts + off);
        self.dune.draft_cursor = clamp_boundary(&self.dune.draft, next);
        if !extend {
            self.dune.draft_anchor = self.dune.draft_cursor;
        }
    }

    /// 尝试从剪贴板粘贴 PNG 图片附件，成功返回 `true`。
    fn dune_try_paste_image(&mut self) -> bool {
        let Some(png) = self.clipboard.png() else {
            return false;
        };
        if png.len() > MAX_IMAGE_BYTES {
            self.dune.error = "Image exceeds 2.8 MB limit.".to_owned();
            return true;
        }
        let Some(mime) = image_mime(&png) else {
            return false;
        };
        let b64 = base64_encode(&png);
        let size = png.len();
        match attach_image(
            &self.dune.images,
            &self.dune.draft,
            mime,
            b64,
            "Pasted image".to_owned(),
            size,
        ) {
            Ok(att) => {
                let new_draft = append_reference(&self.dune.draft, &att.token);
                self.dune.draft_cursor = new_draft.len();
                self.dune.draft_anchor = new_draft.len();
                self.dune.draft = new_draft;
                self.dune.images.push(att);
                self.dune_update_slash_popup();
            }
            Err(err) => self.dune.error = err,
        }
        true
    }

    /// 响应全局快捷键 / 系统编辑菜单派发到 Dune 输入框的编辑动作（全选、复制、剪切、粘贴、撤销）。
    pub(in crate::app) fn dune_run_edit_action(&mut self, action: winc_keymap::Action) {
        use winc_keymap::Action::*;
        let review_mode = self.focus == Focus::DuneReviewDraft;
        match action {
            SelectAll => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.anchor = 0;
                        d.cursor = d.comment.comment.len();
                    }
                } else {
                    self.dune.draft_anchor = 0;
                    self.dune.draft_cursor = self.dune.draft.len();
                }
            }
            Copy | TerminalCopy => {
                let text = if review_mode {
                    self.dune.review_draft.as_ref().map(|d| {
                        let (lo, hi) = sel_range(&d.comment.comment, d.anchor, d.cursor);
                        d.comment.comment[lo..hi].to_owned()
                    })
                } else {
                    let (lo, hi) = sel_range(
                        &self.dune.draft,
                        self.dune.draft_anchor,
                        self.dune.draft_cursor,
                    );
                    Some(self.dune.draft[lo..hi].to_owned())
                };
                if let Some(text) = text
                    && !text.is_empty()
                {
                    self.set_clipboard(text, false);
                }
            }
            Cut => {
                let text = if review_mode {
                    self.dune.review_draft.as_mut().map(|d| {
                        let (lo, hi) = sel_range(&d.comment.comment, d.anchor, d.cursor);
                        let cut = d.comment.comment[lo..hi].to_owned();
                        delete_selection(&mut d.comment.comment, &mut d.anchor, &mut d.cursor);
                        cut
                    })
                } else {
                    let (lo, hi) = sel_range(
                        &self.dune.draft,
                        self.dune.draft_anchor,
                        self.dune.draft_cursor,
                    );
                    let cut = self.dune.draft[lo..hi].to_owned();
                    delete_selection(
                        &mut self.dune.draft,
                        &mut self.dune.draft_anchor,
                        &mut self.dune.draft_cursor,
                    );
                    self.dune_update_slash_popup();
                    Some(cut)
                };
                if let Some(text) = text
                    && !text.is_empty()
                {
                    self.set_clipboard(text, false);
                }
            }
            Paste | TerminalPaste => {
                if !review_mode && self.dune_try_paste_image() {
                    return;
                }
                if let Some(clip) = self.clipboard_text()
                    && !clip.is_empty()
                {
                    let norm = clip.replace("\r\n", "\n").replace('\r', "\n");
                    if review_mode {
                        if let Some(d) = self.dune.review_draft.as_mut() {
                            replace_sel_with(
                                &mut d.comment.comment,
                                &mut d.anchor,
                                &mut d.cursor,
                                &norm,
                            );
                        }
                    } else {
                        replace_sel_with(
                            &mut self.dune.draft,
                            &mut self.dune.draft_anchor,
                            &mut self.dune.draft_cursor,
                            &norm,
                        );
                        self.dune_update_slash_popup();
                    }
                }
            }
            Undo | Redo => {}
            _ => return,
        }
        self.request_redraw();
    }

    /// 处理焦点在 Dune 面板输入框时的键盘事件。
    pub(in crate::app) fn on_key_dune(&mut self, event: &KeyEvent, cmd: bool) {
        if event.state != ElementState::Pressed {
            return;
        }
        let shift = self.pointer.modifiers.shift_key();
        let review_mode = self.focus == Focus::DuneReviewDraft;

        // IME 正在组字时，忽略回车/退格等控制键以免误提交。
        if !self.ime.field_preedit.is_empty() {
            return;
        }

        // 1a. 锚定式会话选择器优先响应实时搜索过滤、方向键、回车、Esc。
        if self.dune.session_picker.open {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if !self.dune.session_picker.filter.is_empty() {
                        self.dune.session_picker.filter.clear();
                        self.dune.session_picker.selected = 0;
                        self.dune.session_picker.scroll_offset = 0;
                    } else {
                        self.dune.session_picker.open = false;
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    let count = self.dune.filtered_session_indices().len();
                    if count > 0 {
                        let next = (self.dune.session_picker.selected + 1) % count;
                        self.dune.session_picker.selected = next;
                        if next < self.dune.session_picker.scroll_offset {
                            self.dune.session_picker.scroll_offset = next;
                        } else if next
                            >= self.dune.session_picker.scroll_offset + SESSION_PICKER_VISIBLE_MAX
                        {
                            self.dune.session_picker.scroll_offset =
                                next + 1 - SESSION_PICKER_VISIBLE_MAX;
                        }
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    let count = self.dune.filtered_session_indices().len();
                    if count > 0 {
                        let next = (self.dune.session_picker.selected + count - 1) % count;
                        self.dune.session_picker.selected = next;
                        if next < self.dune.session_picker.scroll_offset {
                            self.dune.session_picker.scroll_offset = next;
                        } else if next
                            >= self.dune.session_picker.scroll_offset + SESSION_PICKER_VISIBLE_MAX
                        {
                            self.dune.session_picker.scroll_offset =
                                next + 1 - SESSION_PICKER_VISIBLE_MAX;
                        }
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.dune.session_picker.filter.pop();
                    self.dune.session_picker.selected = 0;
                    self.dune.session_picker.scroll_offset = 0;
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    let filtered = self.dune.filtered_session_indices();
                    let sid = filtered
                        .get(self.dune.session_picker.selected)
                        .and_then(|&idx| self.dune.sessions.get(idx).map(|s| s.id.clone()));
                    if let Some(sid) = sid {
                        self.dune_dispatch_action(DuneAction::SelectSession(sid));
                    } else {
                        self.dune.session_picker.open = false;
                        self.request_redraw();
                    }
                    return;
                }
                Key::Named(NamedKey::Space) if !cmd => {
                    self.dune.session_picker.filter.push(' ');
                    self.dune.session_picker.selected = 0;
                    self.dune.session_picker.scroll_offset = 0;
                    self.request_redraw();
                    return;
                }
                _ => {
                    if !cmd
                        && let Some(text) = event.text.as_deref()
                        && !text.is_empty()
                        && text.chars().all(|c| !c.is_control())
                    {
                        self.dune.session_picker.filter.push_str(text);
                        self.dune.session_picker.selected = 0;
                        self.dune.session_picker.scroll_offset = 0;
                        self.request_redraw();
                        return;
                    }
                }
            }
        }

        // 1. 锚定式模型选择器优先响应实时搜索过滤、方向键、回车、Esc。
        if self.dune.model_picker.open {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if !self.dune.model_picker.filter.is_empty() {
                        self.dune.model_picker.filter.clear();
                        self.dune.model_picker.selected = 0;
                        self.dune.model_picker.scroll_offset = 0;
                    } else {
                        self.dune.model_picker.open = false;
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    let count = self.dune.filtered_model_indices().len();
                    if count > 0 {
                        let next = (self.dune.model_picker.selected + 1) % count;
                        self.dune.model_picker.selected = next;
                        if next < self.dune.model_picker.scroll_offset {
                            self.dune.model_picker.scroll_offset = next;
                        } else if next >= self.dune.model_picker.scroll_offset + MODEL_PICKER_VISIBLE_MAX {
                            self.dune.model_picker.scroll_offset =
                                next + 1 - MODEL_PICKER_VISIBLE_MAX;
                        }
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    let count = self.dune.filtered_model_indices().len();
                    if count > 0 {
                        let next = (self.dune.model_picker.selected + count - 1) % count;
                        self.dune.model_picker.selected = next;
                        if next < self.dune.model_picker.scroll_offset {
                            self.dune.model_picker.scroll_offset = next;
                        } else if next >= self.dune.model_picker.scroll_offset + MODEL_PICKER_VISIBLE_MAX {
                            self.dune.model_picker.scroll_offset =
                                next + 1 - MODEL_PICKER_VISIBLE_MAX;
                        }
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.dune.model_picker.filter.pop();
                    self.dune.model_picker.selected = 0;
                    self.dune.model_picker.scroll_offset = 0;
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    let filtered = self.dune.filtered_model_indices();
                    let val = filtered
                        .get(self.dune.model_picker.selected)
                        .and_then(|&idx| {
                            self.dune
                                .session_config
                                .as_ref()?
                                .available_models
                                .get(idx)
                                .map(|m| m.value.clone())
                        });
                    if let Some(val) = val {
                        self.dune_dispatch_action(DuneAction::SelectModel(val));
                    } else {
                        self.dune.model_picker.open = false;
                        self.request_redraw();
                    }
                    return;
                }
                Key::Named(NamedKey::Space) if !cmd => {
                    self.dune.model_picker.filter.push(' ');
                    self.dune.model_picker.selected = 0;
                    self.dune.model_picker.scroll_offset = 0;
                    self.request_redraw();
                    return;
                }
                _ => {
                    if !cmd
                        && let Some(text) = event.text.as_deref()
                        && !text.is_empty()
                        && text.chars().all(|c| !c.is_control())
                    {
                        self.dune.model_picker.filter.push_str(text);
                        self.dune.model_picker.selected = 0;
                        self.dune.model_picker.scroll_offset = 0;
                        self.request_redraw();
                        return;
                    }
                }
            }
        }

        // 1b. 弹出菜单优先响应实时搜索过滤、方向键、回车、Esc。
        if self.dune.menu.is_some() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if let Some(menu) = self.dune.menu.as_mut()
                        && !menu.filter.is_empty()
                    {
                        menu.filter.clear();
                        menu.selected = 0;
                    } else {
                        self.dune.menu = None;
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    if let Some(menu) = self.dune.menu.as_mut() {
                        let count = menu.filtered_indices().len();
                        if count > 0 {
                            menu.selected = (menu.selected + 1) % count;
                        }
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    if let Some(menu) = self.dune.menu.as_mut() {
                        let count = menu.filtered_indices().len();
                        if count > 0 {
                            menu.selected = (menu.selected + count - 1) % count;
                        }
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Backspace) => {
                    if let Some(menu) = self.dune.menu.as_mut() {
                        menu.filter.pop();
                        menu.selected = 0;
                    }
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    let target_idx = self.dune.menu.as_ref().and_then(|menu| {
                        let filtered = menu.filtered_indices();
                        filtered.get(menu.selected).copied()
                    });
                    if let Some(idx) = target_idx {
                        self.dune_dispatch_action(DuneAction::MenuSelect(idx));
                    }
                    return;
                }
                Key::Named(NamedKey::Space) if !cmd => {
                    if let Some(menu) = self.dune.menu.as_mut() {
                        menu.filter.push(' ');
                        menu.selected = 0;
                    }
                    self.request_redraw();
                    return;
                }
                _ => {
                    if !cmd
                        && let Some(text) = event.text.as_deref()
                        && !text.is_empty()
                        && text.chars().all(|c| !c.is_control())
                    {
                        if let Some(menu) = self.dune.menu.as_mut() {
                            menu.filter.push_str(text);
                            menu.selected = 0;
                        }
                        self.request_redraw();
                        return;
                    }
                }
            }
        }

        // 2. Composer 中斜杠补全浮层打开时，优先拦截 ↑ / ↓ / Tab / Enter / Esc。
        if !review_mode && self.dune.slash_popup.open {
            match &event.logical_key {
                Key::Named(NamedKey::ArrowDown) => {
                    self.dune_slash_move(1);
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.dune_slash_move(-1);
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Tab) | Key::Named(NamedKey::Enter) if !shift => {
                    if self.dune_accept_selected_slash() {
                        self.request_redraw();
                        return;
                    }
                }
                Key::Named(NamedKey::Escape) => {
                    self.dune.slash_popup.open = false;
                    self.request_redraw();
                    return;
                }
                _ => {}
            }
        }

        // 3. 剪贴板操作（Cmd/Ctrl + V / C / X / A）。
        if cmd && let Key::Character(ch) = &event.logical_key {
            let lower = ch.to_ascii_lowercase();
            if lower == "v" {
                if !review_mode && self.dune_try_paste_image() {
                    self.request_redraw();
                    return;
                }
                if let Some(text) = self.clipboard_text() {
                    let cleaned = text.replace("\r\n", "\n").replace('\r', "\n");
                    if review_mode {
                        if let Some(d) = self.dune.review_draft.as_mut() {
                            replace_sel_with(
                                &mut d.comment.comment,
                                &mut d.anchor,
                                &mut d.cursor,
                                &cleaned,
                            );
                        }
                    } else {
                        replace_sel_with(
                            &mut self.dune.draft,
                            &mut self.dune.draft_anchor,
                            &mut self.dune.draft_cursor,
                            &cleaned,
                        );
                        self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                        self.dune_update_slash_popup();
                    }
                    self.request_redraw();
                }
                return;
            }
            if lower == "c" || lower == "x" {
                let is_cut = lower == "x";
                let copied = if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        let (lo, hi) = sel_range(&d.comment.comment, d.anchor, d.cursor);
                        let text = if lo == hi {
                            d.comment.comment.clone()
                        } else {
                            d.comment.comment[lo..hi].to_owned()
                        };
                        if is_cut {
                            if lo == hi {
                                d.comment.comment.clear();
                                d.anchor = 0;
                                d.cursor = 0;
                            } else {
                                delete_selection(&mut d.comment.comment, &mut d.anchor, &mut d.cursor);
                            }
                        }
                        text
                    } else {
                        String::new()
                    }
                } else {
                    let (lo, hi) =
                        sel_range(&self.dune.draft, self.dune.draft_anchor, self.dune.draft_cursor);
                    let text = if lo == hi {
                        self.dune.draft.clone()
                    } else {
                        self.dune.draft[lo..hi].to_owned()
                    };
                    if is_cut {
                        if lo == hi {
                            self.dune.draft.clear();
                            self.dune.draft_anchor = 0;
                            self.dune.draft_cursor = 0;
                        } else {
                            delete_selection(
                                &mut self.dune.draft,
                                &mut self.dune.draft_anchor,
                                &mut self.dune.draft_cursor,
                            );
                        }
                        self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                        self.dune_update_slash_popup();
                    }
                    text
                };
                if !copied.is_empty() {
                    self.set_clipboard(copied, false);
                }
                self.request_redraw();
                return;
            }
            if lower == "a" {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.anchor = 0;
                        d.cursor = d.comment.comment.len();
                    }
                } else {
                    self.dune.draft_anchor = 0;
                    self.dune.draft_cursor = self.dune.draft.len();
                }
                self.request_redraw();
                return;
            }
        }

        // 4. 导航与编辑键。
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if review_mode {
                    self.dune.review_draft = None;
                    self.set_focus(Focus::DuneComposer);
                } else if self.dune.busy {
                    self.dune_cancel();
                } else {
                    self.set_focus(Focus::Editor);
                }
            }
            Key::Named(NamedKey::Enter) => {
                if review_mode {
                    if shift {
                        if let Some(d) = self.dune.review_draft.as_mut() {
                            replace_sel_with(
                                &mut d.comment.comment,
                                &mut d.anchor,
                                &mut d.cursor,
                                "\n",
                            );
                        }
                    } else {
                        self.dune_save_review_draft();
                    }
                } else if shift {
                    replace_sel_with(
                        &mut self.dune.draft,
                        &mut self.dune.draft_anchor,
                        &mut self.dune.draft_cursor,
                        "\n",
                    );
                    self.dune_update_slash_popup();
                } else {
                    self.dune_send();
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        delete_prev_char(&mut d.comment.comment, &mut d.anchor, &mut d.cursor);
                    }
                } else {
                    delete_prev_char(
                        &mut self.dune.draft,
                        &mut self.dune.draft_anchor,
                        &mut self.dune.draft_cursor,
                    );
                    self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::Delete) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        delete_next_char(&mut d.comment.comment, &mut d.anchor, &mut d.cursor);
                    }
                } else {
                    delete_next_char(
                        &mut self.dune.draft,
                        &mut self.dune.draft_anchor,
                        &mut self.dune.draft_cursor,
                    );
                    self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::ArrowUp) if !review_mode => {
                self.dune_move_vertical(-1, shift);
                self.dune_update_slash_popup();
            }
            Key::Named(NamedKey::ArrowDown) if !review_mode => {
                self.dune_move_vertical(1, shift);
                self.dune_update_slash_popup();
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = prev_char_boundary(&d.comment.comment, d.cursor);
                        if !shift {
                            d.anchor = d.cursor;
                        }
                    }
                } else {
                    self.dune.draft_cursor =
                        prev_char_boundary(&self.dune.draft, self.dune.draft_cursor);
                    if !shift {
                        self.dune.draft_anchor = self.dune.draft_cursor;
                    }
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = next_char_boundary(&d.comment.comment, d.cursor);
                        if !shift {
                            d.anchor = d.cursor;
                        }
                    }
                } else {
                    self.dune.draft_cursor =
                        next_char_boundary(&self.dune.draft, self.dune.draft_cursor);
                    if !shift {
                        self.dune.draft_anchor = self.dune.draft_cursor;
                    }
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::Home) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = 0;
                        if !shift {
                            d.anchor = 0;
                        }
                    }
                } else {
                    self.dune.draft_cursor = 0;
                    if !shift {
                        self.dune.draft_anchor = 0;
                    }
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::End) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = d.comment.comment.len();
                        if !shift {
                            d.anchor = d.cursor;
                        }
                    }
                } else {
                    self.dune.draft_cursor = self.dune.draft.len();
                    if !shift {
                        self.dune.draft_anchor = self.dune.draft_cursor;
                    }
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::Space) if !cmd => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        replace_sel_with(
                            &mut d.comment.comment,
                            &mut d.anchor,
                            &mut d.cursor,
                            " ",
                        );
                    }
                } else {
                    replace_sel_with(
                        &mut self.dune.draft,
                        &mut self.dune.draft_anchor,
                        &mut self.dune.draft_cursor,
                        " ",
                    );
                    self.dune_update_slash_popup();
                }
            }
            _ => {
                if !cmd
                    && let Some(text) = event.text.as_deref()
                    && !text.is_empty()
                    && text.chars().all(|c| !c.is_control())
                {
                    if review_mode {
                        if let Some(d) = self.dune.review_draft.as_mut() {
                            replace_sel_with(
                                &mut d.comment.comment,
                                &mut d.anchor,
                                &mut d.cursor,
                                text,
                            );
                        }
                    } else {
                        replace_sel_with(
                            &mut self.dune.draft,
                            &mut self.dune.draft_anchor,
                            &mut self.dune.draft_cursor,
                            text,
                        );
                        self.dune_update_slash_popup();
                    }
                }
            }
        }
        self.request_redraw();
    }

    /// 处理 Dune 面板内的鼠标点击。
    pub(in crate::app) fn dune_click(&mut self, x: f32, y: f32) -> bool {
        if !self.dune.open || !self.dune.rect.contains(x, y) {
            return false;
        }
        let action = self
            .dune
            .hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(x, y))
            .map(|h| h.action.clone());
        if let Some(act) = action {
            self.dune_dispatch_action(act);
            return true;
        }
        if self.dune.session_picker.open {
            self.dune.session_picker.open = false;
            self.request_redraw();
            return true;
        }
        if self.dune.model_picker.open {
            self.dune.model_picker.open = false;
            self.request_redraw();
            return true;
        }
        if self.dune.menu.is_some() {
            self.dune.menu = None;
            self.request_redraw();
            return true;
        }
        // 点击 Composer 输入框内：把光标定位到点击的行。
        if self.dune.draft_input_rect.contains(x, y) && !self.dune.draft_line_ranges.is_empty() {
            let rel_y = (y - self.dune.draft_input_rect.y).max(0.0);
            let row = ((rel_y / 20.0).floor() as usize).min(self.dune.draft_line_ranges.len() - 1);
            let (ls, le) = self.dune.draft_line_ranges[row];
            let line_len = self.dune.draft[ls..le].chars().count();
            let rel_x = (x - self.dune.draft_input_rect.x).max(0.0);
            let approx_char = ((rel_x / 7.2).round() as usize).min(line_len);
            let pos = self.dune.draft[ls..le]
                .char_indices()
                .nth(approx_char)
                .map_or(le, |(off, _)| ls + off);
            self.dune.draft_cursor = clamp_boundary(&self.dune.draft, pos);
            self.dune.draft_anchor = self.dune.draft_cursor;
            self.dune_update_slash_popup();
            self.set_focus(Focus::DuneComposer);
            self.request_redraw();
            return true;
        }
        let focus = if self.dune.review_draft.is_some() {
            Focus::DuneReviewDraft
        } else {
            Focus::DuneComposer
        };
        self.set_focus(focus);
        self.request_redraw();
        true
    }

    /// 更新 Dune 面板内的悬停命中索引。
    pub(in crate::app) fn dune_hover(&mut self, x: f32, y: f32) {
        if !self.dune.open || !self.dune.rect.contains(x, y) {
            if self.dune.hovered_hit.take().is_some() {
                self.request_redraw();
            }
            return;
        }
        let idx = self.dune.hits.iter().rposition(|h| h.rect.contains(x, y));
        if idx != self.dune.hovered_hit {
            self.dune.hovered_hit = idx;
            self.request_redraw();
        }
    }

    /// 处理 Dune 面板对话流区域的滚轮滚动。
    pub(in crate::app) fn dune_scroll(&mut self, x: f32, y: f32, dy: f32) -> bool {
        if !self.dune.open || !self.dune.rect.contains(x, y) {
            return false;
        }
        if self.dune.session_picker.open {
            let max_off = self
                .dune
                .filtered_session_indices()
                .len()
                .saturating_sub(SESSION_PICKER_VISIBLE_MAX);
            if dy > 0.0 && self.dune.session_picker.scroll_offset > 0 {
                self.dune.session_picker.scroll_offset -= 1;
            } else if dy < 0.0 && self.dune.session_picker.scroll_offset < max_off {
                self.dune.session_picker.scroll_offset += 1;
            }
            self.request_redraw();
            return true;
        }
        if self.dune.model_picker.open {
            let max_off = self
                .dune
                .filtered_model_indices()
                .len()
                .saturating_sub(MODEL_PICKER_VISIBLE_MAX);
            if dy > 0.0 && self.dune.model_picker.scroll_offset > 0 {
                self.dune.model_picker.scroll_offset -= 1;
            } else if dy < 0.0 && self.dune.model_picker.scroll_offset < max_off {
                self.dune.model_picker.scroll_offset += 1;
            }
            self.request_redraw();
            return true;
        }
        if self.dune.slash_popup.open && !self.dune.slash_popup.items.is_empty() {
            let max_off = self
                .dune
                .slash_popup
                .items
                .len()
                .saturating_sub(SLASH_VISIBLE_MAX);
            if dy > 0.0 && self.dune.slash_popup.scroll_offset > 0 {
                self.dune.slash_popup.scroll_offset -= 1;
            } else if dy < 0.0 && self.dune.slash_popup.scroll_offset < max_off {
                self.dune.slash_popup.scroll_offset += 1;
            }
            self.request_redraw();
            return true;
        }
        self.dune.scroll_from_bottom = (self.dune.scroll_from_bottom + dy).max(0.0);
        self.request_redraw();
        true
    }
}
