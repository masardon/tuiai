pub mod graphify;
pub mod plan;
pub mod web;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use graphify::expand_tilde;

pub struct ToolError(pub String);

impl std::fmt::Debug for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ToolError({})", self.0)
    }
}

impl ToolError {
    pub fn s(m: impl Into<String>) -> ToolError {
        ToolError(m.into())
    }
}

pub type CmdResult = Result<String, ToolError>;

#[derive(Clone)]
pub struct ToolCtx {
    pub cwd: PathBuf,
    pub build_mode: bool,
    pub max_file_chars: usize,
    pub max_tool_result: usize,
    pub todos: std::sync::Arc<std::sync::Mutex<Vec<crate::protocol::TodoItem>>>,
}

impl ToolCtx {
    pub fn new(
        cwd: PathBuf,
        build_mode: bool,
        max_file_chars: usize,
        max_tool_result: usize,
    ) -> ToolCtx {
        ToolCtx {
            cwd,
            build_mode,
            max_file_chars,
            max_tool_result,
            todos: std::sync::Arc::new(std::sync::Mutex::new(vec![])),
        }
    }
}

pub struct ToolOutput {
    pub text: String,
    pub changed: Option<String>,
}

impl std::fmt::Debug for ToolOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ToolOutput({} chars, changed={:?})",
            self.text.len(),
            self.changed
        )
    }
}

impl ToolOutput {
    fn text(t: impl Into<String>) -> ToolOutput {
        ToolOutput {
            text: t.into(),
            changed: None,
        }
    }
}

pub const SAFE_TOOLS: &[&str] = &[
    "read_file",
    "list_files",
    "search_files",
    "fetch_url",
    "web_search",
    "graphify",
    "project_info",
    "todo_write",
    "spawn_agent",
];

pub const GIT_READ_ACTIONS: &[&str] = &["status", "diff", "log", "show"];

pub fn is_safe_call(name: &str, args: &Value, build_mode: bool) -> bool {
    if SAFE_TOOLS.contains(&name) {
        return true;
    }
    if name == "git" {
        let action = args.get("action").and_then(|a| a.as_str()).unwrap_or("");
        return GIT_READ_ACTIONS.contains(&action);
    }
    if name == "run_command" {
        return !build_mode;
    }
    false
}

pub fn needs_build_mode(name: &str, args: &Value) -> bool {
    match name {
        "write_file" | "edit_file" | "clone_repo" => true,
        "git" => {
            let action = args.get("action").and_then(|a| a.as_str()).unwrap_or("");
            !GIT_READ_ACTIONS.contains(&action)
        }
        "run_command" => false,
        _ => false,
    }
}

