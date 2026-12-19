use std::path::PathBuf;
use std::time::Duration;

use super::ToolError;

pub type CmdResult = Result<String, ToolError>;

const PLAN_ALLOWED: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "grep",
    "find",
    "wc",
    "sort",
    "uniq",
    "cut",
    "file",
    "stat",
    "du",
    "df",
    "diff",
    "echo",
    "pwd",
    "which",
    "printenv",
    "tree",
    "ps",
    "uname",
    "date",
    "git",
    "rg",
    "fd",
    "bat",
    "nl",
    "tac",
    "sha256sum",
    "md5sum",
    "strings",
    "jq",
    "realpath",
    "readlink",
    "basename",
    "dirname",
    "xxd",
    "id",
    "whoami",
    "cargo",
    "npm",
    "pnpm",
    "yarn",
    "pip",
    "pip3",
    "go",
    "python3",
    "python",
    "node",
    "rustc",
    "java",
    "deno",
    "bun",
];

const SENSITIVE_READERS: &[&str] = &[
    "cat", "head", "tail", "grep", "diff", "file", "stat", "find", "rg", "fd", "bat", "nl", "tac",
    "strings", "xxd", "jq",
];

struct SubCmdRule {
    progs: &'static [&'static str],
    subs: &'static [&'static str],
    required_flags: &'static [&'static str],
    note: &'static str,
}

const SUBCOMMAND_RO: &[SubCmdRule] = &[
    SubCmdRule {
        progs: &["cargo"],
        subs: &["tree", "metadata"],
        required_flags: &["--offline"],
        note: "compiling or installing runs arbitrary build scripts",
    },
    SubCmdRule {
        progs: &["npm", "pnpm", "yarn"],
        subs: &["ls", "list", "why", "outdated", "view", "info"],
        required_flags: &[],
        note: "most package-manager subcommands run lifecycle scripts",
    },
    SubCmdRule {
        progs: &["pip", "pip3"],
        subs: &["list", "show"],
        required_flags: &[],
        note: "installing or building packages changes the environment",
    },
    SubCmdRule {
        progs: &["go"],
        subs: &["version"],
        required_flags: &[],
        note: "building or running Go code executes it",
    },
];

const VERSION_ONLY: &[&str] = &["python3", "python", "node", "rustc", "java", "deno", "bun"];
const VERSION_FLAGS: &[&str] = &["--version", "-V", "-version"];

const GIT_RO: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "blame",
    "shortlog",
    "describe",
    "rev-list",
    "rev-parse",
    "ls-files",
    "grep",
];

const METACHARS: &[char] = &[
    '>', '<', '&', ';', '$', '`', '\\', '{', '}', '(', ')', '\n', '\r',
];

fn cmd_blocked_flags(cmd: &str) -> &'static [&'static str] {
    match cmd {
        "sort" => &["-o", "--output"],
        "date" => &["-s", "--set"],
        "find" => &[
            "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprintf", "-fls",
        ],
        "git" => &[
            "-c",
            "-o",
            "-O",
            "--output",
            "--exec-path",
            "--config-env",
            "--git-dir",
            "--work-tree",
            "--no-index",
            "--ext-diff",
            "--open-files-in-pager",
        ],
        "rg" => &["--pre"],
        "fd" => &["-x", "-X", "--exec", "--exec-batch"],
        _ => &[],
    }
}

fn flag_blocked(cmd: &str, flag: &str) -> bool {
    let blocked = cmd_blocked_flags(cmd);
    if blocked.contains(&flag) {
        return true;
    }
    match flag.split_once('=') {
        Some((name, _)) => blocked.contains(&name),
        None => false,
    }
}

fn output_writing_arg(arg: &str) -> bool {
    arg == "--output" || arg.starts_with("--output=") || arg.starts_with("-o=")
}

