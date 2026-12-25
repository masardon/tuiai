use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::{App, Popup};
use tuiai_core::protocol::TodoStatus;

pub fn draw(f: &mut Frame, app: &mut App) {
    let input_h = (app.input.rows(f.area().width.saturating_sub(2)) + 2).clamp(3, 10);
    let chunks = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(input_h),
        Constraint::Length(1),
    ])
    .split(f.area());

    let show_sidebar = app.sidebar && f.area().width >= 90;
    let (main, side) = if show_sidebar {
        let cols = Layout::horizontal([Constraint::Percentage(80), Constraint::Percentage(20)])
            .split(chunks[0]);
        (cols[0], Some(cols[1]))
    } else {
        (chunks[0], None)
    };

    draw_transcript(f, app, main);
    if let Some(area) = side {
        draw_sidebar(f, app, area);
    }
    draw_input(f, app, chunks[1]);
    draw_status(f, app, chunks[2]);

    if let (Popup::None, Some(sel)) = (&app.popup, app.suggest) {
        let items = crate::app::slash_suggestions(&app.input.text);
        if !items.is_empty() {
            draw_suggestions(f, chunks[1], &items, sel.min(items.len() - 1));
        }
    }

    match &app.popup {
        Popup::Help { selected } => draw_help(f, f.area(), *selected),
        Popup::Backends {
            items,
            selected,
            delete_armed,
            ..
        } => {
            let title = if *delete_armed {
                " backends (press d again to delete, Esc to cancel) "
            } else {
                " backends (Enter switch · a add · e edit · d delete · Esc) "
            };
            draw_list(f, f.area(), title, items, *selected)
        }
        Popup::BackendForm {
            form,
            editing,
            focus,
        } => draw_backend_form(f, f.area(), form, editing.as_deref(), *focus),
        Popup::Models { items, selected } => draw_list(
            f,
            f.area(),
            "models (Enter to switch, Esc to close)",
            items,
            *selected,
        ),
        Popup::Skills { items, selected } => {
            let title = if items.is_empty() {
                " skills (empty — s seeds the bundled set, Esc) "
            } else {
                " skills (Enter toggle · p preview · s seed · Esc) "
            };
            draw_skills(f, f.area(), title, items, *selected)
        }
        Popup::OllamaModels {
            state,
            selected,
            delete_armed,
        } => draw_ollama_models(
            f,
            f.area(),
            state,
            *selected,
            *delete_armed,
            &app.model_label,
        ),
        Popup::OllamaPull {
            catalog,
            query,
            selected,
            ..
        } => draw_ollama_pull(f, f.area(), catalog, query, *selected),
        Popup::OllamaTags { tags, selected, .. } => draw_ollama_tags(f, f.area(), tags, *selected),
        Popup::MagnitudeModels {
            state,
            selected,
            delete_armed,
        } => draw_magnitude_models(
            f,
            f.area(),
            state,
            *selected,
            *delete_armed,
            &app.model_label,
        ),
        Popup::MagnitudePull {
            rec,
            query,
            selected,
            ..
        } => draw_magnitude_pull(f, f.area(), rec, query, *selected),
        Popup::SkillPreview { name, body, scroll } => {
            draw_skill_preview(f, f.area(), name, body, *scroll)
        }
        Popup::Sessions {
            items,
            selected,
            delete_armed,
            ..
        } => {
            let title = if *delete_armed {
                " sessions (press d again to delete, Esc to cancel) "
            } else {
                " sessions (Enter load · /sessions <query> search · d delete · Esc) "
            };
            draw_list(f, f.area(), title, items, *selected)
        }
        Popup::Queue {
            selected,
            delete_armed,
        } => {
            let items: Vec<String> = app
                .queue
                .iter()
                .enumerate()
                .map(|(i, q)| {
                    let preview: String = q.chars().take(80).collect();
                    format!("{}. {}", i + 1, preview)
                })
                .collect();
            let items = if items.is_empty() {
                vec!["(queue is empty)".to_string()]
            } else {
                items
            };
            let title = if *delete_armed {
                " queue (press d again to delete, Esc to cancel) "
            } else {
                " queue (↑↓ move · d delete · c clear all · Esc) "
            };
            draw_list(f, f.area(), title, &items, (*selected).min(items.len() - 1))
        }
        Popup::Confirm {
            lines, selected, ..
        } => draw_confirm(f, f.area(), lines, *selected),
        Popup::None => {}
    }
}

