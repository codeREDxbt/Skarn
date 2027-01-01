//! On-disk durable session store CRUD, legacy tombstones, and attachment storage.

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use skarn_core::SkarnError;

use super::clock::now_millis;
use super::store_io::{
    append_line, atomic_write, scan_transcript, scrub_json_value, scrub_parked_card, scrub_text,
    validate_safe_id, validate_session_id,
};
use super::types::{
    default_native_plane_id, AgentSessionMode, AgentSessionState, AgentSessionSummary,
    CompactionCursor, LoadedAgentSession, ParkSummary, ParkedCard, PlanState, TodoItem,
    TranscriptEntry, TranscriptImageAttachment, TranscriptLoad, WorkspaceIsolation,
};
use super::{
    AGENT_SESSIONS_DIR, LEGACY_AGENT_SESSIONS_DIR, SESSION_SCHEMA, STATE_FILE, TODOS_FILE,
    TRANSCRIPT_FILE,
};

/// Non-destructive tombstone file inside `.skarn/agent-sessions` recording
/// deleted legacy session IDs so the read-only legacy fallback stays intact
/// without resurrecting deleted threads on resync or restart.
const DELETED_LEGACY_FILE: &str = ".deleted-legacy.json";

fn store_project_basename(path: &Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let rendered = path.to_string_lossy();
    let trimmed = rendered.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        rendered.into_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The durable store rooted at one workspace or scratch directory.
#[derive(Clone)]
pub struct AgentSessionStore {
    root: PathBuf,
    /// Optional legacy `.selora/agent-sessions` root for non-destructive reads. // skarn-v1-migration-compat
    legacy_root: Option<PathBuf>,
    redaction_keys: Vec<String>,
    project_path: Option<String>,
    project_name: Option<String>,
}

impl std::fmt::Debug for AgentSessionStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentSessionStore")
            .field("root", &self.root)
            .field("project_path", &self.project_path)
            .finish_non_exhaustive()
    }
}

