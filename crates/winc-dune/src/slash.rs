//! `/` 和 `$` 斜杠命令 / Skill 触发检测、模糊匹配排序与引用格式化。

use crate::protocol::{SlashCommandItem, SlashItemKind, TurnSkillRef};

/// 触发词匹配结果（字符偏移为 UTF-8 字节索引）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashTriggerMatch {
    /// 触发字符：`/` 或 `$`。
    pub trigger: char,
    /// 触发字符后的查询文本。
    pub query: String,
    /// 触发字符在原文中的字节起始位置。
    pub range_start: usize,
    /// 光标在原文中的字节结束位置。
    pub range_end: usize,
    /// 触发词前是否只有空白字符（`/` 在开头时同时显示命令和 Skill）。
    pub is_at_prompt_start: bool,
}

/// Referenced skills 块标题。
pub const REFERENCED_SKILLS_HEADER: &str =
    "Referenced skills (read the SKILL.md file and follow its instructions):";

fn is_cjk_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '！'
            | '？'
            | '；'
            | '：'
            | '、'
            | '（'
            | '）'
            | '【'
            | '】'
            | '《'
            | '》'
            | '「'
            | '」'
            | '『'
            | '』'
            | '“'
            | '”'
            | '‘'
            | '’'
    )
}

fn is_boundary_before(ch: char) -> bool {
    ch.is_whitespace() || is_cjk_punctuation(ch)
}

fn is_currency_amount(query: &str) -> bool {
    let mut chars = query.chars().peekable();
    if chars.peek() == Some(&'.') {
        chars.next();
    }
    match chars.peek() {
        Some(c) if c.is_ascii_digit() => {}
        _ => return false,
    }
    let rest: String = chars.collect();
    // 只有数字、常见千分位/小数点/数量级后缀/范围/比例字符时视为金额。
    rest.chars().all(|c| {
        c.is_ascii_digit()
            || matches!(
                c,
                ',' | '.' | '_' | '-' | '–' | '+' | '%' | '/' | 'k' | 'K' | 'm' | 'M' | 'b' | 'B'
                    | 't' | 'T' | 'n' | 'e' | 'E'
            )
            || c.is_ascii_alphabetic()
    }) && query
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '_'))
        .any(|c| c.is_ascii_digit())
        && {
            let suffix = query.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, '.' | ',' | '_')
            });
            suffix.is_empty()
                || matches!(
                    suffix.to_ascii_lowercase().as_str(),
                    "k" | "m" | "b" | "t" | "mn" | "bn" | "tn" | "%"
                )
        }
}

/// 在 `cursor`（字节偏移，会向下对齐到字符边界）处检测活跃的 `/` 或 `$` 触发词。
///
/// - `/` 在开头时允许命令与 Skill；在句中空白/标点后仅允许 Skill。
/// - 拒绝包含第二个 `/` 或 `\` 的路径（如 `/src/a.ts`）。
/// - `$` 拒绝类似 `$10k` 的金额。
#[must_use]
pub fn detect_slash_trigger(text: &str, cursor_input: usize) -> Option<SlashTriggerMatch> {
    let mut cursor = cursor_input.min(text.len());
    while cursor > 0 && !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    if cursor == 0 {
        return None;
    }

    let before = &text[..cursor];
    let mut token_start = 0;
    for (idx, ch) in before.char_indices().rev() {
        if is_boundary_before(ch) {
            token_start = idx + ch.len_utf8();
            break;
        }
    }

    let token = &text[token_start..cursor];
    let mut token_chars = token.chars();
    let trigger = token_chars.next()?;
    if trigger != '/' && trigger != '$' {
        return None;
    }

    // 也检查光标后的同一单词，防止 `/src/a.ts` 光标在第二个 `/` 之前时误触发。
    let after = &text[cursor..];
    let word_end_rel = after
        .char_indices()
        .find(|(_, ch)| is_boundary_before(*ch))
        .map_or(after.len(), |(idx, _)| idx);
    let full_rest = &text[token_start + trigger.len_utf8()..cursor + word_end_rel];
    if trigger == '/' && (full_rest.contains('/') || full_rest.contains('\\')) {
        return None;
    }

    let query = &token[trigger.len_utf8()..];
    if trigger == '$' && !query.is_empty() && is_currency_amount(query) {
        return None;
    }

    let is_at_prompt_start = text[..token_start].trim().is_empty();
    Some(SlashTriggerMatch {
        trigger,
        query: query.to_owned(),
        range_start: token_start,
        range_end: cursor,
        is_at_prompt_start,
    })
}