pub fn skip_for(total: usize, from_bottom: u16, height: u16) -> u16 {
    let max_skip = total.saturating_sub(height as usize);
    let skip = max_skip.saturating_sub(from_bottom as usize);
    skip.min(u16::MAX as usize) as u16
}

pub fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn context_frac(used: u64, window: u64) -> f64 {
    if window == 0 {
        0.0
    } else {
        (used as f64 / window as f64).clamp(0.0, 1.0)
    }
}

pub fn bar_str(frac: f64, width: usize) -> String {
    let width = width.max(1);
    let filled = ((frac.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

pub fn fmt_elapsed(d: std::time::Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn fmt_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn section(name: &str) -> Line<'static> {
    Line::styled(
        format!("─ {name} "),
        Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
}

fn dim(text: impl Into<String>) -> Line<'static> {
    Line::styled(text.into(), Style::default().fg(Color::DarkGray))
}

fn draw_sidebar(f: &mut Frame, app: &App, area: Rect) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = vec![];

    lines.push(section("context"));
    match app.last_usage {
        Some((i, o)) => {
            let used = i + o;
            let frac = context_frac(used, app.window);
            let pct = (frac * 100.0).round() as u16;
            let color = if frac >= 0.9 {
                Color::Red
            } else if frac >= app.compact_at {
                Color::Yellow
            } else {
                Color::Green
            };
            lines.push(Line::from(vec![
                Span::styled(fmt_num(used), Style::default().fg(color)),
                Span::styled(format!(" tok · {pct}%"), Style::default().fg(color)),
            ]));
            lines.push(Line::styled(
                bar_str(frac, inner_w.saturating_sub(2)),
                Style::default().fg(color),
            ));
        }
        None => lines.push(dim(" —")),
    }
    let (ti, to) = app.totals;
    lines.push(dim(format!(" session ↑{} ↓{}", fmt_num(ti), fmt_num(to))));

    lines.push(section("queue"));
    if app.queue.is_empty() {
        lines.push(dim(" —"));
    } else {
        for (i, q) in app.queue.iter().take(5).enumerate() {
            lines.push(Line::from(vec![
                Span::styled(format!("{}. ", i + 1), Style::default().fg(Color::Yellow)),
                Span::styled(
                    fmt_chars(q, inner_w.saturating_sub(4)),
                    if i == 0 {
                        Style::default().fg(Color::Yellow)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    },
                ),
            ]));
        }
        if app.queue.len() > 5 {
            lines.push(dim(format!(" +{} more (/queue)", app.queue.len() - 5)));
        }
    }

    lines.push(section("todos"));
    if app.todos.is_empty() {
        lines.push(dim(" none yet"));
    } else {
        for t in &app.todos {
            let (icon, style) = match t.status {
                TodoStatus::Pending => ("☐ ", Style::default().fg(Color::DarkGray)),
                TodoStatus::InProgress => (
                    "◐ ",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                TodoStatus::Completed => (
                    "☑ ",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::CROSSED_OUT),
                ),
            };
            lines.push(Line::from(vec![
                Span::styled(icon, style),
                Span::styled(
                    fmt_chars(&t.content, inner_w.saturating_sub(3)),
                    if t.status == TodoStatus::Completed {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default()
                    },
                ),
            ]));
        }
    }

    lines.push(section("activity"));
    if app.activity.is_empty() {
        lines.push(dim(" idle"));
    } else {
        for a in &app.activity {
            let (mark, color) = match a.ok {
                None => (app.spinner_char().to_string(), Color::Cyan),
                Some(true) => ("✓".to_string(), Color::Green),
                Some(false) => ("✗".to_string(), Color::Red),
            };
            let text = if a.preview.is_empty() {
                a.name.clone()
            } else {
                format!("{} {}", a.name, a.preview)
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{mark} "), Style::default().fg(color)),
                Span::styled(
                    fmt_chars(&text, inner_w.saturating_sub(3)),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
    }

    lines.push(section("info"));
    lines.push(dim(format!(" {}:{}", app.backend_label, app.model_label)));
    lines.push(dim(format!(
        " {} · {} msgs",
        if app.build_mode { "BUILD" } else { "plan" },
        app.msg_count
    )));
    if !app.skill_names.is_empty() {
        let list = app.skill_names.join(", ");
        lines.push(Line::from(vec![
            Span::styled(" ✦ ", Style::default().fg(Color::Green)),
            Span::styled(list, Style::default().fg(Color::Green)),
        ]));
    }
    if let Some(t) = app.turn_started {
        lines.push(Line::styled(
            format!(" ⏱ {} running", fmt_elapsed(t.elapsed())),
            Style::default().fg(Color::Cyan),
        ));
    }

    let para = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Span::styled(" info ", Style::default().fg(Color::DarkGray)))
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, area);
}

fn draw_transcript(f: &mut Frame, app: &mut App, area: Rect) {
    let (backend, model, build) = (&app.backend_label, &app.model_label, app.build_mode);
    let title = if app.turn_active {
        format!(" TuiAi · {backend}:{model} · {} ", app.spinner_char())
    } else {
        format!(" TuiAi · {backend}:{model} ")
    };
    let inner_w = area.width.saturating_sub(2);
    let inner_h = area.height.saturating_sub(2);
    let inner = Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: inner_w,
        height: inner_h,
    };
    app.transcript_rect = inner;
    let from_bottom = if app.follow { 0 } else { app.scroll };
    let total = Paragraph::new(app.transcript.clone())
        .wrap(Wrap { trim: false })
        .line_count(inner_w);
    let skip = skip_for(total, from_bottom, inner_h);
    let para = Paragraph::new(app.transcript.clone())
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ))
                .title_bottom(Span::styled(
                    if build { " BUILD " } else { " plan " },
                    if build {
                        Style::default().fg(Color::Black).bg(Color::Green)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    },
                )),
        )
        .wrap(Wrap { trim: false })
        .scroll((skip, 0));
    f.render_widget(para, area);

    let buf = f.buffer_mut();
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(inner.height as usize);
    for dy in 0..inner.height {
        let mut row = Vec::with_capacity(inner.width as usize);
        for dx in 0..inner.width {
            let sym = buf
                .cell((inner.x + dx, inner.y + dy))
                .map(|c| c.symbol().to_string())
                .unwrap_or_else(|| " ".to_string());
            row.push(sym);
        }
        rows.push(row);
    }
    app.transcript_rows = rows;

    if let Some(((sr, sc), (er, ec))) = app.normalized_selection() {
        if (sr, sc) != (er, ec) {
            let end_r = er.min(inner.height.saturating_sub(1));
            for dy in sr..=end_r {
                let x0 = if dy == sr {
                    sc.min(inner.width.saturating_sub(1))
                } else {
                    0
                };
                let x1 = if dy == er {
                    ec.min(inner.width.saturating_sub(1))
                } else {
                    inner.width.saturating_sub(1)
                };
                for dx in x0..=x1 {
                    if let Some(cell) = buf.cell_mut((inner.x + dx, inner.y + dy)) {
                        cell.modifier.insert(Modifier::REVERSED);
                    }
                }
            }
        }
    }
}

