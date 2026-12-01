//! The database: `~/.local/share/mage/mage.db` (SQLite, WAL mode).
//!
//! Reads run on a shared connection. Writes go to a dedicated thread through a
//! channel, so saving never blocks the interface; `flush` waits for them (before
//! quitting, at the end of a headless run).
//!
//! On first open, sessions saved as JSON by earlier versions, the remembered window
//! state and the prompt history are imported; the old files are moved aside, not
//! deleted.

use crate::config;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};

/// Schema changes, applied in order. Never edit a released step; add a new one.
const MIGRATIONS: &[&str] = &[
    // 1: sessions and their transcripts.
    "CREATE TABLE sessions (
        id TEXT PRIMARY KEY,
        project TEXT NOT NULL,
        cwd TEXT NOT NULL,
        title TEXT NOT NULL,
        model TEXT NOT NULL DEFAULT '',
        created INTEGER NOT NULL,
        updated INTEGER NOT NULL,
        usage TEXT NOT NULL DEFAULT '{}',
        context_tokens INTEGER NOT NULL DEFAULT 0,
        todos TEXT NOT NULL DEFAULT '[]'
    );
    CREATE INDEX sessions_by_project ON sessions (project, updated DESC);
    CREATE TABLE messages (
        session TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        data TEXT NOT NULL,
        PRIMARY KEY (session, seq)
    );
    CREATE TABLE entries (
        session TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        data TEXT NOT NULL,
        PRIMARY KEY (session, seq)
    );
    CREATE VIRTUAL TABLE session_search USING fts5(session UNINDEXED, title, body);
    CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    // 2: pinned sessions stay at the top of the lists.
    "ALTER TABLE sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
    // 3: each message's text, searchable by any part of a word (`search_sessions`).
    "CREATE TABLE message_text (
        id INTEGER PRIMARY KEY,
        session TEXT NOT NULL,
        seq INTEGER NOT NULL,
        role TEXT NOT NULL,
        body TEXT NOT NULL,
        UNIQUE (session, seq)
    );
    CREATE VIRTUAL TABLE message_fts USING fts5(body, content='message_text', content_rowid='id', tokenize='trigram');
    CREATE TRIGGER message_text_ai AFTER INSERT ON message_text BEGIN
        INSERT INTO message_fts(rowid, body) VALUES (new.id, new.body); END;
    CREATE TRIGGER message_text_ad AFTER DELETE ON message_text BEGIN
        INSERT INTO message_fts(message_fts, rowid, body) VALUES ('delete', old.id, old.body); END;
    CREATE TRIGGER message_text_au AFTER UPDATE ON message_text BEGIN
        INSERT INTO message_fts(message_fts, rowid, body) VALUES ('delete', old.id, old.body);
        INSERT INTO message_fts(rowid, body) VALUES (new.id, new.body); END;",
];

/// One message found by [`Store::search_messages`].
#[derive(Clone, Debug)]
pub struct MessageHit {
    pub seq: usize,
    pub role: String,
    pub snippet: String,
}

/// Limits for [`Store::search_messages`].
#[derive(Clone, Debug, Default)]
pub struct MessageQuery<'a> {
    pub text: &'a str,
    /// Leave out this session (the one asking).
    pub except: &'a str,
    /// Only sessions active on or after this time (Unix seconds).
    pub after: Option<i64>,
    /// Only sessions started on or before this time.
    pub before: Option<i64>,
    /// How many sessions.
    pub limit: usize,
}

/// A message's text as the search index holds it: what was said, the tools called and
/// the start of what they returned.
fn index_text(data: &str) -> Option<(String, String)> {
    let message: crate::providers::Message = serde_json::from_str(data).ok()?;
    let role = match message.role {
        crate::providers::Role::User => "user",
        crate::providers::Role::Assistant => "assistant",
    };
    let mut parts = Vec::new();
    for part in &message.parts {
        match part {
            crate::providers::Part::Text { text } if !text.trim().is_empty() => {
                parts.push(text.trim().to_owned())
            }
            crate::providers::Part::ToolUse { name, input, .. } => {
                parts.push(crate::tools::title(name, input))
            }
            crate::providers::Part::ToolResult { content, .. } => {
                let end = crate::tools::floor_char(content, content.len().min(2_000));
                parts.push(content[..end].to_owned())
            }
            _ => {}
        }
    }
    let body = parts.join("\n");
    (!body.is_empty()).then(|| (role.to_owned(), body))
}

