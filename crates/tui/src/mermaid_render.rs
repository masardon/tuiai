use std::collections::{HashMap, HashSet};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

fn border() -> Style {
    Style::default().fg(Color::Cyan)
}

fn label_style() -> Style {
    Style::default()
        .fg(Color::White)
        .add_modifier(Modifier::BOLD)
}

fn dim_s() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn edge_style() -> Style {
    Style::default().fg(Color::Green)
}

fn edge_label() -> Style {
    Style::default().fg(Color::Yellow)
}

struct Node {
    label: String,
}

struct Edge {
    from: String,
    to: String,
    label: Option<String>,
}

fn shape_close(open: char) -> char {
    match open {
        '[' => ']',
        '(' => ')',
        '{' => '}',
        _ => '>',
    }
}

fn parse_node(tok: &str) -> (String, Option<(char, String)>) {
    let t = tok.trim();
    if t.is_empty() {
        return (String::new(), None);
    }
    for open in ['[', '(', '{'] {
        if let Some(start) = t.find(open) {
            let close = shape_close(open);
            if let Some(offset) = t[start + 1..].rfind(close) {
                let rel_end = start + 1 + offset;
                let id = t[..start].trim().to_string();
                let label = t[start + 1..rel_end].trim().to_string();
                if !id.is_empty() && !label.is_empty() {
                    return (id, Some((open, label)));
                }
            }
        }
    }
    (t.to_string(), None)
}

fn normalize_line(line: &str) -> String {
    let s = line.trim().to_string();
    let re_labeled = regex::Regex::new(r"--\s+(.+?)\s+-->").unwrap();
    if let Some(caps) = re_labeled.captures(&s) {
        if let Some(lbl) = caps.get(1) {
            let orig = format!("-- {} -->", lbl.as_str());
            let repl = format!("-->|{}|", lbl.as_str());
            return s.replace(&orig, &repl);
        }
    }
    s
}

const ARROWS: &[&str] = &["-.->", "--o", "--x", "==>", "-->", "->", "---", "-.-"];

fn find_arrow(s: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for a in ARROWS {
        if let Some(pos) = s.find(a) {
            if best.is_none_or(|(bp, _)| pos < bp) {
                best = Some((pos, a.len()));
            }
        }
    }
    best
}

fn edge_label_of(s: &str) -> (String, Option<String>) {
    let re = regex::Regex::new(r"\|([^|]*)\|").unwrap();
    if let Some(caps) = re.captures(s) {
        let lbl = caps.get(1).map(|m| m.as_str().trim().to_string());
        let cleaned = re.replace_all(s, "").to_string();
        return (cleaned.trim().to_string(), lbl);
    }
    (s.trim().to_string(), None)
}

type Flowchart = (Vec<(String, Node)>, Vec<Edge>);

fn parse_flowchart(src: &str) -> Option<Flowchart> {
    let mut nodes: Vec<(String, Node)> = vec![];
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<Edge> = vec![];

    macro_rules! upsert {
        ($tok:expr) => {{
            let (id, shape) = parse_node($tok);
            if id.is_empty() {
                continue;
            }
            let label = shape
                .as_ref()
                .map(|(_, l)| l.clone())
                .unwrap_or_else(|| id.clone());
            if let Some(&i) = index.get(&id) {
                if let Some((_, better)) = shape {
                    nodes[i].1.label = better;
                }
            } else {
                index.insert(id.clone(), nodes.len());
                nodes.push((id.clone(), Node { label }));
            }
            id
        }};
    }

    for raw in src.lines() {
        let line = normalize_line(raw);
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("%%")
            || t.starts_with("flowchart")
            || t.starts_with("graph")
            || t.starts_with("subgraph")
            || t == "end"
            || t.starts_with("classDef")
            || t.starts_with("class ")
            || t.starts_with("style ")
        {
            continue;
        }
        if let Some((pos, len)) = find_arrow(&line) {
            let (left_raw, right_raw) = line.split_at(pos);
            let right = &right_raw[len..];
            let (right_clean, lbl2) = edge_label_of(right);
            let (left_clean, lbl1) = edge_label_of(left_raw);
            let from = upsert!(&left_clean);
            let to = upsert!(&right_clean);
            edges.push(Edge {
                from,
                to,
                label: lbl1.or(lbl2),
            });
        } else {
            upsert!(&line);
        }
    }
    if nodes.is_empty() {
        return None;
    }
    Some((nodes, edges))
}

fn index_of(nodes: &[(String, Node)], id: &str) -> Option<usize> {
    nodes.iter().position(|(n, _)| n == id)
}