fn draw_input(f: &mut Frame, app: &App, area: Rect) {
    let inner_w = area.width.saturating_sub(2);
    let visible_h = area.height.saturating_sub(2);
    let (cx, cy) = app.input.cursor_pos(inner_w);
    let skip = app.input.scroll_to_cursor(inner_w, visible_h);
    // Render pre-wrapped rows (same rules as cursor_pos/rows) instead of
    // ratatui's Wrap: Wrap word-breaks while the cursor math hard-breaks,
    // so the drawn rows and the cursor position used to drift apart and
    // multiline text looked stacked/clipped.
    let lines: Vec<Line> = app
        .input
        .wrapped_lines(inner_w)
        .into_iter()
        .map(Line::raw)
        .collect();
    let para = Paragraph::new(lines)
        .block(Block::default().borders(Borders::ALL).title(Span::styled(
            " input (Enter ⏎ · Ctrl+J newline · Ctrl+V paste · Ctrl+Y copy · ↑↓ history) ",
            Style::default().fg(Color::DarkGray),
        )))
        .scroll((skip, 0));
    f.render_widget(para, area);
    if let Popup::None = app.popup {
        let lx = (area.x + 1 + cx).min(area.right().saturating_sub(1));
        let ly = (area.y + 1 + cy - skip).min(area.bottom().saturating_sub(1));
        f.set_cursor_position((lx, ly));
    }
}

