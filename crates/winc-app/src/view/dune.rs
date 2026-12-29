//! 原生 Dune Chat 右侧面板绘制。

use winc_dune::format::{cap, excerpt, relative_display, review_location, stable_id};
use winc_dune::protocol::{SlashItemKind, TurnRole};
use winc_theme::{RADIUS_ROW, TOP_BAR};

use super::*;
use crate::app::Focus;
use crate::app::dune::{DuneAction, DuneConnStatus, DuneHit, DuneView, SLASH_VISIBLE_MAX};

mod markdown;
use markdown::{InlineSpan, MdBlock, SpanStyle, parse_markdown_blocks};

const PAD: f32 = 14.0;
const CARD_PAD: f32 = 12.0;
const LINE_H: f32 = 20.0;
const SMALL_LINE_H: f32 = 16.0;
const BTN_H: f32 = 26.0;
const ICON_BTN: f32 = 26.0;
const GAP: f32 = 6.0;

/// 绘制右侧原生 Dune Chat 面板。
pub(in crate::view) fn draw_dune_panel(app: &mut App, frame: &mut Frame<'_>) {
    let card = app.dune.rect;
    if card.w <= 0.0 || card.h <= 0.0 {
        return;
    }
    app.dune.hits.clear();
    let p = app.palette.clone();
    frame.rect_clipped(card, RADIUS_ISLAND, p.editor_bg, card);
    round_island(app, frame, card);

    // 1. 顶栏
    let header = Rect::new(
        card.x + PAD,
        card.y + (TOP_BAR - BTN_H) * 0.5,
        (card.w - PAD * 2.0).max(0.0),
        BTN_H,
    );
    draw_header(app, frame, header, card);

    // 顶栏细分隔线
    let sep_y = card.y + TOP_BAR;
    frame.rect_clipped(Rect::new(card.x, sep_y, card.w, 1.0), 0.0, p.border, card);

    let body = Rect::new(
        card.x + PAD,
        sep_y + 10.0,
        (card.w - PAD * 2.0).max(0.0),
        (card.bottom() - sep_y - 22.0).max(0.0),
    );

    if app.dune.cwd.is_none() {
        draw_centered_empty(
            app,
            frame,
            body,
            "Dune Chat",
            "Open a local project folder to chat.",
        );
        return;
    }

    if app.dune.conn_status != DuneConnStatus::Connected {
        let mid_y = body.y + (body.h - 110.0).max(0.0) * 0.42;
        let status = match app.dune.conn_status {
            DuneConnStatus::Connecting => "Connecting to duneagent…",
            _ => "Dune disconnected.",
        };
        draw_centered_text(app, frame, body, mid_y, "Dune Chat", p.text, app.fonts.ui + 2.0);
        draw_centered_text(
            app,
            frame,
            body,
            mid_y + 26.0,
            status,
            p.text_muted,
            app.fonts.ui_small,
        );
        let mut btn_y = mid_y + 52.0;
        if !app.dune.error.is_empty() {
            let err = app.dune.error.clone();
            let err_lines = wrap_lines(frame, app.fonts.ui_small, &err, (body.w - 24.0).max(80.0), 4);
            for line in err_lines {
                draw_centered_text(app, frame, body, btn_y, &line, p.error, app.fonts.ui_small);
                btn_y += SMALL_LINE_H;
            }
            btn_y += 8.0;
        }
        let btn_w = 84.0;
        let btn = Rect::new(body.x + (body.w - btn_w) * 0.5, btn_y, btn_w, BTN_H);
        draw_button_pill(app, frame, btn, "Retry", true, body, DuneAction::Retry);
        return;
    }

    // 2. 底部 Composer / Review 发送栏（自底向上布局）
    let mut bottom = body.bottom();
    let composer_rect = match app.dune.view {
        DuneView::Review => {
            let h = 72.0;
            let r = Rect::new(body.x, bottom - h, body.w, h);
            bottom = r.y - 8.0;
            draw_review_footer(app, frame, r, body);
            r
        }
        _ => {
            let draft = app.dune.draft.clone();
            let inner_w = (body.w - CARD_PAD * 2.0 - 4.0).max(40.0);
            let wrapped = wrap_lines_with_ranges(frame, app.fonts.ui, &draft, inner_w, 6);
            app.dune.draft_line_ranges = wrapped.iter().map(|(_, s, e)| (*s, *e)).collect();
            let input_h = (wrapped.len().max(1) as f32 * LINE_H + 8.0).clamp(32.0, 128.0);
            let img_h = if app.dune.images.is_empty() { 0.0 } else { 28.0 };
            let h = CARD_PAD + img_h + input_h + 8.0 + BTN_H + CARD_PAD;
            let r = Rect::new(body.x, bottom - h, body.w, h);
            bottom = r.y - 8.0;
            draw_composer(app, frame, r, body, &wrapped, input_h);
            r
        }
    };

    // 3. 排队提示条
    if !app.dune.queue.is_empty() {
        let r = Rect::new(body.x, bottom - BTN_H, body.w, BTN_H);
        bottom = r.y - GAP;
        draw_queue_strip(app, frame, r, body);
    }

    // 4. 上下文条（Review 计数、历史引用）
    if app.dune.view != DuneView::Review
        && (!app.dune.review_comments.is_empty()
            || app.dune.review_draft.is_some()
            || !app.dune.history_refs.is_empty())
    {
        let r = Rect::new(body.x, bottom - 24.0, body.w, 24.0);
        bottom = r.y - GAP;
        draw_context_strip(app, frame, r, body);
    }

    // 5. 错误提示条
    if !app.dune.error.is_empty() {
        let err = app.dune.error.clone();
        let err_lines =
            wrap_lines(frame, app.fonts.ui_small, &err, (body.w - 40.0).max(40.0), 3);
        let h = (err_lines.len().max(1) as f32 * SMALL_LINE_H + 12.0).min(72.0);
        let r = Rect::new(body.x, bottom - h, body.w, h);
        bottom = r.y - GAP;
        draw_card_box(frame, &p, r, RADIUS_ROW + 2.0, p.popup_bg, p.error, body);
        let mut ey = r.y + 6.0;
        for line in &err_lines {
            ui_text_small(
                frame,
                app,
                r.x + 10.0,
                Rect::new(r.x + 10.0, ey, r.w - 36.0, SMALL_LINE_H),
                line,
                p.text,
                r,
            );
            ey += SMALL_LINE_H;
        }
        let close_r = Rect::new(r.right() - 26.0, r.y + 4.0, 22.0, 22.0);
        draw_icon_button(app, frame, close_r, body, DuneAction::DismissError, |f, c, fg, cl| {
            icons::close(f, c, 9.0, fg, cl);
        });
    }

    // 6. 中间主内容区
    let main_rect = Rect::new(body.x, body.y, body.w, (bottom - body.y).max(0.0));
    app.dune.transcript_rect = main_rect;
    match app.dune.view {
        DuneView::Review => draw_review_view(app, frame, main_rect),
        DuneView::Approvals => draw_approvals_view(app, frame, main_rect),
        DuneView::Chat => draw_transcript(app, frame, main_rect),
    }

    // 7. 原生 `/` 和 `$` 补全浮层（锚定在 Composer 正上方）
    if app.dune.view == DuneView::Chat
        && app.dune.slash_popup.open
        && !app.dune.slash_popup.items.is_empty()
    {
        draw_slash_popup(app, frame, composer_rect, card);
    }

    // 8. 面板内弹出菜单浮层（最顶层）
    if app.dune.menu.is_some() {
        draw_menu_overlay(app, frame, card);
    }
}