pub fn schemas(build_mode: bool) -> Vec<crate::backend::ToolDef> {
    let read_file = crate::backend::ToolDef {
        name: "read_file".into(),
        description: "Read a text file. Returns [lines N-M of T] header when start/end given; re-read the next range instead of the same head.".into(),
        parameters: json!({"type":"object","properties":{"path":{"type":"string","description":"File path"},"start":{"type":"integer","description":"1-based first line"},"end":{"type":"integer","description":"1-based last line"}},"required":["path"]}),
    };
    let list_files = crate::backend::ToolDef {
        name: "list_files".into(),
        description: "List directory entries (dirs first). recursive=true walks the tree (skips .git/node_modules/target/venv).".into(),
        parameters: json!({"type":"object","properties":{"path":{"type":"string","description":"Directory (default .)"},"recursive":{"type":"boolean"}}}),
    };
    let search_files = crate::backend::ToolDef {
        name: "search_files".into(),
        description: "Regex search across files. ignore_case, context lines, glob filter (*.py), max_results (default 50).".into(),
        parameters: json!({"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"},"glob":{"type":"string"},"ignore_case":{"type":"boolean"},"context":{"type":"integer"},"max_results":{"type":"integer"}},"required":["pattern"]}),
    };
    let run_command = crate::backend::ToolDef {
        name: "run_command".into(),
        description: if build_mode {
            "Run a shell command (bash). timeout seconds (max 600, default 30) — set it high for installs/builds/tests so they finish in ONE call. Plan-mode restrictions apply when tools are off."
        } else {
            "Run a read-only inspection command WITHOUT a shell: allowlisted binaries (ls cat head tail grep find wc sort diff git status/diff/log ...), pipes allowed. No redirects, no &&/;, no interpreters, no package managers. This is the complete Plan-mode security boundary."
        }
        .into(),
        parameters: json!({"type":"object","properties":{"command":{"type":"string"},"timeout":{"type":"integer"}},"required":["command"]}),
    };
    let fetch_url = crate::backend::ToolDef {
        name: "fetch_url".into(),
        description: "HTTP GET a URL and return readable text (HTML stripped, ~500KB cap). Private/local addresses are blocked (SSRF guard).".into(),
        parameters: json!({"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}),
    };
    let web_search = crate::backend::ToolDef {
        name: "web_search".into(),
        description:
            "Keyless web search (DuckDuckGo, Wikipedia fallback). Returns titles, URLs, snippets."
                .into(),
        parameters: json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}),
    };
    let graphify = crate::backend::ToolDef {
        name: "graphify".into(),
        description: "Scan a codebase and return a structured code graph: Mermaid dependency graph, function/class definitions, API endpoints, data models. Call this FIRST to map a codebase before deep-diving.".into(),
        parameters: json!({"type":"object","properties":{"path":{"type":"string"},"mode":{"type":"string","enum":["all","deps","calls","api","models"]}},"required":["path"]}),
    };
    let project_info = crate::backend::ToolDef {
        name: "project_info".into(),
        description: "One-shot project snapshot: languages, manifests, test runner, entry points, file counts, recent commits. Call before file-by-file probing.".into(),
        parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}),
    };
    let git = crate::backend::ToolDef {
        name: "git".into(),
        description: "Git actions: status/diff/log/show are read-only; stage/commit require Build mode + approval.".into(),
        parameters: json!({"type":"object","properties":{"action":{"type":"string","enum":["status","diff","log","show","stage","commit"]},"path":{"type":"string","description":"for show/diff: file; for stage: one of files"},"message":{"type":"string"},"files":{"type":"array","items":{"type":"string"}}},"required":["action"]}),
    };
    let todo_write = crate::backend::ToolDef {
        name: "todo_write".into(),
        description: "Maintain the session checklist for any multi-step task (3+ steps). Sends the FULL list each call — it replaces the previous one. statuses: pending | in_progress | completed. Write the plan first, keep exactly one item in_progress while working, mark items completed as you finish them.".into(),
        parameters: json!({"type":"object","properties":{"todos":{"type":"array","items":{"type":"object","properties":{"content":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed"]}},"required":["content","status"]}}},"required":["todos"]}),
    };
    let spawn_agent = crate::backend::ToolDef {
        name: "spawn_agent".into(),
        description: "Spawn a read-only subagent that runs its own agent loop on a prompt and returns its final report as the tool result. Children cannot write files, run shell commands in build mode, or spawn further subagents; they share your cancel flag. For independent subtasks, emit several spawn_agent calls in ONE batch — they run in parallel.".into(),
        parameters: json!({"type":"object","properties":{"prompt":{"type":"string","description":"the task for the subagent"},"model":{"type":"string","description":"optional model override"},"max_iterations":{"type":"integer","description":"optional tool-round cap (1-50)"}},"required":["prompt"]}),
    };
    let mut all = vec![
        read_file,
        list_files,
        search_files,
        run_command,
        fetch_url,
        web_search,
        graphify,
        project_info,
        git,
        todo_write,
        spawn_agent,
    ];
    if build_mode {
        all.push(crate::backend::ToolDef {
            name: "write_file".into(),
            description: "Write a file (cwd-sandboxed). append=true continues an existing file (long docs: one write per section). allow_empty=true to blank a non-empty file.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"},"append":{"type":"boolean"},"allow_empty":{"type":"boolean"}},"required":["path","content"]}),
        });
        all.push(crate::backend::ToolDef {
            name: "edit_file".into(),
            description: "Surgical edit: replace an exact substring. find must match exactly once, or set replace_all. Cheaper than rewriting a whole file.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"find":{"type":"string"},"replace":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["path","find","replace"]}),
        });
        all.push(crate::backend::ToolDef {
            name: "clone_repo".into(),
            description: "Shallow-clone a PUBLIC https:// git repo into an isolated temp dir and return the path (analyze with read/search tools).".into(),
            parameters: json!({"type":"object","properties":{"url":{"type":"string"},"depth":{"type":"integer"}},"required":["url"]}),
        });
    }
    all
}

pub async fn dispatch(ctx: &ToolCtx, name: &str, args: &Value) -> Result<ToolOutput, ToolError> {
    match name {
        "read_file" => read_file(ctx, args),
        "write_file" => write_file(ctx, args),
        "edit_file" => edit_file(ctx, args),
        "list_files" => list_files(ctx, args),
        "search_files" => search_files(ctx, args),
        "run_command" => run_command(ctx, args).await,
        "fetch_url" => web::fetch_url(arg_str(args, "url"))
            .await
            .map(ToolOutput::text),
        "web_search" => web::web_search(arg_str(args, "query"))
            .await
            .map(ToolOutput::text),
        "graphify" => {
            let mode = args.get("mode").and_then(|m| m.as_str()).unwrap_or("all");
            graphify::graphify(&expand_tilde(Path::new(arg_str(args, "path"))), mode)
                .map(ToolOutput::text)
        }
        "project_info" => project_info(ctx, args),
        "todo_write" => todo_write(ctx, args),
        "git" => git_tool(ctx, args).await,
        "clone_repo" => clone_repo(ctx, args).await,
        _ => Err(ToolError::s(format!("Error: unknown tool '{name}'."))),
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn todo_write(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let arr = args
        .get("todos")
        .and_then(|t| t.as_array())
        .ok_or_else(|| ToolError::s("Error: 'todos' must be an array."))?;
    let mut items = Vec::with_capacity(arr.len());
    for (i, t) in arr.iter().enumerate() {
        let content = t
            .get("content")
            .and_then(|c| c.as_str())
            .map(str::trim)
            .unwrap_or("");
        if content.is_empty() {
            return Err(ToolError::s(format!(
                "Error: todos[{i}].content must be a non-empty string."
            )));
        }
        let status = match t.get("status").and_then(|s| s.as_str()) {
            None | Some("pending") => crate::protocol::TodoStatus::Pending,
            Some("in_progress") => crate::protocol::TodoStatus::InProgress,
            Some("completed") => crate::protocol::TodoStatus::Completed,
            Some(other) => {
                return Err(ToolError::s(format!(
                    "Error: todos[{i}].status '{other}' must be pending | in_progress | completed."
                )))
            }
        };
        items.push(crate::protocol::TodoItem {
            content: content.to_string(),
            status,
        });
    }
    if items.len() > 50 {
        return Err(ToolError::s("Error: too many todos (max 50)."));
    }
    let done = items
        .iter()
        .filter(|t| t.status == crate::protocol::TodoStatus::Completed)
        .count();
    let n = items.len();
    *ctx.todos.lock().unwrap() = items;
    Ok(ToolOutput::text(format!(
        "OK — checklist saved ({n} items, {done} completed). Keep exactly one in_progress item while working."
    )))
}

fn arg_str_def<'a>(args: &'a Value, key: &str, default: &'a str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or(default)
}

fn sensitive(path: &str) -> bool {
    let filename = path.rsplit('/').next().unwrap_or(path);
    for s in [
        ".ssh/",
        ".aws/",
        ".git/credentials",
        ".netrc",
        ".gnupg/",
        "tuiai/config.json",
        "termux-ai/config.json",
        "/proc/self",
    ] {
        if path.contains(s) {
            return true;
        }
    }
    if filename == ".env" || filename.starts_with(".env.") {
        return true;
    }
    if filename.contains("id_rsa") {
        return true;
    }
    false
}

fn resolve(ctx: &ToolCtx, path: &str) -> PathBuf {
    let p = expand_tilde(Path::new(path));
    if p.is_absolute() {
        p
    } else {
        ctx.cwd.join(p)
    }
}

fn sandbox_check(ctx: &ToolCtx, path: &str) -> Result<PathBuf, ToolError> {
    let cwd = ctx
        .cwd
        .canonicalize()
        .map_err(|e| ToolError::s(format!("Error: cannot resolve cwd: {e}")))?;
    let joined = resolve(ctx, path);
    let parent = joined
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| {
            ToolError::s(format!(
                "Error: parent directory of '{path}' does not exist."
            ))
        })?;
    let file = joined.file_name().and_then(|f| f.to_str()).unwrap_or("");
    if file.is_empty() || file == "." || file == ".." {
        return Err(ToolError::s("Error: invalid target file name."));
    }
    let target = resolve_final(parent.join(file))
        .map_err(|e| ToolError::s(format!("Error: cannot resolve '{path}': {e}")))?;
    if !target.starts_with(&cwd) {
        return Err(ToolError::s(format!(
            "Error: '{path}' resolves outside the working directory sandbox (symlinks included) — use a relative path inside the project."
        )));
    }
    Ok(target)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    if !path.is_absolute() {
                        out.push(comp);
                    }
                }
            }
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() && path.is_absolute() {
        out.push("/");
    }
    out
}

