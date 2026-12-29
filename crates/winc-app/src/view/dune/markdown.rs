//! 基于 `pulldown-cmark` 的轻量原生消息 Markdown 块解析器。

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// 一段内联样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct SpanStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

/// 一段带样式的内联文本。
#[derive(Debug, Clone)]
pub(super) struct InlineSpan {
    pub text: String,
    pub style: SpanStyle,
}

/// 一个解析后的 Markdown 块。
#[derive(Debug, Clone)]
pub(super) enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
        indent: usize,
        quote: bool,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    Rule,
}

/// 把助手回复文本解析为适合原生面板绘制的 [`MdBlock`] 列表。
pub(super) fn parse_markdown_blocks(source: &str) -> Vec<MdBlock> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(source, opts);
    let mut blocks = Vec::new();
    let mut cur_spans: Vec<InlineSpan> = Vec::new();
    let mut style = SpanStyle::default();
    let mut heading_level: Option<u8> = None;
    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();
    let mut list_depth: usize = 0;
    let mut quote_depth: usize = 0;
    let mut list_prefix: Option<String> = None;
    let mut list_counters: Vec<Option<u64>> = Vec::new();

    let flush_text = |blocks: &mut Vec<MdBlock>,
                      spans: &mut Vec<InlineSpan>,
                      heading: Option<u8>,
                      indent: usize,
                      quote: bool| {
        if spans.is_empty() {
            return;
        }
        let taken = std::mem::take(spans);
        if let Some(level) = heading {
            blocks.push(MdBlock::Heading {
                level,
                spans: taken,
            });
        } else {
            blocks.push(MdBlock::Paragraph {
                spans: taken,
                indent,
                quote,
            });
        }
    };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    heading_level = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        _ => 4,
                    });
                }
                Tag::Paragraph => {
                    if let Some(prefix) = list_prefix.take() {
                        cur_spans.push(InlineSpan {
                            text: prefix,
                            style: SpanStyle::default(),
                        });
                    }
                }
                Tag::BlockQuote(_) => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    quote_depth += 1;
                }
                Tag::List(start) => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    list_depth += 1;
                    list_counters.push(start);
                }
                Tag::Item => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    let prefix = match list_counters.last_mut() {
                        Some(Some(n)) => {
                            let p = format!("{n}. ");
                            *n += 1;
                            p
                        }
                        _ => "• ".to_owned(),
                    };
                    list_prefix = Some(prefix);
                }
                Tag::CodeBlock(kind) => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    in_code_block = true;
                    code_buf.clear();
                    code_lang = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_owned(),
                        CodeBlockKind::Indented => String::new(),
                    };
                }
                Tag::Strong => style.bold = true,
                Tag::Emphasis => style.italic = true,
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    heading_level = None;
                }
                TagEnd::Paragraph => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                }
                TagEnd::Item => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    list_prefix = None;
                }
                TagEnd::List(_) => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    list_depth = list_depth.saturating_sub(1);
                    list_counters.pop();
                }
                TagEnd::BlockQuote(_) => {
                    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                    quote_depth = quote_depth.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    let code = std::mem::take(&mut code_buf);
                    let lang = std::mem::take(&mut code_lang);
                    blocks.push(MdBlock::CodeBlock {
                        lang,
                        code: code.trim_end_matches('\n').to_owned(),
                    });
                }
                TagEnd::Strong => style.bold = false,
                TagEnd::Emphasis => style.italic = false,
                _ => {}
            },
            Event::Text(text) => {
                if in_code_block {
                    code_buf.push_str(&text);
                } else {
                    if let Some(prefix) = list_prefix.take() {
                        cur_spans.push(InlineSpan {
                            text: prefix,
                            style: SpanStyle::default(),
                        });
                    }
                    cur_spans.push(InlineSpan {
                        text: text.into_string(),
                        style,
                    });
                }
            }
            Event::Code(code) => {
                if let Some(prefix) = list_prefix.take() {
                    cur_spans.push(InlineSpan {
                        text: prefix,
                        style: SpanStyle::default(),
                    });
                }
                cur_spans.push(InlineSpan {
                    text: code.into_string(),
                    style: SpanStyle {
                        code: true,
                        ..style
                    },
                });
            }
            Event::SoftBreak | Event::HardBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    cur_spans.push(InlineSpan {
                        text: "\n".to_owned(),
                        style: SpanStyle::default(),
                    });
                }
            }
            Event::Rule => {
                flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
                blocks.push(MdBlock::Rule);
            }
            _ => {}
        }
    }
    flush_text(&mut blocks, &mut cur_spans, heading_level, list_depth, quote_depth > 0);
    blocks
}
