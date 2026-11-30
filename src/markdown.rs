use crate::text::{FontMetrics, SDFTextRenderer, TextVertex};
use crate::theme::{Rgba, Theme};
use crate::ui_rect::{UiRectVertex, push_rect, push_rounded_rect};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ttf_parser::Face;

#[derive(Clone, Debug, PartialEq)]
pub struct MarkdownDoc {
    pub blocks: Vec<MdBlock>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph {
        spans: Vec<MdSpan>,
    },
    CodeBlock {
        lang: Option<String>,
        lines: Vec<Vec<CodeToken>>,
    },
    List {
        ordered_start: Option<u64>,
        items: Vec<MdListItem>,
    },
    BlockQuote {
        blocks: Vec<MdBlock>,
    },
    Table {
        headers: Vec<Vec<MdSpan>>,
        rows: Vec<Vec<Vec<MdSpan>>>,
    },
    ThematicBreak,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MdListItem {
    pub task_checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodeToken {
    pub text: String,
    pub color: Rgba,
    pub italic: bool,
    pub bold: bool,
}

/// Decides whether a completed command's output should be previewed as Markdown.
pub fn is_markdown_output(command: &str, raw_output: &str, had_heavy_ansi: bool) -> bool {
    if raw_output.trim().is_empty() {
        return false;
    }

    let trimmed_cmd = command.trim();
    if !trimmed_cmd.is_empty() {
        // Inspect the last pipeline segment (or whole command).
        let last_segment = trimmed_cmd.rsplit('|').next().unwrap_or(trimmed_cmd).trim();
        let tokens: Vec<&str> = last_segment
            .split_whitespace()
            .map(|t| t.trim_matches(|c| c == '\'' || c == '"'))
            .collect();

        if let Some(&cmd_name) = tokens.first() {
            let base_cmd = std::path::Path::new(cmd_name)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(cmd_name);

            if base_cmd == "md" {
                return true;
            }

            let file_readers = [
                "cat",
                "head",
                "tail",
                "bat",
                "more",
                "sed",
                "awk",
                "type",
                "gc",
                "get-content",
            ];
            if file_readers.contains(&base_cmd)
                && tokens.iter().skip(1).any(|arg| {
                    let lower = arg.to_ascii_lowercase();
                    lower.ends_with(".md")
                        || lower.ends_with(".markdown")
                        || lower.ends_with(".mdx")
                })
            {
                return true;
            }
        }
    }

    if had_heavy_ansi {
        return false;
    }

    // Avoid false positives on diffs and shell scripts.
    let first_non_empty = raw_output
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    if first_non_empty.starts_with("diff --git")
        || first_non_empty.starts_with("#!/")
        || first_non_empty.starts_with("@@ ")
    {
        return false;
    }

    let mut has_atx_heading = false;
    let mut has_fence = false;
    let mut has_list = false;
    let mut has_table_sep = false;

    for line in raw_output.lines().take(200) {
        let t = line.trim_start();
        if let Some(after_hashes) = t.strip_prefix('#') {
            let hashes = 1 + after_hashes.chars().take_while(|&c| c == '#').count();
            if hashes <= 6 {
                let rest = &t[hashes..];
                if rest.starts_with(' ') && !rest.trim().is_empty() {
                    has_atx_heading = true;
                }
            }
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            has_fence = true;
        }
        if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
            has_list = true;
        } else if let Some(dot) = t.find(". ")
            && dot > 0
            && dot <= 3
            && t[..dot].chars().all(|c| c.is_ascii_digit())
        {
            has_list = true;
        }
        if t.starts_with('|') && t.contains("---") {
            has_table_sep = true;
        }
    }

    let has_inline_md =
        raw_output.contains("](") || raw_output.contains("**") || raw_output.contains('`');

    has_atx_heading && (has_fence || has_list || has_table_sep || has_inline_md)
}

#[derive(Default)]
struct SpanStyle {
    bold: bool,
    italic: bool,
    strikethrough: bool,
    link: Option<String>,
}

enum Container {
    Document {
        blocks: Vec<MdBlock>,
    },
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph {
        spans: Vec<MdSpan>,
    },
    CodeBlock {
        lang: Option<String>,
        text: String,
    },
    List {
        ordered_start: Option<u64>,
        items: Vec<MdListItem>,
    },
    ListItem {
        task_checked: Option<bool>,
        blocks: Vec<MdBlock>,
        pending_spans: Vec<MdSpan>,
    },
    BlockQuote {
        blocks: Vec<MdBlock>,
    },
    Table {
        headers: Vec<Vec<MdSpan>>,
        rows: Vec<Vec<Vec<MdSpan>>>,
        in_head: bool,
        current_row: Vec<Vec<MdSpan>>,
        current_cell: Vec<MdSpan>,
        in_cell: bool,
    },
}

pub fn parse_markdown(input: &str) -> MarkdownDoc {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(input, options);

    let mut stack: Vec<Container> = vec![Container::Document { blocks: Vec::new() }];
    let mut style = SpanStyle::default();

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    stack.push(Container::Heading {
                        level: lvl,
                        spans: Vec::new(),
                    });
                }
                Tag::Paragraph => {
                    stack.push(Container::Paragraph { spans: Vec::new() });
                }
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let first = info.split_whitespace().next().unwrap_or("").trim();
                            if first.is_empty() {
                                None
                            } else {
                                Some(first.to_string())
                            }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    stack.push(Container::CodeBlock {
                        lang,
                        text: String::new(),
                    });
                }
                Tag::List(start) => {
                    flush_item_pending_spans(&mut stack);
                    stack.push(Container::List {
                        ordered_start: start,
                        items: Vec::new(),
                    });
                }
                Tag::Item => {
                    stack.push(Container::ListItem {
                        task_checked: None,
                        blocks: Vec::new(),
                        pending_spans: Vec::new(),
                    });
                }
                Tag::BlockQuote(_) => {
                    flush_item_pending_spans(&mut stack);
                    stack.push(Container::BlockQuote { blocks: Vec::new() });
                }
                Tag::Table(_) => {
                    stack.push(Container::Table {
                        headers: Vec::new(),
                        rows: Vec::new(),
                        in_head: false,
                        current_row: Vec::new(),
                        current_cell: Vec::new(),
                        in_cell: false,
                    });
                }
                Tag::TableHead => {
                    if let Some(Container::Table {
                        in_head,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        *in_head = true;
                        current_row.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some(Container::Table { current_row, .. }) = stack.last_mut() {
                        current_row.clear();
                    }
                }
                Tag::TableCell => {
                    if let Some(Container::Table {
                        in_cell,
                        current_cell,
                        ..
                    }) = stack.last_mut()
                    {
                        *in_cell = true;
                        current_cell.clear();
                    }
                }
                Tag::Strong => style.bold = true,
                Tag::Emphasis => style.italic = true,
                Tag::Strikethrough => style.strikethrough = true,
                Tag::Link { dest_url, .. } => style.link = Some(dest_url.to_string()),
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    if let Some(Container::Heading { level, spans }) = stack.pop() {
                        push_block(&mut stack, MdBlock::Heading { level, spans });
                    }
                }
                TagEnd::Paragraph => {
                    if let Some(Container::Paragraph { spans }) = stack.pop() {
                        push_block(&mut stack, MdBlock::Paragraph { spans });
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(Container::CodeBlock { lang, text }) = stack.pop() {
                        let lines = highlight_code(lang.as_deref(), &text);
                        push_block(&mut stack, MdBlock::CodeBlock { lang, lines });
                    }
                }
                TagEnd::List(_) => {
                    if let Some(Container::List {
                        ordered_start,
                        items,
                    }) = stack.pop()
                    {
                        push_block(
                            &mut stack,
                            MdBlock::List {
                                ordered_start,
                                items,
                            },
                        );
                    }
                }
                TagEnd::Item => {
                    flush_item_pending_spans(&mut stack);
                    if let Some(Container::ListItem {
                        task_checked,
                        blocks,
                        ..
                    }) = stack.pop()
                        && let Some(Container::List { items, .. }) = stack.last_mut()
                    {
                        items.push(MdListItem {
                            task_checked,
                            blocks,
                        });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(Container::BlockQuote { blocks }) = stack.pop() {
                        push_block(&mut stack, MdBlock::BlockQuote { blocks });
                    }
                }
                TagEnd::Table => {
                    if let Some(Container::Table { headers, rows, .. }) = stack.pop() {
                        push_block(&mut stack, MdBlock::Table { headers, rows });
                    }
                }
                TagEnd::TableHead => {
                    if let Some(Container::Table {
                        headers,
                        in_head,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        if !current_row.is_empty() {
                            *headers = std::mem::take(current_row);
                        }
                        *in_head = false;
                    }
                }
                TagEnd::TableRow => {
                    if let Some(Container::Table {
                        headers,
                        rows,
                        in_head,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        let row = std::mem::take(current_row);
                        if *in_head {
                            *headers = row;
                        } else {
                            rows.push(row);
                        }
                    }
                }
                TagEnd::TableCell => {
                    if let Some(Container::Table {
                        in_cell,
                        current_cell,
                        current_row,
                        ..
                    }) = stack.last_mut()
                    {
                        current_row.push(std::mem::take(current_cell));
                        *in_cell = false;
                    }
                }
                TagEnd::Strong => style.bold = false,
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strikethrough => style.strikethrough = false,
                TagEnd::Link => style.link = None,
                _ => {}
            },
            Event::Text(text) => {
                if let Some(Container::CodeBlock { text: buf, .. }) = stack.last_mut() {
                    buf.push_str(&text);
                } else {
                    push_span(
                        &mut stack,
                        MdSpan {
                            text: text.to_string(),
                            bold: style.bold,
                            italic: style.italic,
                            strikethrough: style.strikethrough,
                            code: false,
                            link: style.link.clone(),
                        },
                    );
                }
            }
            Event::Code(code) => {
                push_span(
                    &mut stack,
                    MdSpan {
                        text: code.to_string(),
                        bold: style.bold,
                        italic: style.italic,
                        strikethrough: style.strikethrough,
                        code: true,
                        link: style.link.clone(),
                    },
                );
            }
            Event::SoftBreak => {
                if let Some(Container::CodeBlock { text: buf, .. }) = stack.last_mut() {
                    buf.push('\n');
                } else {
                    push_span(
                        &mut stack,
                        MdSpan {
                            text: " ".to_string(),
                            bold: style.bold,
                            italic: style.italic,
                            strikethrough: style.strikethrough,
                            code: false,
                            link: style.link.clone(),
                        },
                    );
                }
            }
            Event::HardBreak => {
                if let Some(Container::CodeBlock { text: buf, .. }) = stack.last_mut() {
                    buf.push('\n');
                } else {
                    push_span(
                        &mut stack,
                        MdSpan {
                            text: "\n".to_string(),
                            bold: style.bold,
                            italic: style.italic,
                            strikethrough: style.strikethrough,
                            code: false,
                            link: style.link.clone(),
                        },
                    );
                }
            }
            Event::Rule => {
                push_block(&mut stack, MdBlock::ThematicBreak);
            }
            Event::TaskListMarker(checked) => {
                if let Some(Container::ListItem { task_checked, .. }) = stack.last_mut() {
                    *task_checked = Some(checked);
                }
            }
            _ => {}
        }
    }

    let blocks = match stack.pop() {
        Some(Container::Document { blocks }) => blocks,
        _ => Vec::new(),
    };

    MarkdownDoc { blocks }
}

fn flush_item_pending_spans(stack: &mut [Container]) {
    if let Some(Container::ListItem {
        blocks,
        pending_spans,
        ..
    }) = stack.last_mut()
        && !pending_spans.is_empty()
    {
        blocks.push(MdBlock::Paragraph {
            spans: std::mem::take(pending_spans),
        });
    }
}

fn push_block(stack: &mut [Container], block: MdBlock) {
    match stack.last_mut() {
        Some(Container::Document { blocks }) => blocks.push(block),
        Some(Container::BlockQuote { blocks }) => blocks.push(block),
        Some(Container::ListItem { blocks, .. }) => blocks.push(block),
        _ => {}
    }
}

fn push_span(stack: &mut [Container], span: MdSpan) {
    match stack.last_mut() {
        Some(Container::Heading { spans, .. }) | Some(Container::Paragraph { spans }) => {
            spans.push(span);
        }
        Some(Container::ListItem { pending_spans, .. }) => {
            pending_spans.push(span);
        }
        Some(Container::Table {
            current_cell,
            in_cell,
            ..
        }) if *in_cell => {
            current_cell.push(span);
        }
        _ => {}
    }
}

pub fn highlight_code(lang: Option<&str>, code: &str) -> Vec<Vec<CodeToken>> {
    let trimmed = code.trim_end_matches('\n');
    let lang_norm = lang.unwrap_or("").to_ascii_lowercase();
    let is_shell = matches!(
        lang_norm.as_str(),
        "" | "sh" | "bash" | "zsh" | "shell" | "console" | "fish"
    );

    trimmed
        .split('\n')
        .map(|line| highlight_line(line, &lang_norm, is_shell))
        .collect()
}

fn highlight_line(line: &str, lang: &str, is_shell: bool) -> Vec<CodeToken> {
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut at_cmd_start = is_shell;

    while i < bytes.len() {
        let ch = line[i..].chars().next().unwrap();

        if ch.is_ascii_whitespace() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            tokens.push(CodeToken {
                text: line[start..i].to_string(),
                color: Theme::FG_PRIMARY,
                italic: false,
                bold: false,
            });
            continue;
        }

        // Line comments
        if (ch == '#' && (is_shell || matches!(lang, "py" | "python" | "toml" | "yaml" | "yml")))
            || (line[i..].starts_with("//") && !line[i..].contains("://"))
        {
            tokens.push(CodeToken {
                text: line[i..].to_string(),
                color: Theme::FG_MUTED,
                italic: true,
                bold: false,
            });
            break;
        }

        // Quoted strings
        if ch == '"' || ch == '\'' || ch == '`' {
            let quote = ch;
            let start = i;
            i += quote.len_utf8();
            let mut escaped = false;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                i += c.len_utf8();
                if escaped {
                    escaped = false;
                } else if c == '\\' && quote != '\'' {
                    escaped = true;
                } else if c == quote {
                    break;
                }
            }
            tokens.push(CodeToken {
                text: line[start..i].to_string(),
                color: Theme::ACCENT_AMBER,
                italic: false,
                bold: false,
            });
            at_cmd_start = false;
            continue;
        }

        // Word / flag / number / path / operator token
        let start = i;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap();
            if c.is_ascii_whitespace() || c == '"' || c == '\'' {
                break;
            }
            if c == '#' && (is_shell || matches!(lang, "py" | "python" | "toml" | "yaml" | "yml")) {
                break;
            }
            i += c.len_utf8();
        }

        let word = &line[start..i];

        if is_shell && matches!(word, "|" | "||" | "&&" | ";" | ">" | ">>" | "<") {
            tokens.push(CodeToken {
                text: word.to_string(),
                color: Theme::ACCENT_CYAN,
                italic: false,
                bold: false,
            });
            at_cmd_start = true;
            continue;
        }

        if word.starts_with('-') && word.len() > 1 {
            tokens.push(CodeToken {
                text: word.to_string(),
                color: Theme::FG_PRIMARY,
                italic: false,
                bold: false,
            });
            at_cmd_start = false;
            continue;
        }

        if is_numeric_or_endpoint(word) {
            tokens.push(CodeToken {
                text: word.to_string(),
                color: Theme::ACCENT_TEAL,
                italic: false,
                bold: false,
            });
            at_cmd_start = false;
            continue;
        }

        if at_cmd_start
            || is_shell_keyword_or_cmd(word)
            || word.starts_with("./")
            || word.starts_with("~/")
        {
            tokens.push(CodeToken {
                text: word.to_string(),
                color: Theme::ACCENT_GREEN,
                italic: false,
                bold: false,
            });
            at_cmd_start = false;
            continue;
        }

        if is_language_keyword(lang, word) {
            tokens.push(CodeToken {
                text: word.to_string(),
                color: Theme::ACCENT_PURPLE,
                italic: false,
                bold: true,
            });
            continue;
        }

        tokens.push(CodeToken {
            text: word.to_string(),
            color: Theme::FG_PRIMARY,
            italic: false,
            bold: false,
        });
        at_cmd_start = false;
    }

    tokens
}