fn resolve_final(mut path: PathBuf) -> std::io::Result<PathBuf> {
    for _ in 0..8 {
        path = normalize_lexical(&path);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
        };
        if !meta.file_type().is_symlink() {
            if path.exists() {
                if let Ok(c) = path.canonicalize() {
                    path = c;
                }
            }
            return Ok(path);
        }
        let link = std::fs::read_link(&path)?;
        path = if link.is_absolute() {
            link
        } else {
            path.parent()
                .unwrap_or(std::path::Path::new("/"))
                .join(link)
        };
        path = normalize_lexical(&path);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "too many symlink hops",
    ))
}

fn bounded(text: String, max: usize) -> String {
    if text.len() <= max {
        text
    } else {
        let mut end = max;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n…[truncated]", &text[..end])
    }
}

fn read_file(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let path = arg_str(args, "path");
    if sensitive(path) {
        return Err(ToolError::s(
            "Error: access denied — this path may contain secrets (SSH keys, .env, credentials).",
        ));
    }
    let full = resolve(ctx, path);
    if full.is_dir() {
        return Err(ToolError::s(format!(
            "Error: '{path}' is a directory (use list_files)."
        )));
    }
    let meta = std::fs::metadata(&full)
        .map_err(|_| ToolError::s(format!("Error: file not found: {path}")))?;
    if meta.len() > 8_000_000 {
        return Err(ToolError::s(format!(
            "Error: '{path}' is {} MB — too large to read; read it in ranges (start/end) or search it.",
            meta.len() / 1_000_000
        )));
    }
    let text = std::fs::read_to_string(&full)
        .map_err(|e| ToolError::s(format!("Error: read '{path}': {e}")))?;
    let total_lines = text.lines().count();
    let (start, end) = (
        args.get("start").and_then(|v| v.as_u64()).map(|v| v.max(1)),
        args.get("end").and_then(|v| v.as_u64()),
    );
    let (body, header) = if let Some(s) = start {
        let s0 = (s as usize).min(total_lines.max(1));
        let e0 = end
            .map(|e| (e as usize).min(total_lines))
            .unwrap_or(total_lines)
            .max(s0);
        let slice: Vec<&str> = text.lines().skip(s0 - 1).take(e0 - s0 + 1).collect();
        (
            slice.join("\n"),
            Some(format!("[lines {s0}-{e0} of {total_lines}]\n")),
        )
    } else {
        (text.clone(), None)
    };
    let mut out = String::new();
    if let Some(h) = header {
        out.push_str(&h);
        if start.is_some() && (end.unwrap_or(total_lines as u64) as usize) < total_lines {
            out.push_str(&format!(
                "(next: read_file path start={})\n",
                end.unwrap_or(total_lines as u64) + 1
            ));
        }
    }
    out.push_str(&bounded(body, ctx.max_file_chars));
    Ok(ToolOutput::text(out))
}