fn score_item(item: &SlashCommandItem, raw_query: &str) -> Option<u8> {
    let q = raw_query.trim().to_lowercase();
    if q.is_empty() {
        return Some(if item.kind == SlashItemKind::Command {
            0
        } else {
            1
        });
    }

    let (is_skill_prefix, normalized) = match q.strip_prefix("skill:") {
        Some(rest) => (true, rest),
        None => (false, q.as_str()),
    };
    if is_skill_prefix && item.kind != SlashItemKind::Skill {
        return None;
    }
    if normalized.is_empty() {
        return (item.kind == SlashItemKind::Skill).then_some(0);
    }

    let name = item.name.trim_start_matches('/').to_lowercase();
    let desc = item.description.to_lowercase();

    if name == normalized {
        return Some(0);
    }
    if name.starts_with(normalized) {
        return Some(1);
    }
    if name
        .split(['-', ':', '_', ' ', '/'])
        .any(|part| part.starts_with(normalized))
    {
        return Some(2);
    }
    if name.contains(normalized) {
        return Some(3);
    }
    if desc.contains(normalized) {
        return Some(4);
    }

    // 名称子序列模糊匹配。
    let mut qi = normalized.chars().peekable();
    for ch in name.chars() {
        if qi.peek() == Some(&ch) {
            qi.next();
            if qi.peek().is_none() {
                return Some(5);
            }
        }
    }

    if item.kind == SlashItemKind::Skill && "skill".starts_with(&q) {
        return Some(6);
    }
    None
}

/// 内置斜杠命令（当前包含 `/new`）。
#[must_use]
pub fn builtin_slash_commands() -> Vec<SlashCommandItem> {
    vec![SlashCommandItem {
        name: "new".to_owned(),
        description: "Start a new conversation thread".to_owned(),
        kind: SlashItemKind::Command,
        insert_text: Some("/new".to_owned()),
        source: Some("builtin".to_owned()),
        file_path: None,
    }]
}

/// 按匹配度、类型（命令优先）、名称长度与字典序筛选并排序候选列表。
#[must_use]
pub fn filter_and_rank_slash_items(
    items: &[SlashCommandItem],
    trigger: &SlashTriggerMatch,
    limit: usize,
) -> Vec<SlashCommandItem> {
    let allow_commands = trigger.trigger == '/' && trigger.is_at_prompt_start;
    let mut scored: Vec<(u8, u8, usize, &SlashCommandItem)> = Vec::new();
    for item in items {
        if !allow_commands && item.kind != SlashItemKind::Skill {
            continue;
        }
        if let Some(rank) = score_item(item, &trigger.query) {
            let kind_order = if item.kind == SlashItemKind::Command {
                0
            } else {
                1
            };
            scored.push((rank, kind_order, item.name.len(), item));
        }
    }
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.name.to_lowercase().cmp(&b.3.name.to_lowercase()))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, item)| item.clone())
        .collect()
}

/// 把选中的候选项插入 `text`，替换 `trigger` 范围并追加空格。
/// 返回 `(新文本, 新光标字节偏移)`。
#[must_use]
pub fn apply_slash_insertion(
    text: &str,
    trigger: &SlashTriggerMatch,
    item: &SlashCommandItem,
) -> (String, usize) {
    let inserted = match item.insert_text.as_deref() {
        Some(v) if !v.is_empty() => v.to_owned(),
        _ => format!("/{}", item.name.trim_start_matches('/')),
    };
    let start = trigger.range_start.min(text.len());
    let end = trigger.range_end.min(text.len()).max(start);
    let mut out = String::with_capacity(text.len() + inserted.len() + 1);
    out.push_str(&text[..start]);
    out.push_str(&inserted);
    let suffix = &text[end..];
    if !suffix.starts_with(char::is_whitespace) {
        out.push(' ');
    }
    let caret = out.len();
    out.push_str(suffix);
    (out, caret)
}