fn draw_suggestions(
    f: &mut Frame,
    input_area: Rect,
    items: &[&crate::app::HelpItem],
    selected: usize,
) {
    let vis = items.len().min(8);
    let h = (vis + 2) as u16;
    let w = 48u16.min(input_area.width);
    let rect = Rect {
        x: input_area.x,
        y: input_area.y.saturating_sub(h),
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let desc_budget = (w.saturating_sub(2)).saturating_sub(11) as usize;
    let rows: Vec<ListItem> = items
        .iter()
        .map(|it| {
            let desc: String = it.desc.chars().take(desc_budget).collect();
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:<10}", it.command),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(desc, Style::default().fg(Color::DarkGray)),
            ]))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Span::styled(
                    " commands ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ))
                .title_bottom(Span::styled(
                    " Tab complete · ↑↓ select · Enter run ",
                    Style::default().fg(Color::DarkGray),
                ))
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, rect, &mut state);
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let (backend, model, build) = (&app.backend_label, &app.model_label, app.build_mode);
    let (ti, to) = app.totals;
    let mut spans = vec![
        Span::styled(
            if build { "BUILD" } else { "plan" },
            if build {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            },
        ),
        Span::styled(
            format!(" │ {backend}:{model}"),
            Style::default().fg(Color::Cyan),
        ),
    ];
    if let Some((i, o)) = app.last_usage {
        spans.push(Span::styled(
            format!(" │ ↑{i} ↓{o}"),
            Style::default().fg(Color::DarkGray),
        ));
    }
    if !app.queue.is_empty() {
        let next: String = app.queue[0].chars().take(24).collect();
        spans.push(Span::styled(
            format!(" │ ⧗{} queued · next: {next}", app.queue.len()),
            Style::default().fg(Color::Yellow),
        ));
    }
    spans.push(Span::styled(
        format!(" │ ↑{ti} ↓{to} session"),
        Style::default().fg(Color::DarkGray),
    ));
    if let Some((msg, at)) = &app.status_flash {
        if at.elapsed().as_secs() < 3 {
            spans.push(Span::styled(
                format!(" │ {msg}"),
                Style::default().fg(Color::Green),
            ));
        }
    }
    if let Some(note) = &app.streaming_note {
        spans.push(Span::styled(
            format!(" │ {}", note),
            Style::default().fg(Color::Blue),
        ));
    }
    spans.push(Span::styled(
        " │ Ctrl+T mode · /help · /backend",
        Style::default().fg(Color::DarkGray),
    ));
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Rgb(20, 20, 30))),
        area,
    );
}

fn centered(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let popup_layout = Layout::vertical([
        Constraint::Percentage((100 - pct_y) / 2),
        Constraint::Percentage(pct_y),
        Constraint::Percentage((100 - pct_y) / 2),
    ])
    .split(area);
    Layout::horizontal([
        Constraint::Percentage((100 - pct_x) / 2),
        Constraint::Percentage(pct_x),
        Constraint::Percentage((100 - pct_x) / 2),
    ])
    .split(popup_layout[1])[1]
}

