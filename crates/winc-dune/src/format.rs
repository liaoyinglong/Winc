//! 协议数据的安全截断、用量格式化、稳定 ID 与评审批注格式化。

use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use winc_config::Json;

use crate::protocol::ContextUsage;

/// 最大评审批注条数。
pub const MAX_REVIEWS: usize = 50;

/// 按字符数从头截断 `s`，不超过 `max` 个字符。
#[must_use]
pub fn cap(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect()
}

/// 按字符数从尾保留 `s` 的最后 `max` 个字符（用于流式输出或错误摘要）。
#[must_use]
pub fn cap_tail(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_owned();
    }
    s.chars().skip(count - max).collect()
}

/// 按字符数截断并附加省略提示。
#[must_use]
pub fn excerpt(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n… (preview truncated)");
    out
}

/// 计算多个字符串的稳定短哈希 ID（SHA-256 前 20 位十六进制）。
#[must_use]
pub fn stable_id(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            hasher.update([0u8]);
        }
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(20);
    for b in &digest[..10] {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// 格式化 JSON 值为缩进字符串并限制长度。
#[must_use]
pub fn pretty_json(value: &Json, max: usize) -> String {
    match value {
        Json::Null => String::new(),
        Json::String(s) => cap(s, max),
        other => cap(&other.write(0), max),
    }
}

fn format_num(n: f64) -> String {
    if !n.is_finite() {
        return "–".to_owned();
    }
    let rounded = n.round() as i64;
    let neg = rounded < 0;
    let digits = rounded.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if neg {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 把 [`ContextUsage`] 格式化为适合面板或菜单展示的简短行。
#[must_use]
pub fn compact_usage(usage: Option<&ContextUsage>) -> Vec<String> {
    let Some(u) = usage else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if u.context_window.is_finite() && u.context_window > 0.0 && u.used_tokens.is_finite() {
        let pct = ((u.used_tokens / u.context_window) * 100.0).round() as i64;
        lines.push(format!(
            "Context: {} / {} ({pct}%)",
            format_num(u.used_tokens),
            format_num(u.context_window)
        ));
    }
    let cache = u
        .cache_read_tokens
        .map_or_else(|| "–".to_owned(), format_num);
    lines.push(format!(
        "In {} · Out {} · Cache {cache}",
        format_num(u.input_tokens),
        format_num(u.output_tokens)
    ));
    let mut extra = Vec::new();
    if let Some(hit) = u.last_cache_hit_percent.filter(|v| v.is_finite()) {
        extra.push(format!("Cache hit {}%", hit.round() as i64));
    }
    if let Some(tps) = u.tokens_per_second.filter(|v| v.is_finite()) {
        extra.push(format!("{tps:.1} t/s"));
    }
    if let Some(ms) = u.last_turn_duration_ms.filter(|v| v.is_finite()) {
        extra.push(format!("{:.1}s", ms / 1000.0));
    }
    if let Some(cost) = u.cost_usd.filter(|v| v.is_finite()) {
        extra.push(format!("${cost:.4}"));
    }
    if !extra.is_empty() {
        lines.push(extra.join(" · "));
    }
    if let Some(drop) = &u.last_cache_drop {
        lines.push(format!(
            "Cache drop: {}% → {}%",
            format_num(drop.prev_hit_percent),
            format_num(drop.hit_percent)
        ));
    }
    lines
}

/// 评审批注所在的视图侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewSide {
    /// 普通编辑器文件。
    Editor,
    /// Diff 左侧（修改前）。
    Before,
    /// Diff 右侧（修改后）。
    After,
}

/// 评审批注对应的文档位置锚点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewAnchor {
    /// 文档标识。
    pub document: u64,
    /// 文档版本。
    pub revision: u64,
    /// 差异侧版本。
    pub side_revision: u64,
    /// 所属侧。
    pub side: ReviewSide,
    /// 1-indexed 行号。
    pub line: usize,
}

/// 一条待发送给 Agent 的代码评审批注。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    /// 唯一 ID。
    pub id: String,
    /// 绝对文件路径。
    pub path: String,
    /// 起始行号（1-indexed）。
    pub start_line: usize,
    /// 结束行号（1-indexed）。
    pub end_line: usize,
    /// 捕获的代码片段快照。
    pub code_snippet: String,
    /// 用户批注正文。
    pub comment: String,
    /// 原文位置锚点（可能为空）。
    pub anchor: Option<ReviewAnchor>,
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// 校验并解析项目内的绝对文件路径。
///
/// # Errors
/// 当 `cwd` 为空、`path` 为空或路径超出项目根目录时返回错误说明。
pub fn project_path(cwd: Option<&str>, path: &str) -> Result<String, String> {
    let cwd = cwd.filter(|c| !c.is_empty()).ok_or("Review requires a project file.")?;
    if path.is_empty() {
        return Err("Review requires a project file.".to_owned());
    }
    let root = normalize_path(Path::new(cwd));
    let raw = Path::new(path);
    let full = if raw.is_absolute() {
        normalize_path(raw)
    } else {
        normalize_path(&root.join(raw))
    };
    if !full.starts_with(&root) || full == root {
        return Err("Review requires a file inside this project.".to_owned());
    }
    Ok(full.to_string_lossy().into_owned())
}

/// 返回相对于 `cwd` 的显示路径（不在项目下时原样返回）。
#[must_use]
pub fn relative_display(cwd: &str, path: &str) -> String {
    let root = Path::new(cwd);
    let full = Path::new(path);
    full.strip_prefix(root)
        .map_or_else(|_| path.to_owned(), |rel| rel.to_string_lossy().into_owned())
}

/// 格式化评审批注的位置标签（例如 `src/main.rs:10-14 (after / modified line)`）。
#[must_use]
pub fn review_location(item: &ReviewComment, cwd: Option<&str>) -> String {
    let shown = cwd.map_or_else(|| item.path.clone(), |c| relative_display(c, &item.path));
    let range = if item.end_line != item.start_line {
        format!("{}-{}", item.start_line, item.end_line)
    } else {
        item.start_line.to_string()
    };
    let side = match item.anchor.as_ref().map(|a| a.side) {
        Some(ReviewSide::Before) => " (before / original line)",
        Some(ReviewSide::After) => " (after / modified line)",
        _ => "",
    };
    format!("{shown}:{range}{side}")
}

/// 把所有待发送的评审批注序列化为发送给 Agent 的 Markdown 文本块。
#[must_use]
pub fn review_text(items: &[ReviewComment]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut blocks = Vec::with_capacity(items.len());
    for item in items {
        let mut max_ticks = 2usize;
        let mut run = 0usize;
        for ch in item.code_snippet.chars() {
            if ch == '`' {
                run += 1;
                if run > max_ticks {
                    max_ticks = run;
                }
            } else {
                run = 0;
            }
        }
        let fence = "`".repeat(max_ticks + 1);
        let loc = review_location(item, None);
        blocks.push(format!(
            "- {loc}\n  {}\n{fence}\n{}\n{fence}",
            item.comment, item.code_snippet
        ));
    }
    format!("Review comments:\n{}", blocks.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_num_and_usage() {
        assert_eq!(format_num(12345.0), "12,345");
        let lines = compact_usage(Some(&ContextUsage {
            used_tokens: 15000.0,
            context_window: 100000.0,
            input_tokens: 1000.0,
            output_tokens: 500.0,
            cache_read_tokens: Some(8000.0),
            last_cache_hit_percent: Some(80.0),
            tokens_per_second: Some(42.5),
            last_turn_duration_ms: Some(2500.0),
            cost_usd: Some(0.0123),
            last_cache_drop: None,
        }));
        assert_eq!(lines[0], "Context: 15,000 / 100,000 (15%)");
        assert_eq!(lines[1], "In 1,000 · Out 500 · Cache 8,000");
        assert_eq!(lines[2], "Cache hit 80% · 42.5 t/s · 2.5s · $0.0123");
    }

    #[test]
    fn project_path_rejects_escape() {
        assert!(project_path(Some("/repo"), "/etc/passwd").is_err());
        assert!(project_path(Some("/repo"), "../secret").is_err());
        assert_eq!(
            project_path(Some("/repo"), "src/lib.rs").unwrap(),
            "/repo/src/lib.rs"
        );
    }

    #[test]
    fn review_text_uses_longer_fence() {
        let item = ReviewComment {
            id: "1".to_owned(),
            path: "/repo/a.md".to_owned(),
            start_line: 3,
            end_line: 3,
            code_snippet: "```rust\nfn f() {}\n```".to_owned(),
            comment: "Fix this".to_owned(),
            anchor: None,
        };
        let out = review_text(&[item]);
        assert!(out.contains("````\n```rust"));
    }
}
