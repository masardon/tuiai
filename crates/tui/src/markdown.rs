use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

const CODE_BG: Color = Color::Rgb(20, 20, 30);

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans: Vec<Span<'static>> = vec![];
    let mut cur = String::new();
    macro_rules! flush {
        () => {
            if !cur.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut cur), base));
            }
        };
    }
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '`' => {
                let run = chars[i..].iter().take_while(|&&x| x == '`').count();
                if let Some(close) = find_backtick_run(&chars, run, i + run) {
                    flush!();
                    let code: String = chars[i + run..close].iter().collect();
                    spans.push(Span::styled(
                        code,
                        Style::default().fg(Color::Yellow).bg(CODE_BG),
                    ));
                    let close_run = chars[close..].iter().take_while(|&&x| x == '`').count();
                    i = close + close_run;
                    continue;
                }
            }
            '*' | '_' | '~' => {
                let run = chars[i..].iter().take_while(|&&x| x == c).count();
                let valid =
                    (c == '~' && run == 2) || (c != '~' && (run == 1 || run == 2 || run == 3));
                let open_ok = (i == 0 || !is_word(chars[i - 1]))
                    && chars
                        .get(i + run)
                        .map(|n| !n.is_whitespace())
                        .unwrap_or(false);
                if valid && open_ok {
                    if let Some(close) = find_close(&chars, c, run, i + run) {
                        flush!();
                        let inner: String = chars[i + run..close].iter().collect();
                        let style = match (c, run) {
                            ('~', 2) => base.add_modifier(Modifier::CROSSED_OUT),
                            (_, 3) => base
                                .add_modifier(Modifier::BOLD)
                                .add_modifier(Modifier::ITALIC),
                            ('*', 2) | ('_', 2) => base.add_modifier(Modifier::BOLD),
                            _ => base.add_modifier(Modifier::ITALIC),
                        };
                        spans.extend(inline(&inner, style));
                        i = close + run;
                        continue;
                    }
                }
            }
            '!' if chars.get(i + 1) == Some(&'[') => {
                if let Some(label_end) = chars[i + 2..].iter().position(|&x| x == ']') {
                    let le = i + 2 + label_end;
                    if chars.get(le + 1) == Some(&'(') {
                        if let Some(r2) = chars[le + 2..].iter().position(|&x| x == ')') {
                            flush!();
                            let label: String = chars[i + 2..le].iter().collect();
                            spans.push(Span::styled(
                                format!("🖼 {label}"),
                                Style::default()
                                    .fg(Color::Magenta)
                                    .add_modifier(Modifier::ITALIC),
                            ));
                            i = le + 2 + r2 + 1;
                            continue;
                        }
                    }
                }
            }
            '[' => {
                if let Some((label_end, url_end)) =
                    match chars[i + 1..].iter().position(|&x| x == ']') {
                        Some(rel) if chars.get(i + 1 + rel + 1) == Some(&'(') => chars
                            [i + 1 + rel + 2..]
                            .iter()
                            .position(|&x| x == ')')
                            .map(|r2| (i + 1 + rel, i + 1 + rel + 2 + r2)),
                        _ => None,
                    }
                {
                    flush!();
                    let label: String = chars[i + 1..label_end].iter().collect();
                    spans.push(Span::styled(
                        label,
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::UNDERLINED),
                    ));
                    i = url_end + 1;
                    continue;
                }
            }
            _ => {}
        }
        cur.push(c);
        i += 1;
    }
    flush!();
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

fn find_backtick_run(chars: &[char], run: usize, from: usize) -> Option<usize> {
    let mut j = from;
    while j < chars.len() {
        if chars[j] == '`' {
            let found = chars[j..].iter().take_while(|&&x| x == '`').count();
            if found == run {
                return Some(j);
            }
            j += found;
        } else {
            j += 1;
        }
    }
    None
}