fn write_file(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    if !ctx.build_mode {
        return Err(ToolError::s("Error: write_file requires Build mode."));
    }
    let path = arg_str(args, "path");
    let content = arg_str(args, "content");
    let append = args
        .get("append")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let allow_empty = args
        .get("allow_empty")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let target = sandbox_check(ctx, path)?;
    if !append && content.trim().is_empty() && target.exists() {
        let existing = std::fs::read_to_string(&target).unwrap_or_default();
        if !existing.trim().is_empty() && !allow_empty {
            return Err(ToolError::s(
                "Error: refusing to blank a non-empty file (pass allow_empty=true if intended).",
            ));
        }
    }
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(|e| ToolError::s(format!("Error: mkdir: {e}")))?;
    }
    let wrote = if append {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&target)
            .map_err(|e| ToolError::s(format!("Error: open '{path}': {e}")))?;
        f.write_all(content.as_bytes())
            .map_err(|e| ToolError::s(format!("Error: write: {e}")))?;
        content.len()
    } else {
        std::fs::write(&target, content)
            .map_err(|e| ToolError::s(format!("Error: write '{path}': {e}")))?;
        content.len()
    };
    let rel = target
        .strip_prefix(&ctx.cwd)
        .unwrap_or(&target)
        .to_string_lossy()
        .to_string();
    Ok(ToolOutput {
        text: format!(
            "{} {wrote} chars to {rel}",
            if append { "Appended" } else { "Wrote" }
        ),
        changed: Some(rel),
    })
}

