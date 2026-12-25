use std::sync::Arc;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use tokio::sync::mpsc;

use tuiai_core::agent::Agent;
use tuiai_core::config::{normalize_base_url, BackendProfile, Config, Preset, PRESETS};
use tuiai_core::protocol::{AgentEvent, ConfirmDecision, Level};

use crate::markdown;

#[derive(Debug, Clone)]
pub enum Popup {
    None,
    Help {
        selected: usize,
    },
    Backends {
        items: Vec<String>,
        names: Vec<String>,
        selected: usize,
        delete_armed: bool,
    },
    BackendForm {
        form: BackendForm,
        editing: Option<String>,
        focus: usize,
    },
    Models {
        items: Vec<String>,
        selected: usize,
    },
    OllamaModels {
        state: std::sync::Arc<std::sync::Mutex<OllamaPanel>>,
        selected: usize,
        delete_armed: bool,
    },
    OllamaPull {
        catalog: std::sync::Arc<std::sync::Mutex<CatalogPanel>>,
        query: String,
        selected: usize,
    },
    OllamaTags {
        state: std::sync::Arc<std::sync::Mutex<OllamaPanel>>,
        tags: std::sync::Arc<std::sync::Mutex<TagPanel>>,
        selected: usize,
    },
    MagnitudeModels {
        state: std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        selected: usize,
        delete_armed: bool,
    },
    MagnitudePull {
        state: std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        rec: std::sync::Arc<std::sync::Mutex<MagnitudeRecommendPanel>>,
        query: String,
        selected: usize,
    },
    Skills {
        items: Vec<SkillRow>,
        selected: usize,
    },
    SkillPreview {
        name: String,
        body: String,
        scroll: u16,
    },
    Sessions {
        items: Vec<String>,
        ids: Vec<String>,
        selected: usize,
        delete_armed: bool,
    },
    Queue {
        selected: usize,
        delete_armed: bool,
    },
    Confirm {
        id: u64,
        lines: Vec<Line<'static>>,
        selected: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkillRow {
    pub name: String,
    pub description: String,
    pub active: bool,
}

#[derive(Debug)]
pub struct OllamaPanel {
    pub base_url: String,
    pub running: Option<bool>,
    pub models: Vec<String>,
    pub pull: Option<String>,
    pub notice: Option<String>,
    pub last_refresh: Option<std::time::Instant>,
}

impl Default for OllamaPanel {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:11434".into(),
            running: None,
            models: Vec::new(),
            pull: None,
            notice: None,
            last_refresh: None,
        }
    }
}

fn ollama_mgr(
    state: &std::sync::Arc<std::sync::Mutex<OllamaPanel>>,
) -> tuiai_core::backend::ollama::OllamaMgr {
    let base = {
        let p = state.lock().unwrap_or_else(|e| e.into_inner());
        p.base_url.clone()
    };
    tuiai_core::backend::ollama::OllamaMgr::new(base)
}

#[derive(Debug, Default)]
pub struct CatalogPanel {
    pub models: Vec<String>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct TagPanel {
    pub model: String,
    pub tags: Vec<tuiai_core::backend::ollama::LibraryTag>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct MagnitudePanel {
    pub base_url: String,
    pub api_key: String,
    pub running: Option<bool>,
    pub models: Vec<String>,
    pub pull: Option<String>,
    pub notice: Option<String>,
    pub last_refresh: Option<std::time::Instant>,
}

impl Default for MagnitudePanel {
    fn default() -> Self {
        Self {
            base_url: tuiai_core::backend::magnitude::DEFAULT_BASE_URL.into(),
            api_key: String::new(),
            running: None,
            models: Vec::new(),
            pull: None,
            notice: None,
            last_refresh: None,
        }
    }
}

fn magnitude_mgr(
    state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
) -> tuiai_core::backend::magnitude::MagnitudeMgr {
    let (base, key) = {
        let p = state.lock().unwrap_or_else(|e| e.into_inner());
        (p.base_url.clone(), p.api_key.clone())
    };
    tuiai_core::backend::magnitude::MagnitudeMgr::new(base, key)
}

#[derive(Debug, Default)]
pub struct MagnitudeRecommendPanel {
    pub items: Vec<tuiai_core::backend::magnitude::RecommendedModel>,
    pub loading: bool,
    pub error: Option<String>,
}

pub fn filter_recommended<'a>(
    items: &'a [tuiai_core::backend::magnitude::RecommendedModel],
    query: &str,
) -> Vec<&'a tuiai_core::backend::magnitude::RecommendedModel> {
    let q = query.trim().to_ascii_lowercase();
    items
        .iter()
        .filter(|m| {
            q.is_empty()
                || m.id.to_ascii_lowercase().contains(&q)
                || m.detail.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

pub fn pull_name(model: &str, tag: &str) -> String {
    if tag == "latest" {
        model.to_string()
    } else {
        format!("{model}:{tag}")
    }
}

pub fn filter_models<'a>(models: &'a [String], query: &str) -> Vec<&'a String> {
    let q = query.trim().to_ascii_lowercase();
    models
        .iter()
        .filter(|m| q.is_empty() || m.to_ascii_lowercase().contains(&q))
        .collect()
}

pub fn skill_rows(skills: &[tuiai_core::skills::Skill], active: &[String]) -> Vec<SkillRow> {
    skills
        .iter()
        .map(|s| SkillRow {
            name: s.name.clone(),
            description: if s.description.is_empty() {
                s.mode.clone()
            } else {
                s.description.clone()
            },
            active: active.iter().any(|a| a == &s.name),
        })
        .collect()
}

pub struct HelpItem {
    pub command: &'static str,
    pub desc: &'static str,
    pub prefill: bool,
}

pub const HELP_ITEMS: &[HelpItem] = &[
    HelpItem {
        command: "/help",
        desc: "this help",
        prefill: false,
    },
    HelpItem {
        command: "/new",
        desc: "fresh session (optional title)",
        prefill: true,
    },
    HelpItem {
        command: "/sessions",
        desc: "list + load past sessions",
        prefill: false,
    },
    HelpItem {
        command: "/queue",
        desc: "view + manage queued prompts",
        prefill: false,
    },
    HelpItem {
        command: "/model",
        desc: "pick model (arg: set directly; ollama: s/x/p/d manage)",
        prefill: false,
    },
    HelpItem {
        command: "/skills",
        desc: "toggle skills for this session",
        prefill: false,
    },
    HelpItem {
        command: "/backend",
        desc: "manage backends (add/edit/remove)",
        prefill: false,
    },
    HelpItem {
        command: "/mcp",
        desc: "external MCP servers (on/off/list/reload/enable/disable)",
        prefill: false,
    },
    HelpItem {
        command: "/build",
        desc: "write mode on (Ctrl+T)",
        prefill: false,
    },
    HelpItem {
        command: "/plan",
        desc: "read-only mode",
        prefill: false,
    },
    HelpItem {
        command: "/graphify",
        desc: "code graph (optional path)",
        prefill: true,
    },
    HelpItem {
        command: "/mermaid",
        desc: "export diagrams from last reply",
        prefill: false,
    },
    HelpItem {
        command: "/tokens",
        desc: "session token usage",
        prefill: false,
    },
    HelpItem {
        command: "/sidebar",
        desc: "toggle todo/info panel (F2)",
        prefill: false,
    },
    HelpItem {
        command: "/copy",
        desc: "copy selection, last reply, all, or input · Ctrl+Y",
        prefill: false,
    },
    HelpItem {
        command: "/paste",
        desc: "paste clipboard into input · Ctrl+V",
        prefill: false,
    },
    HelpItem {
        command: "/mouse",
        desc: "toggle mouse capture (for terminal drag-select)",
        prefill: false,
    },
    HelpItem {
        command: "/clear",
        desc: "clear transcript",
        prefill: false,
    },
    HelpItem {
        command: "/exit",
        desc: "quit",
        prefill: false,
    },
];

/// Commands matching the current input for the "/" autocomplete popup.
/// Suggestions only appear while typing the command word itself: no spaces,
/// no newlines, and not already fully typed.
pub fn slash_suggestions(text: &str) -> Vec<&'static HelpItem> {
    if !text.starts_with('/') || text.contains(char::is_whitespace) {
        return vec![];
    }
    let matches: Vec<&HelpItem> = HELP_ITEMS
        .iter()
        .filter(|h| h.command.starts_with(text))
        .collect();
    if matches.len() == 1 && matches[0].command == text {
        return vec![];
    }
    matches
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackendForm {
    pub name: String,
    pub preset_idx: usize,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

impl BackendForm {
    pub fn new() -> BackendForm {
        BackendForm {
            name: String::new(),
            preset_idx: 0,
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
        }
    }

    pub fn for_existing(name: &str, profile: &BackendProfile) -> BackendForm {
        let preset_idx = PRESETS
            .iter()
            .position(|p| {
                normalize_base_url(p.kind, p.base_url)
                    == normalize_base_url(profile.kind(), &profile.base_url)
                    || p.model == profile.model
            })
            .map(|i| i + 1)
            .unwrap_or(0);
        BackendForm {
            name: name.to_string(),
            preset_idx,
            base_url: profile.base_url.clone(),
            model: profile.model.clone(),
            api_key: profile.api_key.clone(),
        }
    }

    pub fn current_preset(&self) -> Option<&'static Preset> {
        if self.preset_idx == 0 {
            None
        } else {
            PRESETS.get(self.preset_idx - 1)
        }
    }

    pub fn preset_label(&self) -> String {
        match self.current_preset() {
            Some(p) => p.id.to_string(),
            None => "custom".to_string(),
        }
    }

    pub fn cycle_preset(&mut self, delta: i32) {
        let len = PRESETS.len() as i32 + 1;
        self.preset_idx = (self.preset_idx as i32 + delta).rem_euclid(len) as usize;
        if let Some(p) = self.current_preset() {
            self.base_url = p.base_url.to_string();
            self.model = p.model.to_string();
        }
    }

    pub fn build(&self) -> Result<(String, BackendProfile), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("name is required".into());
        }
        let base = self.base_url.trim();
        if base.is_empty() {
            return Err("base URL is required".into());
        }
        let model = self.model.trim();
        if model.is_empty() {
            return Err("model is required".into());
        }
        let kind = match self.current_preset() {
            Some(p) => p.kind,
            None => BackendProfile {
                base_url: base.to_string(),
                model: String::new(),
                api_key: String::new(),
                kind: None,
                reasoning_effort: None,
                max_tokens: None,
            }
            .kind(),
        };
        let base_url = normalize_base_url(kind, base);
        let local = base_url.starts_with("http://localhost")
            || base_url.starts_with("http://127.0.0.1")
            || base_url.starts_with("http://[::1]");
        if !base_url.starts_with("https://") && !local {
            return Err("base URL must use https (http is allowed for localhost)".into());
        }
        let profile = BackendProfile {
            base_url,
            model: model.to_string(),
            api_key: self.api_key.trim().to_string(),
            kind: Some(kind.as_str().to_string()),
            reasoning_effort: None,
            max_tokens: None,
        };
        Ok((name.to_string(), profile))
    }
}

