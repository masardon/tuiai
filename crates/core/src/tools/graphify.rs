use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use walkdir::WalkDir;

use super::ToolError;

pub const IGNORE_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    "venv",
    ".venv",
    "target",
    "dist",
    "build",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".idea",
    ".vscode",
    "vendor",
    "Pods",
    ".next",
    "coverage",
];

struct CompiledLang {
    defs: Vec<(Regex, &'static str)>,
    imports: Vec<Regex>,
    routes: Vec<Regex>,
    models: Vec<Regex>,
}

fn lang_patterns(ext: &str) -> Option<std::sync::Arc<CompiledLang>> {
    static LANGS: OnceLock<std::collections::HashMap<&'static str, std::sync::Arc<CompiledLang>>> =
        OnceLock::new();
    let langs = LANGS.get_or_init(|| {
        let mk = |defs: Vec<(&'static str, &'static str)>, imports: Vec<&'static str>, routes: Vec<&'static str>, models: Vec<&'static str>| CompiledLang {
            defs: defs.into_iter().map(|(p, k)| (Regex::new(p).unwrap(), k)).collect(),
            imports: imports.into_iter().map(|p| Regex::new(p).unwrap()).collect(),
            routes: routes.into_iter().map(|p| Regex::new(p).unwrap()).collect(),
            models: models.into_iter().map(|p| Regex::new(p).unwrap()).collect(),
        };
        let py_defs = vec![
            (r"\bdef\s+(\w+)", "fn"),
            (r"\bclass\s+(\w+)", "class"),
        ];
        let py = mk(py_defs.clone(), vec![r"from\s+([\w.]+)\s+import", r"\bimport\s+([\w.]+)"], vec![r#"@(?:app|router|bp)\.(get|post|put|delete|patch)\(\s*['"]([^'"]+)"#, r#"@(?:app|router|bp)\.route\(\s*['"]([^'"]+)"#], vec![r"class\s+(\w+).*?(?:Model|Schema|Base|Serializer)\b"]);
        let js_defs = vec![
            (r"\bfunction\s+(\w+)", "fn"),
            (r"\bclass\s+(\w+)", "class"),
            (r"(?:const|let)\s+(\w+)\s*=\s*(?:async\s*)?\(", "arrow"),
        ];
        let tsx_defs = {
            let mut d = js_defs.clone();
            d.push((r"\b(?:interface|type)\s+(\w+)", "type"));
            d
        };
        let js = mk(js_defs, vec![r#"from\s+['"]([^'"]+)"#, r#"require\(\s*['"]([^'"]+)"#], vec![r#"\b(?:app|router)\.(get|post|put|delete|patch)\(\s*['"]([^'"]+)"#], vec![r#"(?:mongoose|sequelize)\.(?:model|Schema|define)\s*\(\s*['"](\w+)"#]);
        let tsx = mk(tsx_defs, vec![], vec![], vec![]);
        let go = mk(vec![(r"\bfunc\s+(?:\([^)]+\)\s*)?(\w+)", "fn"), (r"\btype\s+(\w+)\s+struct", "struct")], vec![r#"^\s*"([^"]+)"\s*$"#], vec![r#"\.(?:GET|POST|PUT|DELETE|PATCH|HandleFunc)\(\s*['"]([^'"]+)"#], vec![r"\btype\s+(\w+)\s+struct"]);
        let rs = mk(vec![(r"\bfn\s+(\w+)", "fn"), (r"\bstruct\s+(\w+)", "struct"), (r"\benum\s+(\w+)", "enum"), (r"\btrait\s+(\w+)", "trait")], vec![r"\buse\s+(\S+)"], vec![r#"\.route\(\s*['"]([^'"]+)"#], vec![r"\bstruct\s+(\w+)"]);
        let java = mk(vec![(r"\b(?:public|private|protected)?\s*(?:static\s+)?(?:final\s+)?(?:class|interface|enum)\s+(\w+)", "class")], vec![r"\bimport\s+(?:static\s+)?([\w.]+);"], vec![r#"@(?:Get|Post|Put|Delete|Patch)Mapping\(\s*(?:value\s*=\s*)?['"]([^'"]+)"#], vec![r"@Entity\s+(?:public\s+)?class\s+(\w+)"]);
        let kt = mk(vec![(r"\bfun\s+(\w+)", "fn"), (r"\b(?:data\s+)?class\s+(\w+)", "class")], vec![r"\bimport\s+([\w.]+)"], vec![], vec![]);
        let sql = mk(vec![], vec![], vec![], vec![r#"CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?[`"]?(\w+)"#]);
        let mut m = std::collections::HashMap::new();
        let js = std::sync::Arc::new(js);
        let tsx = std::sync::Arc::new(tsx);
        m.insert(".py", std::sync::Arc::new(py));
        m.insert(".ts", tsx.clone());
        m.insert(".js", js.clone());
        m.insert(".tsx", tsx);
        m.insert(".jsx", js);
        m.insert(".go", std::sync::Arc::new(go));
        m.insert(".rs", std::sync::Arc::new(rs));
        m.insert(".java", std::sync::Arc::new(java));
        m.insert(".kt", std::sync::Arc::new(kt));
        m.insert(".sql", std::sync::Arc::new(sql));
        m
    });
    langs.get(ext).cloned()
}

pub fn graphify(path: &Path, mode: &str) -> Result<String, ToolError> {
    let root = expand_tilde(path);
    if !root.is_dir() {
        return Err(ToolError::s(format!(
            "Error: '{}' is not a directory.",
            root.display()
        )));
    }
    #[derive(Debug)]
    struct Def(String, &'static str, String, usize);
    let mut defs: Vec<Def> = vec![];
    let mut imports: Vec<(String, String)> = vec![];
    let mut routes: Vec<(String, String, String, usize)> = vec![];
    let mut models: Vec<(String, String)> = vec![];
    let mut local_names: HashSet<String> = HashSet::new();
    let walker = WalkDir::new(&root).into_iter().filter_entry(|e| {
        let name = e.file_name().to_string_lossy();
        e.depth() == 0 || (!name.starts_with('.') && !IGNORE_DIRS.contains(&name.as_ref()))
    });
    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let ext = entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let Some(pat) = lang_patterns(&ext) else {
            continue;
        };
        let rel = entry
            .path()
            .strip_prefix(&root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .to_string();
        local_names.insert(
            entry
                .path()
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
        );
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            for (re, kind) in &pat.defs {
                for cap in re.captures_iter(line) {
                    if let Some(m) = cap.get(1) {
                        defs.push(Def(m.as_str().to_string(), kind, rel.clone(), i + 1));
                    }
                }
            }
            if mode == "deps" || mode == "all" {
                for re in &pat.imports {
                    for cap in re.captures_iter(line) {
                        if let Some(m) = cap.get(1) {
                            imports.push((rel.clone(), m.as_str().to_string()));
                        }
                    }
                }
            }
            for re in &pat.routes {
                for cap in re.captures_iter(line) {
                    let method = cap
                        .get(1)
                        .map(|m| m.as_str().to_uppercase())
                        .unwrap_or_else(|| "?".into());
                    let path_part = cap
                        .get(cap.len() - 1)
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default();
                    routes.push((method, path_part, rel.clone(), i + 1));
                }
            }
            for re in &pat.models {
                for cap in re.captures_iter(line) {
                    if let Some(m) = cap.get(1) {
                        models.push((m.as_str().to_string(), rel.clone()));
                    }
                }
            }
        }
    }
    let mut out = format!(
        "## Code Graph: {}  ({} defs, {} routes, {} models)\n\n",
        root.display(),
        defs.len(),
        routes.len(),
        models.len()
    );
    if mode == "deps" || mode == "all" {
        let base_split = regex::Regex::new(r"[./:]+").unwrap();
        let mut edges: Vec<(String, String)> = vec![];
        for (src, module) in &imports {
            let sb = Path::new(src)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let mb = base_split
                .split(module)
                .last()
                .unwrap_or("")
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                .to_string();
            if !mb.is_empty() && local_names.contains(&mb) && mb != sb {
                let edge = (sb, mb);
                if !edges.contains(&edge) {
                    edges.push(edge);
                }
            }
        }
        edges.sort();
        out.push_str(&format!("### Dependency Graph ({} edges)\n", edges.len()));
        if !edges.is_empty() {
            out.push_str("```mermaid\ngraph TD\n");
            for (a, b) in edges.iter().take(60) {
                out.push_str(&format!("    {a} --> {b}\n"));
            }
            if edges.len() > 60 {
                out.push_str(&format!("    %% ... {} more\n", edges.len() - 60));
            }
            out.push_str("```\n\n");
        } else {
            out.push_str("(no local dependencies detected)\n\n");
        }
    }
    if (mode == "calls" || mode == "all") && !defs.is_empty() {
        out.push_str(&format!(
            "### Definitions ({})\n| Name | Type | File:Line |\n|------|------|-----------|\n",
            defs.len()
        ));
        for d in defs.iter().take(100) {
            out.push_str(&format!("| `{}` | {} | {}:{} |\n", d.0, d.1, d.2, d.3));
        }
        if defs.len() > 100 {
            out.push_str(&format!("| ... | *{} more* | |\n", defs.len() - 100));
        }
        out.push('\n');
    }
    if (mode == "api" || mode == "all") && !routes.is_empty() {
        routes.sort();
        routes.dedup();
        out.push_str(&format!("### API Endpoints ({})\n| Method | Path | File:Line |\n|--------|------|-----------|\n", routes.len()));
        for (method, path, file, line) in &routes {
            out.push_str(&format!("| {method} | `{path}` | {file}:{line} |\n"));
        }
        out.push('\n');
    }
    if (mode == "models" || mode == "all") && !models.is_empty() {
        let mut seen = HashSet::new();
        let uniq: Vec<&(String, String)> = models
            .iter()
            .filter(|(n, _)| seen.insert(n.clone()))
            .collect();
        out.push_str(&format!(
            "### Data Models ({})\n| Name | File |\n|------|------|\n",
            uniq.len()
        ));
        for (n, f) in uniq.iter().take(50) {
            out.push_str(&format!("| `{n}` | {f} |\n"));
        }
        out.push('\n');
    }
    Ok(out)
}

pub fn expand_tilde(p: &Path) -> std::path::PathBuf {
    let s = p.to_string_lossy();
    if s == "~" {
        return std::env::var("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| p.to_path_buf());
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return Path::new(&home).join(rest);
        }
    }
    p.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_rust_sample() {
        let dir = std::env::temp_dir().join(format!("tuiai-gfx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rs"),
            "use crate::util;\nfn main() {}\nstruct Foo;\nenum E { A }\n",
        )
        .unwrap();
        std::fs::write(dir.join("util.rs"), "pub fn helper() -> i32 { 1 }\n").unwrap();
        let out = graphify(&dir, "all").unwrap();
        assert!(out.contains("fn"));
        assert!(out.contains("main"));
        assert!(out.contains("helper"));
        assert!(out.contains("```mermaid"));
        assert!(out.contains("main --> util"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