fn is_numeric_or_endpoint(word: &str) -> bool {
    let clean = word.trim_end_matches([',', ';', ')', ']', '}']);
    if clean.is_empty() {
        return false;
    }
    if clean
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == '_')
        && clean.chars().any(|c| c.is_ascii_digit())
    {
        return true;
    }
    // IP:port or host:port
    if let Some((host, port)) = clean.split_once(':')
        && !host.is_empty()
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

fn is_shell_keyword_or_cmd(word: &str) -> bool {
    matches!(
        word,
        "cargo"
            | "rustc"
            | "rustup"
            | "curl"
            | "git"
            | "cd"
            | "ls"
            | "cat"
            | "echo"
            | "printf"
            | "export"
            | "docker"
            | "npm"
            | "pnpm"
            | "uv"
            | "python"
            | "python3"
            | "pip"
            | "make"
            | "cmake"
            | "sudo"
            | "rm"
            | "cp"
            | "mv"
            | "mkdir"
            | "grep"
            | "rg"
            | "find"
            | "head"
            | "tail"
            | "build"
            | "run"
            | "test"
            | "check"
            | "wgpu"
            | "cuda"
            | "if"
            | "then"
            | "else"
            | "fi"
            | "for"
            | "while"
            | "do"
            | "done"
    )
}