/// Indexes the messages of sessions saved before the message index existed.
fn backfill_message_index(connection: &mut Connection) -> anyhow::Result<()> {
    // It reads, then writes: take the write lock first, so another process waits its
    // turn rather than failing this one.
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        let mut read = tx.prepare("SELECT session, seq, data FROM messages")?;
        let mut insert = tx.prepare(
            "INSERT OR REPLACE INTO message_text (session, seq, role, body) VALUES (?1, ?2, ?3, ?4)",
        )?;
        let rows = read.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for (session, seq, data) in rows.flatten() {
            if let Some((role, body)) = index_text(&data) {
                insert.execute(params![session, seq, role, body])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// A session row and the parts of it that changed since the last save.
pub struct SessionWrite {
    pub id: String,
    pub project: String,
    pub cwd: String,
    pub title: String,
    pub model: String,
    pub created: i64,
    pub updated: i64,
    pub usage: String,
    pub context_tokens: i64,
    pub todos: String,
    /// Model messages to append, starting at `messages_from`.
    pub messages_from: usize,
    pub messages: Vec<String>,
    /// Transcript entries from `entries_from` on replace what's stored there.
    pub entries_from: usize,
    pub entries: Vec<String>,
    /// Text for full-text search (title and messages), when it changed.
    pub search_body: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionRow {
    pub id: String,
    pub cwd: PathBuf,
    pub title: String,
    pub model: String,
    pub created: i64,
    pub updated: i64,
    pub usage: String,
    pub context_tokens: i64,
    pub todos: String,
    pub messages: Vec<String>,
    pub entries: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub updated: i64,
    pub pinned: bool,
}

enum Job {
    Save(Box<SessionWrite>),
    Delete(String),
    SetKv(String, String),
    Pin(String, bool),
    Flush(mpsc::Sender<()>),
}

pub struct Store {
    reader: Mutex<Connection>,
    writer: mpsc::Sender<Job>,
    /// Errors from the writer thread, reported on the next flush.
    errors: std::sync::Arc<Mutex<Vec<String>>>,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// The database in `config::data_dir()`, opened on first use.
pub fn get() -> &'static Store {
    STORE.get_or_init(|| {
        let path = config::data_dir().join("mage.db");
        Store::open(&path).unwrap_or_else(|error| {
            eprintln!(
                "warning: could not open {}: {error:#}; using an in-memory database",
                path.display()
            );
            Store::open(Path::new(":memory:")).expect("an in-memory database always opens")
        })
    })
}

/// How long to wait for another process that has the database locked.
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn connect(path: &Path) -> anyhow::Result<Connection> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(BUSY_WAIT)?;
    // Turning on WAL doesn't wait for the busy timeout when another process is doing
    // the same to a new database, so wait for it here.
    let started = std::time::Instant::now();
    while let Err(error) = connection.execute_batch("PRAGMA journal_mode = WAL;") {
        let busy = error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy);
        if !busy || started.elapsed() > BUSY_WAIT {
            return Err(error.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    connection.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
    Ok(connection)
}

fn migrate(connection: &mut Connection) -> anyhow::Result<()> {
    connection
        .execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)")?;
    let mut upgraded_to_index = false;
    loop {
        // Other processes may be opening this database too. Take the write lock before
        // reading the version, so each step is applied by exactly one of them.
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )?;
        let Some(sql) = MIGRATIONS.get(current as usize) else {
            break;
        };
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_version (version) VALUES (?1)",
            [current + 1],
        )?;
        tx.commit()?;
        upgraded_to_index |= current + 1 == 3;
    }
    // The message index starts with what's already saved.
    if upgraded_to_index {
        backfill_message_index(connection)?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let memory = path == Path::new(":memory:");
        let mut writer_connection = if memory {
            // Shared cache so the reader sees the writer's in-memory database.
            Connection::open("file:mage?mode=memory&cache=shared")?
        } else {
            connect(path)?
        };
        migrate(&mut writer_connection)?;
        let reader = if memory {
            Connection::open("file:mage?mode=memory&cache=shared")?
        } else {
            connect(path)?
        };

        let (tx, rx) = mpsc::channel::<Job>();
        let errors = std::sync::Arc::new(Mutex::new(Vec::new()));
        let thread_errors = errors.clone();
        std::thread::Builder::new()
            .name("mage-store".into())
            .spawn(move || {
                let mut connection = writer_connection;
                for job in rx {
                    let result = match job {
                        Job::Save(write) => save(&mut connection, &write),
                        Job::Delete(id) => connection
                            .execute("DELETE FROM sessions WHERE id = ?1", [&id])
                            .and_then(|_| {
                                connection
                                    .execute("DELETE FROM session_search WHERE session = ?1", [&id])
                            })
                            .and_then(|_| {
                                connection
                                    .execute("DELETE FROM message_text WHERE session = ?1", [&id])
                            })
                            .map(|_| ())
                            .map_err(Into::into),
                        Job::SetKv(key, value) => connection
                            .execute(
                                "INSERT INTO kv (key, value) VALUES (?1, ?2)
                                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                                params![key, value],
                            )
                            .map(|_| ())
                            .map_err(Into::into),
                        Job::Pin(id, pinned) => connection
                            .execute(
                                "UPDATE sessions SET pinned = ?2 WHERE id = ?1",
                                params![id, pinned],
                            )
                            .map(|_| ())
                            .map_err(Into::into),
                        Job::Flush(done) => {
                            let _ = done.send(());
                            Ok(())
                        }
                    };
                    if let Err(error) = result {
                        thread_errors.lock().unwrap().push(format!("{error:#}"));
                    }
                }
            })?;

        let store = Store {
            reader: Mutex::new(reader),
            writer: tx,
            errors,
        };
        if !memory {
            store.import_legacy(path.parent().unwrap_or(Path::new(".")));
        }
        Ok(store)
    }

    pub fn save_session(&self, write: SessionWrite) {
        let _ = self.writer.send(Job::Save(Box::new(write)));
    }

    pub fn delete_session(&self, id: &str) {
        let _ = self.writer.send(Job::Delete(id.to_owned()));
    }

    pub fn set_kv(&self, key: &str, value: String) {
        let _ = self.writer.send(Job::SetKv(key.to_owned(), value));
    }

    /// Pins or unpins a session (it then lists first). Waits for the write, so the next
    /// listing shows it.
    pub fn set_pinned(&self, id: &str, pinned: bool) {
        let _ = self.writer.send(Job::Pin(id.to_owned(), pinned));
        self.flush();
    }

    /// Waits until every queued write is on disk. Returns write errors since the last flush.
    pub fn flush(&self) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        if self.writer.send(Job::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
        }
        std::mem::take(&mut *self.errors.lock().unwrap())
    }

    pub fn kv(&self, key: &str) -> Option<String> {
        self.reader
            .lock()
            .unwrap()
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Every non-empty value whose key starts with `prefix`.
    pub fn kv_prefix(&self, prefix: &str) -> Vec<(String, String)> {
        let connection = self.reader.lock().unwrap();
        let Ok(mut statement) = connection
            .prepare("SELECT key, value FROM kv WHERE key >= ?1 AND key < ?2 AND value != ''")
        else {
            return Vec::new();
        };
        let end = format!("{prefix}\u{10FFFF}");
        statement
            .query_map(params![prefix, end], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn load_session(&self, id: &str) -> anyhow::Result<SessionRow> {
        let connection = self.reader.lock().unwrap();
        let mut row = connection
            .query_row(
                "SELECT id, cwd, title, model, created, updated, usage, context_tokens, todos
                 FROM sessions WHERE id = ?1",
                [id],
                |r| {
                    Ok(SessionRow {
                        id: r.get(0)?,
                        cwd: PathBuf::from(r.get::<_, String>(1)?),
                        title: r.get(2)?,
                        model: r.get(3)?,
                        created: r.get(4)?,
                        updated: r.get(5)?,
                        usage: r.get(6)?,
                        context_tokens: r.get(7)?,
                        todos: r.get(8)?,
                        messages: Vec::new(),
                        entries: Vec::new(),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("no session {id}"))?;
        for (table, target) in [
            ("messages", &mut row.messages),
            ("entries", &mut row.entries),
        ] {
            let mut statement = connection.prepare(&format!(
                "SELECT data FROM {table} WHERE session = ?1 ORDER BY seq"
            ))?;
            *target = statement
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<Result<_, _>>()?;
        }
        Ok(row)
    }

    /// Sessions in `project` or below it, newest first. With a query, only those whose
    /// title or messages match it (full-text search).
    pub fn list_sessions(&self, project: &Path, query: Option<&str>) -> Vec<SessionSummary> {
        let connection = self.reader.lock().unwrap();
        let project = project.display().to_string();
        let like = format!("{}%", project.replace('%', "\\%").replace('_', "\\_"));
        let map = |r: &rusqlite::Row| {
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get(1)?,
                cwd: PathBuf::from(r.get::<_, String>(2)?),
                updated: r.get(3)?,
                pinned: r.get::<_, i64>(4)? != 0,
            })
        };
        let result: rusqlite::Result<Vec<SessionSummary>> =
            match query.map(fts_query).filter(|q| !q.is_empty()) {
                None => connection
                    .prepare(
                        "SELECT id, title, cwd, updated, pinned FROM sessions
                     WHERE project = ?1 OR cwd LIKE ?2 ESCAPE '\\' ORDER BY pinned DESC, updated DESC",
                    )
                    .and_then(|mut s| s.query_map(params![project, like], map)?.collect()),
                Some(q) => connection
                    .prepare(
                        "SELECT s.id, s.title, s.cwd, s.updated, s.pinned FROM session_search f
                     JOIN sessions s ON s.id = f.session
                     WHERE session_search MATCH ?3 AND (s.project = ?1 OR s.cwd LIKE ?2 ESCAPE '\\')
                     ORDER BY rank",
                    )
                    .and_then(|mut s| s.query_map(params![project, like, q], map)?.collect()),
            };
        result.unwrap_or_default()
    }

    /// Messages in `project`'s sessions (subagents' left out) that contain the query's
    /// words, grouped by session, best first: up to three hits each. Words match
    /// anywhere, even inside longer ones; all of them must match, or failing that any.
    pub fn search_messages(
        &self,
        project: &Path,
        query: &MessageQuery,
    ) -> Vec<(SessionSummary, Vec<MessageHit>)> {
        let words: Vec<String> = query
            .text
            .split_whitespace()
            .map(|w| w.replace('"', ""))
            .filter(|w| w.chars().count() >= 3)
            .map(|w| format!("\"{w}\""))
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let found = self.message_hits(project, &words.join(" AND "), query);
        if !found.is_empty() || words.len() == 1 {
            return found;
        }
        self.message_hits(project, &words.join(" OR "), query)
    }

    fn message_hits(
        &self,
        project: &Path,
        fts: &str,
        query: &MessageQuery,
    ) -> Vec<(SessionSummary, Vec<MessageHit>)> {
        let connection = self.reader.lock().unwrap();
        let project = project.display().to_string();
        let like = format!("{}%", project.replace('%', "\\%").replace('_', "\\_"));
        let rows: rusqlite::Result<Vec<(SessionSummary, MessageHit)>> = connection
            .prepare(
                "SELECT s.id, s.title, s.cwd, s.updated, s.pinned, t.seq, t.role,
                        snippet(message_fts, 0, '>>', '<<', ' … ', 64)
                 FROM message_fts f JOIN message_text t ON t.id = f.rowid
                 JOIN sessions s ON s.id = t.session
                 WHERE message_fts MATCH ?3 AND (s.project = ?1 OR s.cwd LIKE ?2 ESCAPE '\\')
                   AND s.id NOT LIKE 'sub-%' AND s.id != ?4
                   AND s.updated >= ?5 AND s.created <= ?6
                 ORDER BY rank LIMIT 300",
            )
            .and_then(|mut s| {
                s.query_map(
                    params![
                        project,
                        like,
                        fts,
                        query.except,
                        query.after.unwrap_or(i64::MIN),
                        query.before.unwrap_or(i64::MAX)
                    ],
                    |r| {
                        Ok((
                            SessionSummary {
                                id: r.get(0)?,
                                title: r.get(1)?,
                                cwd: PathBuf::from(r.get::<_, String>(2)?),
                                updated: r.get(3)?,
                                pinned: r.get::<_, i64>(4)? != 0,
                            },
                            MessageHit {
                                seq: r.get::<_, i64>(5)? as usize,
                                role: r.get(6)?,
                                snippet: r.get(7)?,
                            },
                        ))
                    },
                )?
                .collect()
            });
        let mut out: Vec<(SessionSummary, Vec<MessageHit>)> = Vec::new();
        for (session, hit) in rows.unwrap_or_default() {
            match out.iter().position(|(s, _)| s.id == session.id) {
                Some(i) if out[i].1.len() < 3 => out[i].1.push(hit),
                Some(_) => {}
                None if out.len() < query.limit.max(1) => out.push((session, vec![hit])),
                None => {}
            }
        }
        out
    }

    /// Imports JSON sessions, state.json and prompt-history.json from older versions.
    fn import_legacy(&self, data_dir: &Path) {
        let sessions_dir = data_dir.join("sessions");
        if let Ok(entries) = std::fs::read_dir(&sessions_dir) {
            let mut imported = 0;
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|x| x != "json") {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                match serde_json::from_slice::<crate::session::Session>(&bytes) {
                    Ok(mut session) => {
                        session.save_to(self);
                        imported += 1;
                    }
                    Err(error) => eprintln!("warning: skipped {}: {error}", path.display()),
                }
            }
            let errors = self.flush();
            if errors.is_empty() {
                let _ = std::fs::rename(&sessions_dir, data_dir.join("sessions.imported"));
                if imported > 0 {
                    eprintln!(
                        "Imported {imported} session(s) into {}",
                        data_dir.join("mage.db").display()
                    );
                }
            } else {
                eprintln!(
                    "warning: session import failed, kept the JSON files: {}",
                    errors.join("; ")
                );
            }
        }
        for (file, key) in [
            ("state.json", "state"),
            ("prompt-history.json", "prompt_history"),
        ] {
            let path = data_dir.join(file);
            if let Ok(text) = std::fs::read_to_string(&path) {
                if self.kv(key).is_none() {
                    self.set_kv(key, text);
                    self.flush();
                }
                let _ = std::fs::rename(&path, path.with_extension("json.imported"));
            }
        }
    }
}

/// Quotes each word so user input can't be misread as FTS syntax; words must all match.
fn fts_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(|word| format!("\"{}\"*", word.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn save(connection: &mut Connection, write: &SessionWrite) -> anyhow::Result<()> {
    let tx = connection.transaction()?;
    tx.execute(
        "INSERT INTO sessions (id, project, cwd, title, model, created, updated, usage, context_tokens, todos)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
            project = excluded.project, cwd = excluded.cwd, title = excluded.title,
            model = excluded.model, updated = excluded.updated, usage = excluded.usage,
            context_tokens = excluded.context_tokens, todos = excluded.todos",
        params![
            write.id, write.project, write.cwd, write.title, write.model, write.created,
            write.updated, write.usage, write.context_tokens, write.todos
        ],
    )?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO messages (session, seq, data) VALUES (?1, ?2, ?3)
             ON CONFLICT(session, seq) DO UPDATE SET data = excluded.data",
        )?;
        for (i, data) in write.messages.iter().enumerate() {
            insert.execute(params![write.id, (write.messages_from + i) as i64, data])?;
        }
    }
    // The message index: rewritten from the first changed message on.
    tx.execute(
        "DELETE FROM message_text WHERE session = ?1 AND seq >= ?2",
        params![write.id, write.messages_from as i64],
    )?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO message_text (session, seq, role, body) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (i, data) in write.messages.iter().enumerate() {
            if let Some((role, body)) = index_text(data) {
                insert.execute(params![
                    write.id,
                    (write.messages_from + i) as i64,
                    role,
                    body
                ])?;
            }
        }
    }
    // Compaction can shorten the history.
    tx.execute(
        "DELETE FROM messages WHERE session = ?1 AND seq >= ?2",
        params![
            write.id,
            (write.messages_from + write.messages.len()) as i64
        ],
    )?;
    tx.execute(
        "DELETE FROM entries WHERE session = ?1 AND seq >= ?2",
        params![write.id, write.entries_from as i64],
    )?;
    {
        let mut insert =
            tx.prepare("INSERT INTO entries (session, seq, data) VALUES (?1, ?2, ?3)")?;
        for (i, data) in write.entries.iter().enumerate() {
            insert.execute(params![write.id, (write.entries_from + i) as i64, data])?;
        }
    }
    if let Some(body) = &write.search_body {
        tx.execute("DELETE FROM session_search WHERE session = ?1", [&write.id])?;
        tx.execute(
            "INSERT INTO session_search (session, title, body) VALUES (?1, ?2, ?3)",
            params![write.id, write.title, body],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentEvent;
    use crate::providers::Message;
    use crate::session::{Entry, Session, ToolState};
    use crate::tools::{Agent, ToolMeta};

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mage-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A finished turn: the prompt, an answer, and its end.
    fn turn(session: &mut Session, prompt: &str, answer: &str) {
        session.push_user(prompt, prompt.into(), Agent::Build, None);
        session.apply(
            &AgentEvent::Message(Message::user_text(prompt)),
            Agent::Build,
            "m",
        );
        session.apply(&AgentEvent::Text(answer.into()), Agent::Build, "m");
        session.apply(
            &AgentEvent::Done {
                interrupted: false,
                seconds: 0.1,
            },
            Agent::Build,
            "m",
        );
    }

    #[test]
    fn branches_keep_the_chosen_turns_and_leave_the_original() {
        let dir = temp_dir();
        let store = Store::open(&dir.join("mage.db")).unwrap();
        let mut session = Session::new(&dir.join("project"));
        turn(&mut session, "first", "one");
        turn(&mut session, "second", "two");
        turn(&mut session, "third", "three");
        let starts: Vec<usize> = session
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, Entry::User { .. }))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(starts.len(), 3);

        // From the end of the second turn: two prompts, two answers.
        let mut branch = session.branch(Some(starts[1])).unwrap();
        let users = |s: &Session| {
            s.entries
                .iter()
                .filter_map(|e| match e {
                    Entry::User { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(users(&branch), ["first", "second"]);
        assert!(
            branch
                .entries
                .iter()
                .any(|e| matches!(e, Entry::Text { text } if text == "two"))
        );
        assert!(
            !branch
                .entries
                .iter()
                .any(|e| matches!(e, Entry::Text { text } if text == "three"))
        );
        assert_ne!(branch.id, session.id);
        assert!(branch.title.ends_with("(branch)"));
        // Its turns can be undone.
        assert_eq!(branch.checkpoints.len(), 2);
        // Branching a branch doesn't stack the suffix.
        assert!(
            !branch
                .branch(None)
                .unwrap()
                .title
                .ends_with("(branch) (branch)")
        );

        // It saves and loads on its own; the original keeps all three turns.
        branch.save_to(&store);
        assert!(store.flush().is_empty());
        let loaded = Session::load_from(&store, &branch.id).unwrap();
        assert_eq!(users(&loaded), ["first", "second"]);
        assert_eq!(users(&session).len(), 3);
        // The whole conversation, and a turn that isn't one, which can't be branched from.
        assert_eq!(users(&session.branch(None).unwrap()).len(), 3);
        assert!(session.branch(Some(starts[0] + 1)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_sessions_list_first_and_survive_saves() {
        let dir = temp_dir();
        let store = Store::open(&dir.join("mage.db")).unwrap();
        let project = dir.join("project");
        let mut old = Session::new(&project);
        old.updated = 100;
        turn(&mut old, "old one", "a");
        old.updated = 100;
        old.save_to(&store);
        let mut new = Session::new(&project);
        turn(&mut new, "new one", "b");
        new.save_to(&store);
        assert!(store.flush().is_empty());
        let titles = |store: &Store| {
            store
                .list_sessions(&project, None)
                .into_iter()
                .map(|s| (s.title, s.pinned))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(&store),
            [("new one".into(), false), ("old one".into(), false)]
        );

        store.set_pinned(&old.id, true);
        assert_eq!(
            titles(&store),
            [("old one".into(), true), ("new one".into(), false)]
        );
        // Saving the session again (as every turn does) keeps the pin.
        turn(&mut old, "more", "c");
        old.save_to(&store);
        assert!(store.flush().is_empty());
        assert_eq!(titles(&store)[0], ("old one".into(), true));

        store.set_pinned(&old.id, false);
        assert!(titles(&store).iter().all(|(_, pinned)| !pinned));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn message_search_finds_parts_of_words_by_session() {
        let dir = temp_dir();
        let store = Store::open(&dir.join("mage.db")).unwrap();
        let project = dir.join("project");
        let say = |texts: &[&str], updated: i64| {
            let mut session = Session::new(&project);
            session.messages = texts.iter().map(|t| Message::user_text(*t)).collect();
            session.updated = updated;
            session.created = updated;
            session.save_to(&store);
            session
        };
        let old = say(
            &["deploying with flyctl failed", "the migration was slow"],
            1_000,
        );
        let new = say(
            &["the flaky migration test", "ok", "fixed the migrations"],
            2_000,
        );
        let mut sub = Session::new(&project);
        sub.id = format!("sub-{}", sub.id);
        sub.messages = vec![Message::user_text("migration in a subagent")];
        sub.save_to(&store);
        assert!(store.flush().is_empty());

        let search = |text: &str, except: &str, after: Option<i64>| {
            store.search_messages(
                &project,
                &MessageQuery {
                    text,
                    except,
                    after,
                    before: None,
                    limit: 5,
                },
            )
        };
        // Part of a word, every session that has it, subagents left out.
        let found = search("igrat", "", None);
        assert_eq!(found.len(), 2);
        let hits = &found.iter().find(|(s, _)| s.id == new.id).unwrap().1;
        assert_eq!(
            hits.iter()
                .map(|h| h.seq)
                .collect::<std::collections::BTreeSet<_>>(),
            [0, 2].into()
        );
        assert!(hits[0].snippet.contains(">>"));
        // All words when some message has them all, else any.
        let all = search("flaky migration", "", None);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1[0].seq, 0);
        assert_eq!(search("flyctl flaky", "", None).len(), 2);
        // The asking session and older ones can be left out.
        assert!(search("flyctl", &old.id, None).is_empty());
        assert!(search("flyctl", "", Some(1_500)).is_empty());
        assert!(search("no", "", None).is_empty(), "too short for the index");

        // A shorter history (compaction) drops what's gone; deleting drops the rest.
        let mut new = new;
        new.messages.truncate(1);
        new.save_to(&store);
        assert!(store.flush().is_empty());
        let hits = &search("migrations", "", None);
        assert!(hits.iter().all(|(s, _)| s.id != new.id));
        store.delete_session(&old.id);
        assert!(store.flush().is_empty());
        assert!(search("flyctl", "", None).is_empty());
    }

    /// Several processes can open a new or older database at once (`crack batch` runs
    /// them side by side); each must come out with a working database.
    #[test]
    fn opening_at_the_same_time_migrates_once() {
        for round in 0..40 {
            let path = temp_dir().join(format!("race-{round}.db"));
            let gate = std::sync::Barrier::new(6);
            std::thread::scope(|scope| {
                let opens: Vec<_> = (0..6)
                    .map(|_| {
                        scope.spawn(|| {
                            gate.wait();
                            let mut connection = connect(&path)?;
                            migrate(&mut connection)
                        })
                    })
                    .collect();
                for open in opens {
                    let result = open.join().unwrap();
                    assert!(result.is_ok(), "round {round}: {result:?}");
                }
            });
            let db = Connection::open(&path).unwrap();
            let versions: i64 = db
                .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(versions, MIGRATIONS.len() as i64, "round {round}");
        }
    }

    #[test]
    fn upgrading_indexes_messages_saved_before() {
        let dir = temp_dir();
        let path = dir.join("mage.db");
        {
            // A database from before the message index.
            let db = Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE schema_version (version INTEGER NOT NULL)")
                .unwrap();
            for (i, sql) in MIGRATIONS[..2].iter().enumerate() {
                db.execute_batch(sql).unwrap();
                db.execute(
                    "INSERT INTO schema_version (version) VALUES (?1)",
                    [i as i64 + 1],
                )
                .unwrap();
            }
            let project = dir.join("project").display().to_string();
            db.execute(
                "INSERT INTO sessions (id, project, cwd, title, created, updated) VALUES ('s1', ?1, ?1, 't', 1, 1)",
                [&project],
            )
            .unwrap();
            let message =
                serde_json::to_string(&Message::user_text("remember the zebrafish")).unwrap();
            db.execute(
                "INSERT INTO messages (session, seq, data) VALUES ('s1', 0, ?1)",
                [message],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let found = store.search_messages(
            &dir.join("project"),
            &MessageQuery {
                text: "zebra",
                limit: 5,
                ..Default::default()
            },
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1[0].seq, 0);
    }

    #[test]
    fn incremental_saves_round_trip() {
        let dir = temp_dir();
        let store = Store::open(&dir.join("mage.db")).unwrap();
        let project = dir.join("project");
        let mut session = Session::new(&project);
        session.push_user("fix the bug", "fix the bug".into(), Agent::Build, None);
        session.apply(&AgentEvent::Text("Looking".into()), Agent::Build, "m");
        session.apply(
            &AgentEvent::ToolCall {
                id: "t1".into(),
                name: "bash".into(),
                input: serde_json::json!({"command": "ls"}),
            },
            Agent::Build,
            "m",
        );
        session.save_to(&store);
        assert!(store.flush().is_empty());

        // The tool finishes: an already-saved entry changes, and more is appended.
        session.apply(
            &AgentEvent::ToolResult {
                id: "t1".into(),
                is_error: false,
                meta: ToolMeta {
                    title: "$ ls".into(),
                    ..Default::default()
                },
                content: "a b".into(),
            },
            Agent::Build,
            "m",
        );
        session.apply(&AgentEvent::Text(" and done".into()), Agent::Build, "m");
        session.apply(
            &AgentEvent::Done {
                interrupted: false,
                seconds: 1.5,
            },
            Agent::Build,
            "m",
        );
        session.save_to(&store);
        assert!(store.flush().is_empty());

        let loaded = Session::load_from(&store, &session.id).unwrap();
        assert_eq!(loaded.messages.len(), session.messages.len());
        assert_eq!(loaded.entries.len(), session.entries.len());
        assert_eq!(loaded.title, "fix the bug");
        assert!(loaded.entries.iter().any(|e| matches!(
            e,
            Entry::Tool {
                state: ToolState::Done,
                ..
            }
        )));
        assert!(matches!(loaded.entries.last(), Some(Entry::Footer { .. })));

        // Compaction replaces the history with a shorter one; the store must shrink too.
        session.apply(
            &AgentEvent::Message(Message::user_text("more")),
            Agent::Build,
            "m",
        );
        session.apply(
            &AgentEvent::Message(Message::user_text("and more")),
            Agent::Build,
            "m",
        );
        session.save_to(&store);
        let summary = vec![Message::user_text("summary")];
        session.apply(
            &AgentEvent::Compacted {
                messages: summary,
                before: 9000,
            },
            Agent::Build,
            "m",
        );
        session.save_to(&store);
        assert!(store.flush().is_empty());
        let loaded = Session::load_from(&store, &session.id).unwrap();
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text(), "summary");

        // Listing, search and delete.
        let listed = store.list_sessions(&project, None);
        assert_eq!(listed.len(), 1);
        assert_eq!(store.list_sessions(&project, Some("bug")).len(), 1);
        assert_eq!(
            store.list_sessions(&project, Some("nonexistentword")).len(),
            0
        );
        assert_eq!(store.list_sessions(&dir.join("elsewhere"), None).len(), 0);
        store.delete_session(&session.id);
        store.flush();
        assert!(store.list_sessions(&project, None).is_empty());
        assert!(store.list_sessions(&project, Some("bug")).is_empty());

        store.set_kv("k", "v".into());
        store.flush();
        assert_eq!(store.kv("k").as_deref(), Some("v"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn imports_legacy_json() {
        let dir = temp_dir();
        let project = dir.join("project");
        let mut session = Session::new(&project);
        session.push_user("old session", "old session".into(), Agent::Build, None);
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        std::fs::write(
            dir.join("sessions").join(format!("{}.json", session.id)),
            serde_json::to_vec(&session).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("prompt-history.json"), "[\"one\",\"two\"]").unwrap();

        let store = Store::open(&dir.join("mage.db")).unwrap();
        let listed = store.list_sessions(&project, None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "old session");
        assert_eq!(
            store.kv("prompt_history").as_deref(),
            Some("[\"one\",\"two\"]")
        );
        // The old files are kept, moved aside.
        assert!(dir.join("sessions.imported").is_dir());
        assert!(!dir.join("sessions").exists());
        assert!(dir.join("prompt-history.json.imported").is_file());
        let _ = std::fs::remove_dir_all(dir);
    }
}