fn find_close(chars: &[char], c: char, run: usize, from: usize) -> Option<usize> {
    let mut j = from;
    while j + run <= chars.len() {
        if chars[j..j + run].iter().all(|&x| x == c) {
            let after = chars.get(j + run).copied();
            let boundary_ok =
                after.map(|a| !is_word(a)).unwrap_or(true) && !chars[j - 1].is_whitespace();
            if boundary_ok {
                return Some(j);
            }
            j += run;
        } else {
            j += 1;
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Heading,
    Para,
    List,
    Table,
    Quote,
    Code,
    Hr,
}

fn sep(out: &mut Vec<Line<'static>>, prev: Option<Kind>, next: Kind, saw_blank: bool) {
    if out.is_empty() {
        return;
    }
    if saw_blank || prev != Some(next) || next == Kind::Heading || prev == Some(Kind::Heading) {
        out.push(Line::styled("", Style::default()));
    }
}

fn flush_table(out: &mut Vec<Line<'static>>, rows: &[String]) {
    let parsed: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            r.trim()
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect()
        })
        .filter(|cells: &Vec<String>| {
            !cells
                .iter()
                .all(|c| c.is_empty() || c.trim_matches(['-', ':', ' ']).is_empty())
        })
        .collect();
    if parsed.is_empty() {
        return;
    }
    let cols = parsed.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in &parsed {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for (ri, row) in parsed.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = vec![Span::styled("│ ", dim())];
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" │ ", dim()));
            }
            let pad = widths[i].saturating_sub(cell.chars().count());
            let text = format!("{cell}{}", " ".repeat(pad));
            let style = if ri == 0 {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Reset)
            };
            spans.push(Span::styled(text, style));
        }
        spans.push(Span::styled(" │", dim()));
        out.push(Line::from(spans));
    }
}