impl AgentSessionStore {
    /// A store writing to `<workspace_root>/.skarn/agent-sessions`, with
    /// non-destructive read fallback to `<workspace_root>/.selora/agent-sessions`. // skarn-v1-migration-compat
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        let ws = workspace_root.as_ref();
        let project_path = Some(ws.to_string_lossy().into_owned());
        let project_name = Some(store_project_basename(ws));
        Self {
            root: ws.join(AGENT_SESSIONS_DIR),
            legacy_root: Some(ws.join(LEGACY_AGENT_SESSIONS_DIR)),
            redaction_keys: Vec::new(),
            project_path,
            project_name,
        }
    }

    /// A store rooted directly at `store_root` (e.g. `<app_data_dir>/scratch-sessions`)
    /// with `project_path = None` (`No Project / Scratch` mode).
    pub fn from_store_root(store_root: impl AsRef<Path>) -> Self {
        Self {
            root: store_root.as_ref().to_path_buf(),
            legacy_root: None,
            redaction_keys: Vec::new(),
            project_path: None,
            project_name: None,
        }
    }

    pub fn with_project_metadata(
        mut self,
        project_path: Option<String>,
        project_name: Option<String>,
    ) -> Self {
        self.project_path = project_path;
        self.project_name = project_name;
        self
    }

    pub fn project_path(&self) -> Option<&str> {
        self.project_path.as_deref()
    }

    pub fn project_name(&self) -> Option<&str> {
        self.project_name.as_deref()
    }

    /// Scrub this key from every string the store writes. The key is never a
    /// persisted field; this is defence in depth.
    pub fn with_redaction_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.is_empty() && !self.redaction_keys.contains(&key) {
            self.redaction_keys.push(key);
        }
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/{session_id}` after validating the id cannot escape the root.
    pub fn session_dir(&self, session_id: &str) -> Result<PathBuf, SkarnError> {
        validate_session_id(session_id)?;
        Ok(self.root.join(session_id))
    }

    /// Path to `<root>/.deleted-legacy.json` when this store has a legacy fallback.
    fn deleted_legacy_path(&self) -> Option<PathBuf> {
        self.legacy_root
            .as_ref()
            .map(|_| self.root.join(DELETED_LEGACY_FILE))
    }

    fn load_deleted_legacy(&self) -> HashSet<String> {
        let Some(path) = self.deleted_legacy_path() else {
            return HashSet::new();
        };
        let Ok(text) = fs::read_to_string(path) else {
            return HashSet::new();
        };
        serde_json::from_str::<Vec<String>>(&text)
            .map(|ids| ids.into_iter().collect())
            .unwrap_or_default()
    }

    fn save_deleted_legacy(&self, ids: &HashSet<String>) -> Result<(), SkarnError> {
        let Some(path) = self.deleted_legacy_path() else {
            return Ok(());
        };
        fs::create_dir_all(&self.root)?;
        let mut sorted: Vec<&String> = ids.iter().collect();
        sorted.sort();
        let json = serde_json::to_string_pretty(&sorted)
            .map_err(|error| SkarnError::Config(format!("deleted legacy tombstones: {error}")))?;
        atomic_write(&path, json.as_bytes())
    }

    fn record_deleted_legacy(&self, session_id: &str) -> Result<(), SkarnError> {
        let mut ids = self.load_deleted_legacy();
        if ids.insert(session_id.to_owned()) {
            self.save_deleted_legacy(&ids)?;
        }
        Ok(())
    }

    fn clear_deleted_legacy(&self, session_id: &str) -> Result<(), SkarnError> {
        let Some(path) = self.deleted_legacy_path() else {
            return Ok(());
        };
        if !path.is_file() {
            return Ok(());
        }
        let mut ids = self.load_deleted_legacy();
        if ids.remove(session_id) {
            self.save_deleted_legacy(&ids)?;
        }
        Ok(())
    }

    /// Resolve the session directory for reads: primary `.skarn/agent-sessions`
    /// wins, falling back non-destructively to legacy `.selora/agent-sessions` // skarn-v1-migration-compat
    /// when the primary store has no `state.json` for `session_id` and the id
    /// has not been tombstoned by [`Self::delete`].
    fn read_session_dir(&self, session_id: &str) -> Result<PathBuf, SkarnError> {
        let primary = self.session_dir(session_id)?;
        if primary.join(STATE_FILE).is_file() {
            return Ok(primary);
        }
        if let Some(legacy_root) = &self.legacy_root {
            if !self.load_deleted_legacy().contains(session_id) {
                let legacy = legacy_root.join(session_id);
                if legacy.join(STATE_FILE).is_file() {
                    return Ok(legacy);
                }
            }
        }
        Ok(primary)
    }

    pub fn exists(&self, session_id: &str) -> bool {
        self.read_session_dir(session_id)
            .map(|dir| dir.join(STATE_FILE).is_file())
            .unwrap_or(false)
    }

    /// Create a new session directory and state. The transcript starts empty.
    pub fn create(
        &self,
        session_id: &str,
        title: &str,
        model: Option<&str>,
        mode: AgentSessionMode,
    ) -> Result<AgentSessionState, SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let now = now_millis();
        let state = AgentSessionState {
            schema: SESSION_SCHEMA,
            session_id: session_id.to_owned(),
            title: scrub_text(&self.redaction_keys, title),
            created_at: now,
            updated_at: now,
            model: model.map(|model| scrub_text(&self.redaction_keys, model)),
            mode,
            plan: PlanState::default(),
            parks: Vec::new(),
            compaction: CompactionCursor::default(),
            reasoning_effort: None,
            pinned: false,
            branch_name: None,
            last_error: None,
            project_path: self.project_path.clone(),
            project_name: self.project_name.clone(),
            handoff_events: Vec::new(),
            latest_usage: None,
            title_is_custom: false,
            plane_id: default_native_plane_id(),
            workspace_isolation: WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
        };
        self.save_state(&state)?;
        self.save_todos(session_id, &[])?;
        // Materialize the transcript so a resume picker can see the session
        // even before its first record.
        let transcript = dir.join(TRANSCRIPT_FILE);
        if !transcript.exists() {
            let file = File::create(&transcript)?;
            file.sync_all()?;
        }
        self.clear_deleted_legacy(session_id)?;
        Ok(state)
    }

    /// Remove a session directory and its transcript. Missing directories are
    /// a no-op so a stale tab can still close. When `session_id` exists in the
    /// read-only legacy fallback root, record a tombstone in `.skarn` so the
    /// legacy files stay untouched while the session never resurrects on
    /// resync or restart.
    pub fn delete(&self, session_id: &str) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        if let Some(legacy_root) = &self.legacy_root {
            if legacy_root.join(session_id).join(STATE_FILE).is_file() {
                self.record_deleted_legacy(session_id)?;
            }
        }
        Ok(())
    }

    pub fn load_state(&self, session_id: &str) -> Result<Option<AgentSessionState>, SkarnError> {
        let dir = self.read_session_dir(session_id)?;
        let path = dir.join(STATE_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path)?;
        let mut state: AgentSessionState = serde_json::from_str(&text).map_err(|error| {
            SkarnError::Config(format!("failed to read agent session state: {error}"))
        })?;
        if state.schema != SESSION_SCHEMA {
            return Err(SkarnError::Config(format!(
                "agent session schema {} is not supported",
                state.schema
            )));
        }
        if state.project_path.is_none() {
            state.project_path = self.project_path.clone();
        }
        if state.project_name.is_none() {
            state.project_name = self.project_name.clone();
        }
        Ok(Some(state))
    }

    pub fn save_state(&self, state: &AgentSessionState) -> Result<(), SkarnError> {
        let dir = self.session_dir(&state.session_id)?;
        fs::create_dir_all(&dir)?;
        let value = serde_json::to_value(state)
            .map_err(|error| SkarnError::Config(format!("session state: {error}")))?;
        let value = scrub_json_value(&self.redaction_keys, value);
        let json = serde_json::to_string_pretty(&value)
            .map_err(|error| SkarnError::Config(format!("session state: {error}")))?;
        atomic_write(&dir.join(STATE_FILE), json.as_bytes())
    }

    pub fn load_todos(&self, session_id: &str) -> Result<Vec<TodoItem>, SkarnError> {
        let dir = self.read_session_dir(session_id)?;
        let path = dir.join(TODOS_FILE);
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&path)?;
        let todos: Vec<TodoItem> = serde_json::from_str(&text).map_err(|error| {
            SkarnError::Config(format!("failed to read agent session todos: {error}"))
        })?;
        Ok(todos)
    }

    pub fn save_todos(&self, session_id: &str, todos: &[TodoItem]) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let value = serde_json::to_value(todos)
            .map_err(|error| SkarnError::Config(format!("session todos: {error}")))?;
        let value = scrub_json_value(&self.redaction_keys, value);
        let json = serde_json::to_string_pretty(&value)
            .map_err(|error| SkarnError::Config(format!("session todos: {error}")))?;
        atomic_write(&dir.join(TODOS_FILE), json.as_bytes())
    }

    /// Read the transcript, recovering a torn/corrupt tail.
    pub fn load_transcript(&self, session_id: &str) -> Result<TranscriptLoad, SkarnError> {
        let dir = self.read_session_dir(session_id)?;
        let path = dir.join(TRANSCRIPT_FILE);
        if !path.is_file() {
            return Ok(TranscriptLoad {
                entries: Vec::new(),
                valid_bytes: 0,
                recovered_tail: false,
            });
        }
        let bytes = fs::read(&path)?;
        Ok(scan_transcript(&bytes))
    }

    /// Append one record atomically and fsync it. A damaged tail is truncated
    /// to the last valid record first (recovery is not a rewrite of history).
    pub fn append(&self, session_id: &str, entry: &TranscriptEntry) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let path = dir.join(TRANSCRIPT_FILE);
        let value = serde_json::to_value(entry)
            .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
        let value = scrub_json_value(&self.redaction_keys, value);
        let line = serde_json::to_string(&value)
            .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
        append_line(&path, line.as_bytes())
    }

    /// Atomically replace the transcript (retry truncation). Each record is
    /// written once to a temp file, fsynced, then renamed over the old file.
    pub fn rewrite_transcript(
        &self,
        session_id: &str,
        entries: &[TranscriptEntry],
    ) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let mut body = Vec::new();
        for entry in entries {
            let value = serde_json::to_value(entry)
                .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
            let value = scrub_json_value(&self.redaction_keys, value);
            let line = serde_json::to_string(&value)
                .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
            body.extend_from_slice(line.as_bytes());
            body.push(b'\n');
        }
        atomic_write(&dir.join(TRANSCRIPT_FILE), &body)
    }

    /// Persist one validated image attachment payload under `<session_dir>/attachments/<id>.b64`.
    #[allow(clippy::too_many_arguments)]
    pub fn save_image_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        mime_type: &str,
        raw_base64_or_data_url: &str,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<(), SkarnError> {
        validate_safe_id("attachment", attachment_id)?;
        let validated = crate::types::validate_image_attachment(
            mime_type,
            raw_base64_or_data_url,
            name,
            width,
            height,
        )
        .map_err(SkarnError::Config)?;
        let dir = self.session_dir(session_id)?.join("attachments");
        fs::create_dir_all(&dir)?;
        atomic_write(
            &dir.join(format!("{attachment_id}.b64")),
            validated.data_base64.as_bytes(),
        )
    }

    /// Load and re-validate one persisted image attachment as a `data:` URL.
    pub fn load_image_attachment(
        &self,
        session_id: &str,
        meta: &TranscriptImageAttachment,
    ) -> Option<String> {
        validate_safe_id("attachment", &meta.id).ok()?;
        let path = self
            .read_session_dir(session_id)
            .ok()?
            .join("attachments")
            .join(format!("{}.b64", meta.id));
        if !path.is_file() {
            return None;
        }
        let len = fs::metadata(&path).ok()?.len();
        if len == 0 || len > (crate::types::MAX_IMAGE_BYTES as u64) * 2 {
            return None;
        }
        let raw = fs::read_to_string(&path).ok()?;
        let validated = crate::types::validate_image_attachment(
            &meta.mime_type,
            &raw,
            meta.name.clone(),
            meta.width,
            meta.height,
        )
        .ok()?;
        Some(validated.to_data_url())
    }

    /// Remove a previously persisted image attachment file (best-effort cleanup
    /// when a pending composer attachment is removed before sending).
    pub fn remove_image_attachment(&self, session_id: &str, attachment_id: &str) {
        if validate_safe_id("attachment", attachment_id).is_err() {
            return;
        }
        if let Ok(dir) = self.session_dir(session_id) {
            let path = dir.join("attachments").join(format!("{attachment_id}.b64"));
            let _ = fs::remove_file(path);
        }
    }

    /// Load one session, or `None` when it does not exist.
    pub fn load(&self, session_id: &str) -> Result<Option<LoadedAgentSession>, SkarnError> {
        let Some(mut state) = self.load_state(session_id)? else {
            return Ok(None);
        };
        // The id on disk may not disagree with the directory (a copied store).
        state.session_id = session_id.to_owned();
        let todos = self.load_todos(session_id)?;
        let transcript = self.load_transcript(session_id)?;
        Ok(Some(LoadedAgentSession {
            state,
            todos,
            transcript,
        }))
    }

    /// The resume picker's list, newest first. Unreadable sessions are skipped
    /// (a corrupt directory must not hide the rest). Reads `.skarn/agent-sessions`
    /// first and includes legacy `.selora/agent-sessions` entries read-only // skarn-v1-migration-compat
    /// when no session with the same id exists in the primary store.
    pub fn list(&self) -> Result<Vec<AgentSessionSummary>, SkarnError> {
        let mut summaries = Vec::new();
        let mut seen = HashSet::new();
        let tombstones = self.load_deleted_legacy();
        let mut roots = vec![(self.root.as_path(), false)];
        if let Some(legacy_root) = &self.legacy_root {
            roots.push((legacy_root.as_path(), true));
        }
        for (dir, is_legacy) in roots {
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => continue,
                };
                if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    continue;
                }
                let Some(session_id) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if is_legacy && tombstones.contains(&session_id) {
                    continue;
                }
                if !seen.insert(session_id.clone()) {
                    continue;
                }
                let Ok(Some(state)) = self.load_state(&session_id) else {
                    continue;
                };
                let transcript = self.load_transcript(&session_id).unwrap_or(TranscriptLoad {
                    entries: Vec::new(),
                    valid_bytes: 0,
                    recovered_tail: true,
                });
                summaries.push(AgentSessionSummary {
                    session_id,
                    title: state.title,
                    created_at: (state.created_at != 0).then_some(state.created_at),
                    updated_at: state.updated_at,
                    model: state.model,
                    mode: state.mode,
                    pending: state.parks.first().map(|park| ParkSummary {
                        kind: park.kind().to_owned(),
                        summary: park.summary(),
                    }),
                    compacted: state.compaction.is_compacted(),
                    message_count: transcript.entries.len(),
                    branch_name: state.branch_name,
                    pinned: state.pinned,
                    reasoning_effort: state.reasoning_effort,
                    project_path: state.project_path,
                    project_name: state.project_name,
                    title_is_custom: state.title_is_custom,
                    plane_id: state.plane_id,
                    workspace_isolation: state.workspace_isolation,
                    worktree_path: state.worktree_path,
                    worktree_branch: state.worktree_branch,
                    base_repo_root: state.base_repo_root,
                });
            }
        }
        summaries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        Ok(summaries)
    }

    /// Replace the session's open parks.
    pub fn set_parks(
        &self,
        state: &mut AgentSessionState,
        parks: Vec<ParkedCard>,
    ) -> Result<(), SkarnError> {
        state.parks = parks
            .into_iter()
            .map(|park| scrub_parked_card(&self.redaction_keys, park))
            .collect();
        self.save_state(state)
    }

    /// Record a successful compaction. The transcript is untouched.
    pub fn record_compaction(
        &self,
        state: &mut AgentSessionState,
        cursor: CompactionCursor,
    ) -> Result<(), SkarnError> {
        state.compaction = cursor;
        state.updated_at = now_millis();
        self.save_state(state)
    }
}
