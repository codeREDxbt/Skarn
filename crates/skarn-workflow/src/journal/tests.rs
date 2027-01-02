#[cfg(test)]
mod cases {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::super::*;

    struct TempWorkspace {
        root: PathBuf,
    }

    impl TempWorkspace {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "skarn-wf-journal-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            fs::create_dir_all(&root).expect("create the temp workspace");
            Self { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }

        fn run(&self, run_id: &str) -> RunId {
            RunId::from(run_id)
        }

        fn journal_file(&self, run_id: &str) -> PathBuf {
            journal_path(&self.root, &self.run(run_id))
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn sequence_numbers_are_monotonic() {
        let mut journal = Journal::new(RunId::from("run-1"));
        journal.push("run_started", serde_json::json!({ "name": "review" }));
        journal.push("phase", serde_json::json!({ "name": "plan" }));
        assert_eq!(journal.len(), 2);
        assert_eq!(journal.entries()[0].seq, 1);
        assert_eq!(journal.entries()[1].seq, 2);
        assert_eq!(journal.next_seq(), 3);
    }

    #[test]
    fn append_load_round_trips_every_event_kind() {
        let workspace = TempWorkspace::new();
        let run_id = "run-round-trip";
        let read = ReadRequest::files("read", ["src/main.rs"]);
        // Newlines, CRLF, quotes and non-ASCII must survive the JSONL round
        // trip exactly — resume replays these bytes to the script.
        let content = "line one\nline two\r\n\"quoted\" \u{00e9}\u{4e16}\u{754c}";

        let mut journal = Journal::open(workspace.path(), workspace.run(run_id)).expect("open");
        assert_eq!(journal.next_seq(), 1);
        let seq = journal
            .append(JournalEvent::RunStarted {
                script_hash: Some("sha:abc".to_owned()),
                max_cost_usd: 5.0,
            })
            .expect("append run start");
        assert_eq!(seq, 1);
        journal
            .append(JournalEvent::PhaseStarted {
                phase: "review".to_owned(),
            })
            .expect("append phase");
        journal
            .append(JournalEvent::StepStarted {
                step_id: "s1".to_owned(),
                phase: Some("review".to_owned()),
                label: Some("read main".to_owned()),
            })
            .expect("append step start");
        journal
            .append(JournalEvent::WorldRead {
                step_id: "s1".to_owned(),
                read: read.clone(),
                content: content.to_owned(),
            })
            .expect("append read");
        journal
            .append(JournalEvent::AskStarted {
                step_id: "a1".to_owned(),
                agent: "reviewer".to_owned(),
            })
            .expect("append ask start");
        journal
            .append(JournalEvent::AskFinished {
                step_id: "a1".to_owned(),
                agent: "reviewer".to_owned(),
                result: serde_json::json!({ "verdict": "ship", "count": 2 }),
                tokens: 120,
                cost_usd: 0.0125,
            })
            .expect("append ask finish");
        journal
            .append(JournalEvent::WorldRun {
                step_id: "g1".to_owned(),
                command: "cargo".to_owned(),
                args: vec!["test".to_owned()],
                outcome: RunOutcome {
                    exit_code: Some(1),
                    stdout: "ok".to_owned(),
                    stderr: "1 failed".to_owned(),
                    timed_out: false,
                    duration_ms: 4321,
                },
            })
            .expect("append gate");
        journal
            .append(JournalEvent::StepFinished {
                step_id: "s1".to_owned(),
                status: StepStatus::Ok,
                detail: None,
            })
            .expect("append step finish");
        journal
            .append(JournalEvent::RunFinished {
                status: RunStatus::Completed,
                detail: None,
                spent_usd: 0.0125,
            })
            .expect("append run finish");
        assert_eq!(journal.next_seq(), 10);
        assert_eq!(journal.entries().len(), 9);
        drop(journal);

        let loaded = Journal::load(workspace.path(), run_id).expect("load");
        assert!(loaded.corrupt.is_empty(), "{:?}", loaded.corrupt);
        assert_eq!(loaded.entries.len(), 9);
        assert_eq!(loaded.next_seq(), 10);
        assert_eq!(loaded.entries[0].seq, 1);
        assert_eq!(loaded.entries[8].seq, 9);

        let plan = loaded.resume_plan();
        assert!(plan.has_started());
        assert_eq!(plan.run_status(), Some(RunStatus::Completed));
        assert_eq!(plan.phases(), ["review".to_owned()]);
        assert!(plan.is_step_finished("s1"));
        assert!(plan.unfinished_steps().is_empty());
        assert_eq!(plan.world_read(&read), Some(content));
        assert_eq!(plan.world_run("g1").map(RunOutcome::success), Some(false));
        assert_eq!(plan.spent_usd(), 0.0125);
        assert_eq!(plan.tokens(), 120);
        let ask = plan.finished_ask("a1").expect("finished ask");
        assert_eq!(ask.agent, "reviewer");
        assert_eq!(ask.result["verdict"], "ship");
        assert_eq!(ask.tokens, 120);
    }

    #[test]
    fn resume_skips_finished_asks_and_redispatches_the_rest() {
        let workspace = TempWorkspace::new();
        let run_id = "run-resume";
        let mut journal = Journal::open(workspace.path(), workspace.run(run_id)).expect("open");
        // A finished ask and a finished read.
        journal
            .append(JournalEvent::StepStarted {
                step_id: "a1".to_owned(),
                phase: None,
                label: None,
            })
            .expect("append");
        journal
            .append(JournalEvent::AskStarted {
                step_id: "a1".to_owned(),
                agent: "reviewer".to_owned(),
            })
            .expect("append");
        journal
            .append(JournalEvent::AskFinished {
                step_id: "a1".to_owned(),
                agent: "reviewer".to_owned(),
                result: serde_json::json!({ "ok": true }),
                tokens: 10,
                cost_usd: 0.5,
            })
            .expect("append");
        journal
            .append(JournalEvent::StepFinished {
                step_id: "a1".to_owned(),
                status: StepStatus::Ok,
                detail: None,
            })
            .expect("append");
        // An ask that crashed mid-flight.
        journal
            .append(JournalEvent::AskStarted {
                step_id: "a2".to_owned(),
                agent: "fixer".to_owned(),
            })
            .expect("append");
        // A step that never finished (no ask involved).
        journal
            .append(JournalEvent::StepStarted {
                step_id: "g1".to_owned(),
                phase: Some("gate".to_owned()),
                label: None,
            })
            .expect("append");
        drop(journal);

        let loaded = Journal::load(workspace.path(), run_id).expect("load");
        let plan = loaded.resume_plan();
        assert!(!plan.is_run_finished());
        assert_eq!(plan.finished_ask("a1").map(|ask| ask.tokens), Some(10));
        assert!(plan.finished_ask("a2").is_none());
        assert_eq!(plan.unfinished_steps(), ["a2".to_owned(), "g1".to_owned()]);
        assert!(!plan.unfinished_steps().contains(&"a1".to_owned()));
        assert_eq!(plan.spent_usd(), 0.5);
        assert_eq!(plan.tokens(), 10);

        // A resumed run appends after the existing records, not over them.
        let mut resumed = Journal::open(workspace.path(), workspace.run(run_id)).expect("reopen");
        assert_eq!(resumed.next_seq(), 7);
        resumed
            .append(JournalEvent::AskFinished {
                step_id: "a2".to_owned(),
                agent: "fixer".to_owned(),
                result: serde_json::json!({ "ok": true }),
                tokens: 3,
                cost_usd: 0.25,
            })
            .expect("append");
        drop(resumed);

        let plan = Journal::load(workspace.path(), run_id)
            .expect("load")
            .resume_plan();
        assert_eq!(plan.finished_ask("a2").map(|ask| ask.tokens), Some(3));
        assert_eq!(plan.unfinished_steps(), ["g1".to_owned()]);
        assert_eq!(plan.spent_usd(), 0.75);
    }

    #[test]
    fn corrupted_line_is_reported_not_panicked() {
        let workspace = TempWorkspace::new();
        let run_id = "run-corrupt";
        let mut journal = Journal::open(workspace.path(), workspace.run(run_id)).expect("open");
        journal
            .append(JournalEvent::StepStarted {
                step_id: "s1".to_owned(),
                phase: None,
                label: None,
            })
            .expect("append");
        drop(journal);

        // A torn write: a partial record with no newline, an unknown kind, a
        // known kind with a bad payload, and an invalid-UTF-8 line.
        let path = workspace.journal_file(run_id);
        let mut bytes = fs::read(&path).expect("read journal");
        bytes.extend_from_slice(b"{\"seq\":2,\"kind\":\"ask_fin");
        bytes.push(b'\n');
        bytes.extend_from_slice(b"{\"seq\":3,\"kind\":\"step_started\",\"payload\":{}}\n");
        bytes.extend_from_slice(b"{\"seq\":4,\"kind\":\"not_a_kind\",\"payload\":{}}\n");
        bytes.extend_from_slice(b"\xff\xfe not json\n");
        fs::write(&path, bytes).expect("damage the journal");

        let loaded = Journal::load(workspace.path(), run_id).expect("load is not fatal");
        assert_eq!(loaded.entries.len(), 3);
        assert_eq!(loaded.corrupt.len(), 3);
        assert!(loaded.is_damaged());
        assert_eq!(loaded.corrupt[0].line, 2);
        assert!(loaded.corrupt[0].text.starts_with("{\"seq\":2"));
        // The malformed known-kind payload is line 3; the unknown kind is
        // skipped as forward-compatible, not reported.
        assert_eq!(loaded.corrupt[1].line, 3);
        assert!(loaded.corrupt[1].detail.contains("step_id"));
        assert_eq!(loaded.corrupt[2].line, 5);
        assert!(loaded.corrupt[2].text.contains("not json"));
        assert_eq!(loaded.next_seq(), 5);

        // Opening a damaged journal still works and appends after it.
        // That legacy policy applies only to a torn tail now. Interior damage
        // must fail closed instead of silently dropping a completed effect.
        assert!(matches!(
            Journal::open(workspace.path(), workspace.run(run_id)),
            Err(JournalError::Unsafe(_))
        ));
    }

    #[test]
    fn missing_journal_loads_empty() {
        let workspace = TempWorkspace::new();
        let loaded = Journal::load(workspace.path(), "never-ran").expect("load");
        assert!(loaded.is_empty());
        assert!(!loaded.is_damaged());
        assert_eq!(loaded.next_seq(), 1);
        let plan = loaded.resume_plan();
        assert!(!plan.has_started());
        assert!(plan.unfinished_steps().is_empty());
    }

    #[test]
    fn run_ids_cannot_escape_the_runs_directory() {
        let workspace = TempWorkspace::new();
        for bad in ["", "..", "../escape", "a/b", "a\\b", "run id", "."] {
            let error = Journal::open(workspace.path(), bad).expect_err("must reject");
            assert!(
                matches!(error, JournalError::InvalidRunId { .. }),
                "{bad:?}"
            );
        }
        assert!(Journal::open(workspace.path(), "7f2d4c1e-ok_id").is_ok());
    }

    #[test]
    fn open_gitignores_the_compat_dot_dir() {
        let workspace = TempWorkspace::new();
        let _journal = Journal::open(workspace.path(), "run-ignore").expect("open");
        let ignore = workspace.path().join(".skarn").join(".gitignore");
        assert_eq!(
            fs::read_to_string(ignore).expect("read .skarn/.gitignore"),
            "*\n"
        );
        assert!(!workspace.path().join(".selora").exists()); // skarn-v1-migration-compat
    }

    #[test]
    fn journal_paths_are_workspace_relative() {
        let workspace = Path::new("C:/project");
        let run = RunId::from("abc");
        assert_eq!(
            journal_path(workspace, &run),
            Path::new("C:/project/.skarn/workflow-runs/abc/journal.jsonl")
        );
        assert_eq!(
            run_dir(workspace, &run),
            Path::new("C:/project/.skarn/workflow-runs/abc")
        );
    }

    #[test]
    fn legacy_workflow_journal_remains_readable_without_mutation() {
        let workspace = TempWorkspace::new();
        let legacy_dir = workspace.path().join(LEGACY_JOURNAL_DIR).join("run-legacy");
        fs::create_dir_all(&legacy_dir).expect("mkdir legacy");
        let entry = JournalEntry {
            seq: 1,
            kind: "phase_started".to_owned(),
            payload: serde_json::json!({ "phase": "legacy-plan" }),
        };
        let legacy_file = legacy_dir.join(JOURNAL_FILE);
        fs::write(
            &legacy_file,
            format!("{}\n", serde_json::to_string(&entry).unwrap()),
        )
        .expect("write legacy journal");

        // Fresh write lands strictly in `.skarn/workflow-runs`.
        let mut fresh = Journal::open(workspace.path(), "run-fresh").expect("open fresh");
        fresh
            .append(JournalEvent::PhaseStarted {
                phase: "fresh-plan".to_owned(),
            })
            .expect("append fresh");
        drop(fresh);
        assert!(workspace.journal_file("run-fresh").is_file());
        assert!(!workspace
            .path()
            .join(LEGACY_JOURNAL_DIR)
            .join("run-fresh")
            .exists());

        // Legacy run loads read-only and stays intact on disk.
        let loaded = Journal::load(workspace.path(), "run-legacy").expect("load legacy");
        assert!(loaded.corrupt.is_empty());
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].payload["phase"], "legacy-plan");
        assert_eq!(loaded.path, fs::canonicalize(&legacy_file).expect("canon"));
        assert!(legacy_file.is_file());
        assert!(!workspace.journal_file("run-legacy").exists());
    }