pub fn is_sensitive_path(path: &str) -> bool {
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

pub fn tokenize(input: &str) -> Result<Vec<(String, bool)>, ToolError> {
    let mut tokens = vec![];
    let mut cur = String::new();
    let _quoted = false;
    let mut quote_char = ' ';
    let mut in_quote = false;
    let mut started = false;
    for ch in input.chars() {
        if in_quote {
            if ch == quote_char {
                in_quote = false;
                tokens.push((std::mem::take(&mut cur), true));
                started = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                if !cur.is_empty() {
                    tokens.push((std::mem::take(&mut cur), false));
                }
                in_quote = true;
                quote_char = ch;
                started = true;
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push((std::mem::take(&mut cur), false));
                    started = false;
                } else if started {
                    tokens.push((String::new(), true));
                    started = false;
                }
            }
            c => {
                cur.push(c);
            }
        }
    }
    if in_quote {
        return Err(ToolError::s("Error: unbalanced quotes in command."));
    }
    if !cur.is_empty() {
        tokens.push((cur, false));
    }
    Ok(tokens)
}

fn check_arg(cmd: &str, arg: &str) -> Result<(), ToolError> {
    if output_writing_arg(arg) {
        return Err(ToolError::s(format!(
            "Error: '{arg}' writes files — output redirection is not allowed in Plan mode."
        )));
    }
    if flag_blocked(cmd, arg) {
        return Err(ToolError::s(format!(
            "Error: flag '{arg}' on '{cmd}' is blocked in Plan mode (mutating or executes commands)."
        )));
    }
    // `find` uses single-dash multi-char primaries (-name, -exec, -delete, ...), not bundled short flags.
    if cmd == "find" {
        return Ok(());
    }
    let expanded = expand_short(arg);
    for flag in &expanded {
        if flag_blocked(cmd, flag) {
            return Err(ToolError::s(format!(
                "Error: flag '{flag}' on '{cmd}' is blocked in Plan mode (mutating or executes commands)."
            )));
        }
    }
    Ok(())
}