fn edit_file(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    if !ctx.build_mode {
        return Err(ToolError::s("Error: edit_file requires Build mode."));
    }
    let path = arg_str(args, "path");
    let find = arg_str(args, "find");
    let replace = arg_str(args, "replace");
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let target = sandbox_check(ctx, path)?;
    let text = std::fs::read_to_string(&target)
        .map_err(|_| ToolError::s(format!("Error: file not found: {path}")))?;
    let count = text.matches(find).count();
    if find.is_empty() {
        return Err(ToolError::s("Error: 'find' must not be empty."));
    }
    if count == 0 {
        return Err(ToolError::s(
            "Error: 'find' not found — re-read the file and copy the exact text (including whitespace).",
        ));
    }
    if count > 1 && !replace_all {
        return Err(ToolError::s(format!(
            "Error: 'find' matches {count} times — make it unique or pass replace_all=true."
        )));
    }
    let new_text = if replace_all {
        text.replace(find, replace)
    } else {
        text.replacen(find, replace, 1)
    };
    std::fs::write(&target, &new_text).map_err(|e| ToolError::s(format!("Error: write: {e}")))?;
    let rel = target
        .strip_prefix(&ctx.cwd)
        .unwrap_or(&target)
        .to_string_lossy()
        .to_string();
    Ok(ToolOutput {
        text: format!("Replaced {count} occurrence(s) in {rel}"),
        changed: Some(rel),
    })
}

fn list_files(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let base = resolve(ctx, arg_str_def(args, "path", "."));
    let recursive = args
        .get("recursive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !base.is_dir() {
        return Err(ToolError::s(format!(
            "Error: '{}' is not a directory.",
            base.display()
        )));
    }
    let mut entries: Vec<String> = vec![];
    if recursive {
        let walker = walkdir::WalkDir::new(&base).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0
                || (!name.starts_with('.') && !graphify::IGNORE_DIRS.contains(&name.as_ref()))
        });
        for entry in walker.flatten() {
            if entry.depth() == 0 {
                continue;
            }
            let rel = entry.path().strip_prefix(&base).unwrap_or(entry.path());
            entries.push(rel.to_string_lossy().to_string());
            if entries.len() >= 2000 {
                entries.push("…(capped at 2000 entries)".into());
                break;
            }
        }
    } else {
        let mut dirs: Vec<String> = vec![];
        let mut files: Vec<String> = vec![];
        for entry in std::fs::read_dir(&base).map_err(|e| ToolError::s(format!("Error: {e}")))? {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs.push(format!("{name}/"));
            } else {
                files.push(name);
            }
        }
        dirs.sort();
        files.sort();
        if dirs.is_empty() && files.is_empty() {
            return Ok(ToolOutput::text("(empty directory)"));
        }
        entries = dirs;
        entries.extend(files);
    }
    Ok(ToolOutput::text(entries.join("\n")))
}

