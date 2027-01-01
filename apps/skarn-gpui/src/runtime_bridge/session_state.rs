use super::*;

impl RuntimeBridge {
    pub fn has_pending_composer_context(&self) -> bool {
        self.pending_composer_context.is_some()
    }

    pub fn active_session_title(&self) -> String {
        self.active_session()
            .map(|s| {
                let t = s.title.trim();
                if t.is_empty() {
                    "New Session".to_string()
                } else {
                    t.to_string()
                }
            })
            .unwrap_or_else(|| "Skarn".to_string())
    }

    pub fn is_active_turn_running(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.active_request_id.is_some()
                || s.launch_state.is_some()
                || matches!(
                    s.state.as_ref().map(|st| st.state),
                    Some(AgentPhase::Thinking | AgentPhase::RunningTool)
                )
        })
    }

    pub fn project_groups(&self) -> Vec<ProjectGroupView> {
        build_project_groups(
            &self.snapshot.sessions,
            &self.bootstrap.agent_sessions,
            self.bootstrap.active_project_path.as_deref().or(self
                .bootstrap
                .workspace
                .root
                .as_deref()),
            Some(self.bootstrap.workspace.display_name.as_str()),
            &self.unread_sessions,
            now_unix_ms(),
        )
    }

    pub fn filtered_project_groups(&self) -> Vec<ProjectGroupView> {
        filter_project_groups(self.project_groups(), &self.sidebar_search)
    }

    pub fn theme(&self) -> StudioTheme {
        self.theme_variant.palette()
    }

    pub fn api_key_status(&self) -> ApiKeyStatusDto {
        self.cached_api_key_status.clone()
    }

    /// Returns `true` when the active execution plane is a non-native external
    /// coding plane (`Antigravity`, `Claude Agent`, `Codex`, `Gemini CLI`) that
    /// is installed and ready (not `AuthRequired` or `NotInstalled`).
    pub fn has_active_external_plane_ready(&self) -> bool {
        let plane = self.active_session_plane();
        !plane.id.is_native_skarn() && self.merged_plane(&plane.id).is_some_and(|m| m.is_ready())
    }

    pub fn has_configured_provider(&self) -> bool {
        self.has_active_external_plane_ready()
            || self.cached_api_key_status.connected
            || self.cached_api_key_status.has_key
            || !self.bootstrap.models.is_empty()
            || !self.bootstrap.discovered_models.is_empty()
    }

    pub fn available_skills(&self) -> Vec<SkillSourceDto> {
        self.bootstrap.available_skills.clone()
    }

    pub fn search_mentions(&self, query: &str, limit: Option<u32>) -> Vec<MentionCandidateDto> {
        let env = self.envelope(
            FrontendCommand::SearchMentions {
                query: query.to_string(),
                limit,
            },
            self.active_session_id.clone(),
        );
        match self.runtime.dispatch_result(env) {
            Ok(CommandResultDto::Mentions(res)) => res.items,
            _ => Vec::new(),
        }
    }

    pub fn available_models(&self) -> Vec<ModelDto> {
        if !self.bootstrap.models.is_empty() {
            self.bootstrap.models.clone()
        } else {
            self.bootstrap.discovered_models.clone()
        }
    }

    pub fn active_provider_id(&self) -> Option<String> {
        self.bootstrap
            .active_provider_id
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
    }

    /// Infer the canonical BYOK provider id from the connected gateway base URL
    /// (extending `skarn_ai::infer_provider_id` with NVIDIA NIM & Google Gemini).
    pub fn inferred_gateway_provider_id(&self) -> String {
        let raw_base_url = self.cached_api_key_status.base_url.as_str();
        let base_url = raw_base_url.to_ascii_lowercase();
        if base_url.contains("integrate.api.nvidia.com") || base_url.contains("nvidia.com") {
            return "nvidia".to_string();
        }
        if base_url.contains("generativelanguage.googleapis.com") {
            return "google".to_string();
        }
        if base_url.contains("openrouter.ai") {
            return "openrouter".to_string();
        }
        if base_url.contains("api.groq.com") {
            return "groq".to_string();
        }
        if base_url.contains("api.x.ai") {
            return "xai".to_string();
        }
        if base_url.contains("api.cohere.") {
            return "cohere".to_string();
        }
        if base_url.contains("api.perplexity.ai") {
            return "perplexity".to_string();
        }
        if base_url.contains("api.mistral.ai") {
            return "mistral".to_string();
        }
        if let Some(pid) = self.active_provider_id() {
            if pid != "custom" {
                return pid;
            }
        }
        skarn_ai::infer_provider_id(raw_base_url).to_string()
    }

    pub(super) fn models_slice(&self) -> &[ModelDto] {
        if !self.bootstrap.models.is_empty() {
            &self.bootstrap.models
        } else {
            &self.bootstrap.discovered_models
        }
    }

    pub fn active_model_ref(&self) -> Option<&ModelDto> {
        if !self.active_session_plane().id.is_native_skarn() {
            return None;
        }
        let id = self.effective_model_id()?;
        self.models_slice().iter().find(|m| m.id == id)
    }

    pub fn active_model(&self) -> Option<ModelDto> {
        self.active_model_ref().cloned()
    }

    /// True when the active model supports multimodal image inputs.
    /// Honors explicit provider metadata (`ModelDto::supports_vision`) when
    /// available and falls back to `skarn_ai::reasoning::infer_vision_support`.
    pub fn active_model_supports_vision(&self) -> bool {
        if let Some(model) = self.active_model_ref() {
            return model.supports_vision || skarn_ai::reasoning::infer_vision_support(&model.id);
        }
        self.effective_model_id()
            .is_some_and(|id| skarn_ai::reasoning::infer_vision_support(&id))
    }
}