fn is_language_keyword(lang: &str, word: &str) -> bool {
    let clean = word.trim_end_matches([':', '(', ')', '{', '}', ';', ',']);
    match lang {
        "rs" | "rust" => matches!(
            clean,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "use"
                | "mod"
                | "match"
                | "if"
                | "else"
                | "for"
                | "while"
                | "loop"
                | "return"
                | "async"
                | "await"
                | "where"
                | "self"
                | "Self"
                | "true"
                | "false"
        ),
        "py" | "python" => matches!(
            clean,
            "def"
                | "class"
                | "import"
                | "from"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "while"
                | "with"
                | "as"
                | "async"
                | "await"
                | "True"
                | "False"
                | "None"
        ),
        "js" | "ts" | "jsx" | "tsx" | "javascript" | "typescript" => matches!(
            clean,
            "function"
                | "const"
                | "let"
                | "var"
                | "import"
                | "export"
                | "from"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "async"
                | "await"
                | "type"
                | "interface"
                | "true"
                | "false"
                | "null"
        ),
        "json" | "toml" | "yaml" | "yml" => matches!(clean, "true" | "false" | "null"),
        _ => false,
    }
}

/// Renders (or measures when `emit == false`) a parsed `MarkdownDoc` and returns its total pixel height.
pub fn layout_markdown(
    doc: &MarkdownDoc,
    origin_x: f32,
    origin_y: f32,
    max_width: f32,
    base_font_size: f32,
    scale: f32,
    surface_w: f32,
    surface_h: f32,
    metrics: &FontMetrics,
    face: &Face,
    rects: &mut Vec<UiRectVertex>,
    texts: &mut Vec<TextVertex>,
    emit: bool,
) -> f32 {
    let mut ctx = MdLayoutCtx {
        base_font_size,
        scale,
        surface_w,
        surface_h,
        metrics,
        face,
        rects,
        texts,
        emit,
    };
    ctx.layout_blocks(
        &doc.blocks,
        origin_x,
        origin_y,
        max_width,
        Theme::FG_PRIMARY,
        false,
    )
}