fn search_files(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let pattern = arg_str(args, "pattern");
    if pattern.is_empty() {
        return Err(ToolError::s("Error: 'pattern' is required."));
    }
    let base = expand_tilde(Path::new(arg_str_def(args, "path", ".")));
    let base = if base.is_absolute() {
        base
    } else {
        ctx.cwd.join(&base)
    };
    let base_check = base
        .canonicalize()
        .unwrap_or_else(|_| normalize_lexical(&base));
    let base_s = format!("{}/", base.to_string_lossy().trim_end_matches('/'));
    let check_s = format!("{}/", base_check.to_string_lossy().trim_end_matches('/'));
    if sensitive(&base_s) || sensitive(&check_s) {
        return Err(ToolError::s(
            "Error: path looks like it contains secrets — refusing to search.",
        ));
    }
    let ignore_case = args
        .get("ignore_case")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let context = args.get("context").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(50) as usize;
    let glob_filter = args.get("glob").and_then(|v| v.as_str()).unwrap_or("");
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| ToolError::s(format!("Error: bad regex: {e}")))?;
    let glob_re = if glob_filter.is_empty() {
        None
    } else {
        let g = glob_filter.trim_start_matches('*');
        Some(regex::Regex::new(&regex::escape(g)).unwrap())
    };
    let walker = walkdir::WalkDir::new(&base).into_iter().filter_entry(|e| {
        let name = e.file_name().to_string_lossy();
        e.depth() == 0
            || (!name.starts_with('.') && !graphify::IGNORE_DIRS.contains(&name.as_ref()))
    });
    let mut shown = 0;
    let mut total = 0;
    let mut out = String::new();
    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let raw_p = entry.path().to_string_lossy();
        if sensitive(&raw_p) {
            continue;
        }
        if let Ok(canon) = entry.path().canonicalize() {
            if sensitive(&canon.to_string_lossy()) {
                continue;
            }
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".db") || name.ends_with(".lock") {
            continue;
        }
        if let Some(g) = &glob_re {
            if !g.is_match(&name) {
                continue;
            }
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        if text.contains('\0') {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut file_matches = 0;
        let mut file_out = String::new();
        for (i, line) in lines.iter().enumerate() {
            if re.is_match(line) {
                total += 1;
                file_matches += 1;
                if shown < max_results {
                    shown += 1;
                    let lo = i.saturating_sub(context);
                    let hi = (i + context + 1).min(lines.len());
                    file_out.push_str(&format!("  {}:{}\n", entry.path().display(), i + 1));
                    for l in &lines[lo..hi] {
                        file_out.push_str(&format!("    {}\n", l.trim_end()));
                    }
                }
            }
        }
        if file_matches > 0 {
            out.push_str(&format!(
                "{}: {} match(es)\n",
                entry.path().display(),
                file_matches
            ));
            out.push_str(&file_out);
        }
        if shown >= max_results {
            break;
        }
    }
    if total == 0 {
        return Ok(ToolOutput::text(format!("No matches for /{pattern}/.")));
    }
    out.push_str(&format!("\n(showing {shown} of {total} matches)"));
    Ok(ToolOutput::text(out))
}

async fn run_command(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let command = arg_str(args, "command");
    if command.trim().is_empty() {
        return Err(ToolError::s("Error: 'command' is required."));
    }
    if ctx.build_mode {
        let timeout = args
            .get("timeout")
            .and_then(|v| v.as_u64())
            .unwrap_or(30)
            .clamp(1, 600);
        let out = run_shell(command, &ctx.cwd, timeout).await?;
        Ok(ToolOutput::text(out))
    } else {
        let out = plan::run_plan(command, &ctx.cwd, std::time::Duration::from_secs(30)).await?;
        Ok(ToolOutput::text(out))
    }
}

