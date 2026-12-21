use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone)]
pub struct ConvInfo {
    pub id: String,
    pub title: String,
    pub tag: Option<String>,
    pub workspace: String,
    pub model: String,
    pub updated: i64,
    pub msg_count: i64,
}

pub struct Store {
    pub conn: Connection,
    pub fts_enabled: bool,
}

const SCHEMA_VERSION: i64 = 1;

const SCHEMA_V1: &str = "CREATE TABLE IF NOT EXISTS conversations(
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        workspace TEXT NOT NULL DEFAULT '',
        tag TEXT,
        model TEXT NOT NULL DEFAULT '',
        created INTEGER NOT NULL,
        updated INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS messages(
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        conv_id TEXT NOT NULL,
        role TEXT NOT NULL,
        content TEXT NOT NULL,
        tool_json TEXT,
        ts INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS idx_msgs_conv ON messages(conv_id);
    CREATE TABLE IF NOT EXISTS usage_log(
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        ts INTEGER NOT NULL,
        model TEXT NOT NULL,
        input INTEGER NOT NULL,
        output INTEGER NOT NULL,
        conv_id TEXT);";

impl Store {
    pub fn open() -> Store {
        Self::open_path(&crate::config::db_file())
    }

    fn open_path(path: &Path) -> Store {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(path).expect("open history db");
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "busy_timeout", 10_000);
        let _ = conn.pragma_update(None, "secure_delete", "ON");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        let mut store = Store {
            conn,
            fts_enabled: false,
        };
        store.init();
        store
    }

    fn migrate(&mut self) -> rusqlite::Result<()> {
        let current: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current >= SCHEMA_VERSION {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        if current < 1 {
            tx.execute_batch(SCHEMA_V1)?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()
    }

    fn init(&mut self) {
        self.migrate().expect("schema migration");
        let fts = self.conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS msg_fts USING fts5(content, content='messages', content_rowid='id');
             CREATE TRIGGER IF NOT EXISTS msgs_ai AFTER INSERT ON messages BEGIN
                INSERT INTO msg_fts(rowid, content) VALUES (new.id, new.content);
             END;
             CREATE TRIGGER IF NOT EXISTS msgs_ad AFTER DELETE ON messages BEGIN
                INSERT INTO msg_fts(msg_fts, rowid, content) VALUES ('delete', old.id, old.content);
             END;",
        );
        self.fts_enabled = fts.is_ok();
    }

    pub fn create_conv(
        &self,
        title: &str,
        workspace: &str,
        model: &str,
        tag: Option<&str>,
    ) -> String {
        let id = crate::util::new_id();
        let now = crate::util::now_ts();
        let title: String = title.chars().take(80).collect();
        self.conn
            .execute(
                "INSERT INTO conversations(id, title, workspace, tag, model, created, updated) VALUES (?,?,?,?,?,?,?)",
                params![id, title, workspace, tag, model, now, now],
            )
            .expect("create conv");
        id
    }

    pub fn append_msg(&self, conv: &str, role: &str, content: &str, tool_json: Option<&str>) {
        let now = crate::util::now_ts();
        let _ = self.conn.execute(
            "INSERT INTO messages(conv_id, role, content, tool_json, ts) VALUES (?,?,?,?,?)",
            params![conv, role, content, tool_json, now],
        );
        let _ = self.conn.execute(
            "UPDATE conversations SET updated = ? WHERE id = ?",
            params![now, conv],
        );
    }

    pub fn get_msgs(&self, conv: &str) -> Vec<(String, String)> {
        let mut stmt = match self
            .conn
            .prepare("SELECT role, content FROM messages WHERE conv_id = ? ORDER BY id ASC")
        {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        stmt.query_map(params![conv], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    fn conv_info_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConvInfo> {
        Ok(ConvInfo {
            id: row.get(0)?,
            title: row.get(1)?,
            tag: row.get(2)?,
            workspace: row.get(3)?,
            model: row.get(4)?,
            updated: row.get(5)?,
            msg_count: row.get(6)?,
        })
    }

    const CONV_COLS: &'static str =
        "c.id, c.title, c.tag, c.workspace, c.model, c.updated, (SELECT COUNT(*) FROM messages m WHERE m.conv_id = c.id)";

    pub fn list_convs(&self, workspace: Option<&str>, limit: u32) -> Vec<ConvInfo> {
        let sql = match workspace {
            Some(_ws) => format!(
                "SELECT {} FROM conversations c WHERE c.workspace = ? ORDER BY c.updated DESC LIMIT {}",
                Self::CONV_COLS, limit
            ),
            None => format!(
                "SELECT {} FROM conversations c ORDER BY c.updated DESC LIMIT {}",
                Self::CONV_COLS, limit
            ),
        };
        let mut stmt = match self.conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let map = |rows: rusqlite::MappedRows<_>| rows.flatten().collect();
        if let Some(ws) = workspace {
            stmt.query_map(params![ws], Self::conv_info_from)
                .map(map)
                .unwrap_or_default()
        } else {
            stmt.query_map([], Self::conv_info_from)
                .map(map)
                .unwrap_or_default()
        }
    }

    pub fn last_conv_in_workspace(&self, workspace: &str) -> Option<ConvInfo> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM conversations c WHERE c.workspace = ? ORDER BY c.updated DESC LIMIT 1",
                    Self::CONV_COLS
                ),
                params![workspace],
                Self::conv_info_from,
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn conv_by_tag(&self, tag: &str, workspace: &str) -> Option<ConvInfo> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM conversations c WHERE c.tag = ? AND c.workspace = ? ORDER BY c.updated DESC LIMIT 1",
                    Self::CONV_COLS
                ),
                params![tag, workspace],
                Self::conv_info_from,
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn get_conv(&self, id: &str) -> Option<ConvInfo> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM conversations c WHERE c.id = ?",
                    Self::CONV_COLS
                ),
                params![id],
                Self::conv_info_from,
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn rename(&self, id: &str, title: &str) {
        let _ = self.conn.execute(
            "UPDATE conversations SET title = ? WHERE id = ?",
            params![title.chars().take(80).collect::<String>(), id],
        );
    }

    pub fn set_tag(&self, id: &str, tag: Option<&str>) {
        let _ = self.conn.execute(
            "UPDATE conversations SET tag = ? WHERE id = ?",
            params![tag, id],
        );
    }

    pub fn delete_conv(&self, id: &str) {
        let _ = self
            .conn
            .execute("DELETE FROM messages WHERE conv_id = ?", params![id]);
        let _ = self
            .conn
            .execute("DELETE FROM conversations WHERE id = ?", params![id]);
        let _ = self
            .conn
            .execute("DELETE FROM usage_log WHERE conv_id = ?", params![id]);
    }

    pub fn undo_last_pair(&self, conv: &str) -> bool {
        let assistant: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM messages WHERE conv_id = ? AND role = 'assistant' ORDER BY id DESC LIMIT 1",
                params![conv],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let Some(aid) = assistant else { return false };
        let user: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM messages WHERE conv_id = ? AND role = 'user' AND id < ? ORDER BY id DESC LIMIT 1",
                params![conv, aid],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let _ = self
            .conn
            .execute("DELETE FROM messages WHERE id = ?", params![aid]);
        if let Some(uid) = user {
            let _ = self
                .conn
                .execute("DELETE FROM messages WHERE id = ?", params![uid]);
        }
        true
    }

    pub fn search(&self, query: &str, workspace: Option<&str>) -> Vec<(String, String, String)> {
        if self.fts_enabled {
            let phrase = format!("\"{}\"", query.replace('"', "\"\""));
            let sql = format!(
                "SELECT c.id, c.title, substr(m.content, 1, 200) FROM messages m
                 JOIN conversations c ON c.id = m.conv_id
                 JOIN msg_fts f ON f.rowid = m.id
                 WHERE msg_fts MATCH ? {} ORDER BY m.id DESC LIMIT 40",
                if workspace.is_some() {
                    "AND c.workspace = ?"
                } else {
                    ""
                }
            );
            let res = if let Some(ws) = workspace {
                self.conn.prepare(&sql).and_then(|mut s| {
                    s.query_map(params![phrase, ws], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .map(|rows| rows.flatten().collect::<Vec<(String, String, String)>>())
                })
            } else {
                self.conn.prepare(&sql).and_then(|mut s| {
                    s.query_map(params![phrase], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .map(|rows| rows.flatten().collect::<Vec<(String, String, String)>>())
                })
            };
            if let Ok(rows) = res {
                return rows;
            }
        }
        let like = format!("%{}%", query.replace('%', "\\%").replace('_', "\\_"));
        let sql = format!(
            "SELECT c.id, c.title, substr(m.content, 1, 200) FROM messages m
             JOIN conversations c ON c.id = m.conv_id
             WHERE m.content LIKE ? ESCAPE '\\' {} ORDER BY m.id DESC LIMIT 40",
            if workspace.is_some() {
                "AND c.workspace = ?"
            } else {
                ""
            }
        );
        let res = if let Some(ws) = workspace {
            self.conn.prepare(&sql).and_then(|mut s| {
                s.query_map(params![like, ws], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map(|rows| rows.flatten().collect::<Vec<(String, String, String)>>())
            })
        } else {
            self.conn.prepare(&sql).and_then(|mut s| {
                s.query_map(params![like], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map(|rows| rows.flatten().collect::<Vec<(String, String, String)>>())
            })
        };
        res.unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn import_conv(
        &self,
        id: &str,
        title: &str,
        workspace: &str,
        tag: Option<&str>,
        model: &str,
        created: i64,
        updated: i64,
    ) {
        let _ = self.conn.execute(
            "INSERT OR IGNORE INTO conversations(id, title, workspace, tag, model, created, updated) VALUES (?,?,?,?,?,?,?)",
            params![id, title, workspace, tag, model, created, updated],
        );
    }

    pub fn import_msg(&self, conv: &str, role: &str, content: &str, ts: i64) {
        let _ = self.conn.execute(
            "INSERT INTO messages(conv_id, role, content, tool_json, ts) VALUES (?,?,?,NULL,?)",
            params![conv, role, content, ts],
        );
    }

    pub fn backup(&self) -> Result<PathBuf, String> {
        let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let out = crate::config::config_dir().join(format!("backup-{ts}.db"));
        self.conn
            .execute("VACUUM INTO ?1", params![out.to_string_lossy()])
            .map_err(|e| e.to_string())?;
        let keep = crate::config::Config::load().backup_retention;
        prune_backups(&crate::config::config_dir(), keep);
        Ok(out)
    }

    pub fn log_usage(&self, model: &str, input: u64, output: u64, conv: Option<&str>) {
        let _ = self.conn.execute(
            "INSERT INTO usage_log(ts, model, input, output, conv_id) VALUES (?,?,?,?,?)",
            params![
                crate::util::now_ts(),
                model,
                input as i64,
                output as i64,
                conv
            ],
        );
    }

    pub fn usage_summary(&self) -> Vec<(String, u64, u64)> {
        let mut stmt = match self.conn.prepare(
            "SELECT model, SUM(input), SUM(output) FROM usage_log GROUP BY model ORDER BY SUM(input) + SUM(output) DESC",
        ) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, i64>(2)?.max(0) as u64,
            ))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn export_md(&self, conv: &str) -> Option<String> {
        let info = self.get_conv(conv)?;
        let mut out = format!("# {}\n\n", info.title);
        for (role, content) in self.get_msgs(conv) {
            match role.as_str() {
                "user" => out.push_str(&format!("## User\n\n{content}\n\n")),
                "assistant" => out.push_str(&format!("## Assistant\n\n{content}\n\n")),
                other => out.push_str(&format!("**{other}**: {content}\n\n")),
            }
        }
        Some(out)
    }
}

pub fn workspace_root(cwd: &Path) -> Option<PathBuf> {
    let mut cur = Some(cwd);
    while let Some(d) = cur {
        for marker in [
            ".git",
            "CONTEXT.md",
            "package.json",
            "Cargo.toml",
            "pyproject.toml",
            "go.mod",
            "pom.xml",
            "composer.json",
        ] {
            if d.join(marker).exists() {
                return Some(d.to_path_buf());
            }
        }
        cur = d.parent();
    }
    None
}

fn is_backup(path: &Path) -> bool {
    path.file_name()
        .map(|name| {
            let name = name.to_string_lossy();
            name.starts_with("backup-") && name.ends_with(".db")
        })
        .unwrap_or(false)
}

fn prune_backups(dir: &Path, keep: usize) {
    let mut backups: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|entry| entry.path())
                .filter(|path| is_backup(path))
                .collect()
        })
        .unwrap_or_default();
    backups.sort();
    let keep = keep.max(1);
    while backups.len() > keep {
        let oldest = backups.remove(0);
        let _ = std::fs::remove_file(oldest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn test_store() -> Store {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "tuiai-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);
        Store::open()
    }

    #[test]
    fn conv_lifecycle() {
        let s = test_store();
        let id = s.create_conv("test chat", "/ws", "m", None);
        s.append_msg(&id, "user", "hello world", None);
        s.append_msg(&id, "assistant", "hi there", None);
        let msgs = s.get_msgs(&id);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].1, "hello world");
        let last = s.last_conv_in_workspace("/ws").unwrap();
        assert_eq!(last.id, id);
        assert_eq!(last.msg_count, 2);
        assert!(s.last_conv_in_workspace("/other").is_none());
    }

    #[test]
    fn tag_sessions() {
        let s = test_store();
        let id = s.create_conv("t", "/ws", "m", Some("webproject"));
        let found = s.conv_by_tag("webproject", "/ws").unwrap();
        assert_eq!(found.id, id);
        assert!(s.conv_by_tag("other", "/ws").is_none());
    }

    #[test]
    fn search_fts_or_like() {
        let s = test_store();
        let id = s.create_conv("search test", "/ws", "m", None);
        s.append_msg(&id, "user", "the quick brown fox jumps", None);
        s.append_msg(&id, "assistant", "lazy dogs", None);
        let hits = s.search("quick brown", Some("/ws"));
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0, id);
        let none = s.search("zebra", None);
        assert!(none.is_empty());
    }

    #[test]
    fn undo_removes_pair() {
        let s = test_store();
        let id = s.create_conv("u", "/ws", "m", None);
        s.append_msg(&id, "user", "q1", None);
        s.append_msg(&id, "assistant", "a1", None);
        assert!(s.undo_last_pair(&id));
        assert!(s.get_msgs(&id).is_empty());
        assert!(!s.undo_last_pair(&id));
    }

    #[test]
    fn migrates_legacy_db_and_preserves_rows() {
        let dir = std::env::temp_dir().join(format!(
            "tuiai-migrate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("history.db");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(
                "INSERT INTO conversations(id,title,workspace,tag,model,created,updated)
                    VALUES ('c1','old','/ws',NULL,'m',1,2);
                 INSERT INTO messages(conv_id,role,content,tool_json,ts)
                    VALUES ('c1','user','hello',NULL,3);
                 PRAGMA user_version = 0;",
            )
            .unwrap();
        }
        let store = Store::open_path(&db);
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(
            store.get_msgs("c1"),
            vec![("user".to_string(), "hello".to_string())]
        );
        assert_eq!(store.last_conv_in_workspace("/ws").unwrap().id, "c1");
        drop(store);

        let reopened = Store::open_path(&db);
        let version: i64 = reopened
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(reopened.get_msgs("c1").len(), 1);
    }

    #[test]
    fn prunes_old_backups_and_ignores_other_files() {
        let dir = std::env::temp_dir().join(format!(
            "tuiai-prune-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 1..=7 {
            std::fs::write(dir.join(format!("backup-2026010{i}-000000.db")), "x").unwrap();
        }
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        std::fs::write(dir.join("history.db"), "").unwrap();

        prune_backups(&dir, 3);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("backup-"))
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![
                "backup-20260105-000000.db",
                "backup-20260106-000000.db",
                "backup-20260107-000000.db",
            ]
        );
        assert!(dir.join("config.json").exists());
        assert!(dir.join("history.db").exists());

        prune_backups(&dir, 0);
        let backups = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("backup-"))
            .count();
        assert_eq!(backups, 1);
    }

    #[test]
    fn workspace_root_finds_git() {
        let dir = std::env::temp_dir().join(format!("tuiai-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        assert_eq!(workspace_root(&sub).unwrap(), dir);
        assert!(workspace_root(std::path::Path::new("/")).is_none());
    }
}