struct MdLayoutCtx<'a> {
    base_font_size: f32,
    scale: f32,
    surface_w: f32,
    surface_h: f32,
    metrics: &'a FontMetrics,
    face: &'a Face<'a>,
    rects: &'a mut Vec<UiRectVertex>,
    texts: &'a mut Vec<TextVertex>,
    emit: bool,
}

#[derive(Clone)]
struct SpanRun {
    text: String,
    color: Rgba,
    weight: f32,
    italic: bool,
    strikethrough: bool,
    underline: bool,
    code_chip: bool,
}

impl<'a> MdLayoutCtx<'a> {
    fn layout_blocks(
        &mut self,
        blocks: &[MdBlock],
        x: f32,
        y: f32,
        max_width: f32,
        default_fg: Rgba,
        force_italic: bool,
    ) -> f32 {
        let mut cur_y = y;
        let prose_width = max_width.min(920.0 * self.scale);
        let code_width = max_width.min(1140.0 * self.scale);

        for (idx, block) in blocks.iter().enumerate() {
            let is_last = idx + 1 == blocks.len();
            match block {
                MdBlock::Heading { level, spans } => {
                    if idx > 0 {
                        cur_y += match level {
                            1 => 14.0 * self.scale,
                            2 => 14.0 * self.scale,
                            _ => 10.0 * self.scale,
                        };
                    }
                    let (font_size, weight, color) = match level {
                        1 => (self.base_font_size * 1.55, 1.25, Theme::ACCENT_CYAN_BRIGHT),
                        2 => (self.base_font_size * 1.22, 1.05, Theme::ACCENT_CYAN),
                        3 => (self.base_font_size * 1.08, 0.95, Theme::ACCENT_CYAN),
                        _ => (self.base_font_size * 1.0, 0.9, Theme::ACCENT_TEAL),
                    };
                    let h = self.layout_inline_spans(
                        spans,
                        x,
                        cur_y,
                        prose_width,
                        font_size,
                        color,
                        weight,
                        force_italic,
                    );
                    cur_y += h + if is_last { 0.0 } else { 10.0 * self.scale };
                }
                MdBlock::Paragraph { spans } => {
                    let h = self.layout_inline_spans(
                        spans,
                        x,
                        cur_y,
                        prose_width,
                        self.base_font_size,
                        default_fg,
                        0.0,
                        force_italic,
                    );
                    cur_y += h + if is_last { 0.0 } else { 12.0 * self.scale };
                }
                MdBlock::CodeBlock { lang, lines } => {
                    let code_font = self.base_font_size * 0.94;
                    let cell_w = SDFTextRenderer::char_advance(self.metrics, code_font);
                    let line_h = code_font * 1.38;
                    let pad_x = 14.0 * self.scale;
                    let pad_y = 12.0 * self.scale;
                    let inner_w = (code_width - pad_x * 2.0).max(cell_w * 10.0);
                    let max_cols = (inner_w / cell_w).floor().max(1.0) as usize;

                    let visual_lines = count_wrapped_code_lines(lines, max_cols);
                    let box_h = visual_lines.max(1) as f32 * line_h + pad_y * 2.0;

                    if self.emit {
                        push_rounded_rect(
                            self.rects,
                            self.surface_w,
                            self.surface_h,
                            x,
                            cur_y,
                            code_width,
                            box_h,
                            8.0 * self.scale,
                            1.0 * self.scale,
                            Theme::BG_CODE_BLOCK,
                            Theme::BORDER_CODE_BLOCK,
                        );

                        if let Some(lang_str) = lang {
                            let tag_font = self.base_font_size * 0.78;
                            let tag_cw = SDFTextRenderer::char_advance(self.metrics, tag_font);
                            let tag_w = SDFTextRenderer::text_width(lang_str, tag_cw);
                            let tx = x + code_width - pad_x - tag_w;
                            let ty = cur_y + 6.0 * self.scale;
                            SDFTextRenderer::layout_text_styled(
                                self.metrics,
                                self.face,
                                lang_str,
                                tx,
                                ty,
                                tag_cw,
                                tag_font * 1.2,
                                tag_font,
                                self.surface_w,
                                self.surface_h,
                                Theme::FG_DIM.to_linear_f32(),
                                0.0,
                                false,
                                self.texts,
                            );
                        }

                        let mut ly = cur_y + pad_y;
                        for line in lines {
                            let mut col = 0usize;
                            for tok in line {
                                for ch in tok.text.chars() {
                                    if col >= max_cols {
                                        col = 0;
                                        ly += line_h;
                                    }
                                    if ch != ' ' {
                                        SDFTextRenderer::layout_char_styled(
                                            self.metrics,
                                            self.face,
                                            ch,
                                            x + pad_x + col as f32 * cell_w,
                                            ly,
                                            cell_w,
                                            line_h,
                                            code_font,
                                            self.surface_w,
                                            self.surface_h,
                                            tok.color.to_linear_f32(),
                                            if tok.bold { 0.9 } else { 0.0 },
                                            tok.italic,
                                            self.texts,
                                        );
                                    }
                                    col += 1;
                                }
                            }
                            ly += line_h;
                        }
                    }

                    cur_y += box_h + if is_last { 0.0 } else { 14.0 * self.scale };
                }
                MdBlock::List {
                    ordered_start,
                    items,
                } => {
                    let indent = 18.0 * self.scale;
                    let cell_w = SDFTextRenderer::char_advance(self.metrics, self.base_font_size);
                    let line_h = self.base_font_size * 1.42;

                    for (i, item) in items.iter().enumerate() {
                        if let Some(checked) = item.task_checked {
                            let box_sz = 11.0 * self.scale;
                            let bx = x + 2.0 * self.scale;
                            let by = cur_y + (line_h - box_sz) * 0.45;
                            if self.emit {
                                push_rounded_rect(
                                    self.rects,
                                    self.surface_w,
                                    self.surface_h,
                                    bx,
                                    by,
                                    box_sz,
                                    box_sz,
                                    2.5 * self.scale,
                                    1.2 * self.scale,
                                    if checked {
                                        Theme::ACCENT_CYAN.with_alpha(45)
                                    } else {
                                        Rgba::TRANSPARENT
                                    },
                                    if checked {
                                        Theme::ACCENT_CYAN
                                    } else {
                                        Theme::FG_MUTED
                                    },
                                );
                                if checked {
                                    let inner = box_sz * 0.48;
                                    push_rounded_rect(
                                        self.rects,
                                        self.surface_w,
                                        self.surface_h,
                                        bx + (box_sz - inner) * 0.5,
                                        by + (box_sz - inner) * 0.5,
                                        inner,
                                        inner,
                                        1.2 * self.scale,
                                        0.0,
                                        Theme::ACCENT_CYAN,
                                        Rgba::TRANSPARENT,
                                    );
                                }
                            }
                        } else if let Some(start) = ordered_start {
                            let marker = format!("{}.", start + i as u64);
                            if self.emit {
                                SDFTextRenderer::layout_text_styled(
                                    self.metrics,
                                    self.face,
                                    &marker,
                                    x,
                                    cur_y,
                                    cell_w,
                                    line_h,
                                    self.base_font_size,
                                    self.surface_w,
                                    self.surface_h,
                                    Theme::ACCENT_CYAN.to_linear_f32(),
                                    0.6,
                                    false,
                                    self.texts,
                                );
                            }
                        } else if self.emit {
                            let dot_sz = 4.4 * self.scale;
                            push_rounded_rect(
                                self.rects,
                                self.surface_w,
                                self.surface_h,
                                x + 4.0 * self.scale,
                                cur_y + (line_h - dot_sz) * 0.46,
                                dot_sz,
                                dot_sz,
                                dot_sz * 0.5,
                                0.0,
                                Theme::ACCENT_CYAN,
                                Rgba::TRANSPARENT,
                            );
                        }

                        let marker_indent = if ordered_start.is_some() {
                            let digits = (ordered_start.unwrap() + i as u64).to_string().len() + 2;
                            (digits as f32 * cell_w).max(indent)
                        } else {
                            indent
                        };

                        let item_h = self.layout_blocks(
                            &item.blocks,
                            x + marker_indent,
                            cur_y,
                            (max_width - marker_indent).max(80.0 * self.scale),
                            default_fg,
                            force_italic,
                        );
                        cur_y += item_h + 5.0 * self.scale;
                    }
                    if !is_last {
                        cur_y += 8.0 * self.scale;
                    }
                }
                MdBlock::BlockQuote { blocks } => {
                    let pad_l = 14.0 * self.scale;
                    let pad_y = 6.0 * self.scale;
                    let saved_emit = self.emit;
                    self.emit = false;
                    let inner_h = self.layout_blocks(
                        blocks,
                        x + pad_l,
                        cur_y + pad_y,
                        (prose_width - pad_l - 10.0 * self.scale).max(80.0 * self.scale),
                        Theme::FG_MUTED,
                        true,
                    );
                    self.emit = saved_emit;
                    let box_h = inner_h + pad_y * 2.0;

                    if self.emit {
                        push_rounded_rect(
                            self.rects,
                            self.surface_w,
                            self.surface_h,
                            x,
                            cur_y,
                            prose_width,
                            box_h,
                            6.0 * self.scale,
                            0.0,
                            Theme::BG_BLOCKQUOTE,
                            Rgba::TRANSPARENT,
                        );
                        push_rounded_rect(
                            self.rects,
                            self.surface_w,
                            self.surface_h,
                            x,
                            cur_y + 2.0 * self.scale,
                            3.0 * self.scale,
                            (box_h - 4.0 * self.scale).max(2.0),
                            1.5 * self.scale,
                            0.0,
                            Theme::ACCENT_CYAN,
                            Rgba::TRANSPARENT,
                        );
                        self.layout_blocks(
                            blocks,
                            x + pad_l,
                            cur_y + pad_y,
                            (prose_width - pad_l - 10.0 * self.scale).max(80.0 * self.scale),
                            Theme::FG_MUTED,
                            true,
                        );
                    }
                    cur_y += box_h + if is_last { 0.0 } else { 12.0 * self.scale };
                }
                MdBlock::Table { headers, rows } => {
                    let h = self.layout_table(headers, rows, x, cur_y, code_width);
                    cur_y += h + if is_last { 0.0 } else { 14.0 * self.scale };
                }
                MdBlock::ThematicBreak => {
                    let pad = 8.0 * self.scale;
                    if self.emit {
                        push_rect(
                            self.rects,
                            self.surface_w,
                            self.surface_h,
                            x,
                            cur_y + pad,
                            prose_width,
                            1.0 * self.scale,
                            Theme::BORDER_SUBTLE,
                        );
                    }
                    cur_y += pad * 2.0 + if is_last { 0.0 } else { 8.0 * self.scale };
                }
            }
        }

        cur_y - y
    }