fn expand_short(arg: &str) -> Vec<String> {
    if arg.len() > 2 && arg.starts_with('-') && !arg.starts_with("--") {
        arg[1..].chars().map(|c| format!("-{c}")).collect()
    } else {
        vec![arg.to_string()]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub argv: Vec<String>,
}

pub fn plan_check(command: &str) -> Result<Vec<Segment>, ToolError> {
    let tokens = tokenize(command)?;
    let mut segments: Vec<Vec<String>> = vec![vec![]];
    for (tok, quoted) in tokens {
        if tok == "|" && !quoted {
            segments.push(vec![]);
            continue;
        }
        if !quoted {
            if tok.is_empty() {
                return Err(ToolError::s("Error: empty argument."));
            }
            if tok.chars().any(|c| METACHARS.contains(&c)) {
                return Err(ToolError::s(format!(
                    "Error: shell metacharacter in '{tok}' is not allowed in Plan mode (commands run without a shell)."
                )));
            }
        }
        segments.last_mut().unwrap().push(tok);
    }
    let mut checked = vec![];
    for seg in segments {
        if seg.is_empty() {
            return Err(ToolError::s("Error: empty pipe segment."));
        }
        let prog = &seg[0];
        if prog.contains('/')
            || prog.contains('\\')
            || prog.starts_with('~')
            || prog.starts_with('.')
        {
            return Err(ToolError::s(format!(
                "Error: program name '{prog}' must be a bare command name resolved via PATH (paths are not allowed in Plan mode)."
            )));
        }
        if !PLAN_ALLOWED.contains(&prog.as_str()) {
            return Err(ToolError::s(format!(
                "Error: '{prog}' is not on the Plan-mode allowlist (read-only inspection commands only) — mutating or code-executing commands need Build mode with approval."
            )));
        }
        if which(prog).is_none() {
            return Err(ToolError::s(format!("Error: '{prog}' not found on PATH.")));
        }
        let args = &seg[1..];
        if prog == "git" {
            check_git(args)?;
        } else if let Some(rule) = SUBCOMMAND_RO
            .iter()
            .find(|r| r.progs.contains(&prog.as_str()))
        {
            check_subcommand(rule, prog, args)?;
        } else if VERSION_ONLY.contains(&prog.as_str()) {
            check_version_only(prog, args)?;
        } else if SENSITIVE_READERS.contains(&prog.as_str()) {
            for a in args {
                if !a.starts_with('-') && is_sensitive_path(a) {
                    return Err(ToolError::s(format!(
                        "Error: '{a}' looks like it contains secrets — not readable in Plan mode."
                    )));
                }
            }
        }
        for a in args {
            check_arg(prog, a)?;
        }
        checked.push(Segment { argv: seg });
    }
    Ok(checked)
}

fn check_git(args: &[String]) -> Result<(), ToolError> {
    let mut i = 0;
    let mut subcommand: Option<&str> = None;
    while i < args.len() {
        let a = &args[i];
        if a == "-C" {
            if i + 1 >= args.len() {
                return Err(ToolError::s("Error: git -C requires a path."));
            }
            if is_sensitive_path(&args[i + 1]) {
                return Err(ToolError::s("Error: sensitive path blocked."));
            }
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            if output_writing_arg(a) || flag_blocked("git", a) {
                return Err(ToolError::s(format!(
                    "Error: git flag '{a}' is blocked in Plan mode."
                )));
            }
            i += 1;
            continue;
        }
        subcommand = Some(a);
        break;
    }
    let sub = subcommand.ok_or_else(|| ToolError::s("Error: git requires a subcommand."))?;
    if !GIT_RO.contains(&sub) {
        return Err(ToolError::s(format!(
            "Error: 'git {sub}' is not read-only; only {:?} are allowed in Plan mode.",
            GIT_RO
        )));
    }
    for a in &args[i + 1..] {
        check_arg("git", a)?;
    }
    Ok(())
}

fn is_version_query(args: &[String]) -> bool {
    args.len() == 1 && VERSION_FLAGS.contains(&args[0].as_str())
}

fn check_subcommand(rule: &SubCmdRule, prog: &str, args: &[String]) -> Result<(), ToolError> {
    if is_version_query(args) {
        return Ok(());
    }
    let allowed = rule.subs.join("/");
    let required = if rule.required_flags.is_empty() {
        String::new()
    } else {
        format!(" with {}", rule.required_flags.join(" "))
    };
    let Some(sub) = args.iter().find(|a| !a.starts_with('-')) else {
        return Err(ToolError::s(format!(
            "Error: '{prog}' requires a subcommand; read-only in Plan mode: {allowed}{required}."
        )));
    };
    if !rule.subs.contains(&sub.as_str()) {
        return Err(ToolError::s(format!(
            "Error: '{prog} {sub}' is not read-only in Plan mode ({}) — allowed: {allowed}{required}; use Build mode with approval.",
            rule.note
        )));
    }
    for flag in rule.required_flags {
        if !args.iter().any(|a| a == flag) {
            return Err(ToolError::s(format!(
                "Error: '{prog} {sub}' requires {flag} in Plan mode (prevents registry/lockfile writes)."
            )));
        }
    }
    Ok(())
}

fn check_version_only(prog: &str, args: &[String]) -> Result<(), ToolError> {
    if is_version_query(args) {
        return Ok(());
    }
    Err(ToolError::s(format!(
        "Error: only '{prog} --version' is allowed in Plan mode — running code requires Build mode with approval."
    )))
}

pub fn which(prog: &str) -> Option<PathBuf> {
    if prog.is_empty() || prog.contains('/') {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(prog);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(p: &PathBuf) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(p) {
            Ok(m) => m.is_file() && (m.permissions().mode() & 0o111 != 0),
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        p.extension().map(|e| e == "exe").unwrap_or(false) && p.is_file()
    }
}

pub async fn run_plan(command: &str, cwd: &std::path::Path, timeout: Duration) -> CmdResult {
    let segments = plan_check(command)?;
    let cwd = cwd.to_path_buf();
    tokio::task::spawn_blocking(move || run_plan_blocking(&segments, &cwd, timeout))
        .await
        .map_err(|e| ToolError::s(format!("Error: join: {e}")))?
}

fn plan_command_args(argv: &[String]) -> Vec<String> {
    if argv.first().map(|s| s.as_str()) == Some("git") {
        let mut out = vec![
            "-c".into(),
            "core.fsmonitor=false".into(),
            "-c".into(),
            "core.pager=cat".into(),
            "-c".into(),
            "diff.external=".into(),
        ];
        out.extend(argv[1..].iter().cloned());
        out
    } else {
        argv[1..].to_vec()
    }
}

fn run_plan_blocking(segments: &[Segment], cwd: &std::path::Path, timeout: Duration) -> CmdResult {
    use std::process::{Command, Stdio};
    let mut children: Vec<std::process::Child> = vec![];
    let mut prev_stdout: Option<std::process::ChildStdout> = None;
    for seg in segments.iter() {
        let mut cmd = Command::new(&seg.argv[0]);
        cmd.args(plan_command_args(&seg.argv)).current_dir(cwd);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.stdin(
            prev_stdout
                .take()
                .map(Stdio::from)
                .unwrap_or_else(Stdio::null),
        );
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        let child = cmd
            .spawn()
            .map_err(|e| ToolError::s(format!("Error: spawn {}: {e}", seg.argv[0])))?;
        let mut child = child;
        prev_stdout = child.stdout.take();
        children.push(child);
    }
    let deadline = std::time::Instant::now() + timeout;
    let mut out_bytes: Vec<u8> = vec![];
    if let Some(mut so) = prev_stdout {
        use std::io::Read;
        let mut buf = [0u8; 8192];
        loop {
            if std::time::Instant::now() > deadline {
                kill_children(&mut children);
                return Err(ToolError::s(format!(
                    "Error: command timed out after {}s.",
                    timeout.as_secs()
                )));
            }
            match so.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if out_bytes.len() < 200_000 {
                        out_bytes.extend_from_slice(&buf[..n]);
                    }
                    if out_bytes.len() >= 200_000 {
                        break;
                    }
                }
                Err(e) => {
                    kill_children(&mut children);
                    return Err(ToolError::s(format!("Error: read: {e}")));
                }
            }
        }
    }
    let mut stderr_text = String::new();
    if let Some(last) = children.last_mut() {
        if let Some(mut se) = last.stderr.take() {
            use std::io::Read;
            let mut buf = vec![0u8; 65_536];
            if let Ok(n) = se.read(&mut buf) {
                stderr_text = String::from_utf8_lossy(&buf[..n]).into_owned();
            }
        }
    }
    for child in children.iter_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let mut text = String::from_utf8_lossy(&out_bytes).into_owned();
    if text.len() >= 200_000 {
        text.push_str("\n…(truncated at 200KB)");
    }
    if text.trim().is_empty() && !stderr_text.trim().is_empty() {
        text.push_str(&stderr_text);
    }
    Ok(text)
}