fn draw_help(f: &mut Frame, area: Rect, selected: usize) {
    let mut help: Vec<String> = crate::app::HELP_ITEMS
        .iter()
        .map(|h| format!("{:<12} {}", h.command, h.desc))
        .collect();
    help.push(String::new());
    help.push("Enter      send · Ctrl+J newline · PgUp/PgDn scroll".into());
    help.push("Ctrl+T     toggle Build/Plan · Ctrl+C cancel turn".into());
    help.push("y/a/n      answer confirmation · ↑↓ move, Enter run".into());
    draw_list(
        f,
        area,
        " help (Enter run · Esc to close) ",
        &help,
        selected,
    );
}

fn draw_backend_form(
    f: &mut Frame,
    area: Rect,
    form: &crate::app::BackendForm,
    editing: Option<&str>,
    focus: usize,
) {
    let rect = centered(area, 80, 60);
    f.render_widget(Clear, rect);
    let labels = ["name", "preset", "base URL", "model", "API key"];
    let values = [
        form.name.clone(),
        format!("◀ {} ▶", form.preset_label()),
        form.base_url.clone(),
        form.model.clone(),
        if focus == 4 {
            form.api_key.clone()
        } else {
            tuiai_core::util::mask_key(&form.api_key)
        },
    ];
    let mut lines: Vec<Line> = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        let focused = i == focus;
        let style = if focused {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} {:<9}", if focused { ">" } else { " " }, label),
                style,
            ),
            Span::raw(values[i].clone()),
        ]));
    }
    if let Some(p) = form.current_preset() {
        if p.free {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" free ", Style::default().fg(Color::Black).bg(Color::Green)),
                Span::raw(format!(" {}", p.note)),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::styled(
        "↑↓/Tab move · ←→ preset · Enter save · Esc cancel",
        Style::default().fg(Color::DarkGray),
    ));
    let title = match editing {
        Some(name) => format!(" edit backend: {name} "),
        None => " add backend ".to_string(),
    };
    let para = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, rect);
}

fn draw_skills(
    f: &mut Frame,
    area: Rect,
    title: &str,
    rows: &[crate::app::SkillRow],
    selected: usize,
) {
    let rect = centered(area, 70, 60);
    f.render_widget(Clear, rect);
    let inner_w = rect.width.saturating_sub(2) as usize;
    let mut state = ListState::default();
    state.select(Some(selected));
    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| {
            let mark = if r.active { "*" } else { " " };
            let mark_style = if r.active {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let name_style = if r.active {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Reset)
            };
            let desc_budget = inner_w.saturating_sub(r.name.chars().count() + 8);
            let desc: String = r.description.chars().take(desc_budget).collect();
            ListItem::new(Line::from(vec![
                Span::styled(format!("{mark} "), mark_style),
                Span::styled(r.name.clone(), name_style),
                Span::styled(format!(" — {desc}"), Style::default().fg(Color::DarkGray)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, rect, &mut state);
}

fn draw_skill_preview(f: &mut Frame, area: Rect, name: &str, body: &str, scroll: u16) {
    let rect = centered(area, 80, 70);
    f.render_widget(Clear, rect);
    let lines: Vec<Line> = body
        .lines()
        .map(|l| Line::styled(l.to_string(), Style::default()))
        .collect();
    let para = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Span::styled(
                    format!(" skill: {name} "),
                    Style::default().fg(Color::Cyan),
                ))
                .title_bottom(Span::styled(
                    " ↑↓/PgUp/PgDn scroll · t toggle · Esc back ",
                    Style::default().fg(Color::DarkGray),
                ))
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .scroll((scroll, 0));
    f.render_widget(para, rect);
}

fn draw_ollama_models(
    f: &mut Frame,
    area: Rect,
    state: &std::sync::Arc<std::sync::Mutex<crate::app::OllamaPanel>>,
    selected: usize,
    delete_armed: bool,
    active_model: &str,
) {
    let rect = centered(area, 70, 60);
    f.render_widget(Clear, rect);
    let (running, models, pull, notice) = {
        let p = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            p.running,
            p.models.clone(),
            p.pull.clone(),
            p.notice.clone(),
        )
    };
    let status = match running {
        None => Span::styled(" checking…", Style::default().fg(Color::DarkGray)),
        Some(true) => Span::styled(
            " ● running",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Some(false) => Span::styled(
            " ○ stopped — s to start",
            Style::default().fg(Color::DarkGray),
        ),
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            " ollama ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title(Line::from(status))
        .border_style(Style::default().fg(Color::Yellow));
    if let Some(p) = &pull {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {p}"),
            Style::default().fg(Color::Cyan),
        )));
    }
    if let Some(n) = &notice {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {n}"),
            Style::default().fg(Color::Yellow),
        )));
    }
    let hints = if delete_armed {
        " press d again to delete · Esc cancel "
    } else {
        " Enter set · s start · x stop · p browse · d delete · r refresh · Esc "
    };
    block = block.title_bottom(Span::styled(hints, Style::default().fg(Color::DarkGray)));
    let items: Vec<ListItem> = if models.is_empty() {
        vec![ListItem::new(Line::styled(
            " no models — press p to pull one",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        models
            .iter()
            .map(|m| {
                let active = m == active_model;
                let (mark, name_style) = if active {
                    (
                        "* ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    ("  ", Style::default())
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        mark,
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(m.clone(), name_style),
                ]))
            })
            .collect()
    };
    let mut ls = ListState::default();
    ls.select(if models.is_empty() {
        None
    } else {
        Some(selected)
    });
    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rect, &mut ls);
}

