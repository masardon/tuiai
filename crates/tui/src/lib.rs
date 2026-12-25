mod app;
mod input;
mod markdown;
mod mermaid_render;
mod ui;

use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use futures::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use app::{App, Popup, HELP_ITEMS};
use tuiai_core::config::Config;
use tuiai_core::protocol::{AgentEvent, Level};

fn restore_terminal_best_effort() {
    use std::io::Write;
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::event::DisableMouseCapture,
        crossterm::event::DisableBracketedPaste,
        crossterm::terminal::LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let mut out = std::io::stdout();
    let _ = out.write_all(RESTORE_TITLE);
    let _ = out.flush();
    let _ = crossterm::terminal::disable_raw_mode();
}

pub async fn run(cfg: Config) -> std::io::Result<()> {
    let mut terminal = setup()?;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_best_effort();
        prev_hook(info);
    }));
    let res = event_loop(&mut terminal, cfg).await;
    restore(terminal)?;
    res
}

const SAVE_TITLE: &[u8] = b"\x1b[22t";
const RESTORE_TITLE: &[u8] = b"\x1b[23t";

fn setup() -> std::io::Result<Terminal<CrosstermBackend<std::io::Stdout>>> {
    crossterm::terminal::enable_raw_mode()?;
    {
        use std::io::Write;
        let mut out = std::io::stdout();
        out.write_all(SAVE_TITLE)?;
        out.flush()?;
    }
    crossterm::execute!(
        std::io::stdout(),
        crossterm::terminal::SetTitle("TuiAi"),
        crossterm::terminal::EnterAlternateScreen,
        crossterm::event::EnableMouseCapture,
        crossterm::event::EnableBracketedPaste
    )?;
    let backend = CrosstermBackend::new(std::io::stdout());
    Terminal::new(backend)
}

fn restore(mut terminal: Terminal<CrosstermBackend<std::io::Stdout>>) -> std::io::Result<()> {
    crossterm::execute!(
        std::io::stdout(),
        crossterm::event::DisableMouseCapture,
        crossterm::event::DisableBracketedPaste,
        crossterm::terminal::LeaveAlternateScreen
    )?;
    {
        use std::io::Write;
        let mut out = std::io::stdout();
        out.write_all(RESTORE_TITLE)?;
        out.flush()?;
    }
    crossterm::terminal::disable_raw_mode()?;
    terminal.show_cursor()
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    cfg: Config,
) -> std::io::Result<()> {
    let mut app = App::new(cfg);
    {
        let note = {
            let mut g = app.agent.lock().await;
            g.ensure_session(None)
        };
        if let Some(note) = note {
            app.push_system(&note);
        }
    }
    let (notify_tx, mut notify_rx) = tokio::sync::mpsc::channel::<String>(1);
    tokio::spawn(async move {
        if let Some(v) = tuiai_core::update::startup_check().await {
            let _ = notify_tx
                .send(format!("v{v} available — run 'tuiai update'"))
                .await;
        }
    });
    let mut events = crossterm::event::EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let mut mouse_on = app.mouse_capture;
    loop {
        if app.mouse_capture != mouse_on {
            mouse_on = app.mouse_capture;
            if mouse_on {
                let _ =
                    crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture);
            } else {
                let _ =
                    crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
            }
        }
        terminal.draw(|f| ui::draw(f, &mut app))?;
        tokio::select! {
            _ = tick.tick() => {
                app.spinner = app.spinner.wrapping_add(1);
                app.sync_labels();
                if let crate::app::Popup::OllamaModels { state, .. } = &app.popup {
                    let due = {
                        let p = state.lock().unwrap_or_else(|e| e.into_inner());
                        p.last_refresh.is_none_or(|t| t.elapsed().as_secs() >= 5)
                    };
                    if due {
                        App::spawn_ollama_refresh(state);
                    }
                } else if let crate::app::Popup::MagnitudeModels { state, .. } = &app.popup {
                    let due = {
                        let p = state.lock().unwrap_or_else(|e| e.into_inner());
                        p.last_refresh.is_none_or(|t| t.elapsed().as_secs() >= 5)
                    };
                    if due {
                        App::spawn_magnitude_refresh(state);
                    }
                }
            }
            Some(Ok(ev)) = events.next() => {
                match ev {
                    Event::Key(key) => {
                        if handle_key(&mut app, key).await {
                            break;
                        }
                    }
                    Event::Mouse(m) => match m.kind {
                        MouseEventKind::ScrollUp => app.page_up(3),
                        MouseEventKind::ScrollDown => app.page_down(3),
                        MouseEventKind::Down(MouseButton::Left)
                            if matches!(app.popup, Popup::None) =>
                        {
                            if let Some(pos) = transcript_cell(&app, m.column, m.row) {
                                app.selection = Some((pos, pos));
                                app.selecting = true;
                            } else {
                                app.selection = None;
                                app.selecting = false;
                            }
                        }
                        MouseEventKind::Drag(MouseButton::Left) if app.selecting => {
                            let pos = clamp_transcript_cell(&app, m.column, m.row);
                            if let Some((start, _)) = app.selection {
                                app.selection = Some((start, pos));
                            }
                        }
                        MouseEventKind::Up(MouseButton::Left) if app.selecting => {
                            let pos = clamp_transcript_cell(&app, m.column, m.row);
                            if let Some((start, _)) = app.selection {
                                app.selection = Some((start, pos));
                            }
                            app.selecting = false;
                            if app.selected_text().is_some() {
                                app.copy_selection();
                            } else {
                                app.selection = None;
                            }
                        }
                        _ => {}
                    },
                    Event::Paste(data) => {
                        apply_paste(&mut app, &data);
                    }
                    _ => {}
                }
            }
            event = async {
                match app.ev_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match event {
                    Some(ev) => handle_agent_event(&mut app, ev).await,
                    None => {
                        app.ev_rx = None;
                        app.confirm_tx = None;
                        app.turn_active = false;
                        app.turn_started = None;
                        app.push_notice(Level::Error, "turn ended unexpectedly");
                    }
                }
            }
            Some(msg) = notify_rx.recv() => {
                app.push_notice(Level::Info, &msg);
            }
        }
        if app.should_quit {
            break;
        }
    }
    if let Ok(g) = app.agent.try_lock() {
        let _ = g.cfg.save();
    }
    Ok(())
}