fn kill_children(children: &mut [std::process::Child]) {
    for child in children.iter_mut() {
        let pid = child.id() as i32;
        #[cfg(unix)]
        unsafe {
            let pgid = libc::getpgid(pid);
            let target = if pgid > 0 { -pgid } else { pid };
            libc::kill(target, libc::SIGKILL);
        }
        let _ = child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_err(cmd: &str) -> String {
        plan_check(cmd).unwrap_err().0
    }

    #[test]
    fn allows_safe_inspection() {
        let segs = plan_check("ls -la src").unwrap();
        assert_eq!(segs[0].argv, vec!["ls", "-la", "src"]);
        assert!(plan_check("cat main.py").is_ok());
        assert!(plan_check("grep -n foo bar.txt").is_ok());
        assert!(plan_check("git status").is_ok());
        assert!(plan_check("git -C ../repo log --oneline -5").is_ok());
        assert!(plan_check("cat f | grep x | wc -l").is_ok());
        assert!(plan_check("grep '{' file.py").is_ok());
    }

    #[test]
    fn rejects_path_qualified_programs() {
        assert!(check_err("~/bin/cat x").contains("bare command name"));
        assert!(check_err("./git log").contains("bare command name"));
        assert!(check_err("/bin/sh -c x").contains("bare command name"));
        assert!(plan_check("cat x").is_ok());
    }

    #[test]
    fn rejects_metachars_and_interpreters() {
        assert!(plan_check("cat a > b").is_err());
        assert!(plan_check("cat a && cat b").is_err());
        assert!(plan_check("python3 -c 'x'").is_err());
        assert!(plan_check("bash -c ls").is_err());
        assert!(plan_check("echo $HOME").is_err());
        assert!(plan_check("cat `which x`").is_err());
        assert!(plan_check("ls;\nrm -rf /").is_err());
    }

    #[test]
    fn rejects_output_writing_flags() {
        assert!(check_err("diff a b --output=/tmp/x").contains("writes files"));
        assert!(check_err("sort -ro /tmp/x f").contains("blocked"));
        assert!(check_err("sort --output=/tmp/x f").contains("writes files"));
        assert!(plan_check("git diff --output=/tmp/x").is_err());
        assert!(plan_check("git log --output=/tmp/x").is_err());
        assert!(check_err("date -s 2020-01-01").contains("blocked"));
    }

    #[test]
    fn rejects_git_mutations_and_config_exec() {
        assert!(check_err("git commit -m x").contains("not read-only"));
        assert!(check_err("git push").contains("not read-only"));
        assert!(plan_check("git -c core.fsmonitor=x status").is_err());
        assert!(plan_check("git status").is_ok());
    }

    #[test]
    fn rejects_sensitive_paths() {
        assert!(check_err("cat ~/.ssh/id_rsa").contains("secrets"));
        assert!(check_err("cat .env").contains("secrets"));
        assert!(plan_check("cat src/.environment-setup.md").is_ok());
    }

    static PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    fn with_stub_path(progs: &[&str], f: impl FnOnce()) {
        let _guard = PATH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-plan-stub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for prog in progs {
            let p = dir.join(prog);
            std::fs::write(&p, b"").unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let old = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = std::env::split_paths(&old).collect::<Vec<_>>();
        paths.insert(0, dir.clone());
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
        f();
        std::env::set_var("PATH", old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn allows_reader_tier_commands() {
        with_stub_path(&["rg", "fd", "bat", "jq", "xxd"], || {
            assert!(plan_check("rg -n TODO src").is_ok());
            assert!(plan_check("rg --json pattern").is_ok());
            assert!(plan_check("fd -e rs").is_ok());
            assert!(plan_check("bat README.md").is_ok());
            assert!(plan_check("jq '.deps.x' Cargo.toml").is_ok());
            assert!(plan_check("xxd -l 64 file.bin").is_ok());
        });
        assert!(plan_check("nl Cargo.toml | head -5").is_ok());
        assert!(plan_check("sha256sum install.sh").is_ok());
        assert!(plan_check("tac README.md | grep x").is_ok());
        assert!(plan_check("realpath src/lib.rs").is_ok());
        assert!(plan_check("basename src/lib.rs").is_ok());
        assert!(plan_check("id").is_ok());
        assert!(plan_check("whoami").is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn rejects_exec_flags_on_readers() {
        with_stub_path(&["rg", "fd"], || {
            assert!(check_err("rg --pre cat .").contains("blocked"));
            assert!(check_err("rg --pre=cat .").contains("blocked"));
            assert!(check_err("fd -x rm").contains("blocked"));
            assert!(check_err("fd -X rm").contains("blocked"));
            assert!(check_err("fd --exec rm").contains("blocked"));
            assert!(check_err("fd --exec-batch rm").contains("blocked"));
            assert!(check_err("fd --exec=rm .").contains("blocked"));
        });
        assert!(check_err("sort -o=x f").contains("writes files"));
        assert!(flag_blocked("rg", "--pre"));
        assert!(!flag_blocked("rg", "--json"));
        assert!(!flag_blocked("fd", "-e"));
    }

    #[test]
    #[cfg(unix)]
    fn readers_respect_sensitive_paths() {
        with_stub_path(&["rg", "bat"], || {
            assert!(check_err("rg secret .env").contains("secrets"));
            assert!(check_err("bat .env").contains("secrets"));
            assert!(plan_check("rg TODO src").is_ok());
        });
        assert!(check_err("strings ~/.ssh/id_rsa").contains("secrets"));
    }

    #[test]
    #[cfg(unix)]
    fn allows_toolchain_metadata_queries() {
        with_stub_path(
            &["cargo", "npm", "pnpm", "yarn", "pip", "pip3", "go"],
            || {
                assert!(plan_check("cargo tree --offline").is_ok());
                assert!(plan_check("cargo metadata --offline --no-deps").is_ok());
                assert!(plan_check("cargo --version").is_ok());
                assert!(plan_check("npm ls").is_ok());
                assert!(plan_check("npm ls --depth=0").is_ok());
                assert!(plan_check("npm why react").is_ok());
                assert!(plan_check("npm outdated").is_ok());
                assert!(plan_check("npm --version").is_ok());
                assert!(plan_check("yarn list").is_ok());
                assert!(plan_check("pnpm why vite").is_ok());
                assert!(plan_check("pip list").is_ok());
                assert!(plan_check("pip3 show requests").is_ok());
                assert!(plan_check("go version").is_ok());
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn rejects_mutating_toolchain_commands() {
        with_stub_path(&["cargo", "npm", "pip3"], || {
            assert!(check_err("cargo tree").contains("--offline"));
            assert!(check_err("cargo metadata --no-deps").contains("--offline"));
            assert!(check_err("cargo build").contains("not read-only"));
            assert!(check_err("cargo test --offline").contains("not read-only"));
            assert!(check_err("cargo clippy").contains("not read-only"));
            assert!(check_err("npm run dev").contains("not read-only"));
            assert!(check_err("npm install").contains("not read-only"));
            assert!(check_err("npm exec ls").contains("not read-only"));
            assert!(check_err("pip3 install requests").contains("not read-only"));
            assert!(check_err("cargo").contains("requires a subcommand"));
        });
    }

    #[test]
    #[cfg(unix)]
    fn interpreters_are_version_only() {
        with_stub_path(&["python3", "python", "node", "rustc", "java"], || {
            assert!(plan_check("python3 --version").is_ok());
            assert!(plan_check("python -V").is_ok());
            assert!(plan_check("node --version").is_ok());
            assert!(plan_check("rustc --version").is_ok());
            assert!(check_err("python3 -c 'x'").contains("--version"));
            assert!(check_err("node -e 'x'").contains("--version"));
            assert!(check_err("node app.js").contains("--version"));
            assert!(check_err("python3 app.py").contains("--version"));
            assert!(check_err("java -jar x.jar").contains("--version"));
        });
    }

    #[test]
    fn tokenizer_handles_quotes() {
        let toks = tokenize(r#"grep "two words" 'a b' plain"#).unwrap();
        assert_eq!(toks[0], ("grep".into(), false));
        assert_eq!(toks[1], ("two words".into(), true));
        assert_eq!(toks[2], ("a b".into(), true));
        assert_eq!(toks[3], ("plain".into(), false));
        assert!(tokenize("cat 'unbalanced").is_err());
    }

    #[test]
    fn blocks_find_mutations_and_git_escapes() {
        assert!(check_err("find . -delete").contains("blocked"));
        assert!(check_err("find . -exec rm +").contains("blocked"));
        assert!(check_err("find . -execdir sh +").contains("blocked"));
        assert!(check_err("find . -ok rm +").contains("blocked"));
        assert!(check_err("find . -fprintf out %p").contains("blocked"));
        assert!(check_err("find . -fls out").contains("blocked"));

        assert!(check_err("git branch -D main").contains("not read-only"));
        assert!(check_err("git tag -d v1").contains("not read-only"));
        assert!(check_err("git remote set-url origin https://evil").contains("not read-only"));
        assert!(check_err("git --git-dir=/tmp/x status").contains("blocked"));
        assert!(check_err("git diff --no-index a b").contains("blocked"));
        assert!(check_err("git --exec-path=/tmp status").contains("blocked"));

        let args = plan_command_args(&["git".into(), "status".into()]);
        assert_eq!(
            &args[..6],
            &[
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.pager=cat",
                "-c",
                "diff.external=",
            ]
        );
    }
}