fn box_lines(label: &str, multi_out: bool) -> Vec<Line<'static>> {
    let pad = 1;
    let w = label.chars().count() + pad * 2;
    let mut out = vec![];
    out.push(Line::from(Span::styled(
        format!("┌{}┐", "─".repeat(w)),
        border(),
    )));
    let mut spans = vec![Span::styled("│", border())];
    spans.push(Span::styled(" ".repeat(pad), Style::default()));
    spans.push(Span::styled(label.to_string(), label_style()));
    spans.push(Span::styled(" ".repeat(pad), Style::default()));
    spans.push(Span::styled("│", border()));
    out.push(Line::from(spans));
    let bottom = if multi_out { "┬" } else { "─" };
    let half = w / 2;
    out.push(Line::from(Span::styled(
        format!(
            "└{}{}{}┘",
            "─".repeat(half),
            bottom,
            "─".repeat(w - half - 1)
        ),
        border(),
    )));
    out
}

fn render_flowchart(nodes: &[(String, Node)], edges: &[Edge]) -> Vec<Line<'static>> {
    let mut incoming: HashMap<&str, usize> = HashMap::new();
    let mut adj: HashMap<&str, Vec<&Edge>> = HashMap::new();
    for e in edges {
        adj.entry(e.from.as_str()).or_default().push(e);
        *incoming.entry(e.to.as_str()).or_insert(0) += 1;
    }
    let mut order: Vec<usize> = vec![];
    let mut seen: HashSet<&str> = HashSet::new();
    for (i, (id, _)) in nodes.iter().enumerate() {
        if !incoming.contains_key(id.as_str()) {
            let mut stack = vec![i];
            while let Some(j) = stack.pop() {
                let nid = nodes[j].0.as_str();
                if !seen.insert(nid) {
                    continue;
                }
                order.push(j);
                if let Some(children) = adj.get(nid) {
                    for e in children {
                        if let Some(k) = index_of(nodes, &e.to) {
                            stack.push(k);
                        }
                    }
                }
            }
        }
    }
    for (i, (id, _)) in nodes.iter().enumerate() {
        if seen.insert(id.as_str()) {
            order.push(i);
        }
    }

    let mut out = vec![];
    let mut rendered: HashSet<String> = HashSet::new();
    for (n, i) in order.iter().enumerate() {
        let (id, node) = &nodes[*i];
        rendered.insert(id.clone());
        if n > 0 {
            out.push(Line::styled("", Style::default()));
        }
        let outs = adj.get(id.as_str()).map(|v| v.len()).unwrap_or(0);
        out.extend(box_lines(&node.label, outs > 1));
        if let Some(children) = adj.get(id.as_str()) {
            for (k, e) in children.iter().enumerate() {
                let last = k + 1 == children.len();
                let back = index_of(nodes, &e.to)
                    .map(|ti| ti < *i && rendered.contains(&e.to))
                    .unwrap_or(false);
                let connector = if outs == 1 && !back {
                    let lbl = e
                        .label
                        .as_deref()
                        .map(|l| format!(" {l}"))
                        .unwrap_or_default();
                    vec![
                        Line::from(vec![
                            Span::styled("     │", dim_s()),
                            Span::styled(lbl, edge_label()),
                        ]),
                        Line::styled("     ▼", dim_s()),
                    ]
                } else {
                    let joint = if last { "└─" } else { "├─" };
                    let lbl = e
                        .label
                        .as_deref()
                        .map(|l| format!(" {l} "))
                        .unwrap_or_else(|| " ".to_string());
                    let target = if back {
                        format!("{} ⇡", e.to)
                    } else {
                        e.to.clone()
                    };
                    vec![Line::from(vec![
                        Span::styled(format!("   {joint}"), edge_style()),
                        Span::styled(lbl, edge_label()),
                        Span::styled("▶ ", edge_style()),
                        Span::styled(target, Style::default().fg(Color::Blue)),
                    ])]
                };
                out.extend(connector);
            }
        }
    }
    out
}

