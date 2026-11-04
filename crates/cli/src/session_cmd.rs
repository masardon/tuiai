use std::io::Write;

use clap::Subcommand;

use tuiai_core::store::Store;

#[derive(Subcommand)]
pub enum SessionsCmd {
    List {
        #[arg(long, default_value_t = 30)]
        limit: u32,
    },
    Search {
        query: String,
    },
    Rename {
        id: String,
        title: String,
    },
    Delete {
        id: String,
        #[arg(short = 'y', long)]
        yes: bool,
    },
    Export {
        id: Option<String>,
        #[arg(short, long)]
        out: Option<String>,
    },
}

pub fn run(cmd: SessionsCmd) {
    let store = Store::open();
    match cmd {
        SessionsCmd::List { limit } => {
            let convs = store.list_convs(None, limit);
            if convs.is_empty() {
                println!("no sessions yet");
                return;
            }
            println!("{:<34} {:>5} {:<20} TITLE", "ID", "MSGS", "UPDATED");
            for c in convs {
                println!(
                    "{:<34} {:>5} {:<20} {}",
                    c.id,
                    c.msg_count,
                    tuiai_core::util::fmt_age(c.updated),
                    c.title
                );
            }
        }
        SessionsCmd::Search { query } => {
            let hits = store.search(&query, None);
            if hits.is_empty() {
                println!("no matches for '{query}'");
                return;
            }
            for (id, title, snippet) in hits {
                println!("{id}  {title}\n  {}", snippet.replace('\n', " "));
            }
        }
        SessionsCmd::Rename { id, title } => {
            let id = resolve(&store, &id);
            store.rename(&id, &title);
            println!("renamed {id} → {title}");
        }
        SessionsCmd::Delete { id, yes } => {
            let id = resolve(&store, &id);
            let title = store
                .get_conv(&id)
                .map(|c| c.title)
                .unwrap_or_else(|| id.clone());
            if !yes {
                eprint!("delete '{title}'? [y/N] ");
                let _ = std::io::stderr().flush();
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
                    println!("cancelled");
                    return;
                }
            }
            store.delete_conv(&id);
            println!("deleted {id}");
        }
        SessionsCmd::Export { id, out } => {
            let id = id
                .map(|i| resolve(&store, &i))
                .or_else(|| store.list_convs(None, 1).first().map(|c| c.id.clone()));
            let Some(id) = id else {
                eprintln!("no sessions to export");
                std::process::exit(1);
            };
            let Some(md) = store.export_md(&id) else {
                eprintln!("unknown session {id}");
                std::process::exit(1);
            };
            let path = out
                .unwrap_or_else(|| format!("tuiai-{}.md", id.chars().take(8).collect::<String>()));
            if let Err(e) = std::fs::write(&path, md) {
                eprintln!("write {path}: {e}");
                std::process::exit(1);
            }
            println!("exported {id} → {path}");
        }
    }
}

fn resolve(store: &Store, id: &str) -> String {
    if store.get_conv(id).is_some() {
        return id.to_string();
    }
    let matches: Vec<String> = store
        .list_convs(None, 1000)
        .into_iter()
        .filter(|c| c.id.starts_with(id))
        .map(|c| c.id)
        .collect();
    match matches.len() {
        1 => matches.into_iter().next().unwrap(),
        0 => {
            eprintln!("unknown session '{id}'");
            std::process::exit(1);
        }
        _ => {
            eprintln!("ambiguous session id '{id}' ({} matches)", matches.len());
            std::process::exit(1);
        }
    }
}

pub fn backup() {
    let store = Store::open();
    match store.backup() {
        Ok(path) => println!("backup → {}", path.display()),
        Err(e) => {
            eprintln!("backup failed: {e}");
            std::process::exit(1);
        }
    }
}

pub fn usage() {
    let store = Store::open();
    let rows = store.usage_summary();
    if rows.is_empty() {
        println!("no usage logged yet");
        return;
    }
    println!(
        "{:<32} {:>12} {:>12} {:>12}",
        "MODEL", "INPUT", "OUTPUT", "TOTAL"
    );
    let mut ti = 0u64;
    let mut to = 0u64;
    for (model, input, output) in rows {
        ti += input;
        to += output;
        println!(
            "{:<32} {:>12} {:>12} {:>12}",
            model,
            input,
            output,
            input + output
        );
    }
    println!("{:<32} {:>12} {:>12} {:>12}", "TOTAL", ti, to, ti + to);
}