pub fn render(text: &str) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = vec![];
    let mut prev: Option<Kind> = None;
    let mut saw_blank = false;
    let mut table: Vec<String> = vec![];
    let base = Style::default().fg(Color::Reset);

    let mut it = text.lines().peekable();
    while let Some(raw) = it.next() {
        let trimmed = raw.trim_start();
        let fence = if trimmed.starts_with("```") {
            Some('`')
        } else if trimmed.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        if let Some(fc) = fence {
            if !table.is_empty() {
                flush_table(&mut out, &table);
                prev = Some(Kind::Table);
                table.clear();
            }
            let lang = trimmed.trim_start_matches(fc).trim().to_lowercase();
            let mut code: Vec<&str> = vec![];
            for cl in it.by_ref() {
                let t = cl.trim_start();
                if t.starts_with("```") || t.starts_with("~~~") {
                    break;
                }
                code.push(cl);
            }
            sep(&mut out, prev, Kind::Code, saw_blank);
            if lang == "mermaid" {
                let src = code.join("\n");
                let rendered = crate::mermaid_render::render(&src);
                if !rendered.is_empty() {
                    out.extend(rendered);
                    prev = Some(Kind::Code);
                    saw_blank = false;
                    continue;
                }
                out.push(Line::styled(
                    "◈ mermaid diagram (source)",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            out.push(Line::styled(
                if lang.is_empty() {
                    "┌─".to_string()
                } else {
                    format!("┌─ {lang}")
                },
                dim(),
            ));
            for cl in &code {
                out.push(Line::from(code_spans(cl, &lang)));
            }
            out.push(Line::styled("└─", dim()));
            prev = Some(Kind::Code);
            saw_blank = false;
            continue;
        }
        if trimmed.is_empty() {
            if !table.is_empty() {
                flush_table(&mut out, &table);
                prev = Some(Kind::Table);
                table.clear();
            }
            saw_blank = true;
            continue;
        }
        if trimmed.starts_with('|') {
            if table.is_empty() {
                sep(&mut out, prev, Kind::Table, saw_blank);
            }
            table.push(raw.to_string());
            saw_blank = false;
            continue;
        }
        if !table.is_empty() {
            flush_table(&mut out, &table);
            prev = Some(Kind::Table);
            table.clear();
        }
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            let mut text = trimmed.trim_start_matches('#').trim().to_string();
            if text.ends_with('#') {
                let stripped = text.trim_end_matches('#');
                if stripped.ends_with(' ') || stripped.is_empty() {
                    text = stripped.trim_end().to_string();
                }
            }
            let color = match level {
                1 => Color::Yellow,
                2 => Color::Cyan,
                3 => Color::Green,
                _ => Color::White,
            };
            sep(&mut out, prev, Kind::Heading, saw_blank);
            let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
            let mut spans = vec![Span::styled("▌ ", style)];
            spans.extend(inline(&text, style));
            out.push(Line::from(spans));
            prev = Some(Kind::Heading);
            saw_blank = false;
        } else if is_hr(trimmed) {
            sep(&mut out, prev, Kind::Hr, saw_blank);
            out.push(Line::styled("─".repeat(40), dim()));
            prev = Some(Kind::Hr);
            saw_blank = false;
        } else if trimmed.starts_with('>') {
            sep(&mut out, prev, Kind::Quote, saw_blank);
            let rest = trimmed.trim_start_matches('>').trim();
            let mut spans = vec![Span::styled("▎ ", dim())];
            spans.extend(inline(
                rest,
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            ));
            out.push(Line::from(spans));
            prev = Some(Kind::Quote);
            saw_blank = false;
        } else if let Some((marker, content, level)) = list_item(trimmed, raw) {
            sep(&mut out, prev, Kind::List, saw_blank);
            let indent = "  ".repeat(level);
            let mut spans: Vec<Span<'static>> = vec![];
            match marker {
                ListMarker::Task(done) => {
                    spans.push(Span::styled(
                        format!("{indent}{} ", if done { "☑" } else { "☐" }),
                        if done {
                            Style::default().fg(Color::Green)
                        } else {
                            dim()
                        },
                    ));
                    let content_style = if done {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        base
                    };
                    spans.extend(inline(content, content_style));
                }
                ListMarker::Bullet => {
                    spans.push(Span::styled(format!("{indent}• "), dim()));
                    spans.extend(inline(content, base));
                }
                ListMarker::Numbered(n) => {
                    spans.push(Span::styled(
                        format!("{indent}{n}. "),
                        Style::default().fg(Color::Yellow),
                    ));
                    spans.extend(inline(content, base));
                }
            }
            out.push(Line::from(spans));
            prev = Some(Kind::List);
            saw_blank = false;
        } else {
            let next_is_setext = matches!(it.peek(), Some(nl)
                if is_setext_underline(nl));
            if next_is_setext {
                let level = if it.peek().unwrap().starts_with('=') {
                    1
                } else {
                    2
                };
                let color = if level == 1 {
                    Color::Yellow
                } else {
                    Color::Cyan
                };
                sep(&mut out, prev, Kind::Heading, saw_blank);
                let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
                let mut spans = vec![Span::styled("▌ ", style)];
                spans.extend(inline(trimmed, style));
                out.push(Line::from(spans));
                it.next();
                prev = Some(Kind::Heading);
                saw_blank = false;
            } else {
                sep(&mut out, prev, Kind::Para, saw_blank);
                out.push(Line::from(inline(raw, base)));
                prev = Some(Kind::Para);
                saw_blank = false;
            }
        }
    }
    if !table.is_empty() {
        flush_table(&mut out, &table);
    }
    out
}

fn is_hr(s: &str) -> bool {
    let markers: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if markers.len() < 3 {
        return false;
    }
    let first = markers[0];
    (first == '-' || first == '*' || first == '_') && markers.iter().all(|c| *c == first)
}

fn is_setext_underline(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    let first = t.chars().next().unwrap();
    (first == '=' || first == '-') && t.chars().all(|c| c == first)
}

const KW: &[&str] = &[
    "fn",
    "let",
    "mut",
    "pub",
    "use",
    "struct",
    "impl",
    "enum",
    "match",
    "if",
    "else",
    "for",
    "while",
    "loop",
    "return",
    "async",
    "await",
    "move",
    "const",
    "static",
    "type",
    "trait",
    "as",
    "class",
    "def",
    "import",
    "from",
    "export",
    "default",
    "new",
    "try",
    "catch",
    "except",
    "finally",
    "raise",
    "throw",
    "with",
    "lambda",
    "func",
    "var",
    "val",
    "package",
    "interface",
    "switch",
    "case",
    "break",
    "continue",
    "do",
    "then",
    "fi",
    "echo",
    "select",
    "insert",
    "update",
    "delete",
    "join",
    "true",
    "false",
    "null",
    "None",
    "True",
    "False",
    "self",
    "this",
    "mod",
    "crate",
    "where",
    "unsafe",
    "dyn",
    "yield",
];

fn comment_prefix(lang: &str) -> &'static str {
    match lang {
        "python" | "py" | "sh" | "bash" | "zsh" | "shell" | "console" | "yaml" | "yml" | "toml"
        | "ruby" | "rb" | "perl" | "r" | "makefile" | "dockerfile" | "ini" | "conf"
        | "properties" => "#",
        "sql" | "lua" | "haskell" | "hs" | "elm" => "--",
        _ => "//",
    }
}