    fn layout_table(
        &mut self,
        headers: &[Vec<MdSpan>],
        rows: &[Vec<Vec<MdSpan>>],
        x: f32,
        y: f32,
        max_width: f32,
    ) -> f32 {
        let num_cols = headers
            .len()
            .max(rows.iter().map(|r| r.len()).max().unwrap_or(0))
            .max(1);
        let col_w = max_width / num_cols as f32;
        let pad_x = 10.0 * self.scale;
        let pad_y = 7.0 * self.scale;
        let mut cur_y = y;

        // Header row
        if !headers.is_empty() {
            let row_h = self.measure_table_row(headers, col_w - pad_x * 2.0) + pad_y * 2.0;
            if self.emit {
                push_rounded_rect(
                    self.rects,
                    self.surface_w,
                    self.surface_h,
                    x,
                    cur_y,
                    max_width,
                    row_h,
                    6.0 * self.scale,
                    1.0 * self.scale,
                    Theme::BG_TABLE_HEADER,
                    Theme::BORDER_CODE_BLOCK,
                );
                for (c, cell) in headers.iter().enumerate() {
                    self.layout_inline_spans(
                        cell,
                        x + c as f32 * col_w + pad_x,
                        cur_y + pad_y,
                        (col_w - pad_x * 2.0).max(20.0),
                        self.base_font_size * 0.95,
                        Theme::FG_BRIGHT,
                        0.85,
                        false,
                    );
                }
            }
            cur_y += row_h;
        }

        for (r_idx, row) in rows.iter().enumerate() {
            let row_h = self.measure_table_row(row, col_w - pad_x * 2.0) + pad_y * 2.0;
            if self.emit {
                if r_idx > 0 {
                    push_rect(
                        self.rects,
                        self.surface_w,
                        self.surface_h,
                        x,
                        cur_y,
                        max_width,
                        1.0 * self.scale,
                        Theme::BORDER_SUBTLE,
                    );
                }
                for (c, cell) in row.iter().enumerate() {
                    self.layout_inline_spans(
                        cell,
                        x + c as f32 * col_w + pad_x,
                        cur_y + pad_y,
                        (col_w - pad_x * 2.0).max(20.0),
                        self.base_font_size * 0.95,
                        Theme::FG_PRIMARY,
                        0.0,
                        false,
                    );
                }
            }
            cur_y += row_h;
        }

        cur_y - y
    }