fn draw_magnitude_models(
    f: &mut Frame,
    area: Rect,
    state: &std::sync::Arc<std::sync::Mutex<crate::app::MagnitudePanel>>,
    selected: usize,
    delete_armed: bool,
    active_model: &str,
) {
    let rect = centered(area, 72, 60);
    f.render_widget(Clear, rect);
    let (running, models, pull, notice) = {
        let p = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            p.running,
            p.models.clone(),
            p.pull.clone(),
            p.notice.clone(),
        )
    };
    let status = match running {
        None => Span::styled(" checking…", Style::default().fg(Color::DarkGray)),
        Some(true) => Span::styled(
            " ● running",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Some(false) => Span::styled(
            " ○ stopped — s to start",
            Style::default().fg(Color::DarkGray),
        ),
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            " magnitude ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title(Line::from(status))
        .border_style(Style::default().fg(Color::Yellow));
    if let Some(p) = &pull {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {p}"),
            Style::default().fg(Color::Cyan),
        )));
    }
    if let Some(n) = &notice {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {n}"),
            Style::default().fg(Color::Yellow),
        )));
    }
    let hints = if delete_armed {
        " press d again to delete · Esc cancel "
    } else {
        " Enter set · s start · x stop · l load · p pull · d delete · r refresh · Esc "
    };
    block = block.title_bottom(Span::styled(hints, Style::default().fg(Color::DarkGray)));
    let items: Vec<ListItem> = if models.is_empty() {
        vec![ListItem::new(Line::styled(
            " no models — press p to pull one",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        models
            .iter()
            .map(|m| {
                let active = m == active_model;
                let (mark, name_style) = if active {
                    (
                        "* ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    ("  ", Style::default())
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        mark,
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(m.clone(), name_style),
                ]))
            })
            .collect()
    };
    let mut ls = ListState::default();
    ls.select(if models.is_empty() {
        None
    } else {
        Some(selected)
    });
    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rect, &mut ls);
}

