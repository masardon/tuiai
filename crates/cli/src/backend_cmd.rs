use clap::Subcommand;

use tuiai_core::backend::Provider;
use tuiai_core::config::{
    normalize_base_url, preset, BackendProfile, Config, ProfileKind, PRESETS,
};

#[derive(Subcommand)]
pub enum BackendCmd {
    List {},
    Presets {},
    Show {
        name: Option<String>,
    },
    Add {
        name: String,
        #[arg(long, help = "Start from a curated preset")]
        preset: Option<String>,
        #[arg(long, help = "openai | anthropic | gemini | ollama | magnitude")]
        kind: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        api_key: Option<String>,
        #[arg(long, help = "Switch to this backend after adding it")]
        set_default: bool,
    },
    Use {
        name: String,
    },
    Remove {
        name: String,
    },
    Test {
        name: Option<String>,
    },
}

pub async fn run(cmd: BackendCmd) {
    match cmd {
        BackendCmd::List {} => list(),
        BackendCmd::Presets {} => presets(),
        BackendCmd::Show { name } => show(name),
        BackendCmd::Add {
            name,
            preset,
            kind,
            base_url,
            model,
            api_key,
            set_default,
        } => add(name, preset, kind, base_url, model, api_key, set_default),
        BackendCmd::Use { name } => use_backend(name),
        BackendCmd::Remove { name } => remove(name),
        BackendCmd::Test { name } => test(name).await,
    }
}

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn list() {
    let cfg = Config::load();
    if cfg.backends.is_empty() {
        println!("no backends configured");
        return;
    }
    println!(
        "{:<2} {:<16} {:<9} {:<28} {:<40} KEY",
        "", "NAME", "KIND", "MODEL", "BASE URL"
    );
    for (name, prof) in &cfg.backends {
        let mark = if *name == cfg.backend { "*" } else { " " };
        println!(
            "{:<2} {:<16} {:<9} {:<28} {:<40} {}",
            mark,
            name,
            prof.kind().as_str(),
            prof.model,
            prof.base_url,
            tuiai_core::util::mask_key(&prof.api_key)
        );
    }
}

fn presets() {
    println!(
        "{:<14} {:<9} {:<5} {:<40} {:<34} NOTE",
        "PRESET", "KIND", "FREE", "MODEL", "BASE URL"
    );
    for p in PRESETS {
        println!(
            "{:<14} {:<9} {:<5} {:<40} {:<34} {}",
            p.id,
            p.kind.as_str(),
            if p.free { "yes" } else { "no" },
            p.model,
            p.base_url,
            p.note
        );
    }
}

fn show(name: Option<String>) {
    let cfg = Config::load();
    let name = name.unwrap_or_else(|| cfg.backend.clone());
    let Some(prof) = cfg.backends.get(&name) else {
        die(format!("unknown backend '{name}'"));
    };
    let mut v = serde_json::to_value(prof).unwrap_or_default();
    v["api_key"] = serde_json::json!(tuiai_core::util::mask_key(&prof.api_key));
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}

#[allow(clippy::too_many_arguments)]
fn add(
    name: String,
    preset_id: Option<String>,
    kind: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    set_default: bool,
) {
    if name.trim().is_empty() {
        die("backend name cannot be empty");
    }
    let mut cfg = Config::load();
    if cfg.backends.contains_key(&name) {
        die(format!("backend '{name}' already exists"));
    }
    let mut profile = match preset_id {
        Some(id) => match preset(&id) {
            Some(p) => BackendProfile::from_preset(p),
            None => {
                let ids: Vec<&str> = PRESETS.iter().map(|p| p.id).collect();
                die(format!("unknown preset '{id}' (known: {})", ids.join(", ")));
            }
        },
        None => BackendProfile {
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            kind: None,
            reasoning_effort: None,
            max_tokens: None,
        },
    };
    if let Some(k) = kind {
        let Some(kind) = ProfileKind::parse(&k) else {
            die(format!(
                "unknown kind '{k}' (use openai, anthropic, gemini, ollama, or magnitude)"
            ));
        };
        profile.kind = Some(kind.as_str().into());
    }
    if let Some(url) = base_url {
        profile.base_url = url;
    }
    if let Some(m) = model {
        profile.model = m;
    }
    if let Some(k) = api_key {
        profile.api_key = k;
    }
    if profile.base_url.trim().is_empty() {
        die("base URL is required (pass --base-url or --preset)");
    }
    if profile.model.trim().is_empty() {
        die("model is required (pass --model or --preset)");
    }
    let kind = profile.kind();
    profile.base_url = normalize_base_url(kind, &profile.base_url);
    profile.kind = Some(kind.as_str().into());
    validate_url(&profile.base_url);
    cfg.upsert_backend(&name, profile.clone());
    if set_default || cfg.backends.len() == 1 {
        cfg.backend = name.clone();
    }
    if let Err(e) = cfg.save() {
        die(format!("could not save config: {e}"));
    }
    println!(
        "added '{}' ({}, {}) → {}",
        name,
        profile.kind().as_str(),
        profile.model,
        profile.base_url
    );
    if cfg.backend == name {
        println!("active backend is now '{name}'");
    }
}

fn validate_url(url: &str) {
    let local = url.starts_with("http://localhost")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://[::1]");
    if !url.starts_with("https://") && !local {
        die(format!(
            "base URL must use https (http is allowed for localhost): {url}"
        ));
    }
}

fn use_backend(name: String) {
    let mut cfg = Config::load();
    if !cfg.backends.contains_key(&name) {
        die(format!("unknown backend '{name}'"));
    }
    cfg.backend = name.clone();
    if let Err(e) = cfg.save() {
        die(format!("could not save config: {e}"));
    }
    println!("active backend: {name}");
}

fn remove(name: String) {
    let mut cfg = Config::load();
    if let Err(e) = cfg.remove_backend(&name) {
        die(e);
    }
    if let Err(e) = cfg.save() {
        die(format!("could not save config: {e}"));
    }
    println!("removed '{name}'");
    println!("active backend: {}", cfg.backend);
}

async fn test(name: Option<String>) {
    let mut cfg = Config::load();
    if let Some(n) = name {
        if !cfg.backends.contains_key(&n) {
            die(format!("unknown backend '{n}'"));
        }
        cfg.backend = n;
    }
    let provider = Provider::from_config(&cfg);
    println!(
        "testing '{}' ({})",
        provider.profile_name(),
        provider.model()
    );
    let models = provider.list_models().await;
    if models.is_empty() {
        die("no models returned — check the base URL and API key");
    }
    println!("ok: {} models", models.len());
    for m in models.iter().take(20) {
        println!("  {m}");
    }
    if models.len() > 20 {
        println!("  … {} more", models.len() - 20);
    }
}