    fn measure_table_row(&mut self, cells: &[Vec<MdSpan>], cell_width: f32) -> f32 {
        let saved_emit = self.emit;
        self.emit = false;
        let mut max_h = self.base_font_size * 1.4;
        for cell in cells {
            let h = self.layout_inline_spans(
                cell,
                0.0,
                0.0,
                cell_width.max(20.0),
                self.base_font_size * 0.95,
                Theme::FG_PRIMARY,
                0.0,
                false,
            );
            max_h = max_h.max(h);
        }
        self.emit = saved_emit;
        max_h
    }

    fn layout_inline_spans(
        &mut self,
        spans: &[MdSpan],
        x: f32,
        y: f32,
        max_width: f32,
        font_size: f32,
        default_fg: Rgba,
        base_weight: f32,
        force_italic: bool,
    ) -> f32 {
        let cell_w = SDFTextRenderer::char_advance(self.metrics, font_size);
        let line_h = font_size * 1.42;
        let chip_pad_x = 5.0 * self.scale;
        let chip_pad_y = 1.5 * self.scale;

        let mut runs: Vec<SpanRun> = Vec::new();
        for span in spans {
            let color = if span.code {
                Theme::FG_INLINE_CODE
            } else if span.link.is_some() {
                Theme::ACCENT_CYAN
            } else {
                default_fg
            };
            let weight = if span.bold {
                base_weight.max(0.95)
            } else {
                base_weight
            };
            let italic = span.italic || force_italic;

            if span.code {
                runs.push(SpanRun {
                    text: span.text.clone(),
                    color,
                    weight,
                    italic,
                    strikethrough: span.strikethrough,
                    underline: false,
                    code_chip: true,
                });
            } else {
                for piece in split_preserving_whitespace_and_newlines(&span.text) {
                    runs.push(SpanRun {
                        text: piece,
                        color,
                        weight,
                        italic,
                        strikethrough: span.strikethrough,
                        underline: span.link.is_some(),
                        code_chip: false,
                    });
                }
            }
        }

        let mut cur_x = x;
        let mut cur_y = y;
        let right_limit = x + max_width.max(cell_w * 4.0);

        for run in runs {
            if run.text == "\n" {
                cur_x = x;
                cur_y += line_h;
                continue;
            }

            let text_w = SDFTextRenderer::text_width(&run.text, cell_w);
            let run_w = if run.code_chip {
                text_w + chip_pad_x * 2.0
            } else {
                text_w
            };

            let is_whitespace = run.text.chars().all(|c| c == ' ');
            if is_whitespace && cur_x == x {
                continue;
            }

            if !is_whitespace && cur_x > x && cur_x + run_w > right_limit {
                cur_x = x;
                cur_y += line_h;
            }

            if self.emit {
                if run.code_chip {
                    push_rounded_rect(
                        self.rects,
                        self.surface_w,
                        self.surface_h,
                        cur_x,
                        cur_y + chip_pad_y,
                        run_w,
                        (line_h - chip_pad_y * 2.0).max(font_size),
                        4.0 * self.scale,
                        0.0,
                        Theme::BG_INLINE_CODE,
                        Rgba::TRANSPARENT,
                    );
                    SDFTextRenderer::layout_text_styled(
                        self.metrics,
                        self.face,
                        &run.text,
                        cur_x + chip_pad_x,
                        cur_y,
                        cell_w,
                        line_h,
                        font_size,
                        self.surface_w,
                        self.surface_h,
                        run.color.to_linear_f32(),
                        run.weight,
                        run.italic,
                        self.texts,
                    );
                } else {
                    SDFTextRenderer::layout_text_styled(
                        self.metrics,
                        self.face,
                        &run.text,
                        cur_x,
                        cur_y,
                        cell_w,
                        line_h,
                        font_size,
                        self.surface_w,
                        self.surface_h,
                        run.color.to_linear_f32(),
                        run.weight,
                        run.italic,
                        self.texts,
                    );
                }

                if run.underline && !is_whitespace {
                    push_rect(
                        self.rects,
                        self.surface_w,
                        self.surface_h,
                        cur_x,
                        cur_y + font_size * 1.16,
                        run_w,
                        1.0 * self.scale,
                        run.color.with_alpha(190),
                    );
                }
                if run.strikethrough && !is_whitespace {
                    push_rect(
                        self.rects,
                        self.surface_w,
                        self.surface_h,
                        cur_x,
                        cur_y + font_size * 0.62,
                        run_w,
                        1.2 * self.scale,
                        run.color.with_alpha(200),
                    );
                }
            }

            cur_x += run_w;
        }

        (cur_y - y) + line_h
    }
}

