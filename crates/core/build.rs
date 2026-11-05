use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=../../skills");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let skills_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../skills");
    let mut entries: Vec<_> = fs::read_dir(&skills_dir)
        .expect("read skills dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "md").unwrap_or(false))
        .collect();
    entries.sort();
    let mut code =
        String::from("pub fn bundled_skills() -> Vec<(&'static str, &'static str)> {\n    vec![\n");
    for p in entries {
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let content = fs::read_to_string(&p).unwrap_or_default();
        code.push_str(&format!("        ({:?}, {:?}),\n", name, content));
    }
    code.push_str("    ]\n}\n");
    fs::write(out_dir.join("bundled_skills.rs"), code).expect("write bundled skills");
}