pub struct App {
    pub agent: Arc<tokio::sync::Mutex<Agent>>,
    pub stop: Arc<std::sync::atomic::AtomicBool>,
    pub transcript: Vec<Line<'static>>,
    pub input: crate::input::Input,
    pub input_history: Vec<String>,
    pub history_idx: Option<usize>,
    /// Selected row of the "/" command autocomplete, when visible.
    pub suggest: Option<usize>,
    pub scroll: u16,
    pub follow: bool,
    pub popup: Popup,
    pub turn_active: bool,
    pub ev_rx: Option<mpsc::Receiver<AgentEvent>>,
    pub confirm_tx: Option<mpsc::Sender<ConfirmDecision>>,
    pub streaming_note: Option<String>,
    pub last_usage: Option<(u64, u64)>,
    pub last_ctrl_c: Option<std::time::Instant>,
    pub spinner: usize,
    pub should_quit: bool,
    pub window: u64,
    pub last_reply: Option<String>,
    pub assistant_buf: String,
    pub backend_label: String,
    pub model_label: String,
    pub build_mode: bool,
    pub totals: (u64, u64),
    pub todos: Vec<tuiai_core::protocol::TodoItem>,
    pub sidebar: bool,
    pub mouse_capture: bool,
    pub transcript_rect: ratatui::layout::Rect,
    pub transcript_rows: Vec<Vec<String>>,
    pub selection: Option<((u16, u16), (u16, u16))>,
    pub selecting: bool,
    pub status_flash: Option<(String, std::time::Instant)>,
    pub compact_at: f64,
    pub msg_count: usize,
    pub activity: Vec<ActivityItem>,
    pub turn_started: Option<std::time::Instant>,
    pub skill_names: Vec<String>,
    pub hinted_skills: std::collections::HashSet<String>,
    pub queue: Vec<String>,
    pub ollama: std::sync::Arc<std::sync::Mutex<OllamaPanel>>,
    pub catalog: std::sync::Arc<std::sync::Mutex<CatalogPanel>>,
    pub tag_panel: std::sync::Arc<std::sync::Mutex<TagPanel>>,
    pub magnitude: std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
    pub magnitude_rec: std::sync::Arc<std::sync::Mutex<MagnitudeRecommendPanel>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityItem {
    pub id: u64,
    pub name: String,
    pub preview: String,
    pub ok: Option<bool>,
}

pub const MAX_ACTIVITY: usize = 6;

const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

pub fn append_rendered_assistant(transcript: &mut Vec<Line<'static>>, buf: &str) {
    let split = transcript
        .iter()
        .rposition(|l| l.to_string().starts_with("┌ assistant"))
        .unwrap_or(0);
    transcript.truncate(split + 1);
    transcript.extend(markdown::render(buf));
}

impl App {
    pub fn new(cfg: Config) -> App {
        let agent = Agent::new(cfg);
        let stop = agent.stop_handle();
        let window = agent.provider.window(&agent.cfg);
        let backend_label = agent.cfg.backend.clone();
        let model_label = agent.provider.model();
        let build_mode = agent.build_mode;
        let sidebar = agent.cfg.sidebar;
        let compact_at = agent.cfg.compact_at;
        let msg_count = agent.messages.len();
        let mut app = App {
            agent: Arc::new(tokio::sync::Mutex::new(agent)),
            stop,
            transcript: vec![],
            input: crate::input::Input::new(),
            input_history: vec![],
            history_idx: None,
            suggest: None,
            scroll: 0,
            follow: true,
            popup: Popup::None,
            turn_active: false,
            ev_rx: None,
            confirm_tx: None,
            streaming_note: None,
            last_usage: None,
            last_ctrl_c: None,
            spinner: 0,
            should_quit: false,
            window,
            last_reply: None,
            assistant_buf: String::new(),
            backend_label,
            model_label,
            build_mode,
            totals: (0, 0),
            todos: vec![],
            sidebar,
            mouse_capture: true,
            transcript_rect: ratatui::layout::Rect::default(),
            transcript_rows: Vec::new(),
            selection: None,
            selecting: false,
            status_flash: None,
            compact_at,
            msg_count,
            activity: vec![],
            turn_started: None,
            skill_names: vec![],
            hinted_skills: std::collections::HashSet::new(),
            queue: vec![],
            ollama: std::sync::Arc::new(std::sync::Mutex::new(OllamaPanel::default())),
            catalog: std::sync::Arc::new(std::sync::Mutex::new(CatalogPanel::default())),
            tag_panel: std::sync::Arc::new(std::sync::Mutex::new(TagPanel::default())),
            magnitude: std::sync::Arc::new(std::sync::Mutex::new(MagnitudePanel::default())),
            magnitude_rec: std::sync::Arc::new(std::sync::Mutex::new(
                MagnitudeRecommendPanel::default(),
            )),
        };
        app.push_system("TuiAi — /help for commands · Ctrl+T toggles Build/Plan · Ctrl+C cancels a turn (twice to quit)");
        app
    }

    pub fn sync_labels(&mut self) {
        if let Ok(g) = self.agent.try_lock() {
            self.backend_label = g.cfg.backend.clone();
            self.model_label = g.provider.model();
            self.build_mode = g.build_mode;
            self.totals = g.totals;
            self.msg_count = g.messages.len();
            self.compact_at = g.cfg.compact_at;
            self.skill_names = g.session_skills.iter().map(|(n, _)| n.clone()).collect();
        }
    }

    pub async fn open_skills(&mut self) {
        let actives: Vec<String> = {
            let g = self.agent.lock().await;
            g.session_skills.iter().map(|(n, _)| n.clone()).collect()
        };
        let rows = skill_rows(&tuiai_core::skills::list_skills(), &actives);
        self.popup = Popup::Skills {
            items: rows,
            selected: 0,
        };
    }