fn split_preserving_whitespace_and_newlines(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut buf = String::new();
    let mut in_space = false;

    for ch in text.chars() {
        if ch == '\n' {
            if !buf.is_empty() {
                parts.push(std::mem::take(&mut buf));
            }
            parts.push("\n".to_string());
            in_space = false;
        } else if ch == ' ' {
            if !in_space && !buf.is_empty() {
                parts.push(std::mem::take(&mut buf));
            }
            buf.push(' ');
            in_space = true;
        } else {
            if in_space && !buf.is_empty() {
                parts.push(std::mem::take(&mut buf));
            }
            buf.push(ch);
            in_space = false;
        }
    }
    if !buf.is_empty() {
        parts.push(buf);
    }
    parts
}

fn count_wrapped_code_lines(lines: &[Vec<CodeToken>], max_cols: usize) -> usize {
    if lines.is_empty() {
        return 1;
    }
    let mut total = 0usize;
    for line in lines {
        let chars: usize = line.iter().map(|t| t.text.chars().count()).sum();
        if chars == 0 {
            total += 1;
        } else {
            total += chars.div_ceil(max_cols.max(1));
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_markdown_detection() {
        assert!(is_markdown_output("cat README.md", "# Title\nHello", false));
        assert!(is_markdown_output(
            "head -n 20 docs/guide.markdown",
            "plain text",
            false
        ));
        assert!(is_markdown_output(
            "cat notes.txt",
            "# Heading\n\n- item 1\n- item 2\n",
            false
        ));
        assert!(!is_markdown_output("ls -la", "Cargo.toml\nsrc\n", false));
        assert!(!is_markdown_output(
            "git diff",
            "diff --git a/README.md b/README.md\n@@ -1,2 +1,2 @@\n+# Title\n",
            false
        ));
        assert!(!is_markdown_output("cat README.md", "   \n ", false));
    }

    #[test]
    fn test_parse_markdown_blocks() {
        let md = "# burn-vllm\n\nA **Rust** port of `vllm.cpp`.\n\n## Usage\n\n- first\n- second\n\n```sh\ncargo build --release\n```\n";
        let doc = parse_markdown(md);
        assert_eq!(doc.blocks.len(), 5);
        assert!(matches!(doc.blocks[0], MdBlock::Heading { level: 1, .. }));
        assert!(matches!(doc.blocks[1], MdBlock::Paragraph { .. }));
        assert!(matches!(doc.blocks[2], MdBlock::Heading { level: 2, .. }));
        assert!(matches!(doc.blocks[3], MdBlock::List { .. }));
        assert!(matches!(doc.blocks[4], MdBlock::CodeBlock { .. }));
    }

    #[test]
    fn test_highlight_code_shell() {
        let lines = highlight_code(Some("sh"), "cargo build --release # comment");
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0]
                .iter()
                .any(|t| t.text == "cargo" && t.color == Theme::ACCENT_GREEN)
        );
        assert!(lines[0].iter().any(|t| t.text.starts_with('#') && t.italic));
    }

    #[test]
    fn test_layout_markdown_emits_vertices() {
        use crate::text::GlyphInfo;
        use std::collections::HashMap;

        let face = Face::parse(crate::FONT_DATA, 4)
            .unwrap_or_else(|_| Face::parse(crate::FONT_DATA, 0).unwrap());
        let mut ascii_cache = [None; 128];
        for ch in 0..128u8 {
            ascii_cache[ch as usize] = Some(GlyphInfo {
                uv_min: [0.0, 0.0],
                uv_max: [0.1, 0.1],
                offset: [0.0, 0.0],
                size: [500.0, 700.0],
                advance: 600.0,
            });
        }
        let metrics = FontMetrics {
            glyphs: HashMap::new(),
            units_per_em: 1000.0,
            ascender: 800.0,
            descender: -200.0,
            padding: 150.0,
            ascii_cache,
        };

        let doc = parse_markdown("# Title\n\nParagraph with `code`.\n\n```sh\ncargo build\n```\n");
        let mut rects = Vec::new();
        let mut texts = Vec::new();
        let h = layout_markdown(
            &doc, 20.0, 40.0, 800.0, 14.5, 1.0, 1200.0, 800.0, &metrics, &face, &mut rects,
            &mut texts, true,
        );
        assert!(h > 80.0);
        assert!(!rects.is_empty());
        assert!(!texts.is_empty());
    }
}