fn draw_magnitude_pull(
    f: &mut Frame,
    area: Rect,
    rec: &std::sync::Arc<std::sync::Mutex<crate::app::MagnitudeRecommendPanel>>,
    query: &str,
    selected: usize,
) {
    let rect = centered(area, 72, 60);
    f.render_widget(Clear, rect);
    let (items_all, loading, error) = {
        let r = rec.lock().unwrap_or_else(|e| e.into_inner());
        (r.items.clone(), r.loading, r.error.clone())
    };
    let filtered = crate::app::filter_recommended(&items_all, query);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            " pull a magnitude model ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title(Line::from(vec![
            Span::styled(" filter/id: ", Style::default().fg(Color::DarkGray)),
            Span::styled(format!("{query}▏"), Style::default().fg(Color::Reset)),
        ]))
        .title_bottom(Line::from(Span::styled(
            " Enter pull (or Hugging Face owner/repo[:QUANT]) · Esc back ",
            Style::default().fg(Color::DarkGray),
        )))
        .border_style(Style::default().fg(Color::Yellow));
    if !items_all.is_empty() && !filtered.is_empty() {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {} of {} recommended ", filtered.len(), items_all.len()),
            Style::default().fg(Color::DarkGray),
        )));
    }
    let items: Vec<ListItem> = if loading && items_all.is_empty() {
        vec![ListItem::new(Line::styled(
            " fetching recommendations…",
            Style::default().fg(Color::DarkGray),
        ))]
    } else if let Some(e) = &error {
        vec![
            ListItem::new(Line::styled(
                format!(" recommendations unavailable: {e}"),
                Style::default().fg(Color::Yellow),
            )),
            ListItem::new(Line::styled(
                " type a model ID or owner/repo[:QUANT] and press Enter to pull",
                Style::default().fg(Color::DarkGray),
            )),
        ]
    } else if filtered.is_empty() {
        vec![ListItem::new(Line::styled(
            if query.trim().is_empty() {
                " no recommendations".to_string()
            } else {
                format!(" no matches — Enter pulls '{}' directly", query.trim())
            },
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        filtered
            .iter()
            .map(|m| {
                let mut spans = vec![Span::raw(m.id.clone())];
                if !m.detail.is_empty() {
                    spans.push(Span::styled(
                        format!("  {}", m.detail),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect()
    };
    let has_rows = !filtered.is_empty() && error.is_none();
    let mut ls = ListState::default();
    ls.select(if has_rows { Some(selected) } else { None });
    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rect, &mut ls);
}

fn draw_ollama_pull(
    f: &mut Frame,
    area: Rect,
    catalog: &std::sync::Arc<std::sync::Mutex<crate::app::CatalogPanel>>,
    query: &str,
    selected: usize,
) {
    let rect = centered(area, 70, 60);
    f.render_widget(Clear, rect);
    let (models, loading, error) = {
        let c = catalog.lock().unwrap_or_else(|e| e.into_inner());
        (c.models.clone(), c.loading, c.error.clone())
    };
    let filtered = crate::app::filter_models(&models, query);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            " pull a model ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title(Line::from(vec![
            Span::styled(" filter: ", Style::default().fg(Color::DarkGray)),
            Span::styled(format!("{query}▏"), Style::default().fg(Color::Reset)),
        ]))
        .title_bottom(Line::from(Span::styled(
            if models.is_empty() {
                " type a name · Enter pulls it directly · Esc back "
            } else {
                " Enter pull · Esc back "
            },
            Style::default().fg(Color::DarkGray),
        )))
        .border_style(Style::default().fg(Color::Yellow));
    if !models.is_empty() && !filtered.is_empty() {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {} of {} models ", filtered.len(), models.len()),
            Style::default().fg(Color::DarkGray),
        )));
    }
    let items: Vec<ListItem> = if loading && models.is_empty() {
        vec![ListItem::new(Line::styled(
            " fetching catalog…",
            Style::default().fg(Color::DarkGray),
        ))]
    } else if let Some(e) = &error {
        vec![
            ListItem::new(Line::styled(
                format!(" catalog unavailable: {e}"),
                Style::default().fg(Color::Yellow),
            )),
            ListItem::new(Line::styled(
                " type a model name and press Enter to pull it directly",
                Style::default().fg(Color::DarkGray),
            )),
        ]
    } else if filtered.is_empty() {
        vec![ListItem::new(Line::styled(
            if query.trim().is_empty() {
                " no models".to_string()
            } else {
                format!(" no matches — Enter pulls '{}' directly", query.trim())
            },
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        filtered
            .iter()
            .map(|m| ListItem::new((*m).clone()))
            .collect()
    };
    let has_rows = !filtered.is_empty() && error.is_none();
    let mut ls = ListState::default();
    ls.select(if has_rows { Some(selected) } else { None });
    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rect, &mut ls);
}

fn draw_ollama_tags(
    f: &mut Frame,
    area: Rect,
    tags: &std::sync::Arc<std::sync::Mutex<crate::app::TagPanel>>,
    selected: usize,
) {
    let rect = centered(area, 60, 60);
    f.render_widget(Clear, rect);
    let (model, list, loading, error) = {
        let p = tags.lock().unwrap_or_else(|e| e.into_inner());
        (p.model.clone(), p.tags.clone(), p.loading, p.error.clone())
    };
    let width = list
        .iter()
        .map(|t| t.tag.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 34)
        + 2;
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            format!(" pull {model} "),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Line::from(Span::styled(
            " Enter pull · Esc back ",
            Style::default().fg(Color::DarkGray),
        )))
        .border_style(Style::default().fg(Color::Yellow));
    if !list.is_empty() {
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {} variants ", list.len()),
            Style::default().fg(Color::DarkGray),
        )));
    }
    let items: Vec<ListItem> = if loading && list.is_empty() {
        vec![ListItem::new(Line::styled(
            " loading variants…",
            Style::default().fg(Color::DarkGray),
        ))]
    } else if let Some(e) = &error {
        vec![
            ListItem::new(Line::styled(
                format!(" could not load variants: {e}"),
                Style::default().fg(Color::Yellow),
            )),
            ListItem::new(Line::styled(
                format!(" Enter pulls {model}:latest"),
                Style::default().fg(Color::DarkGray),
            )),
        ]
    } else {
        list.iter()
            .map(|t| {
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{:<width$}", t.tag, width = width),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        t.size.clone().unwrap_or_else(|| "—".to_string()),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]))
            })
            .collect()
    };
    let has_rows = !list.is_empty() && error.is_none();
    let mut ls = ListState::default();
    ls.select(if has_rows { Some(selected) } else { None });
    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, rect, &mut ls);
}