    pub async fn toggle_skill(&mut self, name: &str) {
        if !tuiai_core::skills::valid_name(name) {
            self.push_notice(Level::Error, &format!("invalid skill name '{name}'"));
            return;
        }
        enum Outcome {
            On,
            Off,
            Failed(String),
        }
        let outcome = {
            let mut g = self.agent.lock().await;
            let res = if let Some(pos) = g.session_skills.iter().position(|(n, _)| n == name) {
                g.session_skills.remove(pos);
                Outcome::Off
            } else {
                match tuiai_core::skills::load_skill(name) {
                    Ok((n, body)) => {
                        g.session_skills.push((n, body));
                        Outcome::On
                    }
                    Err(e) => Outcome::Failed(e),
                }
            };
            self.skill_names = g.session_skills.iter().map(|(n, _)| n.clone()).collect();
            res
        };
        match outcome {
            Outcome::On => self.push_system(&format!("[skill on: {name}]")),
            Outcome::Off => self.push_system(&format!("[skill off: {name}]")),
            Outcome::Failed(e) => {
                self.push_notice(Level::Error, &format!("skill '{name}': {e}"));
                return;
            }
        }
        if let Popup::Skills { items, .. } = &mut self.popup {
            for row in items.iter_mut() {
                row.active = self.skill_names.iter().any(|a| a == &row.name);
            }
        }
    }

    pub async fn seed_skills(&mut self) {
        let (seeded, skipped) = tuiai_core::skills::seed_skills(false);
        self.push_system(&format!(
            "[seeded {seeded} skills (skipped {skipped} existing)]"
        ));
        self.open_skills().await;
    }

    pub fn preview_skill(&mut self, name: &str) {
        match tuiai_core::skills::load_skill(name) {
            Ok((_, body)) => {
                self.popup = Popup::SkillPreview {
                    name: name.to_string(),
                    body,
                    scroll: 0,
                }
            }
            Err(e) => self.push_notice(Level::Error, &format!("skill '{name}': {e}")),
        }
    }

    pub async fn open_models(&mut self) {
        enum Manager {
            Ollama(String),
            Magnitude(String, String),
            Generic,
        }
        let target = {
            let Ok(g) = self.agent.try_lock() else {
                self.push_system("[busy — cancel running turn first with Ctrl+C]");
                return;
            };
            match &g.provider {
                tuiai_core::backend::Provider::Ollama(o) => Manager::Ollama(o.base_url.clone()),
                tuiai_core::backend::Provider::Magnitude(m) => {
                    Manager::Magnitude(m.base_url.clone(), m.api_key.clone())
                }
                _ => Manager::Generic,
            }
        };
        match target {
            Manager::Ollama(base_url) => {
                let state = self.ollama.clone();
                if let Ok(mut p) = state.lock() {
                    if p.base_url != base_url {
                        p.models.clear();
                    }
                    p.base_url = base_url;
                    p.notice = None;
                }
                Self::spawn_ollama_refresh(&state);
                self.popup = Popup::OllamaModels {
                    state,
                    selected: 0,
                    delete_armed: false,
                };
                return;
            }
            Manager::Magnitude(base_url, api_key) => {
                let state = self.magnitude.clone();
                {
                    let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
                    if p.base_url != base_url || p.api_key != api_key {
                        p.models.clear();
                    }
                    p.base_url = base_url;
                    p.api_key = api_key;
                    p.notice = None;
                }
                Self::spawn_magnitude_refresh(&state);
                self.popup = Popup::MagnitudeModels {
                    state,
                    selected: 0,
                    delete_armed: false,
                };
                return;
            }
            Manager::Generic => {}
        }
        let models = self.agent.lock().await.provider.list_models().await;
        if models.is_empty() {
            self.push_system("[no models reported — set with /model <name>]");
        } else {
            self.popup = Popup::Models {
                items: models,
                selected: 0,
            };
        }
    }