    #[test]
    fn read_requests_are_structural_replay_keys() {
        let a = ReadRequest::git("diff", ["main", "src/lib.rs"]);
        let b = ReadRequest::git("diff", ["main", "src/lib.rs"]);
        let c = ReadRequest::git("diff", ["main", "src/lb.rs"]);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.family, ReadFamily::Git);
        assert_eq!(a.op, "diff");
        assert_eq!(a.args, ["main", "src/lib.rs"]);
    }

    #[test]
    fn raw_records_and_typed_events_share_the_file() {
        let workspace = TempWorkspace::new();
        let run_id = "run-raw";
        let mut journal = Journal::open(workspace.path(), workspace.run(run_id)).expect("open");
        journal
            .append_raw("phase", serde_json::json!({ "name": "plan" }))
            .expect("raw append");
        journal
            .append(JournalEvent::PhaseStarted {
                phase: "done".to_owned(),
            })
            .expect("typed append");
        drop(journal);

        let loaded = Journal::load(workspace.path(), run_id).expect("load");
        assert!(loaded.corrupt.is_empty());
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.entries[0].kind, "phase");
        assert_eq!(loaded.entries[0].payload["name"], "plan");
        assert_eq!(loaded.entries[1].kind, "phase_started");
        // An unknown (8a-only) kind does not disturb resume.
        let plan = loaded.resume_plan();
        assert_eq!(plan.phases(), ["done".to_owned()]);
    }

    #[test]
    fn only_one_line_per_record() {
        let workspace = TempWorkspace::new();
        let run_id = "run-lines";
        let mut journal = Journal::open(workspace.path(), workspace.run(run_id)).expect("open");
        journal
            .append(JournalEvent::PhaseStarted {
                phase: "one".to_owned(),
            })
            .expect("append");
        journal
            .append(JournalEvent::PhaseStarted {
                phase: "two".to_owned(),
            })
            .expect("append");
        drop(journal);
        let text = fs::read_to_string(workspace.journal_file(run_id)).expect("read");
        assert_eq!(text.lines().count(), 2, "{text:?}");
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn malformed_known_kind_entry_is_reported_and_skipped_by_resume_plan() {
        let workspace = TempWorkspace::new();
        let run_id = "run-bad-payload";
        let path = workspace.journal_file(run_id);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(
            &path,
            "{\"seq\":1,\"kind\":\"phase_started\",\"payload\":{}}\n",
        )
        .expect("write");
        let loaded = Journal::load(workspace.path(), workspace.run(run_id)).expect("load");
        assert!(loaded.is_damaged());
        assert_eq!(loaded.next_seq(), 2);
        assert!(loaded.resume_plan().phases().is_empty());
    }
}