fn draw_list(f: &mut Frame, area: Rect, title: &str, items: &[String], selected: usize) {
    let rect = centered(area, 70, 60);
    f.render_widget(Clear, rect);
    let list_items: Vec<ListItem> = items.iter().map(|i| ListItem::new(i.clone())).collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(list_items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, rect, &mut state);
}

fn draw_confirm(f: &mut Frame, area: Rect, lines: &[Line<'static>], selected: usize) {
    let rect = centered(area, 80, 70);
    f.render_widget(Clear, rect);
    let visible = rect.height.saturating_sub(2) as usize;
    let start = selected.saturating_sub(visible.saturating_sub(1));
    let shown: Vec<Line> = lines.iter().skip(start).take(visible).cloned().collect();
    let para = Paragraph::new(shown)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" approval required ")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, rect);
}

#[cfg(test)]
mod tests {
    use super::{bar_str, context_frac, fmt_elapsed, fmt_num, skip_for};

    #[test]
    fn skip_for_anchors_to_bottom() {
        assert_eq!(skip_for(100, 0, 10), 90);
        assert_eq!(skip_for(5, 0, 10), 0);
        assert_eq!(skip_for(100, 20, 10), 70);
        assert_eq!(skip_for(100, u16::MAX, 10), 0);
        assert_eq!(skip_for(0, 0, 0), 0);
    }

    #[test]
    fn number_and_elapsed_formatting() {
        assert_eq!(fmt_num(51357), "51,357");
        assert_eq!(fmt_num(999), "999");
        assert_eq!(fmt_num(1_000_000), "1,000,000");
        assert_eq!(
            fmt_elapsed(std::time::Duration::from_secs(3 * 60 + 7)),
            "03:07"
        );
    }

    #[test]
    fn context_frac_and_bar() {
        assert!((context_frac(25_000, 100_000) - 0.25).abs() < 1e-9);
        assert_eq!(context_frac(200_000, 100_000), 1.0);
        assert_eq!(context_frac(10, 0), 0.0);
        assert_eq!(bar_str(0.5, 10), "█████░░░░░");
        assert_eq!(bar_str(1.0, 4), "████");
        assert_eq!(bar_str(0.0, 4), "░░░░");
        assert_eq!(bar_str(2.0, 4).chars().count(), 4);
    }
}
