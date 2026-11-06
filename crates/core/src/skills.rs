use std::path::PathBuf;

use crate::config::skills_dir;

pub struct Skill {
    pub name: String,
    pub description: String,
    pub mode: String,
    pub body: String,
}

pub fn parse_skill(text: &str) -> (String, String, String, String) {
    let mut name = String::new();
    let mut description = String::new();
    let mut mode = "once".to_string();
    let body = if let Some(rest) = text.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            let front = &rest[..end];
            let after = &rest[end + 4..];
            for line in front.lines() {
                if let Some(v) = line.strip_prefix("name:") {
                    name = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("description:") {
                    description = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("mode:") {
                    mode = v.trim().to_string();
                }
            }
            after.trim_start_matches('\n').to_string()
        } else {
            text.to_string()
        }
    } else {
        text.to_string()
    };
    (name, description, mode, body)
}

pub fn skill_path(name: &str) -> Option<PathBuf> {
    if !valid_name(name) {
        return None;
    }
    let p = skills_dir().join(format!("{name}.md"));
    p.exists().then_some(p)
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

pub fn load_skill(name: &str) -> Result<(String, String), String> {
    let path = skill_path(name).ok_or_else(|| "invalid or missing name".to_string())?;
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let (sname, _desc, _mode, body) = parse_skill(&text);
    let sname = if sname.is_empty() {
        name.to_string()
    } else {
        sname
    };
    Ok((sname, body))
}

pub fn list_skills() -> Vec<Skill> {
    let dir = skills_dir();
    let mut out = vec![];
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "md").unwrap_or(false) {
                if let Ok(text) = std::fs::read_to_string(&p) {
                    let (name, description, mode, body) = parse_skill(&text);
                    let name = if name.is_empty() {
                        p.file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default()
                    } else {
                        name
                    };
                    out.push(Skill {
                        name,
                        description,
                        mode,
                        body,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

const HINT_STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "this", "that", "you", "your", "want", "wants", "need", "needs",
    "please", "help", "make", "have", "has", "are", "can", "will", "how", "what", "when", "from",
    "into", "about", "give", "show", "get", "let", "lets", "use", "using", "new", "some", "all",
];

fn hint_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 3 && !HINT_STOPWORDS.contains(t))
        .map(String::from)
        .collect()
}

pub fn suggest_skill<'a>(
    prompt: &str,
    skills: &'a [Skill],
    active: &[String],
) -> Option<&'a Skill> {
    let tokens = hint_tokens(prompt);
    if tokens.is_empty() {
        return None;
    }
    let mut best: Option<(&Skill, usize)> = None;
    for s in skills {
        if active.iter().any(|a| a == &s.name) {
            continue;
        }
        let name_words = hint_tokens(&s.name.replace('-', " "));
        let desc_words = hint_tokens(&s.description);
        let mut score = 0usize;
        for t in &tokens {
            if name_words.contains(t) {
                score += 3;
            } else if desc_words.contains(t) {
                score += 1;
            }
        }
        if score >= 2 && best.is_none_or(|(_, b)| score > b) {
            best = Some((s, score));
        }
    }
    best.map(|(s, _)| s)
}

include!(concat!(env!("OUT_DIR"), "/bundled_skills.rs"));

pub fn seed_skills(force: bool) -> (usize, usize) {
    let dir = skills_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut seeded = 0;
    let mut skipped = 0;
    for (name, content) in bundled_skills() {
        let target = dir.join(format!("{name}.md"));
        if target.exists() && !force {
            skipped += 1;
            continue;
        }
        if std::fs::write(&target, content).is_ok() {
            seeded += 1;
        }
    }
    (seeded, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter() {
        let md =
            "---\nname: review\ndescription: Review code\nmode: session\n---\nYou are a reviewer.";
        let (name, desc, mode, body) = parse_skill(md);
        assert_eq!(name, "review");
        assert_eq!(desc, "Review code");
        assert_eq!(mode, "session");
        assert!(body.starts_with("You are a reviewer."));
    }

    #[test]
    fn no_frontmatter_ok() {
        let (_, _, _, body) = parse_skill("just instructions");
        assert_eq!(body, "just instructions");
    }

    #[test]
    fn name_validation() {
        assert!(valid_name("reverse-engineer"));
        assert!(!valid_name("../etc/passwd"));
        assert!(!valid_name(""));
        assert!(!valid_name("UPPER"));
    }

    #[test]
    fn bundled_skills_present_and_wellformed() {
        let skills = bundled_skills();
        assert!(skills.len() >= 40, "expected 40 bundled skills");
        for (name, content) in skills {
            assert!(valid_name(name), "bundled skill {name} has a bad name");
            assert!(!content.trim().is_empty(), "bundled skill {name} is empty");
        }
    }

    fn hint_skills() -> Vec<Skill> {
        vec![
            Skill {
                name: "brainstorm".into(),
                description: "Brainstorming partner — diverges on ideas, angles, and risks. Use when the user wants to think through an idea, project, feature, or problem.".into(),
                mode: "session".into(),
                body: String::new(),
            },
            Skill {
                name: "deploy-checklist".into(),
                description: "Pre-deployment verification checklist for releases, staging, and rollout.".into(),
                mode: "session".into(),
                body: String::new(),
            },
        ]
    }

    #[test]
    fn suggests_skill_from_prompt_keywords() {
        let skills = hint_skills();
        let got = suggest_skill(
            "let's brainstorm ideas for my new feature before building",
            &skills,
            &[],
        )
        .unwrap();
        assert_eq!(got.name, "brainstorm");

        let got = suggest_skill("check the deploy checklist before release", &skills, &[]).unwrap();
        assert_eq!(got.name, "deploy-checklist");
    }

    #[test]
    fn suggestion_requires_real_signal() {
        let skills = hint_skills();
        assert!(suggest_skill("hello there", &skills, &[]).is_none());
        assert!(suggest_skill("fix this compile error", &skills, &[]).is_none());
    }

    #[test]
    fn active_skills_are_not_suggested() {
        let skills = hint_skills();
        let active = vec!["brainstorm".to_string()];
        let got = suggest_skill("let's brainstorm ideas for the feature", &skills, &active);
        assert!(got.is_none());
    }

    #[test]
    fn suggests_bundled_skill_from_real_descriptions() {
        let skills: Vec<Skill> = bundled_skills()
            .into_iter()
            .map(|(name, content)| {
                let (_, description, mode, body) = parse_skill(content);
                Skill {
                    name: name.to_string(),
                    description,
                    mode,
                    body,
                }
            })
            .collect();
        let got = suggest_skill(
            "help me brainstorm ideas for a new feature before we build it",
            &skills,
            &[],
        )
        .unwrap();
        assert_eq!(got.name, "brainstorm");
    }
}