pub async fn run_shell(command: &str, cwd: &Path, timeout_secs: u64) -> Result<String, ToolError> {
    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd
        .spawn()
        .map_err(|e| ToolError::s(format!("Error: spawn bash: {e}")))?;
    let child = child;
    let pid = child.id();
    let fut = async {
        let output = child
            .wait_with_output()
            .await
            .map_err(|e| ToolError::s(format!("Error: {e}")))?;
        Ok(output)
    };
    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), fut).await {
        Err(_) => {
            if let Some(pid) = pid {
                kill_group(pid);
            }
            Err(ToolError::s(format!(
                "Error: timed out after {timeout_secs}s (killed)."
            )))
        }
        Ok(Err(e)) => Err(e),
        Ok(Ok(output)) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            let err = String::from_utf8_lossy(&output.stderr).into_owned();
            if !err.trim().is_empty() {
                if text.len() + err.len() < 200_000 {
                    text.push_str(&format!("\n[stderr]\n{err}"));
                } else {
                    text.push_str(&format!(
                        "\n[stderr truncated]\n{}",
                        &err[..err.len().min(20_000)]
                    ));
                }
            }
            if text.trim().is_empty() {
                text = format!("(no output, exit {})", output.status.code().unwrap_or(-1));
            }
            Ok(bounded(text, 200_000))
        }
    }
}