    pub fn spawn_magnitude_refresh(state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>) {
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = magnitude_mgr(&state);
            let running = mgr.status().await;
            let models = if running { mgr.list().await } else { vec![] };
            let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
            p.running = Some(running);
            p.models = models;
            p.last_refresh = Some(std::time::Instant::now());
        });
    }

    pub fn open_magnitude_pull(&mut self) {
        let rec = self.magnitude_rec.clone();
        let need_load = {
            let r = rec.lock().unwrap_or_else(|e| e.into_inner());
            r.items.is_empty() && !r.loading
        };
        if need_load {
            Self::spawn_magnitude_recommend(&self.magnitude, &rec);
        }
        self.popup = Popup::MagnitudePull {
            state: self.magnitude.clone(),
            rec,
            query: String::new(),
            selected: 0,
        };
    }

    fn spawn_magnitude_recommend(
        state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        rec: &std::sync::Arc<std::sync::Mutex<MagnitudeRecommendPanel>>,
    ) {
        let state = state.clone();
        let rec = rec.clone();
        {
            let mut r = rec.lock().unwrap_or_else(|e| e.into_inner());
            r.loading = true;
            r.error = None;
        }
        tokio::spawn(async move {
            let mgr = magnitude_mgr(&state);
            let res = mgr.recommend(10).await;
            let mut r = rec.lock().unwrap_or_else(|e| e.into_inner());
            r.loading = false;
            match res {
                Ok(items) => r.items = items,
                Err(e) => r.error = Some(e),
            }
        });
    }

    pub fn spawn_magnitude_toggle(
        state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        start: bool,
    ) {
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = magnitude_mgr(&state);
            let res = if start {
                mgr.start().await
            } else {
                mgr.stop().await
            };
            {
                let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
                p.notice = Some(res.unwrap_or_else(|e| e));
            }
            Self::spawn_magnitude_refresh(&state);
        });
    }

    pub fn spawn_magnitude_load(
        state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        model: String,
    ) {
        let state = state.clone();
        {
            let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
            p.notice = Some(format!("loading {model}…"));
        }
        tokio::spawn(async move {
            let mgr = magnitude_mgr(&state);
            let res = mgr.load(&model).await;
            let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
            p.notice = Some(match res {
                Ok(_) => format!("loaded {model}"),
                Err(e) => format!("load {model} failed: {e}"),
            });
        });
    }

    pub fn spawn_magnitude_delete(
        state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        model: String,
    ) {
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = magnitude_mgr(&state);
            let res = mgr.delete(&model).await;
            {
                let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
                p.notice = Some(match res {
                    Ok(_) => format!("deleted {model}"),
                    Err(e) => format!("delete {model} failed: {e}"),
                });
            }
            Self::spawn_magnitude_refresh(&state);
        });
    }

    pub fn spawn_magnitude_pull(
        state: &std::sync::Arc<std::sync::Mutex<MagnitudePanel>>,
        model: String,
    ) {
        let state = state.clone();
        {
            let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
            p.pull = Some(format!("pulling {model}…"));
            p.notice = None;
        }
        tokio::spawn(async move {
            let mgr = magnitude_mgr(&state);
            let progress_state = state.clone();
            let model_label = model.clone();
            let res = mgr
                .pull(&model, move |msg| {
                    let mut p = progress_state.lock().unwrap_or_else(|e| e.into_inner());
                    p.pull = Some(format!("pull {model_label}: {msg}"));
                })
                .await;
            {
                let mut p = state.lock().unwrap_or_else(|e| e.into_inner());
                p.pull = None;
                p.notice = Some(match res {
                    Ok(_) => format!("pulled {model}"),
                    Err(e) => format!("pull {model} failed: {e}"),
                });
            }
            Self::spawn_magnitude_refresh(&state);
        });
    }

    pub fn spawn_ollama_refresh(state: &std::sync::Arc<std::sync::Mutex<OllamaPanel>>) {
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = ollama_mgr(&state);
            let running = mgr.status().await;
            let models = if running { mgr.list().await } else { vec![] };
            if let Ok(mut p) = state.lock() {
                p.running = Some(running);
                p.models = models;
                p.last_refresh = Some(std::time::Instant::now());
            }
        });
    }

    pub fn open_pull(&mut self) {
        let catalog = self.catalog.clone();
        let need_load = {
            let c = catalog.lock().unwrap_or_else(|e| e.into_inner());
            c.models.is_empty() && !c.loading
        };
        if need_load {
            Self::spawn_catalog_load(&catalog);
        }
        self.popup = Popup::OllamaPull {
            catalog,
            query: String::new(),
            selected: 0,
        };
    }

    fn spawn_catalog_load(catalog: &std::sync::Arc<std::sync::Mutex<CatalogPanel>>) {
        let catalog = catalog.clone();
        if let Ok(mut c) = catalog.lock() {
            c.loading = true;
            c.error = None;
        }
        tokio::spawn(async move {
            let res = tuiai_core::backend::ollama::library_catalog().await;
            if let Ok(mut c) = catalog.lock() {
                c.loading = false;
                match res {
                    Ok(models) => c.models = models,
                    Err(e) => c.error = Some(e),
                }
            }
        });
    }

    pub fn open_tags(&mut self, model: String) {
        let panel = self.tag_panel.clone();
        let cached = {
            let p = panel.lock().unwrap_or_else(|e| e.into_inner());
            p.model == model && !p.tags.is_empty()
        };
        if !cached {
            {
                let mut p = panel.lock().unwrap_or_else(|e| e.into_inner());
                p.model = model.clone();
                p.tags.clear();
                p.loading = true;
                p.error = None;
            }
            Self::spawn_tags_load(&panel, model);
        }
        self.popup = Popup::OllamaTags {
            state: self.ollama.clone(),
            tags: panel,
            selected: 0,
        };
    }

    fn spawn_tags_load(panel: &std::sync::Arc<std::sync::Mutex<TagPanel>>, model: String) {
        let panel = panel.clone();
        tokio::spawn(async move {
            let res = tuiai_core::backend::ollama::library_tags(&model).await;
            if let Ok(mut p) = panel.lock() {
                if p.model == model {
                    p.loading = false;
                    match res {
                        Ok(tags) => p.tags = tags,
                        Err(e) => p.error = Some(e),
                    }
                }
            }
        });
    }

    pub fn spawn_ollama_toggle(state: &std::sync::Arc<std::sync::Mutex<OllamaPanel>>, start: bool) {
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = ollama_mgr(&state);
            let res = if start {
                mgr.start().await
            } else {
                mgr.stop().await
            };
            if let Ok(mut p) = state.lock() {
                p.notice = Some(res.unwrap_or_else(|e| e));
            }
            Self::spawn_ollama_refresh(&state);
        });
    }

    pub fn spawn_ollama_delete(
        state: &std::sync::Arc<std::sync::Mutex<OllamaPanel>>,
        model: String,
    ) {
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = ollama_mgr(&state);
            let res = mgr.delete(&model).await;
            if let Ok(mut p) = state.lock() {
                p.notice = Some(res.unwrap_or_else(|e| e));
            }
            Self::spawn_ollama_refresh(&state);
        });
    }

    pub fn spawn_ollama_pull(state: &std::sync::Arc<std::sync::Mutex<OllamaPanel>>, model: String) {
        if let Ok(mut p) = state.lock() {
            p.pull = Some(format!("pulling {model}…"));
        }
        let state = state.clone();
        tokio::spawn(async move {
            let mgr = ollama_mgr(&state);
            let label = model.clone();
            let prog_label = label.clone();
            let prog_state = state.clone();
            let res = mgr
                .pull(&model, move |s| {
                    if let Ok(mut p) = prog_state.lock() {
                        p.pull = Some(format!("{prog_label} — {s}"));
                    }
                })
                .await;
            if let Ok(mut p) = state.lock() {
                p.pull = None;
                p.notice = Some(match res {
                    Ok(_) => format!("pulled {label}"),
                    Err(e) => format!("pull {label}: {e}"),
                });
            }
            Self::spawn_ollama_refresh(&state);
        });
    }

    pub fn tool_started(&mut self, id: u64, name: &str, preview: &str) {
        self.activity.push(ActivityItem {
            id,
            name: name.to_string(),
            preview: preview.to_string(),
            ok: None,
        });
        if self.activity.len() > MAX_ACTIVITY {
            self.activity.remove(0);
        }
    }

    pub fn tool_finished(&mut self, id: u64, name: &str, ok: bool) {
        for a in &mut self.activity {
            if a.id == id && a.name == name {
                a.ok = Some(ok);
            }
        }
    }

    pub fn spinner_char(&self) -> char {
        SPINNER[self.spinner % SPINNER.len()]
    }

    pub fn push_system(&mut self, text: &str) {
        self.transcript.push(Line::styled(
            format!(" {text}"),
            Style::default().fg(Color::DarkGray),
        ));
        self.scroll_bottom_hint();
    }

    pub fn push_user(&mut self, text: &str) {
        self.transcript.push(Line::styled(
            "┌ you",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ));
        for l in markdown::render(text) {
            self.transcript.push(l);
        }
        self.transcript.push(Line::styled("", Style::default()));
        self.scroll_bottom_hint();
    }

    fn scroll_bottom_hint(&mut self) {
        self.follow_bottom();
    }

    pub fn follow_bottom(&mut self) {
        self.follow = true;
        self.scroll = 0;
        self.selection = None;
        self.selecting = false;
    }

    pub fn page_up(&mut self, n: u16) {
        self.follow = false;
        self.scroll = self.scroll.saturating_add(n);
        self.selection = None;
        self.selecting = false;
    }

    pub fn page_down(&mut self, n: u16) {
        self.scroll = self.scroll.saturating_sub(n);
        if self.scroll == 0 {
            self.follow = true;
        }
        self.selection = None;
        self.selecting = false;
    }

    pub fn normalized_selection(&self) -> Option<((u16, u16), (u16, u16))> {
        let (a, b) = self.selection?;
        if a <= b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let ((sr, sc), (er, ec)) = self.normalized_selection()?;
        if (sr, sc) == (er, ec) || self.transcript_rows.is_empty() {
            return None;
        }
        let max_row = self.transcript_rows.len().saturating_sub(1);
        let sr = (sr as usize).min(max_row);
        let er = (er as usize).min(max_row);
        let mut lines = Vec::new();
        for (r, row) in self.transcript_rows.iter().enumerate().take(er + 1).skip(sr) {
            if row.is_empty() {
                lines.push(String::new());
                continue;
            }
            let c_start = if r == sr {
                (sc as usize).min(row.len())
            } else {
                0
            };
            let c_end = if r == er {
                (ec as usize + 1).min(row.len())
            } else {
                row.len()
            };
            if c_start >= c_end {
                lines.push(String::new());
                continue;
            }
            let joined: String = row[c_start..c_end].iter().map(String::as_str).collect();
            lines.push(joined.trim_end().to_string());
        }
        let out = lines.join("\n");
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.status_flash = Some((msg.into(), std::time::Instant::now()));
    }

    pub fn copy_selection(&mut self) -> bool {
        let Some(text) = self.selected_text() else {
            return false;
        };
        let n = text.chars().count();
        if copy_to_clipboard(&text) {
            self.flash(format!("copied {n} chars"));
            true
        } else {
            self.flash("no clipboard tool found");
            false
        }
    }

    pub fn start_assistant(&mut self) {
        self.transcript.push(Line::styled(
            "┌ assistant",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }

    pub fn append_assistant(&mut self) {
        append_rendered_assistant(&mut self.transcript, &self.assistant_buf);
        self.streaming_note = None;
    }

    pub fn finish_assistant(&mut self) {
        self.transcript
            .push(Line::styled("└─", Style::default().fg(Color::DarkGray)));
        self.transcript.push(Line::styled("", Style::default()));
    }

    pub fn push_tool(&mut self, name: &str, preview: &str) {
        self.transcript.push(Line::from(vec![
            Span::styled("⚙ ", Style::default().fg(Color::Cyan)),
            Span::styled(
                name.to_string(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {preview}"), Style::default().fg(Color::DarkGray)),
        ]));
    }

    pub fn push_tool_result(&mut self, ok: bool, name: &str, result: &str) {
        let (mark, color) = if ok {
            ("✓", Color::Green)
        } else {
            ("✗", Color::Red)
        };
        let preview: String = result
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        self.transcript.push(Line::from(vec![
            Span::styled(format!("  {mark} "), Style::default().fg(color)),
            Span::styled(name.to_string(), Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {preview}"), Style::default().fg(Color::DarkGray)),
        ]));
    }

    pub fn push_notice(&mut self, level: Level, msg: &str) {
        let color = match level {
            Level::Info => Color::DarkGray,
            Level::Warn => Color::Yellow,
            Level::Error => Color::Red,
        };
        self.transcript.push(Line::styled(
            format!(" ⚑ {msg}"),
            Style::default().fg(color),
        ));
    }

    pub fn push_changed(&mut self, files: &[String]) {
        let spans = vec![
            Span::styled(
                "✏ changed: ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(files.join(", "), Style::default().fg(Color::Green)),
        ];
        self.transcript.push(Line::from(spans));
    }

    pub async fn start_turn(&mut self, prompt: &str) {
        if self.turn_active {
            self.queue.push(prompt.to_string());
            let n = self.queue.len();
            let preview: String = prompt.chars().take(60).collect();
            self.push_system(&format!(
                "[queued #{n} — runs when the current turn ends] {preview}"
            ));
            return;
        }
        let (ev_tx, ev_rx) = mpsc::channel(256);
        let (confirm_tx, confirm_rx) = mpsc::channel(8);
        self.ev_rx = Some(ev_rx);
        self.confirm_tx = Some(confirm_tx);
        self.turn_active = true;
        self.push_user(prompt);
        self.maybe_hint_skill(prompt).await;
        let agent = self.agent.clone();
        let prompt = prompt.to_string();
        tokio::spawn(async move {
            let mut guard = agent.lock().await;
            let _ = guard.run_turn(&prompt, ev_tx, Some(confirm_rx)).await;
        });
    }

    async fn maybe_hint_skill(&mut self, prompt: &str) {
        let hints_on = {
            let g = self.agent.lock().await;
            g.cfg.skill_hints
        };
        if !hints_on {
            return;
        }
        let skills = tuiai_core::skills::list_skills();
        if let Some(name) = tuiai_core::skills::suggest_skill(prompt, &skills, &self.skill_names)
            .map(|s| s.name.clone())
        {
            if !self.hinted_skills.contains(&name) {
                self.hinted_skills.insert(name.clone());
                self.push_system(&format!(
                    "tip: this sounds like the '{name}' skill — /skill {name} to activate for this task"
                ));
            }
        }
    }

    pub async fn handle_command(&mut self, input: &str) {
        let parts: Vec<&str> = input.trim().splitn(2, ' ').collect();
        let cmd = parts[0];
        let rest = parts.get(1).copied().unwrap_or("");
        let needs_agent = !matches!(
            cmd,
            "/help" | "/clear" | "/exit" | "/quit" | "/copy" | "/paste" | "/mouse" | "/queue"
        );
        if needs_agent && self.agent.try_lock().is_err() {
            self.push_system("[busy — cancel running turn first with Ctrl+C]");
            return;
        }
        match cmd {
            "/help" => self.popup = Popup::Help { selected: 0 },
            "/new" => {
                let title = rest.trim_start_matches('#').trim().to_string();
                self.agent.lock().await.new_session(None, &title);
                self.push_system("[new session]");
            }
            "/build" | "/tools" => {
                self.agent.lock().await.build_mode = true;
                self.push_system("[BUILD mode — writes allowed, batch-confirmed]");
            }
            "/plan" => {
                self.agent.lock().await.build_mode = false;
                self.push_system("[PLAN mode — read-only]");
            }
            "/clear" => self.transcript.clear(),
            "/exit" | "/quit" => self.should_quit = true,
            "/tokens" => {
                let (i, o) = self.agent.lock().await.totals;
                self.push_system(&format!(
                    "[session tokens: ↑{i} ↓{o} · window {}k]",
                    self.window / 1000
                ));
            }
            "/sidebar" => {
                self.sidebar = !self.sidebar;
                self.agent.lock().await.cfg.sidebar = self.sidebar;
                self.push_system(if self.sidebar {
                    "[sidebar on]"
                } else {
                    "[sidebar off]"
                });
            }
            "/queue" => {
                self.popup = Popup::Queue {
                    selected: 0,
                    delete_armed: false,
                };
            }
            "/sessions" => {
                let found = {
                    let g = self.agent.lock().await;
                    let ws = g.workspace_str();
                    let mut items = Vec::new();
                    let mut ids = Vec::new();
                    if rest.trim().is_empty() {
                        let convs = g
                            .store
                            .list_convs(if ws.is_empty() { None } else { Some(&ws) }, 30);
                        for c in convs {
                            items.push(format!(
                                "{}{} {} · {} msgs · {}",
                                if c.tag.is_some() { "#" } else { "" },
                                c.tag.clone().unwrap_or_default(),
                                c.title,
                                c.msg_count,
                                tuiai_core::util::fmt_age(c.updated)
                            ));
                            ids.push(c.id);
                        }
                    } else {
                        for (id, title, snippet) in g.store.search(rest.trim(), None) {
                            let snippet = snippet.replace('\n', " ");
                            items.push(format!(
                                "{} — {}",
                                title,
                                tuiai_core::util::truncate(&snippet, 70)
                            ));
                            ids.push(id);
                        }
                    }
                    if items.is_empty() {
                        None
                    } else {
                        Some((items, ids))
                    }
                };
                match found {
                    Some((items, ids)) => {
                        self.popup = Popup::Sessions {
                            items,
                            ids,
                            selected: 0,
                            delete_armed: false,
                        };
                    }
                    None => self.push_system(&format!(
                        "[no sessions{}]",
                        if rest.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" matching '{}'", rest.trim())
                        }
                    )),
                }
            }
            "/copy" => match rest.trim() {
                "" | "last" | "reply" => self.copy_last_reply(),
                "sel" | "selection" => {
                    if !self.copy_selection() {
                        self.push_system("[no text selected — drag across output to select]");
                    }
                }
                "input" => self.copy_input(),
                "all" | "transcript" => self.copy_transcript(),
                _ => self.push_notice(Level::Warn, "usage: /copy [last | sel | all | input]"),
            },
            "/paste" => self.paste_from_clipboard(),
            "/mouse" => {
                self.mouse_capture = !self.mouse_capture;
                self.push_system(if self.mouse_capture {
                    "[mouse capture on — scroll wheel active; Shift+drag to select]"
                } else {
                    "[mouse capture off — drag directly to select & copy; /mouse to restore]"
                });
            }
            "/rename" => {
                let title = rest.trim();
                if title.is_empty() {
                    self.push_notice(Level::Warn, "usage: /rename <title>");
                } else {
                    let g = self.agent.lock().await;
                    if let Some(id) = g.conv_id.clone() {
                        g.store.rename(&id, title);
                        drop(g);
                        self.push_system(&format!("[renamed session → {title}]"));
                    } else {
                        drop(g);
                        self.push_system("[no active session]");
                    }
                }
            }
            "/export" => {
                let found = {
                    let g = self.agent.lock().await;
                    g.conv_id
                        .clone()
                        .map(|id| (id.clone(), g.store.export_md(&id)))
                };
                let Some((id, md)) = found else {
                    self.push_system("[no active session]");
                    return;
                };
                match md {
                    Some(md) => {
                        let path = if rest.trim().is_empty() {
                            format!("tuiai-{}.md", id.chars().take(8).collect::<String>())
                        } else {
                            rest.trim().to_string()
                        };
                        match std::fs::write(&path, md) {
                            Ok(()) => self.push_system(&format!("[exported → {path}]")),
                            Err(e) => self
                                .push_notice(Level::Error, &format!("could not write {path}: {e}")),
                        }
                    }
                    None => self.push_notice(Level::Error, "could not export session"),
                }
            }
            "/model" => {
                if rest.is_empty() {
                    self.open_models().await;
                } else {
                    let name = rest.trim().to_string();
                    let outcome = {
                        let mut g = self.agent.lock().await;
                        match g.set_model(&name) {
                            Ok(()) => {
                                self.window = g.provider.window(&g.cfg);
                                let _ = g.cfg.save();
                                true
                            }
                            Err(_) => false,
                        }
                    };
                    if outcome {
                        self.push_system(&format!("[model → {name}]"));
                    }
                }
            }
            "/skills" => {
                if rest.trim().is_empty() {
                    self.open_skills().await;
                } else {
                    self.toggle_skill(rest.trim()).await;
                }
            }
            "/backend" => {
                if rest.is_empty() {
                    self.open_backends().await;
                } else {
                    let outcome = {
                        let mut g = self.agent.lock().await;
                        match g.switch_backend(rest.trim()) {
                            Ok(()) => {
                                self.window = g.provider.window(&g.cfg);
                                let label = format!(
                                    "[backend → {} · model {}]",
                                    g.cfg.backend,
                                    g.provider.model()
                                );
                                let _ = g.cfg.save();
                                label
                            }
                            Err(e) => format!("⚑ {e}"),
                        }
                    };
                    if outcome.starts_with("⚑") {
                        self.push_notice(Level::Error, outcome.trim_start_matches("⚑ "));
                    } else {
                        self.push_system(&outcome);
                    }
                }
            }
            "/graphify" => {
                let mut args = rest.split_whitespace();
                let path = args.next().unwrap_or(".").to_string();
                let mode = args.next().unwrap_or("all").to_string();
                match tuiai_core::tools::graphify::graphify(std::path::Path::new(&path), &mode) {
                    Ok(out) => {
                        self.push_system(&format!("[graphify {path} — full result below]"));
                        let shown: String = out.chars().take(4000).collect();
                        for l in markdown::render(&shown) {
                            self.transcript.push(l);
                        }
                    }
                    Err(e) => self.push_notice(Level::Error, &e.0),
                }
            }
            "/mermaid" => {
                let last = self.last_reply.clone().unwrap_or_default();
                if last.is_empty() {
                    self.push_system("[no reply yet to extract diagrams from]");
                } else {
                    let out = std::path::PathBuf::from("tuiai-diagrams.html");
                    match tuiai_core::mermaid::export_html(&last, &out).await {
                        Ok(p) => self.push_system(&format!(
                            "[diagrams → {} — open it in a browser]",
                            p.display()
                        )),
                        Err(e) => self.push_notice(Level::Error, &e),
                    }
                }
            }
            "/mcp" => {
                let sub = rest.trim();
                let mut sp = sub.splitn(2, ' ');
                let action = sp.next().unwrap_or("");
                let target = sp.next().unwrap_or("").trim();
                match action {
                    "" | "list" => {
                        let (active, limit, total_tools, statuses) = {
                            let agent = self.agent.lock().await;
                            let limit = tuiai_core::mcp_client::McpManager::effective_max_tools(
                                &agent.cfg,
                                agent.provider.is_local(),
                            );
                            let mut mcp = agent.mcp.lock().await;
                            mcp.sync_config(&agent.cfg).await;
                            let (_, total) = mcp.catalog_counts();
                            (agent.mcp_active, limit, total, mcp.status_summary())
                        };
                        let sess = if active { "on" } else { "off" };
                        if statuses.is_empty() {
                            self.push_system(&format!(
                                "[no external MCP servers configured · session: {sess} — use `tuiai mcp add`]"
                            ));
                        } else {
                            let mut lines = vec![format!(
                                "[MCP servers · session: {sess} · smart router: {total_tools} indexed, top {limit} + mcp_search/mcp_call]"
                            )];
                            for s in statuses {
                                let state = if !s.enabled {
                                    "off"
                                } else if s.connected {
                                    "live"
                                } else {
                                    "cached"
                                };
                                let err = s
                                    .last_error
                                    .as_deref()
                                    .map(|e| format!(" · err: {e}"))
                                    .unwrap_or_default();
                                lines.push(format!(
                                    "  {} ({}) [{state}] {} tools · {}{err}",
                                    s.name,
                                    s.transport.as_str(),
                                    s.tool_count,
                                    s.target
                                ));
                            }
                            self.push_system(&lines.join("\n"));
                        }
                    }
                    "on" | "off" => {
                        let on = action == "on";
                        {
                            let mut agent = self.agent.lock().await;
                            agent.mcp_active = on;
                        }
                        self.push_system(if on {
                            "[MCP smart router on — auto-selects relevant tools + mcp_search/mcp_call]"
                        } else {
                            "[MCP smart router off — zero MCP schemas sent]"
                        });
                    }
                    "reload" => {
                        let (total, warnings) = {
                            let agent = self.agent.lock().await;
                            let mut mcp = agent.mcp.lock().await;
                            mcp.reset().await;
                            mcp.sync_config(&agent.cfg).await;
                            mcp.refresh_catalog().await
                        };
                        self.push_system(&format!(
                            "[MCP catalog refreshed — {total} tools indexed]"
                        ));
                        for w in warnings {
                            self.push_notice(Level::Warn, &w);
                        }
                    }
                    "enable" | "disable" => {
                        if target.is_empty() {
                            self.push_notice(
                                Level::Warn,
                                &format!("usage: /mcp {action} <server-name>"),
                            );
                        } else {
                            let on = action == "enable";
                            let found = {
                                let mut agent = self.agent.lock().await;
                                if let Some(scfg) = agent.cfg.mcp_servers.get_mut(target) {
                                    scfg.enabled = on;
                                    let _ = agent.cfg.save();
                                    let mut mcp = agent.mcp.lock().await;
                                    mcp.sync_config(&agent.cfg).await;
                                    true
                                } else {
                                    false
                                }
                            };
                            if found {
                                self.push_system(&format!(
                                    "[MCP '{target}' {}]",
                                    if on { "enabled" } else { "disabled" }
                                ));
                            } else {
                                self.push_notice(
                                    Level::Warn,
                                    &format!("unknown MCP server '{target}'"),
                                );
                            }
                        }
                    }
                    _ => self.push_notice(
                        Level::Warn,
                        "usage: /mcp [on | off | list | reload | enable <name> | disable <name>]",
                    ),
                }
            }
            _ => self.push_notice(Level::Warn, &format!("unknown command {cmd} — /help")),
        }
    }

    pub async fn open_backends(&mut self) {
        let (items, names, active) = {
            let g = self.agent.lock().await;
            let mut items = Vec::new();
            let mut names = Vec::new();
            for (name, prof) in &g.cfg.backends {
                let mark = if *name == g.cfg.backend { "*" } else { " " };
                items.push(format!(
                    "{mark} {:<14} {:<9} {:<26} {}",
                    name,
                    prof.kind().as_str(),
                    prof.model,
                    prof.base_url
                ));
                names.push(name.clone());
            }
            (items, names, g.cfg.backend.clone())
        };
        let selected = names.iter().position(|n| *n == active).unwrap_or(0);
        self.popup = Popup::Backends {
            items,
            names,
            selected,
            delete_armed: false,
        };
    }

    pub async fn open_backend_form(&mut self, editing: Option<String>) {
        let form = {
            let g = self.agent.lock().await;
            match &editing {
                Some(name) => match g.cfg.backends.get(name) {
                    Some(prof) => BackendForm::for_existing(name, prof),
                    None => {
                        drop(g);
                        self.push_notice(Level::Error, &format!("unknown backend '{name}'"));
                        return;
                    }
                },
                None => BackendForm::new(),
            }
        };
        let focus = if editing.is_some() { 2 } else { 0 };
        self.popup = Popup::BackendForm {
            form,
            editing,
            focus,
        };
    }

    pub async fn submit_backend_form(&mut self, form: BackendForm, editing: Option<String>) {
        let (name, profile) = match form.build() {
            Ok(v) => v,
            Err(e) => {
                self.push_notice(Level::Error, &e);
                return;
            }
        };
        let result = {
            let mut g = self.agent.lock().await;
            if editing.is_none() && g.cfg.backends.contains_key(&name) {
                Err(format!("backend '{name}' already exists"))
            } else if let Some(old) = &editing {
                if old != &name {
                    if g.cfg.backends.len() <= 1 {
                        Err("cannot rename the only backend".to_string())
                    } else {
                        let was_active = g.cfg.backend == *old;
                        g.cfg.backends.remove(old);
                        if was_active {
                            g.cfg.backend = name.clone();
                        }
                        g.upsert_backend(&name, profile)
                            .map(|()| g.provider.model())
                    }
                } else {
                    g.upsert_backend(&name, profile)
                        .map(|()| g.provider.model())
                }
            } else {
                g.cfg.backend = name.clone();
                g.upsert_backend(&name, profile)
                    .map(|()| g.provider.model())
            }
        };
        match result {
            Ok(model) => {
                let g = self.agent.lock().await;
                self.window = g.provider.window(&g.cfg);
                drop(g);
                self.popup = Popup::None;
                self.push_system(&format!("[backend → {name} · {model} — saved]"));
            }
            Err(e) => self.push_notice(Level::Error, &e),
        }
    }

    pub fn copy_last_reply(&mut self) {
        let text = self.last_reply.clone().unwrap_or_default();
        if text.is_empty() {
            self.push_system("[no assistant reply to copy]");
        } else if copy_to_clipboard(&text) {
            self.push_system(&format!("[copied {} chars to clipboard]", text.len()));
        } else {
            self.push_notice(
                Level::Warn,
                "no clipboard tool found (tried termux-clipboard-set, wl-copy, xclip, xsel, pbcopy, OSC52)",
            );
        }
    }

    pub fn copy_input(&mut self) {
        let text = self.input.text.clone();
        if text.is_empty() {
            self.push_system("[input buffer is empty]");
        } else if copy_to_clipboard(&text) {
            self.push_system(&format!("[copied input: {} chars]", text.len()));
        } else {
            self.push_notice(
                Level::Warn,
                "no clipboard tool found (tried termux-clipboard-set, wl-copy, xclip, xsel, pbcopy, OSC52)",
            );
        }
    }

    pub fn copy_transcript(&mut self) {
        let text: String = self
            .transcript
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        if text.trim().is_empty() {
            self.push_system("[transcript is empty]");
        } else if copy_to_clipboard(&text) {
            self.push_system(&format!("[copied transcript: {} chars]", text.len()));
        } else {
            self.push_notice(
                Level::Warn,
                "no clipboard tool found (tried termux-clipboard-set, wl-copy, xclip, xsel, pbcopy, OSC52)",
            );
        }
    }

    pub fn paste_from_clipboard(&mut self) {
        match read_from_clipboard() {
            Some(text) if !text.is_empty() => {
                let normalized = normalize_paste(&text);
                let lines = normalized.lines().count().max(1);
                let chars = normalized.chars().count();
                self.input.insert_str(&normalized);
                self.push_system(&format!(
                    "[pasted {chars} chars ({lines} line{})]",
                    if lines == 1 { "" } else { "s" }
                ));
            }
            Some(_) => self.push_system("[clipboard is empty]"),
            None => self.push_notice(
                Level::Warn,
                "no clipboard reader found (tried termux-clipboard-get, wl-paste, xclip, xsel, pbpaste); try Shift+Insert or Ctrl+Shift+V",
            ),
        }
    }

    pub async fn delete_session(&mut self, id: &str) {
        {
            let g = self.agent.lock().await;
            g.store.delete_conv(id);
        }
        self.push_system(&format!("[deleted session {}…]", &id[..id.len().min(8)]));
    }

    pub async fn delete_backend(&mut self, name: &str) {
        let result = {
            let mut g = self.agent.lock().await;
            g.remove_backend(name).map(|()| {
                let window = g.provider.window(&g.cfg);
                (window, g.cfg.backend.clone())
            })
        };
        match result {
            Ok((window, active)) => {
                self.window = window;
                self.push_system(&format!("[removed '{name}' — active: {active}]"));
            }
            Err(e) => self.push_notice(Level::Error, &e),
        }
    }

    pub async fn confirm(&mut self, approved: bool, always: bool) {
        if let Popup::Confirm { id, .. } = &self.popup {
            let id = *id;
            if let Some(tx) = &self.confirm_tx {
                let _ = tx
                    .send(ConfirmDecision {
                        id,
                        approved,
                        always,
                    })
                    .await;
            }
        }
        self.popup = Popup::None;
        if approved {
            self.push_system(if always {
                "[approved — auto for the rest of this turn]"
            } else {
                "[approved]"
            });
        } else {
            self.push_system("[declined]");
        }
    }

    pub fn confirm_lines(&self, calls: &[tuiai_core::protocol::ConfirmCall]) -> Vec<Line<'static>> {
        confirm_lines(calls)
    }
}

pub fn confirm_lines(calls: &[tuiai_core::protocol::ConfirmCall]) -> Vec<Line<'static>> {
    let warn = Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD);
    let mut out = vec![];
    let plural = if calls.len() == 1 { "" } else { "s" };
    out.push(Line::from(vec![
        Span::styled("⚠ ", warn),
        Span::styled(
            format!(
                "the assistant requests {} action{plural} — review before approving",
                calls.len()
            ),
            warn,
        ),
    ]));
    out.push(Line::styled("", Style::default()));
    for (i, c) in calls.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = vec![];
        if calls.len() > 1 {
            spans.push(Span::styled(
                format!("{}. ", i + 1),
                Style::default().fg(Color::Yellow),
            ));
        }
        spans.push(Span::styled(
            c.name.clone(),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        out.push(Line::from(spans));
        out.extend(confirm_arg_lines(&c.args));
        out.push(Line::styled("", Style::default()));
    }
    out.push(Line::from(vec![
        Span::styled(
            "[y] ",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("approve    ", Style::default()),
        Span::styled(
            "[a] ",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("approve rest of turn    ", Style::default()),
        Span::styled(
            "[n] ",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
        Span::styled("decline (default)", Style::default()),
    ]));
    out
}

const ARG_PRIORITY: &[&str] = &["path", "command", "url", "find", "replace", "todos"];

const PREVIEW_KEYS: &[&str] = &["content", "replace", "find", "text"];

fn confirm_arg_lines(args: &serde_json::Value) -> Vec<Line<'static>> {
    let key_style = Style::default().fg(Color::DarkGray);
    let val_style = Style::default().fg(Color::Reset);
    let preview_style = Style::default().fg(Color::DarkGray);
    let mut out = vec![];
    let Some(obj) = args.as_object() else {
        if !args.is_null() {
            out.push(Line::styled(
                format!("  {args}"),
                Style::default().fg(Color::Reset),
            ));
        }
        return out;
    };
    let mut keys: Vec<&String> = obj.keys().collect();
    keys.sort_by_key(|k| {
        ARG_PRIORITY
            .iter()
            .position(|p| p == k)
            .unwrap_or(ARG_PRIORITY.len())
    });
    for k in keys {
        let v = &obj[k];
        let str_val = v.as_str();
        let is_blob = str_val
            .map(|s| PREVIEW_KEYS.contains(&k.as_str()) && (s.contains('\n') || s.len() > 120))
            .unwrap_or(false);
        if is_blob {
            let s = str_val.unwrap_or("");
            let lines = wrap_indent(s, 4, 72, 8);
            out.push(Line::from(vec![
                Span::styled(format!("  {k}: "), key_style),
                Span::styled(
                    format!(
                        "{} chars{}",
                        s.chars().count(),
                        if s.contains('\n') { ", multi-line" } else { "" }
                    ),
                    key_style,
                ),
            ]));
            for l in lines {
                out.push(Line::styled(l, preview_style));
            }
        } else if let Some(s) = str_val {
            for (li, l) in wrap_indent(s, 2, 74, 6).into_iter().enumerate() {
                if li == 0 {
                    out.push(Line::from(vec![
                        Span::styled(format!("  {k}: "), key_style),
                        Span::styled(l.trim_start().to_string(), val_style),
                    ]));
                } else {
                    out.push(Line::styled(l, val_style));
                }
            }
        } else {
            let compact = match v {
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Null => "null".into(),
                other => {
                    let s = other.to_string();
                    s.chars().take(100).collect()
                }
            };
            out.push(Line::from(vec![
                Span::styled(format!("  {k}: "), key_style),
                Span::styled(compact, val_style),
            ]));
        }
    }
    out
}

fn wrap_indent(text: &str, indent: usize, width: usize, max_lines: usize) -> Vec<String> {
    let indent_s = " ".repeat(indent);
    let mut all: Vec<String> = vec![];
    for seg in text.lines() {
        if seg.trim().is_empty() {
            all.push(String::new());
            continue;
        }
        let mut cur: Option<String> = None;
        for word in seg.split_whitespace() {
            match &mut cur {
                Some(c) => {
                    if indent + c.chars().count() + 1 + word.chars().count() <= width {
                        c.push(' ');
                        c.push_str(word);
                    } else {
                        all.push(format!("{indent_s}{c}"));
                        cur = Some(word.to_string());
                    }
                }
                None => cur = Some(word.to_string()),
            }
        }
        if let Some(c) = cur {
            all.push(format!("{indent_s}{c}"));
        }
        if all.len() > max_lines * 4 {
            break;
        }
    }
    if all.len() > max_lines {
        all.truncate(max_lines);
        all.push(format!("{indent_s}…"));
    }
    all
}

pub fn normalize_paste(data: &str) -> String {
    data.replace("\r\n", "\n").replace('\r', "\n")
}

fn copy_to_clipboard(text: &str) -> bool {
    if pipe_to("termux-clipboard-set", &[], text)
        || pipe_to("wl-copy", &[], text)
        || pipe_to("xclip", &["-selection", "clipboard"], text)
        || pipe_to("xsel", &["--clipboard", "--input"], text)
        || pipe_to("pbcopy", &[], text)
    {
        return true;
    }
    let encoded = base64(text.as_bytes());
    let mut out = std::io::stdout();
    use std::io::Write;
    out.write_all(format!("\x1b]52;c;{encoded}\x07").as_bytes())
        .is_ok()
        && out.flush().is_ok()
}

pub fn read_from_clipboard() -> Option<String> {
    read_from("termux-clipboard-get", &[])
        .or_else(|| read_from("wl-paste", &["--no-newline"]))
        .or_else(|| read_from("xclip", &["-selection", "clipboard", "-o"]))
        .or_else(|| read_from("xsel", &["--clipboard", "--output"]))
        .or_else(|| read_from("pbpaste", &[]))
}

fn read_from(program: &str, args: &[&str]) -> Option<String> {
    use std::process::{Command, Stdio};
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pipe_to(program: &str, args: &[&str], text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b1 = chunk[0];
        let b2 = *chunk.get(1).unwrap_or(&0);
        let b3 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b1 >> 2) as usize] as char);
        out.push(TABLE[(((b1 & 0x03) << 4) | (b2 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b2 & 0x0f) << 2) | (b3 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b3 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_lines_are_structured() {
        let calls = vec![
            tuiai_core::protocol::ConfirmCall {
                name: "write_file".into(),
                args: serde_json::json!({
                    "content": "# Title\n\nsome long body text here ".repeat(20),
                    "path": "docs/plan.md"
                }),
                summary: "write_file(...)".into(),
            },
            tuiai_core::protocol::ConfirmCall {
                name: "run_command".into(),
                args: serde_json::json!({"command": "cargo build --release"}),
                summary: "run_command(...)".into(),
            },
        ];
        let lines = confirm_lines(&calls);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("2 actions"), "header counts actions: {text}");
        assert!(text.contains("write_file"), "tool name shown");
        assert!(text.contains("run_command"), "second tool shown");
        assert!(text.contains("path: docs/plan.md"), "path first: {text}");
        assert!(
            text.contains("command: cargo build --release"),
            "command inline: {text}"
        );
        assert!(
            text.contains("chars, multi-line"),
            "blob preview mode: {text}"
        );
        assert!(text.contains('…'), "blob truncated with ellipsis: {text}");
        assert!(!text.contains("\\n"), "no escaped newlines: {text}");
        assert!(text.contains("[y]"), "key hints present");
        assert!(
            !lines.iter().any(|l| l.to_string().len() > 200),
            "no monster lines"
        );
    }
    #[test]
    fn base64_encodes() {
        assert_eq!(base64(b"hi"), "aGk=");
        assert_eq!(base64(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn help_items_are_commands() {
        assert!(HELP_ITEMS.iter().all(|h| h.command.starts_with('/')));
        assert!(HELP_ITEMS.iter().any(|h| h.command == "/new" && h.prefill));
        assert!(HELP_ITEMS
            .iter()
            .any(|h| h.command == "/backend" && !h.prefill));
        for cmd in ["/mcp", "/copy", "/paste", "/mouse"] {
            assert!(HELP_ITEMS.iter().any(|h| h.command == cmd), "missing {cmd}");
        }
    }

    #[test]
    fn normalize_paste_handles_crlf_and_cr() {
        assert_eq!(normalize_paste("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(normalize_paste("plain"), "plain");
    }

    #[test]
    fn selected_text_extracts_single_and_multiline_ranges() {
        let mut app = App::new(Config::default());
        let to_cells = |s: &str| s.chars().map(|c| c.to_string()).collect::<Vec<_>>();
        app.transcript_rows = vec![
            to_cells("hello world   "),
            to_cells("second line   "),
            to_cells("third row     "),
        ];
        // Single line selection (cols 6..=10 -> "world").
        app.selection = Some(((0, 6), (0, 10)));
        assert_eq!(app.selected_text().as_deref(), Some("world"));

        // Reverse drag across multiple lines trims trailing right-padding.
        app.selection = Some(((1, 5), (0, 6)));
        assert_eq!(app.selected_text().as_deref(), Some("world\nsecond"));

        // Zero-width click produces no selection.
        app.selection = Some(((0, 2), (0, 2)));
        assert_eq!(app.selected_text(), None);
    }

    #[test]
    fn slash_suggestions_filter_and_hide() {
        let cmds = |text: &str| {
            slash_suggestions(text)
                .into_iter()
                .map(|h| h.command)
                .collect::<Vec<_>>()
        };
        assert!(
            slash_suggestions("/").len() > 10,
            "bare slash lists all commands"
        );
        assert_eq!(cmds("/he"), vec!["/help"]);
        assert_eq!(cmds("/help"), Vec::<&str>::new(), "fully typed hides popup");
        assert_eq!(cmds("/s").len(), 3, "/s matches sessions, skills, sidebar");
        assert_eq!(cmds("hello"), Vec::<&str>::new());
        assert_eq!(cmds("/new title"), Vec::<&str>::new(), "args hide popup");
        assert_eq!(cmds("/new\nx"), Vec::<&str>::new(), "multiline hides popup");
        assert_eq!(cmds("/zzz"), Vec::<&str>::new());
    }

    #[test]
    fn preset_cycle_prefills_fields() {
        let mut form = BackendForm::new();
        assert_eq!(form.preset_label(), "custom");
        form.cycle_preset(1);
        assert_eq!(form.preset_label(), "openai");
        assert_eq!(form.base_url, "https://api.openai.com/v1");
        assert_eq!(form.model, "gpt-4o");
        form.cycle_preset(-1);
        assert_eq!(form.preset_label(), "custom");
    }

    #[test]
    fn form_build_normalizes_and_validates() {
        let mut form = BackendForm::new();
        form.name = "groq".into();
        form.base_url = "https://api.groq.com/openai/".into();
        form.model = "llama-3.3-70b-versatile".into();
        let (name, profile) = form.build().unwrap();
        assert_eq!(name, "groq");
        assert_eq!(profile.base_url, "https://api.groq.com/openai/v1");
        assert!(matches!(
            profile.kind(),
            tuiai_core::config::ProfileKind::OpenAi
        ));

        form.base_url = "http://example.com".into();
        assert!(form.build().is_err());

        form.base_url = "http://localhost:8080".into();
        assert!(form.build().is_ok());
    }

    #[test]
    fn existing_form_detects_preset() {
        let p = BackendProfile::from_preset(tuiai_core::config::preset("gemini").unwrap());
        let form = BackendForm::for_existing("gem", &p);
        assert_eq!(form.preset_label(), "gemini");
        assert_eq!(form.name, "gem");
    }

    #[test]
    fn pull_name_handles_latest() {
        assert_eq!(pull_name("nemotron-3-nano", "latest"), "nemotron-3-nano");
        assert_eq!(pull_name("nemotron-3-nano", "4b"), "nemotron-3-nano:4b");
        assert_eq!(pull_name("gpt-oss", "120b"), "gpt-oss:120b");
    }

    #[test]
    fn filter_models_matches_case_insensitive() {
        let models = vec![
            "qwen3.6".to_string(),
            "llama3.2".to_string(),
            "gpt-oss:20b".to_string(),
        ];
        let hit = filter_models(&models, "QWEN");
        assert_eq!(hit, vec![&models[0]]);
        assert_eq!(filter_models(&models, "oss:2").len(), 1);
        assert_eq!(filter_models(&models, "  ").len(), 3);
        assert!(filter_models(&models, "zzz").is_empty());
    }

    #[test]
    fn skill_rows_mark_active() {
        let mk = |name: &str, desc: &str| tuiai_core::skills::Skill {
            name: name.into(),
            description: desc.into(),
            mode: "once".into(),
            body: String::new(),
        };
        let skills = vec![mk("review", "Review code"), mk("reverse-engineer", "RE")];
        let active = vec!["review".to_string()];
        let rows = skill_rows(&skills, &active);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].active);
        assert!(!rows[1].active);
        assert_eq!(rows[1].description, "RE");
    }

    #[test]
    fn streamed_markdown_renders_from_full_buffer() {
        let mut transcript: Vec<Line<'static>> = vec![Line::styled(
            "┌ assistant",
            Style::default().fg(Color::Cyan),
        )];
        append_rendered_assistant(&mut transcript, "some **bo");
        append_rendered_assistant(&mut transcript, "some **bold** and");
        append_rendered_assistant(
            &mut transcript,
            "some **bold** and:\n\n```rust\nfn main() {}\n```",
        );
        let text: String = transcript
            .iter()
            .skip(1)
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("**"), "bold markers must not leak: {text}");
        assert!(!text.contains("```"), "fences must not leak: {text}");
        assert!(text.contains("some bold and"));
        assert!(text.contains("fn main() {}"));
    }
}