async fn handle_agent_event(app: &mut App, event: AgentEvent) {
    match event {
        AgentEvent::TurnStart => {
            app.assistant_buf.clear();
            app.start_assistant();
            app.activity.clear();
            app.turn_started = Some(std::time::Instant::now());
            app.follow_bottom();
        }
        AgentEvent::TextDelta { text } => {
            app.assistant_buf.push_str(&text);
            app.append_assistant();
            app.follow_bottom();
        }
        AgentEvent::ThinkingDelta { .. } => {
            app.streaming_note = Some("thinking…".into());
        }
        AgentEvent::ToolStart { id, name, preview } => {
            app.push_tool(&name, &preview);
            app.tool_started(id, &name, &preview);
            app.streaming_note = Some(format!("{name}…"));
            app.follow_bottom();
        }
        AgentEvent::ToolResult {
            id,
            ok,
            name,
            result,
        } => {
            app.push_tool_result(ok, &name, &result);
            app.tool_finished(id, &name, ok);
            app.streaming_note = None;
        }
        AgentEvent::Notice { level, message } => {
            app.push_notice(level, &message);
        }
        AgentEvent::ConfirmRequired { id, calls } => {
            let lines = app.confirm_lines(&calls);
            app.popup = Popup::Confirm {
                id,
                lines,
                selected: 0,
            };
        }
        AgentEvent::Usage {
            input_tokens,
            output_tokens,
            ..
        } => {
            app.last_usage = Some((input_tokens, output_tokens));
        }
        AgentEvent::Changed { files } => {
            app.push_changed(&files);
        }
        AgentEvent::Todos { items } => {
            app.todos = items;
        }
        AgentEvent::TurnEnd { .. } => {
            let reply = app.assistant_buf.trim();
            if !reply.is_empty() {
                app.last_reply = Some(reply.to_string());
            }
            app.finish_assistant();
            app.turn_active = false;
            app.ev_rx = None;
            app.confirm_tx = None;
            app.streaming_note = None;
            app.turn_started = None;
            app.follow_bottom();
            if let Some(next) = app.queue.first().cloned() {
                app.queue.remove(0);
                app.start_turn(&next).await;
            }
        }
        AgentEvent::Fatal { message } => {
            app.push_notice(Level::Error, &message);
        }
    }
}