fn render_sequence(src: &str) -> Vec<Line<'static>> {
    let mut participants: Vec<String> = vec![];
    let mut out: Vec<Line<'static>> = vec![];
    let re_msg =
        regex::Regex::new(r"^([\w.]+)\s*(-->>|->>|-x|-->|-->)\s*([\w.]+)\s*:\s*(.*)$").unwrap();
    let re_part =
        regex::Regex::new(r"^(?:participant|actor)\s+([\w-]+)(?:\s+as\s+(.+))?$").unwrap();
    let re_note =
        regex::Regex::new(r"^Note\s+(?:over|left of|right of)\s+([\w-]+)\s*:\s*(.*)$").unwrap();
    for raw in src.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("%%") || t == "sequenceDiagram" || t == "autonumber" {
            continue;
        }
        if let Some(caps) = re_part.captures(t) {
            let id = caps
                .get(1)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            let alias = caps.get(2).map(|m| m.as_str().to_string());
            if !participants.contains(&id) {
                participants.push(id.clone());
            }
            if let Some(a) = alias {
                let mut spans = vec![Span::styled("◆ ", Style::default().fg(Color::Magenta))];
                spans.push(Span::styled(
                    id,
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(format!(" as {a}"), dim_s()));
                out.push(Line::from(spans));
            }
            continue;
        }
        if let Some(caps) = re_note.captures(t) {
            let who = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let note = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            out.push(Line::from(vec![
                Span::styled("💬 ", edge_label()),
                Span::styled(format!("{who}: "), edge_label()),
                Span::styled(note.to_string(), Style::default()),
            ]));
            continue;
        }
        if let Some(caps) = re_msg.captures(t) {
            let from = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let kind = caps.get(2).map(|m| m.as_str()).unwrap_or("->>");
            let to = caps.get(3).map(|m| m.as_str()).unwrap_or("");
            let msg = caps.get(4).map(|m| m.as_str()).unwrap_or("");
            for p in [from, to] {
                if !p.is_empty() && !participants.contains(&p.to_string()) {
                    participants.push(p.to_string());
                }
            }
            let arrow = match kind {
                "-->>" => "─ ─ ▶",
                "-x" => "─✖▶",
                _ => "────▶",
            };
            out.push(Line::from(vec![
                Span::styled(
                    format!("{from:<10}"),
                    Style::default()
                        .fg(Color::Blue)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {arrow} "), edge_style()),
                Span::styled(
                    format!("{to:<10}"),
                    Style::default()
                        .fg(Color::Blue)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(msg.to_string(), Style::default()),
            ]));
        }
    }
    if !participants.is_empty() && out.is_empty() {
        let mut spans = vec![Span::styled(
            "participants: ",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        )];
        spans.push(Span::styled(participants.join("  "), dim_s()));
        out.push(Line::from(spans));
    }
    out
}

pub fn render(src: &str) -> Vec<Line<'static>> {
    let t = src.trim();
    let mut out = vec![Line::styled(
        "◈ mermaid diagram",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )];
    let body = if t.starts_with("flowchart") || t.starts_with("graph") {
        parse_flowchart(t).map(|(n, e)| render_flowchart(&n, &e))
    } else if t.starts_with("sequenceDiagram") {
        Some(render_sequence(t))
    } else {
        None
    };
    match body {
        Some(lines) if !lines.is_empty() => out.extend(lines),
        _ => return vec![],
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn chain_renders_boxes_and_arrows() {
        let lines = render("flowchart TD\nA[Start] --> B[Auth]\nB -->|ok| C[Done]");
        let t = text(&lines);
        assert!(t.contains("◈ mermaid diagram"));
        assert!(t.contains("┌───────┐"), "box top: {t}");
        assert!(t.contains("Start"), "label: {t}");
        assert!(t.contains("▼"), "single-child connector: {t}");
        assert!(t.contains("ok"), "edge label: {t}");
        assert!(!t.contains("-->"), "no raw arrows: {t}");
    }

    #[test]
    fn branch_renders_joint_list() {
        let lines = render("graph TD\nA --> B\nA -->|fail| C");
        let t = text(&lines);
        assert!(t.contains("├─"), "first branch: {t}");
        assert!(t.contains("└─"), "last branch: {t}");
        assert!(t.contains("fail"), "branch label: {t}");
        assert!(t.contains("B"), "target b: {t}");
        assert!(t.contains("C"), "target c: {t}");
    }

    #[test]
    fn cycle_is_safe() {
        let lines = render("flowchart TD\nA --> B\nB --> A");
        let t = text(&lines);
        assert!(t.contains("A"));
        assert!(t.contains("B"));
    }

    #[test]
    fn sequence_renders_messages() {
        let src = "sequenceDiagram\nparticipant U as User\nU->>S: hello\nS-->>U: hi";
        let t = text(&render(src));
        assert!(t.contains("U as User"));
        assert!(t.contains("hello"));
        assert!(t.contains("─ ─ ▶"), "dashed reply arrow: {t}");
        assert!(t.contains("────▶"), "solid arrow: {t}");
    }

    #[test]
    fn unsupported_returns_empty_for_fallback() {
        assert!(render("erDiagram\nX ||--o{ Y : has").is_empty());
        assert!(!render("flowchart TD\nA --> B").is_empty());
    }

    #[test]
    fn back_edge_shows_return_marker() {
        let lines = render(
            "flowchart TD
A --> B{Gate}\nB -->|yes| C[Release]\nB -->|no| D[Fix]\nD --> B",
        );
        let t = text(&lines);
        assert!(t.contains("B ⇡"), "back-edge marked: {t}");
        assert!(
            !t.contains("Fix\n     ▼"),
            "no misleading rail into Fix target"
        );
    }

    #[test]
    fn labeled_long_arrow_normalized() {
        let lines = render("flowchart LR\nA -- yes --> B");
        let t = text(&lines);
        assert!(t.contains("yes"), "long-form label: {t}");
        assert!(!t.contains("-- yes -->"), "normalized: {t}");
    }

    #[test]
    fn inverted_brackets_do_not_panic() {
        let _ = parse_node("A) --> B(");
        let _ = parse_node("A]x[");
        let _ = render("flowchart TD\nA) --> B(");
    }
}