fn kill_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        let pgid = libc::getpgid(pid as i32);
        let target = if pgid > 0 { -pgid } else { pid as i32 };
        libc::kill(target, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

fn project_info(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let base = resolve(ctx, arg_str_def(args, "path", "."));
    let mut out = format!("# Project: {}\n", base.display());
    let manifests = [
        ("Cargo.toml", "rust"),
        ("package.json", "node"),
        ("pyproject.toml", "python"),
        ("requirements.txt", "python"),
        ("go.mod", "go"),
        ("Makefile", "make"),
        ("composer.json", "php"),
        ("pom.xml", "java"),
        ("pubspec.yaml", "flutter"),
    ];
    let mut found: Vec<&str> = vec![];
    for (f, label) in manifests {
        if base.join(f).exists() {
            found.push(label);
            out.push_str(&format!("- manifest: {f} ({label})\n"));
        }
    }
    let runner = if base.join("pyproject.toml").exists() || base.join("pytest.ini").exists() {
        Some("pytest")
    } else if base.join("package.json").exists() {
        Some("npm test")
    } else if base.join("Cargo.toml").exists() {
        Some("cargo test")
    } else if base.join("go.mod").exists() {
        Some("go test ./...")
    } else if base.join("Makefile").exists() {
        Some("make test")
    } else {
        None
    };
    if let Some(r) = runner {
        out.push_str(&format!("- test runner: {r}\n"));
    }
    let entries: Vec<String> = std::fs::read_dir(&base)
        .map(|rd| {
            rd.flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    out.push_str(&format!(
        "- {} top-level entries: {}\n",
        entries.len(),
        entries
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let file_count = walkdir::WalkDir::new(&base)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0
                || (!name.starts_with('.') && !graphify::IGNORE_DIRS.contains(&name.as_ref()))
        })
        .flatten()
        .count();
    out.push_str(&format!("- {file_count} files total (excluding ignores)\n"));
    if base.join(".git").exists() {
        if let Ok(out_log) = tokio::task::block_in_place(|| {
            std::process::Command::new("git")
                .args(["log", "--oneline", "-5"])
                .current_dir(&base)
                .output()
        }) {
            let log = String::from_utf8_lossy(&out_log.stdout);
            if !log.trim().is_empty() {
                out.push_str("- recent commits:\n");
                for line in log.lines().take(5) {
                    out.push_str(&format!("    {line}\n"));
                }
            }
        }
    }
    Ok(ToolOutput::text(out))
}

async fn git_tool(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    let action = arg_str(args, "action");
    let read_only = GIT_READ_ACTIONS.contains(&action);
    if !read_only && !ctx.build_mode {
        return Err(ToolError::s(format!(
            "Error: 'git {action}' requires Build mode."
        )));
    }
    let mut argv: Vec<String> = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.pager=cat",
        "--no-optional-locks",
        action,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    match action {
        "status" => {}
        "log" => {
            argv.push("--oneline".into());
            let n = args.get("n").and_then(|v| v.as_u64()).unwrap_or(20);
            argv.push(format!("-{n}"));
        }
        "diff" => {
            let path = arg_str(args, "path");
            if !path.is_empty() {
                argv.push("--".into());
                argv.push(path.to_string());
            }
        }
        "show" => {
            let path = arg_str(args, "path");
            if !path.is_empty() {
                argv.push("--".into());
                argv.push(path.to_string());
            } else {
                argv.push("--".into());
                argv.push("HEAD".into());
            }
        }
        "stage" => {
            if let Some(files) = args.get("files").and_then(|f| f.as_array()) {
                for f in files {
                    if let Some(s) = f.as_str() {
                        argv.push("--".into());
                        argv.push(s.to_string());
                    }
                }
            } else {
                let path = arg_str(args, "path");
                if path.is_empty() {
                    argv.push("-A".into());
                } else {
                    argv.push("--".into());
                    argv.push(path.to_string());
                }
            }
        }
        "commit" => {
            let message = arg_str(args, "message");
            if message.is_empty() {
                return Err(ToolError::s("Error: commit requires 'message'."));
            }
            argv.push("-m".into());
            argv.push(message.to_string());
        }
        _ => {
            return Err(ToolError::s(format!(
                "Error: unknown git action '{action}'."
            )))
        }
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(&argv).current_dir(&ctx.cwd);
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| ToolError::s("Error: git timed out."))?
        .map_err(|e| ToolError::s(format!("Error: git: {e}")))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    if !err.trim().is_empty() {
        text.push_str(&err);
    }
    if !output.status.success() {
        return Err(ToolError::s(format!(
            "Error: git {action} failed: {}",
            bounded(text, 2000)
        )));
    }
    let changed = if action == "commit" {
        Some("git:commit".into())
    } else {
        None
    };
    Ok(ToolOutput {
        text: bounded(text, ctx.max_tool_result),
        changed,
    })
}

async fn clone_repo(ctx: &ToolCtx, args: &Value) -> Result<ToolOutput, ToolError> {
    if !ctx.build_mode {
        return Err(ToolError::s("Error: clone_repo requires Build mode."));
    }
    let url = arg_str(args, "url");
    if !url.starts_with("https://") {
        return Err(ToolError::s(
            "Error: clone_repo only supports https:// URLs (ssh/git@/file are blocked).",
        ));
    }
    let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(1);
    let target = std::env::temp_dir().join(format!("tuiai-clone-{}", crate::util::new_id()));
    let mut argv = vec!["clone".to_string()];
    if depth > 0 {
        argv.push("--depth".into());
        argv.push(depth.to_string());
    }
    argv.push(url.to_string());
    argv.push(target.to_string_lossy().to_string());
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(&argv).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd
        .spawn()
        .map_err(|e| ToolError::s(format!("Error: spawn git: {e}")))?;
    let mut child = child;
    let pid = child.id();
    let fut = async {
        child
            .wait()
            .await
            .map_err(|e| ToolError::s(format!("Error: {e}")))
    };
    match tokio::time::timeout(std::time::Duration::from_secs(120), fut).await {
        Err(_) => {
            if let Some(pid) = pid {
                kill_group(pid);
            }
            std::fs::remove_dir_all(&target).ok();
            Err(ToolError::s(
                "Error: clone timed out after 120s (repo too large?).",
            ))
        }
        Ok(Err(e)) => Err(e),
        Ok(Ok(status)) if !status.success() => {
            std::fs::remove_dir_all(&target).ok();
            Err(ToolError::s(
                "Error: git clone failed (private repo or bad URL?).",
            ))
        }
        Ok(Ok(_)) => {
            let entries: Vec<String> = std::fs::read_dir(&target)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .collect()
                })
                .unwrap_or_default();
            let shown = entries
                .iter()
                .take(30)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let _ = ctx;
            Ok(ToolOutput {
                text: format!(
                    "Cloned {url} to:\n  {}\n{} top-level entries: {}",
                    target.display(),
                    entries.len(),
                    shown
                ),
                changed: None,
            })
        }
    }
}
