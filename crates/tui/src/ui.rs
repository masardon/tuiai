use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::{App, Popup};

pub fn draw(f: &mut Frame, app: &mut App) {
    let input_h = (app.input.lines().count() as u16 + 2).clamp(3, 10);
    let chunks = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(input_h),
        Constraint::Length(1),
    ])
    .split(f.area());

    draw_transcript(f, app, chunks[0]);
    draw_input(f, app, chunks[1]);
    draw_status(f, app, chunks[2]);

    match &app.popup {
        Popup::Help => draw_help(f, f.area()),
        Popup::Models { items, selected } => draw_list(
            f,
            f.area(),
            "models (Enter to switch, Esc to close)",
            items,
            *selected,
        ),
        Popup::Sessions {
            items, selected, ..
        } => draw_list(
            f,
            f.area(),
            "sessions (Enter to load, Esc to close)",
            items,
            *selected,
        ),
        Popup::Confirm {
            lines, selected, ..
        } => draw_confirm(f, f.area(), lines, *selected),
        Popup::None => {}
    }
}

fn draw_transcript(f: &mut Frame, app: &mut App, area: Rect) {
    let (backend, model, build) = (&app.backend_label, &app.model_label, app.build_mode);
    let title = if app.turn_active {
        format!(" TuiAi · {backend}:{model} · {} ", app.spinner_char())
    } else {
        format!(" TuiAi · {backend}:{model} ")
    };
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
        .scroll((app.scroll, 0));
    f.render_widget(para, area);
}

fn draw_input(f: &mut Frame, app: &App, area: Rect) {
    let para = Paragraph::new(app.input.clone())
        .block(Block::default().borders(Borders::ALL).title(Span::styled(
            " input (Enter ⏎ · Ctrl+J newline · ↑↓ history) ",
            Style::default().fg(Color::DarkGray),
        )))
        .wrap(Wrap { trim: false });
    f.render_widget(para, area);
    if let Popup::None = app.popup {
        let inner = area.x + 1;
        let y = area.y + 1;
        let lines = app.input.lines().count().max(1);
        let last_line = &app.input.lines().last().unwrap_or("");
        let w = last_line.chars().count() as u16;
        let lx = if (w as usize) < (area.width.saturating_sub(2)) as usize {
            inner + w
        } else {
            inner + area.width - 3
        };
        let ly = y + (lines as u16 - 1);
        f.set_cursor_position((lx, ly));
    }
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
    spans.push(Span::styled(
        format!(" │ ↑{ti} ↓{to} session"),
        Style::default().fg(Color::DarkGray),
    ));
    if let Some(note) = &app.streaming_note {
        spans.push(Span::styled(
            format!(" │ {}", note),
            Style::default().fg(Color::Blue),
        ));
    }
    spans.push(Span::styled(
        " │ Ctrl+T mode · /help",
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

fn draw_help(f: &mut Frame, area: Rect) {
    let help: Vec<String> = [
        "/help                this help",
        "/new [title]         fresh session",
        "/sessions            list + load past sessions",
        "/model [name]        pick model (no arg: live catalog)",
        "/backend [name]      switch backend profile",
        "/build · /plan       write mode on/off (Ctrl+T)",
        "/graphify [path]     code graph (deps, defs, API, models)",
        "/tokens              session token usage",
        "/clear               clear transcript",
        "/exit                quit",
        "",
        "Enter      send · Ctrl+J  newline (multi-line)",
        "Ctrl+T     toggle Build/Plan · Ctrl+C cancel turn",
        "PgUp/PgDn  scroll · y/a/n answer confirmations",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    draw_list(f, area, " help (Esc to close) ", &help, 0);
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

fn draw_confirm(f: &mut Frame, area: Rect, lines: &[String], selected: usize) {
    let rect = centered(area, 80, 70);
    f.render_widget(Clear, rect);
    let visible = rect.height.saturating_sub(2) as usize;
    let start = selected.saturating_sub(visible.saturating_sub(1));
    let shown: Vec<Line> = lines
        .iter()
        .skip(start)
        .take(visible)
        .map(|l| Line::styled(l.clone(), Style::default().fg(Color::Reset)))
        .collect();
    let para = Paragraph::new(shown)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" confirmation ")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, rect);
}