/// 用不透明背景色填充圆角卡片，并绘制 1px 描边（避免半透明 `hover` 透出底色边框）。
fn draw_card_box(
    frame: &mut Frame<'_>,
    _p: &Palette,
    rect: Rect,
    radius: f32,
    fill: Color,
    border: Color,
    clip: Rect,
) {
    frame.rect_clipped(rect, radius, border, clip);
    frame.rect_clipped(
        rect.inset(1.0, 1.0),
        (radius - 1.0).max(0.0),
        fill,
        clip,
    );
}

fn push_hit(app: &mut App, rect: Rect, action: DuneAction) {
    app.dune.hits.push(DuneHit { rect, action });
}

fn is_hovered(app: &App, rect: Rect) -> bool {
    let (mx, my) = app.mouse();
    rect.contains(mx, my)
}

fn draw_centered_text(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    y: f32,
    text: &str,
    color: Color,
    size: f32,
) {
    let tw = frame.measure(Font::ui(size), text);
    let x = area.x + ((area.w - tw) * 0.5).max(0.0);
    let row = Rect::new(area.x, y, area.w, size + 6.0);
    label(frame, app, size, (x, row), text, color, area);
}

fn draw_centered_empty(app: &App, frame: &mut Frame<'_>, area: Rect, title: &str, subtitle: &str) {
    let p = &*app.palette;
    let mid_y = area.y + (area.h - 52.0).max(0.0) * 0.44;
    draw_centered_text(app, frame, area, mid_y, title, p.text, app.fonts.ui + 3.0);
    draw_centered_text(
        app,
        frame,
        area,
        mid_y + 28.0,
        subtitle,
        p.text_muted,
        app.fonts.ui_small,
    );
}

/// 实心/描边按钮（用于 Send、Retry、Approve、Cancel）。
fn draw_button_pill(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    text: &str,
    primary: bool,
    clip: Rect,
    action: DuneAction,
) {
    let p = app.palette.clone();
    let hov = is_hovered(app, rect);
    if primary {
        frame.rect_clipped(rect, RADIUS_ROW, p.accent_fill, clip);
        if hov {
            frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
        }
    } else {
        let fill = if hov { p.group_bg } else { p.editor_bg };
        draw_card_box(frame, &p, rect, RADIUS_ROW, fill, p.border, clip);
    }
    let fg = if primary { p.text_on_accent } else { p.text };
    let shown = ellipsize(frame, text, app.fonts.ui_small, (rect.w - 12.0).max(8.0)).into_owned();
    let tw = frame.measure(Font::ui(app.fonts.ui_small), &shown);
    ui_text_small(
        frame,
        app,
        rect.x + (rect.w - tw) * 0.5,
        rect,
        &shown,
        fg,
        clip,
    );
    push_hit(app, rect.intersect(clip), action);
}