/// 从提示词中提取引用的 Skill（仅 `agy` 发送时附带）。
#[must_use]
pub fn skill_context(text: &str, commands: &[SlashCommandItem]) -> Vec<TurnSkillRef> {
    let mut tokens: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        if let Some(rest) = word.strip_prefix('/') {
            let clean = rest
                .trim_start_matches("skill:")
                .trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '-'));
            if !clean.is_empty() && !tokens.contains(&clean) {
                tokens.push(clean);
            }
        } else if let Some(rest) = word.strip_prefix('$') {
            let clean = rest
                .trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '-'));
            if !clean.is_empty() && !tokens.contains(&clean) {
                tokens.push(clean);
            }
        }
    }
    commands
        .iter()
        .filter(|s| s.kind == SlashItemKind::Skill)
        .filter_map(|s| {
            let fp = s.file_path.as_deref()?;
            let clean_name = s.name.trim_start_matches('/');
            tokens.contains(&clean_name).then(|| TurnSkillRef {
                name: s.name.clone(),
                file_path: fp.to_owned(),
            })
        })
        .collect()
}

/// 把引用的 Skill 列表格式化为发给 Agent 的附加说明块。
#[must_use]
pub fn format_referenced_skills_block(skills: &[TurnSkillRef]) -> String {
    let lines: Vec<String> = skills
        .iter()
        .filter(|s| !s.file_path.is_empty())
        .map(|s| format!("- {}: {}", s.name, s.file_path))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("{REFERENCED_SKILLS_HEADER}\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_items() -> Vec<SlashCommandItem> {
        vec![
            SlashCommandItem {
                name: "review".to_owned(),
                description: "Review pending code changes".to_owned(),
                kind: SlashItemKind::Command,
                insert_text: None,
                source: None,
                file_path: None,
            },
            SlashCommandItem {
                name: "fstack-build".to_owned(),
                description: "Execute an approved plan".to_owned(),
                kind: SlashItemKind::Skill,
                insert_text: Some("/fstack-build".to_owned()),
                source: None,
                file_path: Some("/skills/fstack-build/SKILL.md".to_owned()),
            },
            SlashCommandItem {
                name: "d-commit-changes".to_owned(),
                description: "Organize git changes into commits".to_owned(),
                kind: SlashItemKind::Skill,
                insert_text: Some("/d-commit-changes".to_owned()),
                source: None,
                file_path: Some("/skills/d-commit/SKILL.md".to_owned()),
            },
        ]
    }

    #[test]
    fn detect_slash_and_reject_paths_and_currency() {
        let t = detect_slash_trigger("/rev", 4).unwrap();
        assert_eq!(t.trigger, '/');
        assert_eq!(t.query, "rev");
        assert!(t.is_at_prompt_start);

        assert!(detect_slash_trigger("/src/a.ts", 4).is_none());
        assert!(detect_slash_trigger("cost $10k", 9).is_none());

        let mid = detect_slash_trigger("请用 $fst", "请用 $fst".len()).unwrap();
        assert_eq!(mid.trigger, '$');
        assert_eq!(mid.query, "fst");
        assert!(!mid.is_at_prompt_start);
    }

    #[test]
    fn rank_prefers_exact_and_prefix_and_fuzzy() {
        let items = sample_items();
        let t = detect_slash_trigger("/bui", 4).unwrap();
        let ranked = filter_and_rank_slash_items(&items, &t, 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].name, "fstack-build");

        let t2 = detect_slash_trigger("hello /rev", 10).unwrap();
        assert!(!t2.is_at_prompt_start);
        let ranked2 = filter_and_rank_slash_items(&items, &t2, 10);
        // 句中不允许 command，只允许 skill。
        assert!(ranked2.is_empty());

        let t3 = detect_slash_trigger("/git", 4).unwrap();
        let ranked3 = filter_and_rank_slash_items(&items, &t3, 10);
        assert_eq!(ranked3[0].name, "d-commit-changes");
    }

    #[test]
    fn insert_replaces_trigger_token() {
        let items = sample_items();
        let t = detect_slash_trigger("help /fs now", 8).unwrap();
        let (out, caret) = apply_slash_insertion("help /fs now", &t, &items[1]);
        assert_eq!(out, "help /fstack-build now");
        assert_eq!(caret, "help /fstack-build".len());
    }
}