type CodeColor = ratatui::style::Color;

fn code_colors() -> (CodeColor, CodeColor, CodeColor, CodeColor) {
    (
        ratatui::style::Color::Rgb(198, 208, 235),
        ratatui::style::Color::Rgb(220, 130, 255),
        ratatui::style::Color::Rgb(150, 220, 140),
        ratatui::style::Color::Rgb(250, 200, 100),
    )
}

fn code_spans(line: &str, lang: &str) -> Vec<Span<'static>> {
    let (plain, kw_c, str_c, num_c) = code_colors();
    let comment = ratatui::style::Color::Rgb(120, 130, 150);
    let bg = CODE_BG;
    let base = Style::default().fg(plain).bg(bg);
    let cp = comment_prefix(lang);
    let mut spans = vec![Span::styled("│ ", dim())];
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    let mut word = String::new();
    macro_rules! flush_word {
        () => {
            if !word.is_empty() {
                let style = if KW.contains(&word.as_str()) {
                    Style::default()
                        .fg(kw_c)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    base
                };
                spans.push(Span::styled(std::mem::take(&mut word), style));
            }
        };
    }
    while i < chars.len() {
        let rest: String = chars[i..].iter().collect();
        let at_token_start = word.is_empty()
            && (i == 0 || chars[i - 1].is_whitespace() || "([{,;=".contains(chars[i - 1]));
        if at_token_start && rest.starts_with(cp) {
            flush_word!();
            spans.push(Span::styled(
                rest,
                Style::default()
                    .fg(comment)
                    .bg(bg)
                    .add_modifier(Modifier::ITALIC),
            ));
            i = chars.len();
            continue;
        }
        let c = chars[i];
        if c == '"' || c == '\'' {
            let mut j = i + 1;
            while j < chars.len() {
                if chars[j] == '\\' && j + 1 < chars.len() {
                    j += 2;
                    continue;
                }
                if chars[j] == c {
                    j += 1;
                    break;
                }
                j += 1;
            }
            flush_word!();
            let s: String = chars[i..j.min(chars.len())].iter().collect();
            spans.push(Span::styled(s, Style::default().fg(str_c).bg(bg)));
            i = j.min(chars.len());
            continue;
        }
        if c.is_ascii_digit() && word.is_empty() {
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '.' || chars[j] == '_')
            {
                j += 1;
            }
            let s: String = chars[i..j].iter().collect();
            spans.push(Span::styled(s, Style::default().fg(num_c).bg(bg)));
            i = j;
            continue;
        }
        if is_word(c) {
            word.push(c);
        } else {
            flush_word!();
            spans.push(Span::styled(c.to_string(), base));
        }
        i += 1;
    }
    flush_word!();
    if spans.len() == 1 {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

enum ListMarker {
    Bullet,
    Numbered(String),
    Task(bool),
}

fn list_item<'a>(trimmed: &'a str, raw: &'a str) -> Option<(ListMarker, &'a str, usize)> {
    let indent = raw.len() - trimmed.len();
    let level = (indent / 2).min(3);
    for m in ['-', '*', '+'] {
        if let Some(rest) = trimmed.strip_prefix(m) {
            if let Some(content) = rest.strip_prefix(' ') {
                if let Some(done) = task_state(content) {
                    return Some((ListMarker::Task(done), &content[4..], level));
                }
                return Some((ListMarker::Bullet, content, level));
            }
        }
    }
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let rest = &trimmed[digits.len()..];
        if let Some(content) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((ListMarker::Numbered(digits), content, level));
        }
    }
    None
}

