//! Git worktree isolation, session creation, reasoning effort, pinning, branch binding, and task list mutation for `SessionEngine`.

use super::*;

impl SessionEngine {
    pub(crate) fn worktree_manager(&self) -> skarn_git::WorktreeManager {
        let base = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        skarn_git::WorktreeManager::new(base.join("worktrees"))
    }

    /// Return the linked worktree path for `session_id` if it is isolated.
    #[cfg(test)]
    pub(crate) fn worktree_root_for_session(&self, session_id: &SessionId) -> Option<PathBuf> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = inner.sessions.get(session_id)?;
        if session.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
            session.worktree_path.clone()
        } else {
            None
        }
    }

    /// Return the linked worktree path for the active session if it is isolated.
    pub(crate) fn active_worktree_root(&self) -> Option<PathBuf> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sid = inner.active_session.as_ref()?;
        let session = inner.sessions.get(sid)?;
        if session.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
            session.worktree_path.clone()
        } else {
            None
        }
    }

    /// Canonical effective workspace root for a specific session: returns the
    /// session's linked worktree path when isolated, else the open workspace root.
    pub(crate) fn effective_workspace_root_for_session(
        &self,
        session_id: &SessionId,
    ) -> Option<PathBuf> {
        let session_root = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.sessions.get(session_id).and_then(|s| {
                if s.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
                    s.worktree_path.clone()
                } else {
                    None
                }
            })
        };
        if session_root.is_some() {
            return session_root;
        }
        self.workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Canonical effective workspace root for the active session.
    pub(crate) fn active_effective_workspace_root(&self) -> Option<PathBuf> {
        if let Some(wt) = self.active_worktree_root() {
            return Some(wt);
        }
        self.workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn create_session_with_isolation(
        &self,
        default_effort: Option<String>,
        isolation: skarn_protocol::WorkspaceIsolation,
        base_ref: Option<String>,
    ) -> Result<SessionId, ProtocolErrorDto> {
        if isolation == skarn_protocol::WorkspaceIsolation::Direct {
            return self.new_session_with_effort(default_effort);
        }
        let repo_root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(no_workspace)?;
        let store = self.store().ok_or_else(no_workspace)?;
        let session_id =
            SessionId::new(format!("sess-{}", Uuid::new_v4())).expect("uuid session id is valid");
        let manager = self.worktree_manager();
        let managed = manager
            .create_session_worktree(&repo_root, session_id.as_str(), base_ref.as_deref())
            .map_err(|err| ProtocolErrorDto {
                code: err.code().into(),
                message: err.to_string(),
                retryable: false,
                ..Default::default()
            })?;

        let title = DEFAULT_SESSION_TITLE.to_owned();
        let now = skarn_ai::now_millis();
        let active_model = self.active_model_id();
        let validated_effort =
            self.validate_initial_effort(active_model.as_deref(), default_effort.as_deref());
        let wt_path_str = skarn_fs::display_path(&managed.worktree_path);
        let base_repo_str = skarn_fs::display_path(&managed.repo_root);
        let create_res = (|| -> Result<skarn_ai::AgentSessionState, ProtocolErrorDto> {
            let mut state = store
                .create(
                    session_id.as_str(),
                    &title,
                    active_model.as_deref(),
                    skarn_ai::AgentSessionMode::Execute,
                )
                .map_err(|error| session_persistence_error(&error))?;
            state.branch_name = Some(managed.branch_name.clone());
            state.reasoning_effort = validated_effort.clone();
            state.workspace_isolation = skarn_ai::WorkspaceIsolation::Worktree;
            state.worktree_path = Some(wt_path_str.clone());
            state.worktree_branch = Some(managed.branch_name.clone());
            state.base_repo_root = Some(base_repo_str.clone());
            store
                .save_state(&state)
                .map_err(|error| session_persistence_error(&error))?;
            Ok(state)
        })();
        let state = match create_res {
            Ok(state) => state,
            Err(err) => {
                let _ = manager.remove_session_worktree(
                    &managed.repo_root,
                    &managed.worktree_path,
                    Some(&managed.branch_name),
                    true,
                );
                return Err(err);
            }
        };

        let mut session = ChatSession::new(title, now);
        session.mode = AgentModeDto::Review;
        session.model = state.model.clone();
        session.durable = true;
        session.branch_name = Some(managed.branch_name.clone());
        session.reasoning_effort = validated_effort;
        session.project_path = state.project_path;
        session.project_name = state.project_name;
        session.workspace_isolation = skarn_protocol::WorkspaceIsolation::Worktree;
        session.worktree_path = Some(managed.worktree_path);
        session.worktree_branch = Some(managed.branch_name);
        session.base_repo_root = Some(managed.repo_root);

        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for existing in inner.sessions.values_mut() {
            existing.auto_approve = false;
        }
        inner.activity_counter += 1;
        session.last_activity = inner.activity_counter;
        inner.sessions.insert(session_id.clone(), session);
        inner.active_session = Some(session_id.clone());
        Ok(session_id)
    }

    /// Safely clean up a session's managed Git worktree (refuses dirty
    /// worktrees with `dirty_worktree` unless `force == true`).
    pub(crate) fn cleanup_session_worktree(
        &self,
        session_id: &SessionId,
        force: bool,
    ) -> Result<(), ProtocolErrorDto> {
        let worktree_info = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get(session_id) {
                if session.active_request.is_some()
                    || inner
                        .active
                        .values()
                        .any(|request| request.session_id() == session_id)
                {
                    return Err(session_busy());
                }
                if session.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
                    session.worktree_path.clone().map(|wt_path| {
                        let base_repo = session
                            .base_repo_root
                            .clone()
                            .or_else(|| session.project_path.as_deref().map(PathBuf::from))
                            .or_else(|| {
                                self.workspace_root
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .clone()
                            });
                        (base_repo, wt_path, session.worktree_branch.clone())
                    })
                } else {
                    None
                }
            } else {
                drop(inner);
                let store = self.store();
                store
                    .and_then(|s| s.load_state(session_id.as_str()).ok().flatten())
                    .and_then(|state| {
                        if state.workspace_isolation == skarn_ai::WorkspaceIsolation::Worktree {
                            state.worktree_path.map(|wt| {
                                let base_repo = state
                                    .base_repo_root
                                    .or(state.project_path)
                                    .map(PathBuf::from);
                                (base_repo, PathBuf::from(wt), state.worktree_branch)
                            })
                        } else {
                            None
                        }
                    })
            }
        };

        let Some((Some(repo_root), wt_path, branch)) = worktree_info else {
            return Ok(());
        };
        let manager = self.worktree_manager();
        manager
            .remove_session_worktree(&repo_root, &wt_path, branch.as_deref(), force)
            .map_err(|err| ProtocolErrorDto {
                code: err.code().into(),
                message: err.to_string(),
                retryable: false,
                ..Default::default()
            })?;

        let mut needs_flush = false;
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.workspace_isolation = skarn_protocol::WorkspaceIsolation::Direct;
                session.worktree_path = None;
                session.worktree_branch = None;
                session.updated_at = skarn_ai::now_millis();
                needs_flush = session.durable;
            }
        }
        if needs_flush {
            self.flush_session(session_id);
        } else if let Some(store) = self.store() {
            if let Ok(Some(mut state)) = store.load_state(session_id.as_str()) {
                state.workspace_isolation = skarn_ai::WorkspaceIsolation::Direct;
                state.worktree_path = None;
                state.worktree_branch = None;
                let _ = store.save_state(&state);
            }
        }
        Ok(())
    }

    pub(crate) fn new_session_with_effort(
        &self,
        default_effort: Option<String>,
    ) -> Result<SessionId, ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let session_id =
            SessionId::new(format!("sess-{}", Uuid::new_v4())).expect("uuid session id is valid");
        let title = DEFAULT_SESSION_TITLE.to_owned();
        let now = skarn_ai::now_millis();
        let active_model = self.active_model_id();
        let branch_name = self.current_workspace_branch();
        let validated_effort =
            self.validate_initial_effort(active_model.as_deref(), default_effort.as_deref());
        let mut state = store
            .create(
                session_id.as_str(),
                &title,
                active_model.as_deref(),
                skarn_ai::AgentSessionMode::Execute,
            )
            .map_err(|error| session_persistence_error(&error))?;
        state.branch_name = branch_name.clone();
        state.reasoning_effort = validated_effort.clone();
        if state.branch_name.is_some() || state.reasoning_effort.is_some() {
            store
                .save_state(&state)
                .map_err(|error| session_persistence_error(&error))?;
        }
        let mut session = ChatSession::new(title, now);
        session.mode = AgentModeDto::Review;
        session.model = state.model.clone();
        session.durable = true;
        session.branch_name = branch_name;
        session.reasoning_effort = validated_effort;
        session.project_path = state.project_path;
        session.project_name = state.project_name;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for session in inner.sessions.values_mut() {
            session.auto_approve = false;
        }
        inner.activity_counter += 1;
        session.last_activity = inner.activity_counter;
        inner.sessions.insert(session_id.clone(), session);
        inner.active_session = Some(session_id.clone());
        Ok(session_id)
    }

    fn validate_initial_effort(
        &self,
        model_id: Option<&str>,
        raw_effort: Option<&str>,
    ) -> Option<String> {
        let raw = raw_effort?;
        let model = model_id.and_then(|id| {
            self.inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .models
                .iter()
                .find(|m| m.id == id || m.id.eq_ignore_ascii_case(id))
                .cloned()
        });
        match model {
            Some(m) => skarn_ai::resolve_effort_for_capability(Some(raw), &m.reasoning_capability),
            None => skarn_ai::normalize_reasoning_effort(raw),
        }
    }

    pub(crate) fn set_session_reasoning_effort(
        &self,
        session_id: &SessionId,
        effort: Option<String>,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let normalized = effort
            .as_deref()
            .and_then(skarn_ai::normalize_reasoning_effort);
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            let store = store.ok_or_else(no_workspace)?;
            let mut state = if let Some(session) = inner.sessions.get(session_id) {
                session_state(session_id, session)
            } else {
                store
                    .load_state(session_id.as_str())
                    .map_err(|e| session_persistence_error(&e))?
                    .ok_or_else(|| unknown_session(session_id))?
            };
            state.reasoning_effort = normalized.clone();
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.reasoning_effort = normalized;
        }
        Ok(())
    }

    pub(crate) fn set_session_pinned(
        &self,
        session_id: &SessionId,
        pinned: bool,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            let store = store.ok_or_else(no_workspace)?;
            let mut state = if let Some(session) = inner.sessions.get(session_id) {
                session_state(session_id, session)
            } else {
                store
                    .load_state(session_id.as_str())
                    .map_err(|e| session_persistence_error(&e))?
                    .ok_or_else(|| unknown_session(session_id))?
            };
            state.pinned = pinned;
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.pinned = pinned;
        }
        Ok(())
    }

    pub(crate) fn set_session_expected_branch(
        &self,
        session_id: &SessionId,
        branch_name: Option<String>,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let normalized = branch_name
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty());
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            let store = store.ok_or_else(no_workspace)?;
            let mut state = if let Some(session) = inner.sessions.get(session_id) {
                session_state(session_id, session)
            } else {
                store
                    .load_state(session_id.as_str())
                    .map_err(|e| session_persistence_error(&e))?
                    .ok_or_else(|| unknown_session(session_id))?
            };
            state.branch_name = normalized.clone();
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.branch_name = normalized;
        }
        Ok(())
    }

    pub(crate) fn toggle_session_task(
        &self,
        session_id: &SessionId,
        task_id: &str,
        status: TodoStatusDto,
    ) -> Result<TodosDto, ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let task_id = task_id.trim();
        if task_id.is_empty() {
            return Err(ProtocolErrorDto {
                code: "invalid_task".into(),
                message: "Task id cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !inner.sessions.contains_key(session_id) {
            let loaded = self.load_session_from_disk(session_id)?;
            inner.sessions.insert(session_id.clone(), loaded);
        }
        let session = inner
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| unknown_session(session_id))?;
        let now = skarn_ai::now_millis();
        let next_status = todo_status_from_dto(status);
        let updated_todos = {
            let mut plan = skarn_ai::plan::lock(&session.plan_store);
            let Some(item) = plan.todos.iter_mut().find(|item| item.id == task_id) else {
                return Err(ProtocolErrorDto {
                    code: "task_not_found".into(),
                    message: format!("Task '{task_id}' was not found in this session."),
                    retryable: false,
                    ..Default::default()
                });
            };
            item.status = next_status;
            item.updated_at = now;
            plan.todos.clone()
        };
        session.updated_at = now;
        let durable = session.durable;
        let state = durable.then(|| session_state(session_id, session));
        drop(inner);

        if let (true, Some(store), Some(state)) = (durable, store, state) {
            store
                .save_todos(session_id.as_str(), &updated_todos)
                .map_err(|e| session_persistence_error(&e))?;
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Ok(TodosDto {
            session_id: session_id.clone(),
            todos: updated_todos
                .iter()
                .map(|t| scrub_serializable(todo_dto(t), &keys))
                .collect(),
        })
    }

    pub(crate) fn mutate_session_tasks(
        &self,
        session_id: &SessionId,
        op: TaskMutationOp,
    ) -> Result<TodosDto, ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !inner.sessions.contains_key(session_id) {
            let loaded = self.load_session_from_disk(session_id)?;
            inner.sessions.insert(session_id.clone(), loaded);
        }
        let session = inner
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| unknown_session(session_id))?;
        let now = skarn_ai::now_millis();
        let updated_todos = {
            let mut plan = skarn_ai::plan::lock(&session.plan_store);
            match op {
                TaskMutationOp::Add { title, active_form } => {
                    let trimmed = title.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 500
                        || trimmed.chars().any(|c| c == '\n' || c == '\r' || c == '\0')
                    {
                        return Err(ProtocolErrorDto {
                            code: "invalid_task".into(),
                            message: "Task title must be a single non-empty line under 500 bytes."
                                .into(),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    if plan.todos.len() >= 64 {
                        return Err(ProtocolErrorDto {
                            code: "task_limit_reached".into(),
                            message: "Session task list is capped at 64 items.".into(),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    let clean_active = active_form.map(|af| af.trim().to_owned()).filter(|af| {
                        !af.is_empty()
                            && af.len() <= 500
                            && !af.chars().any(|c| c == '\n' || c == '\r' || c == '\0')
                    });
                    let mut next_num = plan.todos.len() + 1;
                    let id = loop {
                        let candidate = format!("todo-{next_num}");
                        if !plan.todos.iter().any(|t| t.id == candidate) {
                            break candidate;
                        }
                        next_num += 1;
                    };
                    plan.todos.push(skarn_ai::TodoItem {
                        id,
                        title: trimmed.to_owned(),
                        status: skarn_ai::TodoStatus::Pending,
                        active_form: clean_active,
                        updated_at: now,
                    });
                }
                TaskMutationOp::ClearCompleted => {
                    plan.todos
                        .retain(|item| item.status != skarn_ai::TodoStatus::Completed);
                }
                TaskMutationOp::ClearAll => {
                    plan.todos.clear();
                }
            }
            plan.todos.clone()
        };
        session.updated_at = now;
        let durable = session.durable;
        let state = durable.then(|| session_state(session_id, session));
        drop(inner);

        if let (true, Some(store), Some(state)) = (durable, store, state) {
            store
                .save_todos(session_id.as_str(), &updated_todos)
                .map_err(|e| session_persistence_error(&e))?;
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Ok(TodosDto {
            session_id: session_id.clone(),
            todos: updated_todos
                .iter()
                .map(|t| scrub_serializable(todo_dto(t), &keys))
                .collect(),
        })
    }
}