/// 透明底原生图标按钮（悬停时显出浅底色，激活时高亮）。
fn draw_icon_button(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    action: DuneAction,
    icon_fn: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let p = app.palette.clone();
    let hov = is_hovered(app, rect);
    if hov {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }
    let fg = if hov { p.text } else { p.text_muted };
    icon_fn(
        frame,
        (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
        fg,
        clip,
    );
    push_hit(app, rect.intersect(clip), action);
}

/// 轻量下拉选择器按钮（透明底，悬停浅底，右侧上下箭头）。
fn draw_quiet_picker(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    text: &str,
    clip: Rect,
    action: DuneAction,
    font_size: f32,
) {
    let p = app.palette.clone();
    let hov = is_hovered(app, rect);
    if hov {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }
    let avail = (rect.w - 26.0).max(16.0);
    let shown = ellipsize(frame, text, font_size, avail).into_owned();
    let fg = if hov { p.text } else { p.text_muted };
    let text_end = label(frame, app, font_size, (rect.x + 8.0, rect), &shown, fg, clip);
    let ax = (text_end + 9.0).min(rect.right() - 8.0);
    icons::up_down(frame, (ax, rect.y + rect.h * 0.5), p.text_dim, clip);
    push_hit(app, rect.intersect(clip), action);
}

fn draw_header(app: &mut App, frame: &mut Frame<'_>, bar: Rect, clip: Rect) {
    let p = app.palette.clone();
    let review_count = app.dune.review_comments.len();
    let rev_w = if review_count > 0 { 44.0 } else { ICON_BTN };
    let right_total = ICON_BTN * 3.0 + rev_w + GAP * 3.0 + 8.0;
    let title_w = (bar.w - right_total).max(60.0);

    let title = app
        .dune
        .current_session()
        .map(|s| s.title.clone())
        .unwrap_or_else(|| {
            if app.dune.session_id.is_some() {
                "Chat".to_owned()
            } else {
                "New chat".to_owned()
            }
        });
    let title_rect = Rect::new(bar.x, bar.y, title_w, bar.h);
    draw_quiet_picker(
        app,
        frame,
        title_rect,
        &title,
        clip,
        DuneAction::OpenSessionMenu,
        app.fonts.ui,
    );

    let mut x = bar.right();
    // 关闭
    x -= ICON_BTN;
    draw_icon_button(
        app,
        frame,
        Rect::new(x, bar.y, ICON_BTN, bar.h),
        clip,
        DuneAction::ClosePanel,
        |f, c, fg, cl| icons::close(f, c, 10.0, fg, cl),
    );
    // 更多菜单
    x -= ICON_BTN + GAP;
    draw_icon_button(
        app,
        frame,
        Rect::new(x, bar.y, ICON_BTN, bar.h),
        clip,
        DuneAction::OpenMoreMenu,
        |f, c, fg, cl| icons::more(f, c, fg, cl),
    );
    // Review Center
    x -= rev_w + GAP;
    let rev_rect = Rect::new(x, bar.y, rev_w, bar.h);
    let rev_active = app.dune.view == DuneView::Review;
    if rev_active {
        frame.rect_clipped(rev_rect, RADIUS_ROW, p.selected, clip);
    } else if is_hovered(app, rev_rect) {
        frame.rect_clipped(rev_rect, RADIUS_ROW, p.hover, clip);
    }
    let rev_fg = if rev_active { p.text } else { p.text_muted };
    if review_count > 0 {
        icons::list_view(
            frame,
            (rev_rect.x + 12.0, rev_rect.y + rev_rect.h * 0.5),
            rev_fg,
            clip,
        );
        let badge = review_count.to_string();
        ui_text_small(
            frame,
            app,
            rev_rect.x + 24.0,
            rev_rect,
            &badge,
            p.accent,
            clip,
        );
    } else {
        icons::list_view(
            frame,
            (rev_rect.x + rev_rect.w * 0.5, rev_rect.y + rev_rect.h * 0.5),
            rev_fg,
            clip,
        );
    }
    push_hit(app, rev_rect.intersect(clip), DuneAction::ToggleReview);
    // 新建会话
    x -= ICON_BTN + GAP;
    draw_icon_button(
        app,
        frame,
        Rect::new(x, bar.y, ICON_BTN, bar.h),
        clip,
        DuneAction::NewSession,
        |f, c, fg, cl| icons::plus(f, c, 11.0, fg, cl),
    );
}

fn draw_transcript(app: &mut App, frame: &mut Frame<'_>, area: Rect) {
    let p = app.palette.clone();
    if area.h <= 0.0 {
        return;
    }
    if app.dune.turns.is_empty() && !app.dune.busy {
        draw_centered_empty(
            app,
            frame,
            area,
            "How can I help?",
            "Ask about this project, or type / for commands & skills.",
        );
        return;
    }

    let turns = app.dune.turns.clone();
    let expanded = app.dune.expanded.clone();
    let inner_w = (area.w - CARD_PAD * 2.0).max(40.0);
    let mut blocks: Vec<(f32, TurnBlock)> = Vec::new();
    for (idx, turn) in turns
        .iter()
        .rev()
        .take(24)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .enumerate()
    {
        let turn_key = stable_id(&[&turn.id, &turn.created_at.to_string(), &format!("{idx}")]);
        let role_label = match turn.role {
            TurnRole::User => "You",
            TurnRole::Assistant => app.dune.agent.display_name(),
        };
        let mut items = Vec::new();
        let mut h = CARD_PAD + SMALL_LINE_H + 4.0;

        if !turn.thought.is_empty() {
            let tid = format!("thought:{turn_key}");
            let is_open = expanded.contains(&tid);
            items.push(TurnItem::Toggle {
                label: if is_open {
                    "▾ Thinking".to_owned()
                } else {
                    "▸ Thinking".to_owned()
                },
                id: tid,
                h: SMALL_LINE_H + 4.0,
            });
            h += SMALL_LINE_H + 6.0;
            if is_open {
                let text = excerpt(&turn.thought, 4000);
                let lines = wrap_lines(frame, app.fonts.ui_small, &text, inner_w, 40);
                let th = lines.len() as f32 * SMALL_LINE_H + 4.0;
                items.push(TurnItem::Text { lines, muted: true });
                h += th + 4.0;
            }
        }

        if !turn.tool_calls.is_empty() {
            let gid = format!("tools:{turn_key}");
            let is_open = expanded.contains(&gid);
            let running = turn
                .tool_calls
                .iter()
                .any(|t| matches!(t.status.as_str(), "in_progress" | "pending"));
            let label = format!(
                "{} {} {} tool{}",
                if is_open { "▾" } else { "▸" },
                if running { "Running" } else { "Used" },
                turn.tool_calls.len(),
                if turn.tool_calls.len() == 1 { "" } else { "s" }
            );
            items.push(TurnItem::Toggle {
                label,
                id: gid,
                h: SMALL_LINE_H + 4.0,
            });
            h += SMALL_LINE_H + 6.0;
            if is_open {
                for tool in turn.tool_calls.iter().rev().take(15).rev() {
                    let tool_id = format!("tool:{turn_key}:{}", tool.tool_call_id);
                    let open_tool = expanded.contains(&tool_id);
                    let t_label = format!(
                        "{} {} · {}",
                        if open_tool { "▾" } else { "▸" },
                        cap(&tool.title, 80),
                        if tool.status.is_empty() {
                            "ok"
                        } else {
                            &tool.status
                        }
                    );
                    items.push(TurnItem::Toggle {
                        label: t_label,
                        id: tool_id.clone(),
                        h: SMALL_LINE_H + 4.0,
                    });
                    h += SMALL_LINE_H + 4.0;
                    if open_tool {
                        let raw_id = format!("raw:{tool_id}");
                        let show_raw = expanded.contains(&raw_id);
                        items.push(TurnItem::Toggle {
                            label: if show_raw {
                                "Structured view".to_owned()
                            } else {
                                "Raw JSON".to_owned()
                            },
                            id: raw_id,
                            h: SMALL_LINE_H + 2.0,
                        });
                        h += SMALL_LINE_H + 4.0;
                        if show_raw {
                            let j = tool.to_json().write(0);
                            let text = excerpt(&j, 3000);
                            let lines =
                                wrap_lines(frame, app.fonts.ui_small, &text, inner_w - 8.0, 30);
                            let lh = lines.len() as f32 * SMALL_LINE_H + 4.0;
                            items.push(TurnItem::Text { lines, muted: true });
                            h += lh + 4.0;
                        } else {
                            if let Some(inp) = &tool.raw_input {
                                let text = excerpt(inp, 1200);
                                let lines =
                                    wrap_lines(frame, app.fonts.ui_small, &text, inner_w - 8.0, 12);
                                let lh = lines.len() as f32 * SMALL_LINE_H + 4.0;
                                items.push(TurnItem::Text { lines, muted: true });
                                h += lh + 4.0;
                            }
                            if let Some(out) = &tool.raw_output {
                                let text = excerpt(out, 2000);
                                let lines =
                                    wrap_lines(frame, app.fonts.ui_small, &text, inner_w - 8.0, 16);
                                let lh = lines.len() as f32 * SMALL_LINE_H + 4.0;
                                items.push(TurnItem::Text { lines, muted: true });
                                h += lh + 4.0;
                            }
                            if let Some(diff) = &tool.diff {
                                items.push(TurnItem::DiffBtn {
                                    label: format!("Open diff · {}", cap(&diff.path, 50)),
                                    title: tool.title.clone(),
                                    path: diff.path.clone(),
                                    old_text: diff.old_text.clone(),
                                    new_text: diff.new_text.clone(),
                                    h: BTN_H - 2.0,
                                });
                                h += BTN_H + 2.0;
                            }
                            for loc in tool.locations.iter().take(6) {
                                let label = match loc.line {
                                    Some(l) => format!("Open {}:{l}", cap(&loc.path, 50)),
                                    None => format!("Open {}", cap(&loc.path, 50)),
                                };
                                items.push(TurnItem::FileBtn {
                                    label,
                                    path: loc.path.clone(),
                                    line: loc.line,
                                    h: SMALL_LINE_H + 4.0,
                                });
                                h += SMALL_LINE_H + 6.0;
                            }
                        }
                    }
                }
            }
        }

        if !turn.text.is_empty() {
            let limit = if expanded.contains(&format!("msg:{turn_key}")) {
                40_000
            } else {
                8_000
            };
            let text = excerpt(&turn.text, limit);
            if turn.role == TurnRole::Assistant {
                for md in parse_markdown_blocks(&text) {
                    match md {
                        MdBlock::Heading { level, spans } => {
                            let size = match level {
                                1 => app.fonts.ui + 3.0,
                                2 => app.fonts.ui + 2.0,
                                _ => app.fonts.ui + 1.0,
                            };
                            let lines = wrap_spans(frame, size, &spans, inner_w, 12);
                            let lh = lines.len() as f32 * (size + 6.0);
                            items.push(TurnItem::MdText {
                                lines,
                                size,
                                indent: 0.0,
                                quote: false,
                                bold_default: true,
                            });
                            h += lh + 6.0;
                        }
                        MdBlock::Paragraph {
                            spans,
                            indent,
                            quote,
                        } => {
                            let off = (indent as f32 * 14.0) + if quote { 10.0 } else { 0.0 };
                            let avail = (inner_w - off).max(40.0);
                            let lines = wrap_spans(frame, app.fonts.ui, &spans, avail, 80);
                            let lh = lines.len() as f32 * LINE_H;
                            items.push(TurnItem::MdText {
                                lines,
                                size: app.fonts.ui,
                                indent: off,
                                quote,
                                bold_default: false,
                            });
                            h += lh + 6.0;
                        }
                        MdBlock::CodeBlock { lang, code } => {
                            let lines = wrap_lines(
                                frame,
                                app.fonts.ui_small,
                                &code,
                                (inner_w - 16.0).max(40.0),
                                60,
                            );
                            let bh = 26.0 + lines.len().max(1) as f32 * SMALL_LINE_H + 10.0;
                            items.push(TurnItem::CodeBlock {
                                lang,
                                code,
                                lines,
                                h: bh,
                            });
                            h += bh + 8.0;
                        }
                        MdBlock::Rule => {
                            items.push(TurnItem::Rule);
                            h += 12.0;
                        }
                    }
                }
            } else {
                let lines = wrap_lines(frame, app.fonts.ui, &text, inner_w, 200);
                let lh = lines.len() as f32 * LINE_H;
                items.push(TurnItem::Body { lines });
                h += lh + 4.0;
            }
        }
        if !turn.images.is_empty() {
            let label = format!(
                "[{} image attachment{}]",
                turn.images.len(),
                if turn.images.len() == 1 { "" } else { "s" }
            );
            items.push(TurnItem::Text {
                lines: vec![label],
                muted: true,
            });
            h += SMALL_LINE_H + 4.0;
        } else if turn.images_pending {
            items.push(TurnItem::Text {
                lines: vec!["Attachment preview pending session sync.".to_owned()],
                muted: true,
            });
            h += SMALL_LINE_H + 4.0;
        }
        if let Some(err) = &turn.error {
            let text = cap(err, 400);
            let lines = wrap_lines(frame, app.fonts.ui_small, &text, inner_w, 6);
            let lh = lines.len() as f32 * SMALL_LINE_H;
            items.push(TurnItem::Text {
                lines,
                muted: false,
            });
            h += lh + 4.0;
        }
        if let Some(reason) = &turn.stop_reason
            && reason != "end_turn"
        {
            items.push(TurnItem::Text {
                lines: vec![format!("Stopped: {reason}")],
                muted: true,
            });
            h += SMALL_LINE_H + 2.0;
        }
        h += CARD_PAD;
        blocks.push((
            h,
            TurnBlock {
                is_user: turn.role == TurnRole::User,
                role_label: role_label.to_owned(),
                items,
            },
        ));
    }
    if app.dune.busy {
        blocks.push((
            24.0,
            TurnBlock {
                is_user: false,
                role_label: "Working…".to_owned(),
                items: Vec::new(),
            },
        ));
    }

    let total_h: f32 = blocks.iter().map(|(h, _)| h + 10.0).sum();
    let max_scroll = (total_h - area.h).max(0.0);
    app.dune.scroll_from_bottom = app.dune.scroll_from_bottom.clamp(0.0, max_scroll);
    let mut y = if total_h <= area.h {
        area.y
    } else {
        area.bottom() - total_h + app.dune.scroll_from_bottom
    };

    for (bh, block) in blocks {
        let card_rect = Rect::new(area.x, y, area.w, bh);
        y += bh + 10.0;
        if card_rect.bottom() < area.y || card_rect.y > area.bottom() {
            continue;
        }
        if block.is_user {
            draw_card_box(frame, &p, card_rect, RADIUS_ROW + 4.0, p.group_bg, p.border, area);
        }
        let mut cy = card_rect.y + CARD_PAD;
        ui_text_small(
            frame,
            app,
            card_rect.x + CARD_PAD,
            Rect::new(card_rect.x + CARD_PAD, cy, inner_w, SMALL_LINE_H),
            &block.role_label,
            p.text_muted,
            area,
        );
        cy += SMALL_LINE_H + 4.0;
        for item in block.items {
            match item {
                TurnItem::Toggle { label, id, h } => {
                    let r = Rect::new(card_rect.x + CARD_PAD, cy, inner_w, h);
                    if is_hovered(app, r) {
                        frame.rect_clipped(r, RADIUS_ROW, p.hover, area);
                    }
                    let shown =
                        ellipsize(frame, &label, app.fonts.ui_small, inner_w - 4.0).into_owned();
                    ui_text_small(frame, app, r.x + 2.0, r, &shown, p.text_muted, area);
                    push_hit(app, r.intersect(area), DuneAction::ToggleExpanded(id));
                    cy += h + 2.0;
                }
                TurnItem::Text { lines, muted } => {
                    let color = if muted { p.text_muted } else { p.text };
                    for line in lines {
                        ui_text_small(
                            frame,
                            app,
                            card_rect.x + CARD_PAD,
                            Rect::new(card_rect.x + CARD_PAD, cy, inner_w, SMALL_LINE_H),
                            &line,
                            color,
                            area,
                        );
                        cy += SMALL_LINE_H;
                    }
                    cy += 4.0;
                }
                TurnItem::Body { lines } => {
                    for line in lines {
                        ui_text(
                            frame,
                            app,
                            card_rect.x + CARD_PAD,
                            Rect::new(card_rect.x + CARD_PAD, cy, inner_w, LINE_H),
                            &line,
                            p.text,
                            area,
                        );
                        cy += LINE_H;
                    }
                    cy += 4.0;
                }
                TurnItem::MdText {
                    lines,
                    size,
                    indent,
                    quote,
                    bold_default,
                } => {
                    let row_h = if bold_default { size + 6.0 } else { LINE_H };
                    let start_y = cy;
                    for segs in lines {
                        let mut sx = card_rect.x + CARD_PAD + indent;
                        let row = Rect::new(sx, cy, (inner_w - indent).max(20.0), row_h);
                        for seg in segs {
                            let font = if seg.style.code {
                                Font::mono(app.fonts.ui_small)
                            } else if seg.style.bold || bold_default {
                                Font::ui(size).bold()
                            } else if seg.style.italic {
                                Font::ui(size).italic()
                            } else {
                                Font::ui(size)
                            };
                            let w = frame.measure(font, &seg.text);
                            if seg.style.code {
                                let bg = Rect::new(sx - 2.0, cy + 1.0, w + 4.0, row_h - 2.0);
                                frame.rect_clipped(bg, 3.0, p.group_bg, area);
                            }
                            let color = if quote { p.text_muted } else { p.text };
                            let base = ui_baseline(app, row, size);
                            frame.text(font, (sx, base), &seg.text, color, area);
                            sx += w;
                        }
                        cy += row_h;
                    }
                    if quote {
                        let bar = Rect::new(
                            card_rect.x + CARD_PAD + 2.0,
                            start_y + 2.0,
                            2.5,
                            (cy - start_y - 4.0).max(8.0),
                        );
                        frame.rect_clipped(bar, 1.0, p.border, area);
                    }
                    cy += 6.0;
                }
                TurnItem::CodeBlock {
                    lang,
                    code,
                    lines,
                    h,
                } => {
                    let box_r = Rect::new(card_rect.x + CARD_PAD, cy, inner_w, h);
                    draw_card_box(frame, &p, box_r, RADIUS_ROW + 2.0, p.group_bg, p.border, area);
                    let hdr = Rect::new(box_r.x + 10.0, box_r.y + 3.0, box_r.w - 64.0, 20.0);
                    let lang_label = if lang.is_empty() { "code" } else { lang.as_str() };
                    ui_text_small(frame, app, hdr.x, hdr, lang_label, p.text_dim, area);
                    let copy_r = Rect::new(box_r.right() - 52.0, box_r.y + 3.0, 46.0, 20.0);
                    draw_button_pill(
                        app,
                        frame,
                        copy_r,
                        "Copy",
                        false,
                        area,
                        DuneAction::CopyText(code),
                    );
                    frame.rect_clipped(
                        Rect::new(box_r.x + 1.0, box_r.y + 25.0, box_r.w - 2.0, 1.0),
                        0.0,
                        p.border,
                        area,
                    );
                    let mut ly = box_r.y + 30.0;
                    let font = Font::mono(app.fonts.ui_small);
                    for line in lines {
                        let row = Rect::new(box_r.x + 8.0, ly, box_r.w - 16.0, SMALL_LINE_H);
                        let base = ui_baseline(app, row, app.fonts.ui_small);
                        frame.text(font, (row.x, base), &line, p.text, area);
                        ly += SMALL_LINE_H;
                    }
                    cy += h + 8.0;
                }
                TurnItem::Rule => {
                    frame.rect_clipped(
                        Rect::new(card_rect.x + CARD_PAD, cy + 5.0, inner_w, 1.0),
                        0.0,
                        p.border,
                        area,
                    );
                    cy += 12.0;
                }
                TurnItem::DiffBtn {
                    label,
                    title,
                    path,
                    old_text,
                    new_text,
                    h,
                } => {
                    let r = Rect::new(card_rect.x + CARD_PAD, cy, inner_w.min(260.0), h);
                    draw_button_pill(
                        app,
                        frame,
                        r,
                        &label,
                        false,
                        area,
                        DuneAction::OpenDiff {
                            title,
                            path,
                            old_text,
                            new_text,
                        },
                    );
                    cy += h + 4.0;
                }
                TurnItem::FileBtn {
                    label,
                    path,
                    line,
                    h,
                } => {
                    let r = Rect::new(card_rect.x + CARD_PAD, cy, inner_w, h);
                    if is_hovered(app, r) {
                        frame.rect_clipped(r, RADIUS_ROW, p.hover, area);
                    }
                    let shown = ellipsize(frame, &label, app.fonts.ui_small, inner_w).into_owned();
                    ui_text_small(frame, app, r.x + 2.0, r, &shown, p.accent, area);
                    push_hit(app, r.intersect(area), DuneAction::OpenFile { path, line });
                    cy += h + 2.0;
                }
            }
        }
    }
}

struct TurnBlock {
    is_user: bool,
    role_label: String,
    items: Vec<TurnItem>,
}

enum TurnItem {
    Toggle {
        label: String,
        id: String,
        h: f32,
    },
    Text {
        lines: Vec<String>,
        muted: bool,
    },
    Body {
        lines: Vec<String>,
    },
    MdText {
        lines: Vec<Vec<InlineSpan>>,
        size: f32,
        indent: f32,
        quote: bool,
        bold_default: bool,
    },
    CodeBlock {
        lang: String,
        code: String,
        lines: Vec<String>,
        h: f32,
    },
    Rule,
    DiffBtn {
        label: String,
        title: String,
        path: String,
        old_text: String,
        new_text: String,
        h: f32,
    },
    FileBtn {
        label: String,
        path: String,
        line: Option<usize>,
        h: f32,
    },
}

fn draw_review_view(app: &mut App, frame: &mut Frame<'_>, area: Rect) {
    let p = app.palette.clone();
    let mut y = area.y;
    let top_row = Rect::new(area.x, y, area.w, BTN_H);
    draw_button_pill(
        app,
        frame,
        Rect::new(top_row.x, y, 72.0, BTN_H),
        "‹ Chat",
        false,
        area,
        DuneAction::ReviewBack,
    );
    draw_button_pill(
        app,
        frame,
        Rect::new(top_row.x + 80.0, y, 102.0, BTN_H),
        "+ Selection",
        false,
        area,
        DuneAction::ReviewAddSelection,
    );
    y += BTN_H + 10.0;
    ui_text(
        frame,
        app,
        area.x,
        Rect::new(area.x, y, area.w, LINE_H),
        "Review Center",
        p.text,
        area,
    );
    y += LINE_H + 4.0;
    let count_text = format!("{} pending comment(s)", app.dune.review_comments.len());
    ui_text_small(
        frame,
        app,
        area.x,
        Rect::new(area.x, y, area.w, SMALL_LINE_H),
        &count_text,
        p.text_muted,
        area,
    );
    y += SMALL_LINE_H + 10.0;

    if let Some(draft) = app.dune.review_draft.clone() {
        let loc = review_location(&draft.comment, app.dune.cwd.as_deref());
        let h = 114.0;
        let card = Rect::new(area.x, y, area.w, h);
        draw_card_box(frame, &p, card, RADIUS_ROW + 4.0, p.group_bg, p.border, area);
        let loc_shown = ellipsize(frame, &loc, app.fonts.ui_small, card.w - 20.0).into_owned();
        ui_text_small(
            frame,
            app,
            card.x + 10.0,
            Rect::new(card.x + 10.0, card.y + 8.0, card.w - 20.0, SMALL_LINE_H),
            &loc_shown,
            p.text_muted,
            area,
        );
        let input_r = Rect::new(card.x + 10.0, card.y + 28.0, card.w - 20.0, 44.0);
        let border = if app.focus == Focus::DuneReviewDraft {
            p.accent
        } else {
            p.border
        };
        draw_card_box(frame, &p, input_r, RADIUS_ROW, p.popup_bg, border, area);
        let text = if draft.comment.comment.is_empty() {
            "What should change?"
        } else {
            &draft.comment.comment
        };
        let color = if draft.comment.comment.is_empty() {
            p.text_dim
        } else {
            p.text
        };
        let shown = ellipsize(frame, text, app.fonts.ui_small, input_r.w - 14.0).into_owned();
        ui_text_small(frame, app, input_r.x + 7.0, input_r, &shown, color, input_r);
        let save_r = Rect::new(card.x + 10.0, card.bottom() - BTN_H - 8.0, 102.0, BTN_H);
        draw_button_pill(
            app,
            frame,
            save_r,
            "Save comment",
            true,
            area,
            DuneAction::ReviewSave,
        );
        let cancel_r = Rect::new(save_r.right() + GAP, save_r.y, 68.0, BTN_H);
        draw_button_pill(
            app,
            frame,
            cancel_r,
            "Cancel",
            false,
            area,
            DuneAction::ReviewCancel,
        );
        y += h + 10.0;
    }

    let comments = app.dune.review_comments.clone();
    if comments.is_empty() && app.dune.review_draft.is_none() {
        ui_text_small(
            frame,
            app,
            area.x,
            Rect::new(area.x, y, area.w, SMALL_LINE_H),
            "No pending comments. Select code and click + Selection.",
            p.text_muted,
            area,
        );
        return;
    }
    for item in comments {
        if y > area.bottom() {
            break;
        }
        let loc = review_location(&item, app.dune.cwd.as_deref());
        let rel = app
            .dune
            .cwd
            .as_deref()
            .map_or_else(|| item.path.clone(), |c| relative_display(c, &item.path));
        let card = Rect::new(area.x, y, area.w, 68.0);
        draw_card_box(frame, &p, card, RADIUS_ROW + 4.0, p.group_bg, p.border, area);
        let jump_r = Rect::new(card.x + 10.0, card.y + 6.0, (card.w - 114.0).max(60.0), 20.0);
        let jump_text = format!("{rel} · {}", cap(&loc, 40));
        let jump_shown = ellipsize(frame, &jump_text, app.fonts.ui_small, jump_r.w).into_owned();
        ui_text_small(frame, app, jump_r.x, jump_r, &jump_shown, p.accent, area);
        push_hit(
            app,
            jump_r.intersect(area),
            DuneAction::ReviewJump(item.id.clone()),
        );
        draw_button_pill(
            app,
            frame,
            Rect::new(card.right() - 96.0, card.y + 5.0, 42.0, 22.0),
            "Edit",
            false,
            area,
            DuneAction::ReviewEdit(item.id.clone()),
        );
        draw_button_pill(
            app,
            frame,
            Rect::new(card.right() - 48.0, card.y + 5.0, 40.0, 22.0),
            "Del",
            false,
            area,
            DuneAction::ReviewRemove(item.id.clone()),
        );
        let body_shown =
            ellipsize(frame, &item.comment, app.fonts.ui_small, card.w - 20.0).into_owned();
        ui_text_small(
            frame,
            app,
            card.x + 10.0,
            Rect::new(card.x + 10.0, card.y + 34.0, card.w - 20.0, 26.0),
            &body_shown,
            p.text,
            area,
        );
        y += 76.0;
    }
}

fn draw_review_footer(app: &mut App, frame: &mut Frame<'_>, rect: Rect, clip: Rect) {
    let p = app.palette.clone();
    draw_card_box(frame, &p, rect, RADIUS_ROW + 4.0, p.group_bg, p.border, clip);
    let count = app.dune.review_comments.len();
    let hint = if app.dune.review_draft.is_some() {
        "Save or cancel the open comment."
    } else if !app.dune.draft.trim().is_empty() {
        "Includes your current Chat draft."
    } else {
        "Add instructions or attachments in Chat."
    };
    ui_text_small(
        frame,
        app,
        rect.x + 12.0,
        Rect::new(rect.x + 12.0, rect.y + 8.0, rect.w - 24.0, SMALL_LINE_H),
        hint,
        p.text_muted,
        clip,
    );
    let label = if app.dune.busy {
        format!("Queue review ({count})")
    } else {
        format!("Send review ({count})")
    };
    draw_button_pill(
        app,
        frame,
        Rect::new(
            rect.x + 12.0,
            rect.bottom() - BTN_H - 10.0,
            rect.w - 24.0,
            BTN_H,
        ),
        &label,
        count > 0 && app.dune.review_draft.is_none(),
        clip,
        DuneAction::ReviewSend,
    );
}

fn draw_approvals_view(app: &mut App, frame: &mut Frame<'_>, area: Rect) {
    let p = app.palette.clone();
    let mut y = area.y;
    draw_button_pill(
        app,
        frame,
        Rect::new(area.x, y, 108.0, BTN_H),
        "‹ Back to chat",
        false,
        area,
        DuneAction::HideApprovals,
    );
    draw_button_pill(
        app,
        frame,
        Rect::new(area.x + 116.0, y, 76.0, BTN_H),
        "Refresh",
        false,
        area,
        DuneAction::RefreshApprovals,
    );
    y += BTN_H + 10.0;

    let approvals = app.dune.approvals.clone();
    if approvals.is_empty() {
        ui_text_small(
            frame,
            app,
            area.x,
            Rect::new(area.x, y, area.w, SMALL_LINE_H),
            "No dispatch approvals for this workspace.",
            p.text_muted,
            area,
        );
        return;
    }
    for item in approvals.iter().take(20) {
        if y > area.bottom() {
            break;
        }
        let pending = item.status == "pending";
        let h = if pending { 88.0 } else { 56.0 };
        let card = Rect::new(area.x, y, area.w, h);
        draw_card_box(frame, &p, card, RADIUS_ROW + 4.0, p.group_bg, p.border, area);
        let head = format!("{} · {}", item.status, item.title);
        let head_shown = ellipsize(frame, &head, app.fonts.ui_small, card.w - 20.0).into_owned();
        ui_text_small(
            frame,
            app,
            card.x + 10.0,
            Rect::new(card.x + 10.0, card.y + 8.0, card.w - 20.0, SMALL_LINE_H),
            &head_shown,
            p.text,
            area,
        );
        let sum_shown =
            ellipsize(frame, &item.summary, app.fonts.ui_small, card.w - 20.0).into_owned();
        ui_text_small(
            frame,
            app,
            card.x + 10.0,
            Rect::new(card.x + 10.0, card.y + 26.0, card.w - 20.0, SMALL_LINE_H),
            &sum_shown,
            p.text_muted,
            area,
        );
        if pending {
            draw_button_pill(
                app,
                frame,
                Rect::new(card.x + 10.0, card.bottom() - BTN_H - 8.0, 88.0, BTN_H),
                "Approve…",
                true,
                area,
                DuneAction::ConfirmApproval {
                    id: item.id.clone(),
                    approve: true,
                },
            );
            draw_button_pill(
                app,
                frame,
                Rect::new(card.x + 106.0, card.bottom() - BTN_H - 8.0, 74.0, BTN_H),
                "Reject…",
                false,
                area,
                DuneAction::ConfirmApproval {
                    id: item.id.clone(),
                    approve: false,
                },
            );
        }
        y += h + 8.0;
    }
}

fn draw_queue_strip(app: &mut App, frame: &mut Frame<'_>, rect: Rect, clip: Rect) {
    let label = format!(
        "{} queued{} ▾",
        app.dune.queue.len(),
        if app.dune.queue_paused {
            " · paused"
        } else {
            ""
        }
    );
    let resume_w = if app.dune.queue_paused && !app.dune.busy {
        70.0
    } else {
        0.0
    };
    let main_w = (rect.w - resume_w - if resume_w > 0.0 { GAP } else { 0.0 }).max(40.0);
    draw_button_pill(
        app,
        frame,
        Rect::new(rect.x, rect.y, main_w, rect.h),
        &label,
        false,
        clip,
        DuneAction::OpenQueueMenu,
    );
    if resume_w > 0.0 {
        draw_button_pill(
            app,
            frame,
            Rect::new(rect.right() - resume_w, rect.y, resume_w, rect.h),
            "Resume",
            true,
            clip,
            DuneAction::ResumeQueue,
        );
    }
}

fn draw_context_strip(app: &mut App, frame: &mut Frame<'_>, rect: Rect, clip: Rect) {
    let mut x = rect.x;
    if !app.dune.review_comments.is_empty() || app.dune.review_draft.is_some() {
        let label = if app.dune.review_draft.is_some() {
            "Unsaved review draft".to_owned()
        } else {
            format!("{} review comments", app.dune.review_comments.len())
        };
        let w = 138.0;
        draw_button_pill(
            app,
            frame,
            Rect::new(x, rect.y, w, rect.h),
            &label,
            false,
            clip,
            DuneAction::ToggleReview,
        );
        x += w + GAP;
    }
    let refs = app.dune.history_refs.clone();
    for (idx, r) in refs.iter().enumerate() {
        if x + 60.0 > rect.right() {
            break;
        }
        let label = format!("Ref: {} ×", cap(&r.title, 14));
        let w = (frame.measure(Font::ui(app.fonts.ui_small), &label) + 16.0).min(rect.right() - x);
        draw_button_pill(
            app,
            frame,
            Rect::new(x, rect.y, w, rect.h),
            &label,
            false,
            clip,
            DuneAction::RemoveHistoryRef(idx),
        );
        x += w + GAP;
    }
}

fn draw_composer(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    wrapped: &[(String, usize, usize)],
    input_h: f32,
) {
    let p = app.palette.clone();
    let focused = app.focus == Focus::DuneComposer;
    // 不透明卡片底色 + 1px 描边（避免半透明 hover 叠在 accent 上变整块蓝底）。
    let border = if focused { p.accent } else { p.border };
    draw_card_box(frame, &p, rect, RADIUS_ROW + 6.0, p.popup_bg, border, clip);

    let mut y = rect.y + CARD_PAD;
    let inner_x = rect.x + CARD_PAD;
    let inner_w = (rect.w - CARD_PAD * 2.0).max(40.0);

    // 附件条
    if !app.dune.images.is_empty() {
        let mut ax = inner_x;
        let imgs = app.dune.images.clone();
        for img in imgs.iter().take(6) {
            let label = format!("{} ×", img.token);
            let w = (frame.measure(Font::ui(app.fonts.ui_small), &label) + 14.0)
                .min(rect.right() - ax - CARD_PAD);
            if w <= 24.0 {
                break;
            }
            draw_button_pill(
                app,
                frame,
                Rect::new(ax, y, w, 22.0),
                &label,
                false,
                clip,
                DuneAction::RemoveImage(img.token.clone()),
            );
            ax += w + 4.0;
        }
        y += 28.0;
    }

    // 多行文本输入（真实光标位置 + 选区高亮 + IME preedit）
    let input_rect = Rect::new(inner_x, y, inner_w, input_h);
    app.dune.draft_input_rect = input_rect;
    let preedit = if focused {
        app.ime.field_preedit.clone()
    } else {
        String::new()
    };
    if app.dune.draft.is_empty() && preedit.is_empty() {
        ui_text(
            frame,
            app,
            inner_x + 2.0,
            Rect::new(inner_x, y, inner_w, LINE_H),
            "Ask anything… (/ for commands)",
            p.text_dim,
            input_rect,
        );
        if focused {
            frame.rect_clipped(
                Rect::new(inner_x + 1.0, y + 3.0, 1.5, LINE_H - 6.0),
                0.5,
                p.accent,
                input_rect,
            );
        }
    } else {
        let draft = app.dune.draft.clone();
        let cur = app.dune.draft_cursor.min(draft.len());
        let anc = app.dune.draft_anchor.min(draft.len());
        let (sel_lo, sel_hi) = if anc <= cur { (anc, cur) } else { (cur, anc) };
        let font = Font::ui(app.fonts.ui);
        let mut caret_pos: Option<(f32, f32)> = None;
        let mut ly = y;
        for (line_text, ls, le) in wrapped {
            let row = Rect::new(inner_x + 2.0, ly, inner_w - 4.0, LINE_H);
            // 绘制选区高亮
            if sel_lo < sel_hi && sel_hi > *ls && sel_lo < *le {
                let s_off = sel_lo.max(*ls).saturating_sub(*ls).min(line_text.len());
                let e_off = sel_hi.min(*le).saturating_sub(*ls).min(line_text.len());
                if s_off <= e_off && line_text.is_char_boundary(s_off) && line_text.is_char_boundary(e_off) {
                    let sx = row.x + frame.measure(font, &line_text[..s_off]);
                    let sw = frame.measure(font, &line_text[s_off..e_off]).max(4.0);
                    frame.rect_clipped(Rect::new(sx, ly + 1.0, sw, LINE_H - 2.0), 2.0, p.selected, input_rect);
                }
            }
            ui_text(frame, app, row.x, row, line_text, p.text, input_rect);
            if caret_pos.is_none() && cur >= *ls && cur <= *le {
                let c_off = cur.saturating_sub(*ls).min(line_text.len());
                let prefix = if line_text.is_char_boundary(c_off) {
                    &line_text[..c_off]
                } else {
                    line_text.as_str()
                };
                caret_pos = Some((row.x + frame.measure(font, prefix), ly));
            }
            ly += LINE_H;
        }
        if focused {
            let (cx, cy) = caret_pos.unwrap_or((inner_x + 2.0, y));
            if !preedit.is_empty() {
                let pw = frame.measure(font, &preedit);
                let pr = Rect::new(cx, cy, pw, LINE_H);
                frame.rect_clipped(pr, 2.0, p.group_bg, input_rect);
                ui_text(frame, app, cx, pr, &preedit, p.text, input_rect);
                frame.rect_clipped(Rect::new(cx, cy + LINE_H - 2.0, pw, 1.5), 0.0, p.accent, input_rect);
            } else {
                frame.rect_clipped(
                    Rect::new(cx.min(input_rect.right() - 2.0), cy + 3.0, 1.5, LINE_H - 6.0),
                    0.5,
                    p.accent,
                    input_rect,
                );
            }
        }
    }
    y += input_h + 8.0;

    // 底部工具栏：+ Attach | Model Picker | Stop / Send
    let send_w = 58.0;
    let stop_w = if app.dune.busy { 52.0 } else { 0.0 };
    let right_w = send_w + stop_w + if stop_w > 0.0 { GAP } else { 0.0 };
    let model_w = (inner_w - ICON_BTN - right_w - GAP * 2.0).max(48.0);

    draw_icon_button(
        app,
        frame,
        Rect::new(inner_x, y, ICON_BTN, BTN_H),
        clip,
        DuneAction::Attach,
        |f, c, fg, cl| icons::plus(f, c, 11.0, fg, cl),
    );

    let cfg = app.dune.session_config.as_ref();
    let model_name = cfg
        .and_then(|c| c.model_name.as_deref().or(c.model_id.as_deref()))
        .unwrap_or("Model");
    let effort_name = cfg
        .and_then(|c| c.effort_label.as_deref().or(c.effort_id.as_deref()))
        .unwrap_or("");
    let model_label = if effort_name.is_empty() {
        format!("{} · {model_name}", app.dune.agent.short_name())
    } else {
        format!(
            "{} · {model_name} · {effort_name}",
            app.dune.agent.short_name()
        )
    };
    draw_quiet_picker(
        app,
        frame,
        Rect::new(inner_x + ICON_BTN + 2.0, y, model_w, BTN_H),
        &model_label,
        clip,
        DuneAction::OpenModelMenu,
        app.fonts.ui_small,
    );

    let mut rx = inner_x + inner_w;
    rx -= send_w;
    draw_button_pill(
        app,
        frame,
        Rect::new(rx, y, send_w, BTN_H),
        if app.dune.busy { "Queue" } else { "Send" },
        !app.dune.busy,
        clip,
        DuneAction::Send,
    );
    if stop_w > 0.0 {
        rx -= stop_w + GAP;
        draw_button_pill(
            app,
            frame,
            Rect::new(rx, y, stop_w, BTN_H),
            "Stop",
            true,
            clip,
            DuneAction::Stop,
        );
    }
}

fn draw_slash_popup(app: &mut App, frame: &mut Frame<'_>, composer: Rect, clip: Rect) {
    let p = app.palette.clone();
    let total = app.dune.slash_popup.items.len();
    let offset = app.dune.slash_popup.scroll_offset;
    let visible = total.saturating_sub(offset).min(SLASH_VISIBLE_MAX);
    let row_h = 38.0;
    let footer_h = 24.0;
    let pop_h = visible as f32 * row_h + footer_h + 10.0;
    let pop_y = (composer.y - pop_h - 6.0).max(clip.y + TOP_BAR + 4.0);
    let pop = Rect::new(composer.x, pop_y, composer.w, pop_h);

    draw_card_box(
        frame,
        &p,
        pop,
        RADIUS_ROW + 6.0,
        p.popup_bg,
        p.popup_border,
        clip,
    );

    let items: Vec<_> = app.dune.slash_popup.items[offset..offset + visible].to_vec();
    let selected = app.dune.slash_popup.selected;
    let mut y = pop.y + 5.0;
    for (rel, item) in items.iter().enumerate() {
        let abs = offset + rel;
        let r = Rect::new(pop.x + 5.0, y, pop.w - 10.0, row_h);
        let is_sel = abs == selected;
        if is_sel || is_hovered(app, r) {
            frame.rect_clipped(r, RADIUS_ROW, if is_sel { p.selected } else { p.hover }, pop);
        }
        let name = format!("/{}", item.name.trim_start_matches('/'));
        let name_end = ui_text_small(
            frame,
            app,
            r.x + 10.0,
            Rect::new(r.x + 10.0, r.y + 3.0, r.w - 20.0, 16.0),
            &name,
            p.text,
            r,
        );
        if item.kind == SlashItemKind::Skill {
            let badge = Rect::new(name_end + 8.0, r.y + 4.0, 34.0, 14.0);
            frame.rect_clipped(badge, 4.0, p.group_bg, r);
            ui_text_small(frame, app, badge.x + 5.0, badge, "Skill", p.accent, r);
        }
        if !item.description.is_empty() {
            let desc =
                ellipsize(frame, &item.description, app.fonts.ui_small, r.w - 20.0).into_owned();
            ui_text_small(
                frame,
                app,
                r.x + 10.0,
                Rect::new(r.x + 10.0, r.y + 19.0, r.w - 20.0, 15.0),
                &desc,
                p.text_muted,
                r,
            );
        }
        push_hit(app, r.intersect(pop), DuneAction::SlashSelect(abs));
        y += row_h;
    }
    let foot = Rect::new(pop.x + 12.0, pop.bottom() - footer_h, pop.w - 24.0, footer_h);
    frame.rect_clipped(Rect::new(pop.x + 1.0, foot.y, pop.w - 2.0, 1.0), 0.0, p.border, pop);
    ui_text_small(
        frame,
        app,
        foot.x,
        foot,
        "↑↓ select · Tab/Enter insert · Esc close",
        p.text_dim,
        pop,
    );
}

fn draw_menu_overlay(app: &mut App, frame: &mut Frame<'_>, card: Rect) {
    let Some(menu) = app.dune.menu.clone() else {
        return;
    };
    let p = app.palette.clone();
    let filtered = menu.filtered_indices();
    let row_h = 34.0;
    let header_h = 30.0;
    let search_h = if menu.items.len() > 3 || !menu.filter.is_empty() {
        32.0
    } else {
        0.0
    };
    let max_rows = ((card.h - TOP_BAR - 92.0) / row_h).floor().max(2.0) as usize;
    let shown = filtered.len().min(max_rows);
    let empty_h = if shown == 0 { 30.0 } else { 0.0 };
    let h = header_h + search_h + shown as f32 * row_h + empty_h + 8.0;
    let w = (card.w - PAD * 2.0).max(180.0);
    let rect = Rect::new(card.x + PAD, card.y + TOP_BAR + 6.0, w, h);

    draw_card_box(
        frame,
        &p,
        rect,
        RADIUS_ROW + 6.0,
        p.popup_bg,
        p.popup_border,
        card,
    );

    let title_r = Rect::new(rect.x + 12.0, rect.y + 4.0, rect.w - 42.0, 24.0);
    let title_shown = ellipsize(frame, &menu.title, app.fonts.ui_small, title_r.w).into_owned();
    ui_text_small(frame, app, title_r.x, title_r, &title_shown, p.text_muted, rect);
    draw_icon_button(
        app,
        frame,
        Rect::new(rect.right() - 28.0, rect.y + 4.0, 22.0, 22.0),
        rect,
        DuneAction::CloseMenu,
        |f, c, fg, cl| icons::close(f, c, 9.0, fg, cl),
    );
    frame.rect_clipped(
        Rect::new(rect.x + 1.0, rect.y + header_h - 1.0, rect.w - 2.0, 1.0),
        0.0,
        p.border,
        rect,
    );

    let mut y = rect.y + header_h;
    if search_h > 0.0 {
        let sr = Rect::new(rect.x + 8.0, y + 4.0, rect.w - 16.0, 24.0);
        draw_card_box(frame, &p, sr, RADIUS_ROW, p.group_bg, p.border, rect);
        let (st, fg) = if menu.filter.is_empty() {
            ("Type to filter…", p.text_dim)
        } else {
            (menu.filter.as_str(), p.text)
        };
        let shown_st = ellipsize(frame, st, app.fonts.ui_small, sr.w - 14.0).into_owned();
        ui_text_small(frame, app, sr.x + 7.0, sr, &shown_st, fg, sr);
        y += search_h;
    }

    if shown == 0 {
        ui_text_small(
            frame,
            app,
            rect.x + 12.0,
            Rect::new(rect.x + 12.0, y + 6.0, rect.w - 24.0, 18.0),
            "No matching items",
            p.text_dim,
            rect,
        );
        return;
    }

    for (pos, &orig_idx) in filtered.iter().take(shown).enumerate() {
        let item = &menu.items[orig_idx];
        let r = Rect::new(rect.x + 5.0, y, rect.w - 10.0, row_h);
        let is_sel = pos == menu.selected;
        if item.action.is_some() && (is_sel || is_hovered(app, r)) {
            frame.rect_clipped(r, RADIUS_ROW, if is_sel { p.selected } else { p.hover }, rect);
        }
        let label_y = if item.detail.is_some() {
            r.y + 2.0
        } else {
            r.y + 8.0
        };
        let fg = if item.action.is_some() {
            p.text
        } else {
            p.text_muted
        };
        let label_shown =
            ellipsize(frame, &item.label, app.fonts.ui_small, r.w - 16.0).into_owned();
        ui_text_small(
            frame,
            app,
            r.x + 10.0,
            Rect::new(r.x + 10.0, label_y, r.w - 20.0, 16.0),
            &label_shown,
            fg,
            rect,
        );
        if let Some(detail) = &item.detail {
            let det_shown =
                ellipsize(frame, detail, app.fonts.ui_small, r.w - 20.0).into_owned();
            ui_text_small(
                frame,
                app,
                r.x + 10.0,
                Rect::new(r.x + 10.0, r.y + 17.0, r.w - 20.0, 14.0),
                &det_shown,
                p.text_muted,
                rect,
            );
        }
        if item.action.is_some() {
            push_hit(app, r.intersect(rect), DuneAction::MenuSelect(orig_idx));
        }
        y += row_h;
    }
}

/// 按宽度折行并记录每一视觉行在原文中的字节范围 `(text, start_byte, end_byte)`。
fn wrap_lines_with_ranges(
    frame: &mut Frame<'_>,
    font_size: f32,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let w = max_width.max(24.0);
    let mut byte_base = 0usize;
    for raw_line in text.split('\n') {
        let line_len = raw_line.len();
        if raw_line.is_empty() {
            out.push((String::new(), byte_base, byte_base));
            if out.len() >= max_lines {
                return out;
            }
            byte_base = (byte_base + 1).min(text.len());
            continue;
        }
        let mut cur_start = byte_base;
        let mut cur = String::new();
        for (rel, ch) in raw_line.char_indices() {
            let mut next = cur.clone();
            next.push(ch);
            if !cur.is_empty() && frame.measure(Font::ui(font_size), &next) > w {
                let end = byte_base + rel;
                out.push((cur, cur_start, end));
                if out.len() >= max_lines {
                    return out;
                }
                cur_start = end;
                cur = ch.to_string();
            } else {
                cur = next;
            }
        }
        out.push((cur, cur_start, byte_base + line_len));
        if out.len() >= max_lines {
            return out;
        }
        byte_base = (byte_base + line_len + 1).min(text.len());
    }
    if out.is_empty() {
        out.push((String::new(), 0, 0));
    }
    out
}

/// 把内联 Markdown 片段按宽度折成多行。
fn wrap_spans(
    frame: &mut Frame<'_>,
    size: f32,
    spans: &[InlineSpan],
    max_width: f32,
    max_lines: usize,
) -> Vec<Vec<InlineSpan>> {
    let w = max_width.max(24.0);
    let mut lines: Vec<Vec<InlineSpan>> = Vec::new();
    let mut cur_line: Vec<InlineSpan> = Vec::new();
    let mut cur_w = 0.0f32;
    let push_seg = |line: &mut Vec<InlineSpan>, text: &str, style: SpanStyle| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = line.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
        } else {
            line.push(InlineSpan {
                text: text.to_owned(),
                style,
            });
        }
    };
    for span in spans {
        let font = if span.style.code {
            Font::mono((size - 1.0).max(10.0))
        } else if span.style.bold {
            Font::ui(size).bold()
        } else if span.style.italic {
            Font::ui(size).italic()
        } else {
            Font::ui(size)
        };
        for ch in span.text.chars() {
            if ch == '\n' {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
                if lines.len() >= max_lines {
                    return lines;
                }
                continue;
            }
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let cw = frame.measure(font, s);
            if cur_w > 0.0 && cur_w + cw > w {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
                if lines.len() >= max_lines {
                    return lines;
                }
            }
            push_seg(&mut cur_line, s, span.style);
            cur_w += cw;
        }
    }
    if !cur_line.is_empty() {
        lines.push(cur_line);
    }
    lines
}

/// 简单的按宽度折行器（保留显式换行，避免长行溢出面板）。
fn wrap_lines(
    frame: &mut Frame<'_>,
    font_size: f32,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let w = max_width.max(24.0);
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            if out.len() >= max_lines {
                break;
            }
            continue;
        }
        let mut cur = String::new();
        for ch in raw_line.chars() {
            let mut next = cur.clone();
            next.push(ch);
            if !cur.is_empty() && frame.measure(Font::ui(font_size), &next) > w {
                out.push(cur);
                if out.len() >= max_lines {
                    return out;
                }
                cur = ch.to_string();
            } else {
                cur = next;
            }
        }
        out.push(cur);
        if out.len() >= max_lines {
            break;
        }
    }
    out
}
