use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orness_core::{
    ChatMessage, OrnessError, PermissionMode, Result, Role, ToolCall, estimate_tokens,
    truncate_line_chars,
};
use orness_security::SecretRedactor;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracing::debug;

const SCHEMA_VERSION: i32 = 1;
static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Returns the default local SQLite database path outside Git working trees.
pub fn default_memory_db_path() -> PathBuf {
    dirs::data_local_dir()
        .map(|d| d.join("orness").join("memory.db"))
        .unwrap_or_else(|| std::env::temp_dir().join("orness-memory.db"))
}

/// Generates a compact, sortable, process-unique session identifier.
pub fn generate_session_id() -> String {
    let millis = now_unix_millis();
    let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed) & 0xFFFF;
    format!("s-{millis:x}-{seq:04x}")
}

/// Persisted session metadata row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub workspace_root: String,
    pub model: String,
    pub profile_id: String,
    pub permission_mode: PermissionMode,
    pub title: String,
    pub turn_count: u32,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Hydrated session with metadata and ordered conversation messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadedSession {
    pub record: SessionRecord,
    pub messages: Vec<ChatMessage>,
}

/// Persistent workspace-scoped memory note (always secret-redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMemory {
    pub workspace_root: String,
    pub key: String,
    pub value: String,
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Health snapshot returned for `orness doctor` and `/memory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStoreHealth {
    pub path: String,
    pub schema_version: i32,
    pub session_count: usize,
    pub memory_count: usize,
}

/// Local SQLite store persisting redacted sessions, conversation turns, and project memories.
pub struct MemoryStore {
    conn: Connection,
    path_label: String,
    redactor: SecretRedactor,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("path", &self.path_label)
            .finish()
    }
}

impl MemoryStore {
    /// Opens or creates a SQLite database at `path`, ensuring parent directories and schema exist.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| OrnessError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }
        let conn = Connection::open(path).map_err(|err| {
            OrnessError::Memory(format!(
                "failed to open SQLite database {}: {err}",
                path.display()
            ))
        })?;
        let mut store = Self {
            conn,
            path_label: path.display().to_string(),
            redactor: SecretRedactor::new(),
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens an isolated in-memory SQLite database (useful for deterministic tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(|err| {
            OrnessError::Memory(format!("failed to open in-memory SQLite database: {err}"))
        })?;
        let mut store = Self {
            conn,
            path_label: ":memory:".to_string(),
            redactor: SecretRedactor::new(),
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Returns the display path of the backing database.
    pub fn path_label(&self) -> &str {
        &self.path_label
    }

    fn init_schema(&mut self) -> Result<()> {
        self.conn
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 PRAGMA journal_mode = WAL;
                 PRAGMA busy_timeout = 5000;",
            )
            .map_err(|err| OrnessError::Memory(format!("failed to configure SQLite: {err}")))?;

        let current_ver: i32 = self
            .conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(|err| OrnessError::Memory(format!("failed to read schema version: {err}")))?;

        if current_ver < SCHEMA_VERSION {
            self.conn
                .execute_batch(
                    "CREATE TABLE IF NOT EXISTS sessions (
                        id TEXT PRIMARY KEY,
                        workspace_root TEXT NOT NULL,
                        model TEXT NOT NULL,
                        profile_id TEXT NOT NULL,
                        permission_mode TEXT NOT NULL,
                        title TEXT NOT NULL,
                        turn_count INTEGER NOT NULL DEFAULT 0,
                        prompt_tokens INTEGER NOT NULL DEFAULT 0,
                        completion_tokens INTEGER NOT NULL DEFAULT 0,
                        created_at INTEGER NOT NULL,
                        updated_at INTEGER NOT NULL
                    );
                    CREATE INDEX IF NOT EXISTS idx_sessions_workspace_updated
                        ON sessions(workspace_root, updated_at DESC);

                    CREATE TABLE IF NOT EXISTS session_messages (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                        seq INTEGER NOT NULL,
                        role TEXT NOT NULL,
                        content TEXT NOT NULL,
                        thinking TEXT,
                        tool_calls_json TEXT,
                        tool_call_id TEXT,
                        name TEXT,
                        created_at INTEGER NOT NULL
                    );
                    CREATE INDEX IF NOT EXISTS idx_session_messages_session_seq
                        ON session_messages(session_id, seq ASC);

                    CREATE TABLE IF NOT EXISTS project_memories (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        workspace_root TEXT NOT NULL,
                        key TEXT NOT NULL,
                        value TEXT NOT NULL,
                        source TEXT NOT NULL DEFAULT 'user',
                        created_at INTEGER NOT NULL,
                        updated_at INTEGER NOT NULL,
                        UNIQUE(workspace_root, key)
                    );
                    CREATE INDEX IF NOT EXISTS idx_project_memories_workspace
                        ON project_memories(workspace_root, updated_at DESC);
                    PRAGMA user_version = 1;",
                )
                .map_err(|err| {
                    OrnessError::Memory(format!("failed to initialize memory schema: {err}"))
                })?;
            debug!(path = %self.path_label, version = SCHEMA_VERSION, "initialized SQLite memory schema");
        }
        Ok(())
    }

    /// Inserts or updates a session record after redacting title metadata.
    pub fn upsert_session(&self, record: &SessionRecord) -> Result<()> {
        let safe_title = truncate_line_chars(&self.redactor.redact(record.title.trim()), 96);
        let title = if safe_title.is_empty() {
            "Untitled session".to_string()
        } else {
            safe_title
        };
        let ws = normalize_workspace_key(Path::new(&record.workspace_root));

        self.conn
            .execute(
                "INSERT INTO sessions (
                    id, workspace_root, model, profile_id, permission_mode, title,
                    turn_count, prompt_tokens, completion_tokens, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                ON CONFLICT(id) DO UPDATE SET
                    workspace_root = excluded.workspace_root,
                    model = excluded.model,
                    profile_id = excluded.profile_id,
                    permission_mode = excluded.permission_mode,
                    title = CASE WHEN sessions.title = 'Untitled session' THEN excluded.title ELSE sessions.title END,
                    turn_count = excluded.turn_count,
                    prompt_tokens = excluded.prompt_tokens,
                    completion_tokens = excluded.completion_tokens,
                    updated_at = excluded.updated_at",
                params![
                    record.id,
                    ws,
                    record.model,
                    record.profile_id,
                    record.permission_mode.to_string(),
                    title,
                    i64::from(record.turn_count),
                    record.prompt_tokens as i64,
                    record.completion_tokens as i64,
                    record.created_at,
                    record.updated_at,
                ],
            )
            .map_err(|err| OrnessError::Memory(format!("failed to upsert session: {err}")))?;
        Ok(())
    }

    /// Atomically replaces all stored messages for `session_id` with secret-redacted copies.
    ///
    /// Keeps SQLite strictly synchronized after turns, `/compact`, or `/clear`.
    pub fn replace_session_messages(
        &mut self,
        session_id: &str,
        messages: &[ChatMessage],
    ) -> Result<()> {
        let now = now_unix_secs();
        let tx = self.conn.transaction().map_err(|err| {
            OrnessError::Memory(format!("failed to begin message sync transaction: {err}"))
        })?;

        tx.execute(
            "DELETE FROM session_messages WHERE session_id = ?1",
            params![session_id],
        )
        .map_err(|err| OrnessError::Memory(format!("failed to clear session messages: {err}")))?;

        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO session_messages (
                        session_id, seq, role, content, thinking, tool_calls_json,
                        tool_call_id, name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(|err| {
                    OrnessError::Memory(format!("failed to prepare message insert: {err}"))
                })?;

            for (seq, msg) in messages.iter().enumerate() {
                let safe_content = self.redactor.redact(&msg.content);
                let safe_thinking = msg.thinking.as_deref().map(|t| self.redactor.redact(t));
                let safe_tool_calls_json = if msg.tool_calls.is_empty() {
                    None
                } else {
                    let raw = serde_json::to_string(&msg.tool_calls).map_err(|err| {
                        OrnessError::Memory(format!("failed to serialize tool calls: {err}"))
                    })?;
                    Some(self.redactor.redact(&raw))
                };
                let safe_name = msg.name.as_deref().map(|n| self.redactor.redact(n));

                stmt.execute(params![
                    session_id,
                    seq as i64,
                    msg.role.to_string(),
                    safe_content,
                    safe_thinking,
                    safe_tool_calls_json,
                    msg.tool_call_id,
                    safe_name,
                    now,
                ])
                .map_err(|err| {
                    OrnessError::Memory(format!("failed to insert session message: {err}"))
                })?;
            }
        }

        tx.commit().map_err(|err| {
            OrnessError::Memory(format!("failed to commit session messages: {err}"))
        })?;
        Ok(())
    }

    /// Saves a session header and its full redacted conversation messages in one call.
    pub fn save_session(&mut self, record: &SessionRecord, messages: &[ChatMessage]) -> Result<()> {
        self.upsert_session(record)?;
        self.replace_session_messages(&record.id, messages)
    }

    /// Loads a session by exact ID.
    pub fn load_session(&self, session_id: &str) -> Result<Option<LoadedSession>> {
        let record = self
            .conn
            .query_row(
                "SELECT id, workspace_root, model, profile_id, permission_mode, title,
                        turn_count, prompt_tokens, completion_tokens, created_at, updated_at
                 FROM sessions WHERE id = ?1",
                params![session_id],
                row_to_session_record,
            )
            .optional()
            .map_err(|err| OrnessError::Memory(format!("failed to load session: {err}")))?;

        let Some(record) = record else {
            return Ok(None);
        };

        let messages = self.load_session_messages(&record.id)?;
        Ok(Some(LoadedSession { record, messages }))
    }

    /// Resolves `"latest"`, an exact session ID, or a unique ID prefix (preferring `workspace_root`).
    pub fn resolve_session(
        &self,
        selector: &str,
        workspace_root: Option<&Path>,
    ) -> Result<Option<LoadedSession>> {
        let trimmed = selector.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("latest") {
            let latest = self.latest_session(workspace_root)?;
            return match latest {
                Some(rec) => self.load_session(&rec.id),
                None => Ok(None),
            };
        }

        if let Some(exact) = self.load_session(trimmed)? {
            return Ok(Some(exact));
        }

        let pattern = format!("{trimmed}%");
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM sessions WHERE id LIKE ?1 ORDER BY updated_at DESC LIMIT 3")
            .map_err(|err| OrnessError::Memory(format!("failed to query session prefix: {err}")))?;
        let matches: Vec<String> = stmt
            .query_map(params![pattern], |row| row.get(0))
            .map_err(|err| OrnessError::Memory(format!("failed to map session prefix: {err}")))?
            .filter_map(|r| r.ok())
            .collect();

        match matches.as_slice() {
            [] => Ok(None),
            [only] => self.load_session(only),
            many => Err(OrnessError::InvalidArgument(format!(
                "session prefix '{trimmed}' is ambiguous (matches: {})",
                many.join(", ")
            ))),
        }
    }

    /// Returns the most recently updated session (scoped to `workspace_root` when provided).
    pub fn latest_session(&self, workspace_root: Option<&Path>) -> Result<Option<SessionRecord>> {
        let sessions = self.list_sessions(workspace_root, 1)?;
        Ok(sessions.into_iter().next())
    }

    /// Lists up to `limit` sessions ordered newest-first, optionally filtered by `workspace_root`.
    pub fn list_sessions(
        &self,
        workspace_root: Option<&Path>,
        limit: usize,
    ) -> Result<Vec<SessionRecord>> {
        let limit_i64 = i64::try_from(limit.max(1)).unwrap_or(50);
        let mut out = Vec::new();
        if let Some(ws_path) = workspace_root {
            let ws = normalize_workspace_key(ws_path);
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, workspace_root, model, profile_id, permission_mode, title,
                            turn_count, prompt_tokens, completion_tokens, created_at, updated_at
                     FROM sessions
                     WHERE workspace_root = ?1
                     ORDER BY updated_at DESC
                     LIMIT ?2",
                )
                .map_err(|err| {
                    OrnessError::Memory(format!("failed to list workspace sessions: {err}"))
                })?;
            let rows = stmt
                .query_map(params![ws, limit_i64], row_to_session_record)
                .map_err(|err| {
                    OrnessError::Memory(format!("failed to query workspace sessions: {err}"))
                })?;
            for row in rows {
                out.push(row.map_err(|err| {
                    OrnessError::Memory(format!("failed to decode session row: {err}"))
                })?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, workspace_root, model, profile_id, permission_mode, title,
                            turn_count, prompt_tokens, completion_tokens, created_at, updated_at
                     FROM sessions
                     ORDER BY updated_at DESC
                     LIMIT ?1",
                )
                .map_err(|err| OrnessError::Memory(format!("failed to list sessions: {err}")))?;
            let rows = stmt
                .query_map(params![limit_i64], row_to_session_record)
                .map_err(|err| OrnessError::Memory(format!("failed to query sessions: {err}")))?;
            for row in rows {
                out.push(row.map_err(|err| {
                    OrnessError::Memory(format!("failed to decode session row: {err}"))
                })?);
            }
        }
        Ok(out)
    }

    /// Deletes a session and its cascading messages. Returns `true` if a row was deleted.
    pub fn delete_session(&self, session_id: &str) -> Result<bool> {
        let affected = self
            .conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
            .map_err(|err| OrnessError::Memory(format!("failed to delete session: {err}")))?;
        Ok(affected > 0)
    }

    /// Upserts a workspace-scoped project memory note after redacting any secrets.
    pub fn set_memory(
        &self,
        workspace_root: &Path,
        key: &str,
        value: &str,
        source: &str,
    ) -> Result<ProjectMemory> {
        let trimmed_key = key.trim();
        let trimmed_val = value.trim();
        if trimmed_key.is_empty() || trimmed_val.is_empty() {
            return Err(OrnessError::InvalidArgument(
                "memory key and value must be non-empty".to_string(),
            ));
        }

        let ws = normalize_workspace_key(workspace_root);
        let safe_key = truncate_line_chars(&self.redactor.redact(trimmed_key), 64);
        let safe_val = truncate_line_chars(&self.redactor.redact(trimmed_val), 512);
        let safe_source = truncate_line_chars(&self.redactor.redact(source.trim()), 32);
        let now = now_unix_secs();

        self.conn
            .execute(
                "INSERT INTO project_memories (workspace_root, key, value, source, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(workspace_root, key) DO UPDATE SET
                    value = excluded.value,
                    source = excluded.source,
                    updated_at = excluded.updated_at",
                params![ws, safe_key, safe_val, safe_source, now],
            )
            .map_err(|err| OrnessError::Memory(format!("failed to save project memory: {err}")))?;

        Ok(ProjectMemory {
            workspace_root: ws,
            key: safe_key,
            value: safe_val,
            source: safe_source,
            created_at: now,
            updated_at: now,
        })
    }

    /// Lists project memories for `workspace_root`, newest first.
    pub fn list_memories(&self, workspace_root: &Path, limit: usize) -> Result<Vec<ProjectMemory>> {
        let ws = normalize_workspace_key(workspace_root);
        let limit_i64 = i64::try_from(limit.max(1)).unwrap_or(50);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT workspace_root, key, value, source, created_at, updated_at
                 FROM project_memories
                 WHERE workspace_root = ?1
                 ORDER BY updated_at DESC, key ASC
                 LIMIT ?2",
            )
            .map_err(|err| OrnessError::Memory(format!("failed to list memories: {err}")))?;
        let rows = stmt
            .query_map(params![ws, limit_i64], |row| {
                Ok(ProjectMemory {
                    workspace_root: row.get(0)?,
                    key: row.get(1)?,
                    value: row.get(2)?,
                    source: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .map_err(|err| OrnessError::Memory(format!("failed to query memories: {err}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| {
                OrnessError::Memory(format!("failed to decode project memory: {err}"))
            })?);
        }
        Ok(out)
    }

    /// Removes a workspace-scoped project memory by `key`.
    pub fn delete_memory(&self, workspace_root: &Path, key: &str) -> Result<bool> {
        let ws = normalize_workspace_key(workspace_root);
        let affected = self
            .conn
            .execute(
                "DELETE FROM project_memories WHERE workspace_root = ?1 AND key = ?2",
                params![ws, key.trim()],
            )
            .map_err(|err| OrnessError::Memory(format!("failed to delete memory: {err}")))?;
        Ok(affected > 0)
    }

    /// Renders workspace project memories as a compact prompt block bounded by `max_tokens`.
    pub fn format_memories_for_prompt(
        &self,
        workspace_root: &Path,
        max_tokens: u32,
    ) -> Result<Option<String>> {
        if max_tokens == 0 {
            return Ok(None);
        }
        let memories = self.list_memories(workspace_root, 16)?;
        if memories.is_empty() {
            return Ok(None);
        }

        let mut lines = vec!["Project memory:".to_string()];
        for mem in memories {
            let line = format!("- {}: {}", mem.key, mem.value);
            let candidate = format!("{}\n{line}", lines.join("\n"));
            if estimate_tokens(&candidate) > max_tokens {
                break;
            }
            lines.push(line);
        }
        if lines.len() == 1 {
            return Ok(None);
        }
        Ok(Some(lines.join("\n")))
    }

    /// Checks database readability, schema version, and row counts for diagnostics.
    pub fn health_check(&self) -> Result<MemoryStoreHealth> {
        let schema_version: i32 = self
            .conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .map_err(|err| OrnessError::Memory(format!("SQLite health check failed: {err}")))?;
        let session_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM sessions;", [], |row| row.get(0))
            .map_err(|err| OrnessError::Memory(format!("SQLite session count failed: {err}")))?;
        let memory_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM project_memories;", [], |row| {
                row.get(0)
            })
            .map_err(|err| OrnessError::Memory(format!("SQLite memory count failed: {err}")))?;
        Ok(MemoryStoreHealth {
            path: self.path_label.clone(),
            schema_version,
            session_count: usize::try_from(session_count).unwrap_or(0),
            memory_count: usize::try_from(memory_count).unwrap_or(0),
        })
    }

    fn load_session_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT role, content, thinking, tool_calls_json, tool_call_id, name
                 FROM session_messages
                 WHERE session_id = ?1
                 ORDER BY seq ASC",
            )
            .map_err(|err| {
                OrnessError::Memory(format!("failed to prepare message query: {err}"))
            })?;

        let rows = stmt
            .query_map(params![session_id], |row| {
                let role_str: String = row.get(0)?;
                let content: String = row.get(1)?;
                let thinking: Option<String> = row.get(2)?;
                let tool_calls_json: Option<String> = row.get(3)?;
                let tool_call_id: Option<String> = row.get(4)?;
                let name: Option<String> = row.get(5)?;
                Ok((
                    role_str,
                    content,
                    thinking,
                    tool_calls_json,
                    tool_call_id,
                    name,
                ))
            })
            .map_err(|err| OrnessError::Memory(format!("failed to query messages: {err}")))?;

        let mut messages = Vec::new();
        for row in rows {
            let (role_str, content, thinking, tool_calls_json, tool_call_id, name) =
                row.map_err(|err| {
                    OrnessError::Memory(format!("failed to decode message row: {err}"))
                })?;
            let role = parse_role(&role_str);
            let tool_calls: Vec<ToolCall> = match tool_calls_json {
                Some(raw) if !raw.trim().is_empty() => {
                    serde_json::from_str(&raw).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            messages.push(ChatMessage {
                role,
                content,
                thinking,
                tool_calls,
                tool_call_id,
                name,
            });
        }
        Ok(messages)
    }
}

fn row_to_session_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    let mode_raw: String = row.get(4)?;
    let permission_mode = mode_raw
        .parse::<PermissionMode>()
        .unwrap_or(PermissionMode::Review);
    let turn_count: i64 = row.get(6)?;
    let prompt_tokens: i64 = row.get(7)?;
    let completion_tokens: i64 = row.get(8)?;
    Ok(SessionRecord {
        id: row.get(0)?,
        workspace_root: row.get(1)?,
        model: row.get(2)?,
        profile_id: row.get(3)?,
        permission_mode,
        title: row.get(5)?,
        turn_count: u32::try_from(turn_count).unwrap_or(0),
        prompt_tokens: u64::try_from(prompt_tokens).unwrap_or(0),
        completion_tokens: u64::try_from(completion_tokens).unwrap_or(0),
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn parse_role(raw: &str) -> Role {
    match raw.trim().to_ascii_lowercase().as_str() {
        "system" => Role::System,
        "assistant" => Role::Assistant,
        "tool" => Role::Tool,
        _ => Role::User,
    }
}

fn normalize_workspace_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

/// Returns current Unix timestamp in seconds.
pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