fn task_state(content: &str) -> Option<bool> {
    if content.len() >= 4 {
        let b = content.as_bytes();
        if b[0] == b'[' && b[2] == b']' && (b[3] as char) == ' ' {
            return match b[1] {
                b' ' => Some(false),
                b'x' | b'X' => Some(true),
                _ => None,
            };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_headings_code_mermaid() {
        let md = "# Title\n\nSome **bold** and `code`.\n\n```mermaid\nflowchart TD\nA-->B\n```\n- item one\n1. first";
        let lines = render(md);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("▌ Title"), "heading bar: {text}");
        assert!(!text.contains("# Title"), "no literal hashes: {text}");
        assert!(text.contains("◈ mermaid diagram"));
        assert!(text.contains("┌───┐"), "node box rendered: {text}");
        assert!(!text.contains("A-->B"), "no raw mermaid source: {text}");
        assert!(text.contains("• item one"));
        assert!(text.contains("1. first"));
    }

    #[test]
    fn mermaid_unsupported_falls_back_to_source() {
        let lines = render("```mermaid\nerDiagram\nX ||--o{ Y : has\n```");
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("◈ mermaid diagram (source)"));
        assert!(text.contains("erDiagram"));
    }

    #[test]
    fn triple_emphasis_and_nesting() {
        let spans = inline("***both*** here", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "both here");
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert!(spans[0].style.add_modifier.contains(Modifier::ITALIC));

        let spans = inline("**bold _inner_ tail**", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "bold inner tail");
        assert!(!text.contains('_'), "nested marker consumed: {text}");
    }

    #[test]
    fn double_backtick_code_span() {
        let spans = inline("use ``a `b`` now", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "use a `b now");
        assert!(spans
            .iter()
            .any(|s| s.content == "a `b" && s.style.fg == Some(Color::Yellow)));
    }

    #[test]
    fn image_shows_label_not_syntax() {
        let spans = inline("before ![logo](https://x/y.png) after", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "before 🖼 logo after");
        assert!(!text.contains("https"), "no raw url: {text}");
    }

    #[test]
    fn setext_headings_render() {
        let md = "Title Text\n===========\n\nsub head\n-------\n";
        let lines = render(md);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("▌ Title Text"), "h1: {text}");
        assert!(text.contains("▌ sub head"), "h2: {text}");
        assert!(!text.contains("===="), "underline consumed: {text}");
    }

    #[test]
    fn heading_trailing_hashes_stripped() {
        let lines = render("## Title ##\n");
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("▌ Title"), "trailing hashes stripped: {text}");
        assert!(!text.contains("##"), "no raw hashes: {text}");
    }

    #[test]
    fn hr_variants_and_tilde_fence() {
        let md = "- - -\n\n~~~python\nx = 1  # comment\n~~~\n";
        let lines = render(md);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("────"), "hr rendered: {text}");
        assert!(!text.contains("- - -"), "hr marker consumed: {text}");
        assert!(text.contains("┌─ python"), "tilde fence: {text}");
        assert!(text.contains("x = 1"), "code body: {text}");
        assert!(!text.contains("~~~"), "fence consumed: {text}");
    }

    #[test]
    fn code_block_syntax_colors() {
        let spans = code_spans("let x = \"hi\" + 1; // note", "rust");
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        let text = text.strip_prefix("│ ").unwrap_or(&text).to_string();
        assert_eq!(text, "let x = \"hi\" + 1; // note");
        assert!(
            spans.iter().any(|s| s.content == "let"
                && s.style.fg == Some(ratatui::style::Color::Rgb(220, 130, 255))),
            "keyword colored"
        );
        assert!(
            spans.iter().any(|s| s.content == "\"hi\""
                && s.style.fg == Some(ratatui::style::Color::Rgb(150, 220, 140))),
            "string colored"
        );
        assert!(
            spans.iter().any(|s| s.content.starts_with("//")
                && s.style.fg == Some(ratatui::style::Color::Rgb(120, 130, 150))),
            "comment colored"
        );
        assert!(
            spans.iter().any(|s| s.content == "1"
                && s.style.fg == Some(ratatui::style::Color::Rgb(250, 200, 100))),
            "number colored"
        );
    }

    #[test]
    fn inline_styles() {
        let spans = inline("**b** `c` plain", Style::default());
        assert_eq!(spans.len(), 4);
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "b c plain");
        assert!(spans[0].style.add_modifier == ratatui::style::Modifier::BOLD);
        assert!(spans[2].style.fg == Some(Color::Yellow));
    }

    #[test]
    fn underscore_italic_and_snake_case() {
        let spans = inline("some _emphasis_ here", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "some emphasis here");
        assert!(spans
            .iter()
            .any(|s| s.content == "emphasis" && s.style.add_modifier.contains(Modifier::ITALIC)));

        let plain = inline("snake_case_name stays", Style::default());
        let text: String = plain.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "snake_case_name stays");
    }

    #[test]
    fn strikethrough_renders_crossed() {
        let spans = inline("~~removed~~ kept", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "removed kept");
        assert!(spans[0].style.add_modifier.contains(Modifier::CROSSED_OUT));
    }

    #[test]
    fn links_label_only_underlined() {
        let spans = inline("see [docs](https://example.com/x) now", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "see docs now");
        assert!(!text.contains("http"));
        assert!(spans
            .iter()
            .any(|s| s.content == "docs" && s.style.add_modifier.contains(Modifier::UNDERLINED)));
    }

    #[test]
    fn unclosed_markers_stay_literal() {
        let spans = inline("a ** b", Style::default());
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text, "a ** b");
    }

    #[test]
    fn task_list_and_nesting() {
        let md = "- [ ] todo a\n- [x] done b\n  - nested point\n";
        let lines = render(md);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("☐ todo a"));
        assert!(text.contains("☑ done b"));
        assert!(text.contains("  • nested point"));
    }

    #[test]
    fn tables_align_and_drop_separator() {
        let md = "| name | value |\n| --- | ----- |\n| a | 1 |\n| longercell | 22 |";
        let lines = render(md);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("---"), "separator row dropped: {text}");
        assert!(text.contains("│ name       │ value │"), "header: {text}");
        assert!(text.contains("│ a          │ 1     │"), "row a: {text}");
        assert!(text.contains("│ longercell │ 22    │"), "row b: {text}");
    }

    #[test]
    fn airy_spacing_between_blocks() {
        let md = "para one\n\npara two\n\n- item\n\n```rust\nlet x = 1;\n```\nafter";
        let lines = render(md);
        let blanks = lines
            .iter()
            .filter(|l| l.to_string().trim().is_empty())
            .count();
        assert!(
            blanks >= 3,
            "expected blank separators, got {blanks}: {lines:?}"
        );
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("┌─ rust"));
        assert!(text.contains("let x = 1;"));
        assert!(text.contains("└─"));
    }

    #[test]
    fn blockquote_style() {
        let lines = render("> quoted text\n> more");
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("▎ quoted text"));
        assert!(text.contains("▎ more"));
    }

    #[test]
    fn empty_checkbox_list_items_do_not_panic() {
        let lines = render("- [ ]\n- [x]\n- [ ] todo");
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("☐ todo"));
    }
}
