//! Dune Chat 面板的键盘输入、斜杠补全导航、点击与滚轮处理。

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};

use winc_dune::slash::{
    apply_slash_insertion, builtin_slash_commands, detect_slash_trigger,
    filter_and_rank_slash_items,
};

use super::super::{App, Focus};
use super::{DuneAction, SLASH_VISIBLE_MAX};

fn prev_char_boundary(s: &str, pos: usize) -> usize {
    let mut p = pos.min(s.len());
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
    let mut p = pos.min(s.len());
    if p >= s.len() {
        return s.len();
    }
    p += 1;
    while p < s.len() && !s.is_char_boundary(p) {
        p += 1;
    }
    p
}

fn delete_prev_char(s: &mut String, cursor: &mut usize) {
    let cur = (*cursor).min(s.len());
    if cur == 0 {
        return;
    }
    let prev = prev_char_boundary(s, cur);
    s.drain(prev..cur);
    *cursor = prev;
}

fn delete_next_char(s: &mut String, cursor: &mut usize) {
    let cur = (*cursor).min(s.len());
    if cur >= s.len() {
        return;
    }
    let next = next_char_boundary(s, cur);
    s.drain(cur..next);
}

fn insert_text_at(s: &mut String, cursor: &mut usize, text: &str) {
    let cur = (*cursor).min(s.len());
    s.insert_str(cur, text);
    *cursor = cur + text.len();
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
        self.dune.slash_popup.open = false;
        self.dune.slash_popup.items.clear();
        true
    }

    /// 处理焦点在 Dune 面板输入框时的键盘事件。
    pub(in crate::app) fn on_key_dune(&mut self, event: &KeyEvent, cmd: bool) {
        if event.state != ElementState::Pressed {
            return;
        }
        let shift = self.pointer.modifiers.shift_key();
        let review_mode = self.focus == Focus::DuneReviewDraft;

        // 1. 弹出菜单优先响应方向键 / 回车 / Esc。
        if let Some(menu) = self.dune.menu.as_mut() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.dune.menu = None;
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowDown) if !menu.items.is_empty() => {
                    menu.selected = (menu.selected + 1) % menu.items.len();
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::ArrowUp) if !menu.items.is_empty() => {
                    menu.selected = (menu.selected + menu.items.len() - 1) % menu.items.len();
                    self.request_redraw();
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    let sel = menu.selected;
                    self.dune_dispatch_action(DuneAction::MenuSelect(sel));
                    return;
                }
                _ => {}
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

        // 3. 粘贴（Cmd/Ctrl+V）与清空（Cmd/Ctrl+A + Backspace）。
        if cmd && let Key::Character(ch) = &event.logical_key {
            let lower = ch.to_ascii_lowercase();
            if lower == "v" {
                if let Some(text) = self.clipboard_text() {
                    let cleaned = text.replace("\r\n", "\n").replace('\r', "\n");
                    if review_mode {
                        if let Some(d) = self.dune.review_draft.as_mut() {
                            insert_text_at(&mut d.comment.comment, &mut d.cursor, &cleaned);
                        }
                    } else {
                        insert_text_at(&mut self.dune.draft, &mut self.dune.draft_cursor, &cleaned);
                        self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                        self.dune_update_slash_popup();
                    }
                    self.request_redraw();
                }
                return;
            }
            if lower == "c" {
                let text = if review_mode {
                    self.dune
                        .review_draft
                        .as_ref()
                        .map(|d| d.comment.comment.clone())
                        .unwrap_or_default()
                } else {
                    self.dune.draft.clone()
                };
                if !text.is_empty() {
                    self.set_clipboard(text, false);
                }
                return;
            }
            if lower == "a" {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = d.comment.comment.len();
                    }
                } else {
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
                            insert_text_at(&mut d.comment.comment, &mut d.cursor, "\n");
                        }
                    } else {
                        self.dune_save_review_draft();
                    }
                } else if shift {
                    insert_text_at(&mut self.dune.draft, &mut self.dune.draft_cursor, "\n");
                    self.dune_update_slash_popup();
                } else {
                    self.dune_send();
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        delete_prev_char(&mut d.comment.comment, &mut d.cursor);
                    }
                } else {
                    delete_prev_char(&mut self.dune.draft, &mut self.dune.draft_cursor);
                    self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::Delete) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        delete_next_char(&mut d.comment.comment, &mut d.cursor);
                    }
                } else {
                    delete_next_char(&mut self.dune.draft, &mut self.dune.draft_cursor);
                    self.dune.images.retain(|i| self.dune.draft.contains(&i.token));
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = prev_char_boundary(&d.comment.comment, d.cursor);
                    }
                } else {
                    self.dune.draft_cursor =
                        prev_char_boundary(&self.dune.draft, self.dune.draft_cursor);
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = next_char_boundary(&d.comment.comment, d.cursor);
                    }
                } else {
                    self.dune.draft_cursor =
                        next_char_boundary(&self.dune.draft, self.dune.draft_cursor);
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::Home) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = 0;
                    }
                } else {
                    self.dune.draft_cursor = 0;
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::End) => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        d.cursor = d.comment.comment.len();
                    }
                } else {
                    self.dune.draft_cursor = self.dune.draft.len();
                    self.dune_update_slash_popup();
                }
            }
            Key::Named(NamedKey::Space) if !cmd => {
                if review_mode {
                    if let Some(d) = self.dune.review_draft.as_mut() {
                        insert_text_at(&mut d.comment.comment, &mut d.cursor, " ");
                    }
                } else {
                    insert_text_at(&mut self.dune.draft, &mut self.dune.draft_cursor, " ");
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
                            insert_text_at(&mut d.comment.comment, &mut d.cursor, text);
                        }
                    } else {
                        insert_text_at(&mut self.dune.draft, &mut self.dune.draft_cursor, text);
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
        if self.dune.menu.is_some() {
            self.dune.menu = None;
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
        if self.dune.slash_popup.open && !self.dune.slash_popup.items.is_empty() {
            let max_off = self.dune.slash_popup.items.len().saturating_sub(SLASH_VISIBLE_MAX);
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
