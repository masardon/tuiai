use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

fn heading(text: &str, level: usize) -> Line<'static> {
    let color = match level {
        1 => Color::Yellow,
        2 => Color::Cyan,
        3 => Color::Green,
        _ => Color::White,
    };
    Line::styled(
        format!("{} {}", "#".repeat(level), text),
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    )
}

pub fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = vec![];
    let mut cur = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut in_code = false;

    macro_rules! flush {
        () => {
            if !cur.is_empty() {
                let mut style = if in_code {
                    Style::default().fg(Color::Yellow)
                } else {
                    base
                };
                if !in_code {
                    if bold {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    if italic {
                        style = style.add_modifier(Modifier::ITALIC);
                    }
                }
                spans.push(Span::styled(std::mem::take(&mut cur), style));
            }
        };
    }

    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' if !in_code => {
                flush!();
                in_code = true;
            }
            '`' => {
                flush!();
                in_code = false;
            }
            '*' if !in_code && chars.peek() == Some(&'*') => {
                chars.next();
                flush!();
                bold = !bold;
            }
            '*' if !in_code => {
                flush!();
                italic = !italic;
            }
            '[' if !in_code => {
                let mut label = String::new();
                let mut consumed = false;
                while let Some(&nc) = chars.peek() {
                    chars.next();
                    if nc == ']' {
                        if chars.peek() == Some(&'(') {
                            chars.next();
                            while let Some(&uc) = chars.peek() {
                                chars.next();
                                if uc == ')' {
                                    consumed = true;
                                    break;
                                }
                            }
                        }
                        break;
                    }
                    label.push(nc);
                }
                if consumed {
                    if !cur.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut cur), base));
                    }
                    spans.push(Span::styled(label, base));
                } else {
                    cur.push('[');
                    cur.push_str(&label);
                }
            }
            c if !in_code && c == '_' && chars.peek() == Some(&'_') => {
                chars.next();
                flush!();
                bold = !bold;
            }
            c => cur.push(c),
        }
    }
    flush!();
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

pub fn render(text: &str) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = vec![];
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut code_lines: Vec<String> = vec![];
    let base = Style::default().fg(Color::Reset);
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            if in_code {
                let lang = code_lang.trim().to_lowercase();
                let style = if lang == "mermaid" {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::Blue)
                };
                if lang == "mermaid" {
                    out.push(Line::styled(
                        "◈ mermaid diagram",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                for cl in &code_lines {
                    out.push(Line::styled(format!("│ {cl}"), style));
                }
                out.push(Line::styled("└─", Style::default().fg(Color::DarkGray)));
                in_code = false;
                code_lines.clear();
            } else {
                in_code = true;
                code_lang = trimmed.trim_start_matches('`').to_string();
            }
            continue;
        }
        if in_code {
            code_lines.push(raw.to_string());
            continue;
        }
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            let text = trimmed.trim_start_matches('#').trim();
            out.push(heading(text, level));
        } else if trimmed == "---" || trimmed == "***" {
            out.push(Line::styled(
                "─".repeat(40),
                Style::default().fg(Color::DarkGray),
            ));
        } else if trimmed.starts_with('>') {
            out.push(Line::styled(
                format!("│ {}", trimmed.trim_start_matches('>')),
                Style::default().fg(Color::DarkGray),
            ));
        } else if trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
        {
            let text = trimmed[2..].to_string();
            let mut spans = vec![Span::styled("• ", Style::default().fg(Color::Cyan))];
            spans.extend(inline(&text, base));
            out.push(Line::from(spans));
        } else if let Some(rest) = numbered(trimmed) {
            let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
            let mut spans = inline(rest, base);
            spans.insert(
                0,
                Span::styled(format!("{digits}. "), Style::default().fg(Color::Yellow)),
            );
            out.push(Line::from(spans));
        } else if trimmed.starts_with('|') {
            out.push(Line::styled(
                raw.to_string(),
                Style::default().fg(Color::Green),
            ));
        } else if trimmed.is_empty() {
            out.push(Line::styled("", base));
        } else {
            out.push(Line::from(inline(raw, base)));
        }
    }
    if in_code {
        for cl in &code_lines {
            out.push(Line::styled(
                format!("│ {cl}"),
                Style::default().fg(Color::Blue),
            ));
        }
    }
    out
}

fn numbered(s: &str) -> Option<&str> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let rest = &s[digits.len()..];
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_headings_code_mermaid() {
        let md = "# Title\n\nSome **bold** and `code`.\n\n```mermaid\ngraph TD\nA-->B\n```\n- item one\n1. first";
        let lines = render(md);
        assert!(lines.iter().any(|l| l.to_string().contains("# Title")));
        assert!(lines
            .iter()
            .any(|l| l.to_string().contains("◈ mermaid diagram")));
        assert!(lines.iter().any(|l| l.to_string().contains("graph TD")));
        assert!(lines.iter().any(|l| l.to_string().contains("• item one")));
        assert!(lines.iter().any(|l| l.to_string().contains("1. first")));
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
}