async fn handle_key(app: &mut App, key: KeyEvent) -> bool {
    if key.kind == crossterm::event::KeyEventKind::Release {
        return false;
    }
    match &mut app.popup {
        Popup::Confirm { selected, .. } => {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => app.confirm(true, false).await,
                KeyCode::Char('a') | KeyCode::Char('A') => app.confirm(true, true).await,
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => {
                    app.confirm(false, false).await
                }
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected += 1,
                _ => {}
            }
            return false;
        }
        Popup::Models { items, selected } => {
            let len = items.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(len.saturating_sub(1)),
                KeyCode::Enter => {
                    if let Some(name) = items.get(*selected).cloned() {
                        let changed = {
                            let mut g = app.agent.lock().await;
                            match g.set_model(&name) {
                                Ok(()) => {
                                    app.window = g.provider.window(&g.cfg);
                                    let _ = g.cfg.save();
                                    true
                                }
                                Err(_) => false,
                            }
                        };
                        if changed {
                            app.push_system(&format!("[model → {name}]"));
                        }
                    }
                    app.popup = Popup::None;
                }
                _ => {}
            }
            return false;
        }
        Popup::OllamaModels {
            state,
            selected,
            delete_armed,
        } => {
            let models = state.lock().map(|p| p.models.clone()).unwrap_or_default();
            let len = models.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => {
                    *selected = selected.saturating_sub(1);
                    *delete_armed = false;
                }
                KeyCode::Down => {
                    *selected = (*selected + 1).min(len.saturating_sub(1));
                    *delete_armed = false;
                }
                KeyCode::Enter => {
                    if let Some(name) = models.get(*selected).cloned() {
                        let changed = {
                            let mut g = app.agent.lock().await;
                            match g.set_model(&name) {
                                Ok(()) => {
                                    app.window = g.provider.window(&g.cfg);
                                    let _ = g.cfg.save();
                                    true
                                }
                                Err(_) => false,
                            }
                        };
                        if changed {
                            app.push_system(&format!("[model → {name}]"));
                        }
                    }
                    app.popup = Popup::None;
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    App::spawn_ollama_toggle(state, true);
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    App::spawn_ollama_toggle(state, false);
                }
                KeyCode::Char('p') | KeyCode::Char('P') => app.open_pull(),
                KeyCode::Char('r') | KeyCode::Char('R') => App::spawn_ollama_refresh(state),
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if let Some(name) = models.get(*selected).cloned() {
                        if *delete_armed {
                            *delete_armed = false;
                            if name == app.model_label {
                                if let Ok(mut p) = state.lock() {
                                    p.notice =
                                        Some(format!("{name} is the active model — switch first"));
                                }
                            } else {
                                App::spawn_ollama_delete(state, name);
                            }
                        } else {
                            *delete_armed = true;
                        }
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::MagnitudeModels {
            state,
            selected,
            delete_armed,
        } => {
            let models = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .models
                .clone();
            let len = models.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => {
                    *selected = selected.saturating_sub(1);
                    *delete_armed = false;
                }
                KeyCode::Down => {
                    *selected = (*selected + 1).min(len.saturating_sub(1));
                    *delete_armed = false;
                }
                KeyCode::Enter => {
                    if let Some(name) = models.get(*selected).cloned() {
                        let changed = {
                            let mut g = app.agent.lock().await;
                            match g.set_model(&name) {
                                Ok(()) => {
                                    app.window = g.provider.window(&g.cfg);
                                    let _ = g.cfg.save();
                                    true
                                }
                                Err(_) => false,
                            }
                        };
                        if changed {
                            app.push_system(&format!("[model → {name}]"));
                        }
                    }
                    app.popup = Popup::None;
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    App::spawn_magnitude_toggle(state, true);
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    App::spawn_magnitude_toggle(state, false);
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    if let Some(name) = models.get(*selected).cloned() {
                        App::spawn_magnitude_load(state, name);
                    }
                }
                KeyCode::Char('p') | KeyCode::Char('P') => app.open_magnitude_pull(),
                KeyCode::Char('r') | KeyCode::Char('R') => App::spawn_magnitude_refresh(state),
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if let Some(name) = models.get(*selected).cloned() {
                        if *delete_armed {
                            *delete_armed = false;
                            if name == app.model_label {
                                let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
                                p.notice =
                                    Some(format!("{name} is the active model — switch first"));
                            } else {
                                App::spawn_magnitude_delete(state, name);
                            }
                        } else {
                            *delete_armed = true;
                        }
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::MagnitudePull {
            state,
            rec,
            query,
            selected,
        } => {
            let items = rec.lock().unwrap_or_else(|e| e.into_inner()).items.clone();
            let filtered = crate::app::filter_recommended(&items, query);
            let len = filtered.len();
            match key.code {
                KeyCode::Esc => app.open_models().await,
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(len.saturating_sub(1)),
                KeyCode::Backspace => {
                    query.pop();
                    *selected = 0;
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    query.push(c);
                    *selected = 0;
                }
                KeyCode::Enter => {
                    let target = filtered.get(*selected).map(|m| m.id.clone()).or_else(|| {
                        let q = query.trim();
                        if q.is_empty() {
                            None
                        } else {
                            Some(q.to_string())
                        }
                    });
                    if let Some(model) = target {
                        let st = state.clone();
                        App::spawn_magnitude_pull(&st, model);
                        app.popup = Popup::MagnitudeModels {
                            state: st,
                            selected: 0,
                            delete_armed: false,
                        };
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::OllamaPull {
            catalog,
            query,
            selected,
        } => {
            let models = catalog.lock().map(|c| c.models.clone()).unwrap_or_default();
            let filtered = crate::app::filter_models(&models, query);
            let len = filtered.len();
            match key.code {
                KeyCode::Esc => app.open_models().await,
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(len.saturating_sub(1)),
                KeyCode::Backspace => {
                    query.pop();
                    *selected = 0;
                }
                KeyCode::Char(c) => {
                    query.push(c);
                    *selected = 0;
                }
                KeyCode::Enter => {
                    let picked = filtered.get(*selected).map(|m| (*m).clone()).or_else(|| {
                        let q = query.trim();
                        if q.is_empty() {
                            None
                        } else {
                            Some(q.to_string())
                        }
                    });
                    if let Some(name) = picked {
                        app.open_tags(name);
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::OllamaTags {
            state,
            tags,
            selected,
        } => {
            let (model, list, error) = {
                let p = tags.lock().unwrap_or_else(|e| e.into_inner());
                (p.model.clone(), p.tags.clone(), p.error.clone())
            };
            let len = list.len();
            match key.code {
                KeyCode::Esc => app.open_pull(),
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(len.saturating_sub(1)),
                KeyCode::Enter => {
                    let name = list
                        .get(*selected)
                        .map(|t| crate::app::pull_name(&model, &t.tag))
                        .or_else(|| {
                            if error.is_some() {
                                Some(model.clone())
                            } else {
                                None
                            }
                        });
                    if let Some(name) = name {
                        App::spawn_ollama_pull(state, name);
                        app.popup = Popup::OllamaModels {
                            state: state.clone(),
                            selected: 0,
                            delete_armed: false,
                        };
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::Skills { items, selected } => {
            let len = items.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(len.saturating_sub(1)),
                KeyCode::Enter => {
                    if let Some(row) = items.get(*selected).cloned() {
                        app.toggle_skill(&row.name).await;
                    }
                }
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    if let Some(row) = items.get(*selected).cloned() {
                        app.preview_skill(&row.name);
                    }
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    app.seed_skills().await;
                }
                _ => {}
            }
            return false;
        }
        Popup::SkillPreview { name, scroll, .. } => {
            match key.code {
                KeyCode::Esc => app.open_skills().await,
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::PageDown => *scroll = scroll.saturating_add(10),
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    let n = name.clone();
                    app.toggle_skill(&n).await;
                    app.open_skills().await;
                }
                _ => {}
            }
            return false;
        }
        Popup::Queue { .. } => {
            let (mut sel, mut armed) = (0usize, false);
            if let Popup::Queue {
                selected,
                delete_armed,
            } = &app.popup
            {
                sel = *selected;
                armed = *delete_armed;
            }
            let len = app.queue.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => sel = sel.saturating_sub(1),
                KeyCode::Down => sel = (sel + 1).min(len.saturating_sub(1)),
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if armed {
                        if len > 0 {
                            let idx = sel.min(len - 1);
                            let removed = app.queue.remove(idx);
                            app.push_system(&format!("[queue: removed] {removed}"));
                            if idx + 1 >= app.queue.len() {
                                sel = app.queue.len().saturating_sub(1);
                            }
                        }
                    } else if len > 0 {
                        armed = true;
                    }
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    let n = app.queue.len();
                    app.queue.clear();
                    let plural = if n == 1 { "" } else { "s" };
                    app.push_system(&format!("[queue: cleared {n} prompt{plural}]"));
                }
                _ => {}
            }
            if app.queue.is_empty() {
                armed = false;
                sel = 0;
            }
            if matches!(app.popup, Popup::Queue { .. }) {
                app.popup = Popup::Queue {
                    selected: sel,
                    delete_armed: armed,
                };
            }
            return false;
        }
        Popup::Sessions {
            items,
            ids,
            selected,
            delete_armed,
        } => {
            let len = items.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => {
                    *selected = selected.saturating_sub(1);
                    *delete_armed = false;
                }
                KeyCode::Down => {
                    *selected = (*selected + 1).min(len.saturating_sub(1));
                    *delete_armed = false;
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if *delete_armed {
                        if let Some(id) = ids.get(*selected).cloned() {
                            app.delete_session(&id).await;
                            app.handle_command("/sessions").await;
                        }
                    } else {
                        *delete_armed = true;
                    }
                }
                KeyCode::Enter => {
                    if let Some(id) = ids.get(*selected).cloned() {
                        {
                            let mut g = app.agent.lock().await;
                            g.load_conv(&id);
                        }
                        app.transcript.clear();
                        app.push_system(
                            "[session loaded — history in model context; transcript cleared]",
                        );
                    }
                    app.popup = Popup::None;
                }
                _ => {}
            }
            return false;
        }
        Popup::Help { selected } => {
            let max = HELP_ITEMS.len().saturating_sub(1);
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => app.popup = Popup::None,
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(max),
                KeyCode::Enter => {
                    let item = &HELP_ITEMS[(*selected).min(max)];
                    let command = item.command;
                    let prefill = item.prefill;
                    app.popup = Popup::None;
                    if prefill {
                        app.input.set_text(format!("{command} "));
                    } else {
                        app.handle_command(command).await;
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::Backends {
            names,
            selected,
            delete_armed,
            ..
        } => {
            let len = names.len();
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Up => {
                    *selected = selected.saturating_sub(1);
                    *delete_armed = false;
                }
                KeyCode::Down => {
                    *selected = (*selected + 1).min(len.saturating_sub(1));
                    *delete_armed = false;
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    app.open_backend_form(None).await;
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    if let Some(name) = names.get(*selected).cloned() {
                        app.open_backend_form(Some(name)).await;
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if *delete_armed {
                        if let Some(name) = names.get(*selected).cloned() {
                            app.delete_backend(&name).await;
                        }
                    } else {
                        *delete_armed = true;
                    }
                }
                KeyCode::Enter => {
                    if let Some(name) = names.get(*selected).cloned() {
                        let outcome = {
                            let mut g = app.agent.lock().await;
                            match g.switch_backend(&name) {
                                Ok(()) => {
                                    app.window = g.provider.window(&g.cfg);
                                    let _ = g.cfg.save();
                                    Ok(format!(
                                        "[backend → {} · model {}]",
                                        g.cfg.backend,
                                        g.provider.model()
                                    ))
                                }
                                Err(e) => Err(e),
                            }
                        };
                        match outcome {
                            Ok(msg) => {
                                app.push_system(&msg);
                                app.popup = Popup::None;
                            }
                            Err(e) => app.push_notice(Level::Error, &e),
                        }
                    }
                }
                _ => {}
            }
            return false;
        }
        Popup::BackendForm {
            form,
            editing,
            focus,
        } => {
            match key.code {
                KeyCode::Esc => app.popup = Popup::None,
                KeyCode::Tab | KeyCode::Down => *focus = (*focus + 1) % 5,
                KeyCode::BackTab | KeyCode::Up => *focus = (*focus + 4) % 5,
                KeyCode::Left if *focus == 1 => form.cycle_preset(-1),
                KeyCode::Right if *focus == 1 => form.cycle_preset(1),
                KeyCode::Enter => {
                    let form = form.clone();
                    let editing = editing.clone();
                    app.submit_backend_form(form, editing).await;
                }
                KeyCode::Char('v') | KeyCode::Char('V')
                    if key.modifiers.contains(KeyModifiers::CONTROL) && *focus != 1 =>
                {
                    if let Some(clip) = crate::app::read_from_clipboard() {
                        let single = crate::app::normalize_paste(&clip)
                            .lines()
                            .map(|l| l.trim())
                            .collect::<Vec<_>>()
                            .join("");
                        match *focus {
                            0 => form.name.push_str(&single),
                            2 => form.base_url.push_str(&single),
                            3 => form.model.push_str(&single),
                            _ => form.api_key.push_str(&single),
                        }
                    }
                }
                KeyCode::Backspace if *focus != 1 => match *focus {
                    0 => {
                        form.name.pop();
                    }
                    2 => {
                        form.base_url.pop();
                    }
                    3 => {
                        form.model.pop();
                    }
                    _ => {
                        form.api_key.pop();
                    }
                },
                KeyCode::Char(c) if *focus != 1 => match *focus {
                    0 => form.name.push(c),
                    2 => form.base_url.push(c),
                    3 => form.model.push(c),
                    _ => form.api_key.push(c),
                },
                _ => {}
            }
            return false;
        }
        Popup::None => {}
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('t') | KeyCode::Char('T') => {
                let on = match app.agent.try_lock() {
                    Ok(mut g) => {
                        g.build_mode = !g.build_mode;
                        Some(g.build_mode)
                    }
                    Err(_) => None,
                };
                match on {
                    Some(true) => app.push_system("[BUILD mode]"),
                    Some(false) => app.push_system("[PLAN mode]"),
                    None => app.push_system("[busy — cancel running turn first with Ctrl+C]"),
                }
            }
            KeyCode::Char('j') | KeyCode::Char('J') => app.input.insert_char('\n'),
            KeyCode::Char('v') | KeyCode::Char('V') => app.paste_from_clipboard(),
            KeyCode::Char('w') | KeyCode::Char('W') => app.input.delete_word_back(),
            KeyCode::Char('u') | KeyCode::Char('U') => app.input.clear(),
            KeyCode::Left => app.input.move_word_left(),
            KeyCode::Right => app.input.move_word_right(),
            KeyCode::Char('c') | KeyCode::Char('C') => {
                if app.turn_active {
                    app.stop.store(true, std::sync::atomic::Ordering::SeqCst);
                    let cleared = app.queue.len();
                    app.queue.clear();
                    if cleared > 0 {
                        app.push_system(&format!(
                            "[cancelling turn… also cleared {cleared} queued prompt{}]",
                            if cleared == 1 { "" } else { "s" }
                        ));
                    } else {
                        app.push_system("[cancelling turn…]");
                    }
                } else if app
                    .last_ctrl_c
                    .map(|t| t.elapsed() < Duration::from_secs(2))
                    .unwrap_or(false)
                {
                    return true;
                } else {
                    app.last_ctrl_c = Some(std::time::Instant::now());
                    app.push_system("Ctrl+C again to quit");
                }
            }
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                if !app.copy_selection() {
                    app.copy_last_reply();
                }
            }
            KeyCode::Char('d') | KeyCode::Char('D') => return true,
            _ => {}
        }
        refresh_suggest(app);
        return false;
    }

    match key.code {
        KeyCode::Enter => {
            let mut text = app.input.text.trim().to_string();
            let mut completed = false;
            if let Some(sel) = app.suggest {
                let items = crate::app::slash_suggestions(&app.input.text);
                if let Some(item) = items.get(sel.min(items.len().saturating_sub(1))) {
                    if text != item.command {
                        text = item.command.to_string();
                        completed = true;
                    }
                }
            }
            app.input_history.push(if completed {
                text.clone()
            } else {
                app.input.text.clone()
            });
            app.history_idx = None;
            app.input.clear();
            app.suggest = None;
            if text.is_empty() {
                return false;
            }
            if text.starts_with('/') {
                app.handle_command(&text).await;
            } else {
                app.start_turn(&text).await;
            }
            app.follow_bottom();
        }
        KeyCode::Tab => {
            if let Some(sel) = app.suggest {
                let items = crate::app::slash_suggestions(&app.input.text);
                if let Some(item) = items.get(sel.min(items.len().saturating_sub(1))) {
                    app.input.set_text(format!("{} ", item.command));
                    app.suggest = None;
                }
            }
        }
        KeyCode::Char(c) => app.input.insert_char(c),
        KeyCode::Backspace => {
            app.input.backspace();
        }
        KeyCode::Delete => {
            app.input.delete();
        }
        KeyCode::Home => app.input.home(),
        KeyCode::End => app.input.end(),
        KeyCode::Up => {
            if let Some(sel) = app.suggest {
                app.suggest = Some(sel.saturating_sub(1));
            } else if app.input.is_single_line() {
                history_up(app);
            } else {
                app.input.move_up();
            }
        }
        KeyCode::Down => {
            if let Some(sel) = app.suggest {
                let max = crate::app::slash_suggestions(&app.input.text)
                    .len()
                    .saturating_sub(1);
                app.suggest = Some((sel + 1).min(max));
            } else if app.input.is_single_line() {
                history_down(app);
            } else {
                app.input.move_down();
            }
        }
        KeyCode::Left => {
            app.input.move_left();
        }
        KeyCode::Right => {
            app.input.move_right();
        }
        KeyCode::F(2) => {
            app.sidebar = !app.sidebar;
            if let Ok(mut g) = app.agent.try_lock() {
                g.cfg.sidebar = app.sidebar;
            }
        }
        KeyCode::PageUp => app.page_up(20),
        KeyCode::PageDown => app.page_down(20),
        KeyCode::Esc => {
            if app.suggest.is_some() {
                app.suggest = None;
                return false;
            }
            if app.selection.is_some() {
                app.selection = None;
                app.selecting = false;
                return false;
            }
            app.popup = Popup::None;
        }
        _ => {}
    }

    refresh_suggest(app);
    false
}

/// Show/refresh the "/" autocomplete for the current input text, clamping
/// the remembered selection to the new match list.
fn transcript_cell(app: &App, col: u16, row: u16) -> Option<(u16, u16)> {
    let r = app.transcript_rect;
    if r.width == 0 || r.height == 0 {
        return None;
    }
    if col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height {
        Some((row - r.y, col - r.x))
    } else {
        None
    }
}

fn clamp_transcript_cell(app: &App, col: u16, row: u16) -> (u16, u16) {
    let r = app.transcript_rect;
    let clamped_row = row.clamp(r.y, r.y + r.height.saturating_sub(1));
    let clamped_col = col.clamp(r.x, r.x + r.width.saturating_sub(1));
    (
        clamped_row.saturating_sub(r.y),
        clamped_col.saturating_sub(r.x),
    )
}

fn apply_paste(app: &mut App, data: &str) {
    let normalized = crate::app::normalize_paste(data);
    match &mut app.popup {
        Popup::OllamaPull { query, .. } | Popup::MagnitudePull { query, .. } => {
            query.push_str(&normalized.split_whitespace().collect::<String>());
        }
        Popup::BackendForm { form, focus, .. } if *focus != 1 => {
            let single = normalized
                .lines()
                .map(|l| l.trim())
                .collect::<Vec<_>>()
                .join("");
            match *focus {
                0 => form.name.push_str(&single),
                2 => form.base_url.push_str(&single),
                3 => form.model.push_str(&single),
                _ => form.api_key.push_str(&single),
            }
        }
        Popup::OllamaModels { .. } | Popup::OllamaTags { .. } | Popup::MagnitudeModels { .. } => {}
        _ => {
            let chars = normalized.chars().count();
            let lines = normalized.lines().count().max(1);
            app.input.insert_str(&normalized);
            if lines > 1 || chars > 200 {
                app.push_system(&format!(
                    "[pasted {chars} chars ({lines} line{})]",
                    if lines == 1 { "" } else { "s" }
                ));
            }
            refresh_suggest(app);
        }
    }
}

fn refresh_suggest(app: &mut App) {
    let items = crate::app::slash_suggestions(&app.input.text);
    app.suggest = if items.is_empty() {
        None
    } else {
        Some(app.suggest.unwrap_or(0).min(items.len() - 1))
    };
}

fn history_up(app: &mut App) {
    if app.input_history.is_empty() {
        return;
    }
    let idx = app
        .history_idx
        .map(|i| i.saturating_sub(1))
        .unwrap_or(app.input_history.len().saturating_sub(1));
    app.history_idx = Some(idx);
    app.input.set_text(app.input_history[idx].clone());
}

fn history_down(app: &mut App) {
    if let Some(idx) = app.history_idx {
        if idx + 1 < app.input_history.len() {
            app.history_idx = Some(idx + 1);
            app.input.set_text(app.input_history[idx + 1].clone());
        } else {
            app.history_idx = None;
            app.input.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::App;
    use crate::handle_agent_event;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use tuiai_core::protocol::AgentEvent;

    static GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn chunked(lines: &[String]) -> String {
        let mut out = String::new();
        for line in lines {
            let payload = format!("{}\n", line);
            out.push_str(&format!("{:x}\r\n{}\r\n", payload.len(), payload));
        }
        out.push_str("0\r\n\r\n");
        out
    }

    fn sse(lines: &[String]) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{}",
            chunked(lines)
        )
    }

    fn delta(content: &str) -> String {
        let v = serde_json::json!({"choices":[{"delta":{"content":content},"finish_reason":null}]});
        format!("data: {v}")
    }

    fn finish(reason: &str) -> String {
        let v = serde_json::json!({"choices":[{"delta":{},"finish_reason":reason}]});
        format!("data: {v}")
    }

    async fn mock_server(responses: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for resp in responses {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = vec![0u8; 8192];
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(2), sock.read(&mut buf))
                        .await;
                sock.write_all(resp.as_bytes()).await.unwrap();
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(300),
                    sock.read(&mut buf),
                )
                .await;
                sock.shutdown().await.ok();
            }
        });
        format!("http://{}", addr)
    }

    #[allow(clippy::field_reassign_with_default)]
    fn mock_cfg(base: String) -> tuiai_core::config::Config {
        let mut cfg = tuiai_core::config::Config::default();
        cfg.backend = "mock".into();
        cfg.backends.insert(
            "mock".into(),
            tuiai_core::config::BackendProfile {
                base_url: base,
                model: "test-model".into(),
                api_key: "sk-x".into(),
                kind: Some("openai".into()),
                reasoning_effort: None,
                max_tokens: None,
            },
        );
        cfg.retries = 1;
        cfg.tools_enabled = true;
        cfg
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn queued_prompt_runs_after_turn_ends() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-tui-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);

        let round1 = sse(&[
            delta("first done"),
            finish("stop"),
            "data: [DONE]".to_string(),
        ]);
        let round2 = sse(&[
            delta("second done"),
            finish("stop"),
            "data: [DONE]".to_string(),
        ]);
        let base = mock_server(vec![round1, round2]).await;

        let mut app = App::new(mock_cfg(base));
        std::env::set_current_dir(&dir).unwrap();

        app.start_turn("first question").await;
        assert!(app.turn_active, "first turn runs");
        app.start_turn("second question").await;
        assert!(app.turn_active, "still the first turn");
        assert_eq!(app.queue, vec!["second question".to_string()]);

        let mut turns_done = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while turns_done < 2 && std::time::Instant::now() < deadline {
            let ev = {
                let rx = app.ev_rx.as_mut().expect("ev_rx during turn");
                tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                    .await
                    .ok()
                    .flatten()
            };
            let Some(ev) = ev else { break };
            if matches!(ev, AgentEvent::TurnEnd { .. }) {
                turns_done += 1;
            }
            handle_agent_event(&mut app, ev).await;
        }
        assert_eq!(turns_done, 2, "both turns should complete");
        assert!(app.queue.is_empty());
        assert!(!app.turn_active);
        let transcript: String = app
            .transcript
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            transcript.contains("first done"),
            "first reply shown: {transcript}"
        );
        assert!(
            transcript.contains("second done"),
            "second reply shown: {transcript}"
        );
        assert!(
            transcript.contains("queued #1"),
            "queue notice shown: {transcript}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod suggest_tests {
    use crate::app::App;
    use crate::handle_key;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    static GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn special(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[allow(clippy::field_reassign_with_default)]
    fn mock_app() -> App {
        let mut cfg = tuiai_core::config::Config::default();
        cfg.backend = "mock".into();
        cfg.backends.insert(
            "mock".into(),
            tuiai_core::config::BackendProfile {
                base_url: "http://127.0.0.1:1".into(),
                model: "m".into(),
                api_key: String::new(),
                kind: Some("openai".into()),
                reasoning_effort: None,
                max_tokens: None,
            },
        );
        App::new(cfg)
    }

    async fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            handle_key(app, key(c)).await;
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn slash_autocomplete_navigates_and_tabs() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-tui-sg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);

        let mut app = mock_app();
        type_text(&mut app, "/s").await;
        assert!(app.suggest.is_some(), "suggestions appear for /s");
        assert_eq!(
            crate::app::slash_suggestions(&app.input.text).len(),
            3,
            "/s matches sessions, skills, sidebar"
        );

        handle_key(&mut app, special(KeyCode::Down)).await;
        assert_eq!(app.suggest, Some(1));
        handle_key(&mut app, special(KeyCode::Down)).await;
        assert_eq!(app.suggest, Some(2));
        handle_key(&mut app, special(KeyCode::Up)).await;
        assert_eq!(app.suggest, Some(1));

        handle_key(&mut app, special(KeyCode::Tab)).await;
        assert_eq!(app.input.text, "/skills ", "Tab completes selected command");
        assert_eq!(
            app.suggest, None,
            "popup hides once a space follows the command"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn enter_completes_and_runs_command() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-tui-sg2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);

        let mut app = mock_app();
        assert!(!app.transcript.is_empty(), "banner present before /clear");
        type_text(&mut app, "/cl").await;
        assert!(app.suggest.is_some());

        handle_key(&mut app, special(KeyCode::Enter)).await;
        assert!(app.input.text.is_empty(), "input cleared after submit");
        assert!(app.transcript.is_empty(), "/clear ran via completion");
        assert_eq!(
            app.input_history.last().map(|s| s.as_str()),
            Some("/clear"),
            "completed command is what lands in history"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn esc_dismisses_and_editing_reactivates() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-tui-sg3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);

        let mut app = mock_app();
        type_text(&mut app, "/he").await;
        assert!(app.suggest.is_some());
        handle_key(&mut app, special(KeyCode::Esc)).await;
        assert_eq!(app.suggest, None, "Esc dismisses the popup");

        handle_key(&mut app, special(KeyCode::Backspace)).await;
        assert_eq!(app.input.text, "/h");
        assert!(app.suggest.is_some(), "editing reactivates suggestions");

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod queue_popup_tests {
    use crate::app::{App, Popup};
    use crate::handle_key;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    static GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn queue_popup_manages_items() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-tui-qp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        #[allow(clippy::field_reassign_with_default)]
        fn mock_cfg(base: String) -> tuiai_core::config::Config {
            let mut cfg = tuiai_core::config::Config::default();
            cfg.backend = "mock".into();
            cfg.backends.insert(
                "mock".into(),
                tuiai_core::config::BackendProfile {
                    base_url: base,
                    model: "m".into(),
                    api_key: String::new(),
                    kind: Some("openai".into()),
                    reasoning_effort: None,
                    max_tokens: None,
                },
            );
            cfg
        }
        let mut app = App::new(mock_cfg(format!("http://{addr}")));
        app.queue = vec!["first up".into(), "second one".into()];

        app.handle_command("/queue").await;
        assert!(matches!(app.popup, Popup::Queue { .. }), "popup opens");

        handle_key(&mut app, key('d')).await;
        assert!(
            matches!(
                app.popup,
                Popup::Queue {
                    delete_armed: true,
                    ..
                }
            ),
            "first d arms"
        );
        assert_eq!(app.queue.len(), 2, "armed press does not delete yet");
        handle_key(&mut app, key('d')).await;
        assert_eq!(
            app.queue,
            vec!["second one".to_string()],
            "armed d removes selected"
        );
        assert!(matches!(app.popup, Popup::Queue { .. }), "popup stays open");

        handle_key(&mut app, key('c')).await;
        assert!(app.queue.is_empty(), "c clears all");
        assert!(
            matches!(
                app.popup,
                Popup::Queue {
                    delete_armed: false,
                    ..
                }
            ),
            "disarmed when empty"
        );
        handle_key(&mut app, key('d')).await;
        assert!(app.queue.is_empty(), "d on empty is a no-op");

        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).await;
        assert!(matches!(app.popup, Popup::None), "esc closes");
        std::fs::remove_dir_all(&dir).ok();
    }
}
