use std::path::PathBuf;

use tuiai_core::config::{import_from_termux, Config};

pub fn import_all(from: Option<String>) -> Result<String, String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let src_dir: PathBuf = from
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(&home).join(".config/termux-ai"));
    let cfg_path = src_dir.join("config.json");
    if !cfg_path.exists() {
        return Err(format!(
            "no termux-ai config at {} — pass --from <dir>",
            cfg_path.display()
        ));
    }
    let cfg = import_from_termux(&cfg_path)?;
    let existing = Config::load();
    let same = existing.backends.len() == cfg.backends.len();
    if same {
        let _ = existing;
    }
    cfg.save().map_err(|e| e.to_string())?;
    let mut report = vec![format!(
        "config imported: backend={}, {} profiles",
        cfg.backend,
        cfg.backends.len()
    )];

    let skills_src = src_dir.join("skills");
    let skills_dst = tuiai_core::config::skills_dir();
    if skills_src.is_dir() {
        let _ = std::fs::create_dir_all(&skills_dst);
        let mut n = 0;
        for e in std::fs::read_dir(&skills_src)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let p = e.path();
            if p.extension().map(|x| x == "md").unwrap_or(false) {
                let dst = skills_dst.join(p.file_name().unwrap());
                if !dst.exists() && std::fs::copy(&p, &dst).is_ok() {
                    n += 1;
                }
            }
        }
        report.push(format!("skills copied: {n}"));
    }

    let db_src = src_dir.join("ai_history.db");
    if db_src.exists() {
        match import_db(&db_src) {
            Ok((convs, msgs)) => report.push(format!(
                "history imported: {convs} conversations, {msgs} messages"
            )),
            Err(e) => report.push(format!("history import failed (skipped): {e}")),
        }
    }
    Ok(report.join("\n"))
}

fn import_db(src: &std::path::Path) -> Result<(usize, usize), String> {
    let source =
        rusqlite::Connection::open_with_flags(src, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    let store = tuiai_core::store::Store::open();
    let has_convs = source
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('conversations','messages')",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        >= 2;
    if !has_convs {
        return Err("source db has no conversations/messages tables".into());
    }
    let mut conv_count = 0;
    let mut msg_count = 0;
    let conv_cols = table_columns(&source, "conversations");
    {
        let has = |c: &str| conv_cols.iter().any(|x| x == c);
        let id_c = if has("id") { "id" } else { "rowid" };
        let tag_c = if has("tag") {
            "tag"
        } else if has("slug") {
            "slug"
        } else {
            "NULL"
        };
        let model_c = if has("model") { "model" } else { "''" };
        let created_c = if has("created") {
            "created"
        } else if has("created_at") {
            "created_at"
        } else {
            "0"
        };
        let updated_c = if has("updated") {
            "updated"
        } else if has("updated_at") {
            "updated_at"
        } else {
            "0"
        };
        let sql = format!(
            "SELECT CAST({id_c} AS TEXT), title, workspace, {tag_c}, {model_c}, {created_c}, {updated_c} FROM conversations ORDER BY {id_c} ASC"
        );
        let mut stmt = source.prepare(&sql).map_err(|e| e.to_string())?;
        type ConvRow = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<ConvRow> = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        for (id, title, ws, tag, model, created, updated) in rows {
            let title = if title.is_empty() {
                "(imported)".to_string()
            } else {
                title
            };
            store.import_conv(
                &id,
                &title,
                &ws.unwrap_or_default(),
                tag.as_deref(),
                &model.unwrap_or_default(),
                parse_ts(created.as_deref()),
                parse_ts(updated.as_deref()),
            );
            conv_count += 1;
        }
    }
    {
        let msg_cols = table_columns(&source, "messages");
        let has = |c: &str| msg_cols.iter().any(|x| x == c);
        let conv_c = if has("conv_id") {
            "conv_id"
        } else if has("conversation_id") {
            "conversation_id"
        } else {
            return Err("messages table has no conversation column".into());
        };
        let ts_c = if has("ts") {
            "ts"
        } else if has("created_at") {
            "created_at"
        } else {
            "0"
        };
        let order_c = if has("id") { "id" } else { "rowid" };
        let sql = format!("SELECT CAST({conv_c} AS TEXT), role, content, CAST({ts_c} AS TEXT) FROM messages ORDER BY {order_c} ASC");
        let mut stmt = source.prepare(&sql).map_err(|e| e.to_string())?;
        let rows: Vec<(String, String, Option<String>, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        for (conv, role, content, ts) in rows {
            store.import_msg(
                &conv,
                &role,
                &content.unwrap_or_default(),
                parse_ts(ts.as_deref()),
            );
            msg_count += 1;
        }
    }
    Ok((conv_count, msg_count))
}

fn table_columns(conn: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut out = vec![];
    if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for row in rows.flatten() {
                out.push(row);
            }
        }
    }
    out
}

fn parse_ts(v: Option<&str>) -> i64 {
    let Some(v) = v else { return 0 };
    if let Ok(n) = v.parse::<i64>() {
        return n;
    }
    chrono::DateTime::parse_from_str(&format!("{v} +0000"), "%Y-%m-%d %H:%M:%S %z")
        .map(|d| d.timestamp())
        .unwrap_or(0)
}
