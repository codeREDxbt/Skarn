//! Durable append writer and strict tail-repair journal loader.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::RunId;

use super::paths::{
    check_file, checked_run_dir, ensure_skarn_gitignored, validate_run_id, JOURNAL_FILE,
};
use super::resume::{parse_journal, LoadedJournal};
use super::{event_to_entry, Journal, JournalEntry, JournalEvent};

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Errors from opening, appending to, or loading a journal.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    /// An untrusted path or damaged interior record cannot be resumed safely.
    #[error("unsafe workflow journal: {0}")]
    Unsafe(String),
    /// The run id would escape the runs directory or is not a safe name.
    #[error("invalid workflow run id {run_id:?}: expected 1-128 of [A-Za-z0-9_-]")]
    InvalidRunId {
        /// The rejected id.
        run_id: String,
    },
    /// The run directory could not be created.
    #[error("cannot create the workflow run directory {path}: {source}")]
    CreateDir {
        /// The directory in question.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// The journal file could not be opened for append.
    #[error("cannot open the workflow journal {path}: {source}")]
    Open {
        /// The file in question.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// A single append did not reach the file.
    #[error("cannot write the workflow journal {path}: {source}")]
    Append {
        /// The file in question.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// The journal could not be read for load/resume.
    #[error("cannot read the workflow journal {path}: {source}")]
    Read {
        /// The file in question.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// The record could not be serialized (never a user-facing condition;
    /// surfaced rather than swallowed).
    #[error("cannot serialize a workflow journal entry: {source}")]
    Serialize {
        /// The serializer error.
        #[from]
        source: serde_json::Error,
    },
    /// A journal event did not serialize to the expected `kind` + fields
    /// object. A programming error in an event definition, surfaced loudly.
    #[error("a workflow journal event did not serialize to a JSON object with a kind")]
    NotAnObject,
}

/// A journal loaded under the strict resume proof rule.
///
/// Unlike [`Journal::load`], which reports damage and keeps the surviving
/// prefix, [`load_verified`] accepts only a torn *last* line: the write a
/// crash interrupted. Any other damaged line makes the run state unprovable,
/// so resume refuses instead of silently dropping a journaled effect.
#[derive(Debug)]
pub(crate) struct VerifiedJournal {
    /// Valid records in file order, plus any damage proven to be a torn tail.
    pub(crate) loaded: LoadedJournal,
    /// The raw file bytes the load was derived from.
    pub(crate) bytes: Vec<u8>,
    /// Byte offset just past the last complete line.
    pub(crate) prefix: usize,
    /// The trailing bytes after `prefix` are an interrupted record.
    pub(crate) tail_is_torn: bool,
}

/// Load a run's journal and prove that any damage is only a torn tail.
///
/// This is the resume rule: a crash may leave one partial final line, which
/// the writer repairs; a damaged interior record could hide a completed
/// effect, so it is a typed [`JournalError::Unsafe`] instead.
///
/// # Errors
/// Invalid run id, an untrusted path, an IO failure, or interior damage.
const MAX_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn load_verified(
    workspace: &Path,
    run_id: &RunId,
) -> Result<VerifiedJournal, JournalError> {
    validate_run_id(run_id.as_str())?;
    let dir = checked_run_dir(workspace, run_id, false)?;
    let path = dir.join(JOURNAL_FILE);
    check_file(&path)?;
    let bytes = match fs::File::open(&path) {
        Ok(file) => {
            let mut buf = Vec::new();
            file.take(MAX_JOURNAL_BYTES.saturating_add(1))
                .read_to_end(&mut buf)
                .map_err(|source| JournalError::Read {
                    path: path.clone(),
                    source,
                })?;
            if buf.len() as u64 > MAX_JOURNAL_BYTES {
                return Err(JournalError::Unsafe(format!(
                    "journal exceeds {MAX_JOURNAL_BYTES}-byte cap"
                )));
            }
            buf
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(JournalError::Read { path, source }),
    };
    let loaded = parse_journal(&path, &bytes);
    let prefix = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let tail_is_torn =
        prefix < bytes.len() && serde_json::from_slice::<JournalEntry>(&bytes[prefix..]).is_err();
    let interior_lines = bytes[..prefix].split(|b| *b == b'\n').count() - 1;
    if loaded
        .corrupt
        .iter()
        .any(|line| line.line <= interior_lines || !tail_is_torn)
    {
        return Err(JournalError::Unsafe("damaged interior record".into()));
    }
    Ok(VerifiedJournal {
        loaded,
        bytes,
        prefix,
        tail_is_torn,
    })
}

/// The durable append handle for one run's journal.
///
/// Opening an existing journal continues its sequence, so a resumed run
/// appends to the same file. Every [`JournalWriter::append`] writes exactly
/// one line with one `write_all`, then flushes and `sync_data`s it: a crash
/// either has the whole record or a torn tail that [`Journal::load`] reports.
#[derive(Debug)]
pub struct JournalWriter {
    path: PathBuf,
    file: File,
    journal: Journal,
    next_seq: u64,
    poisoned: bool,
}

impl JournalWriter {
    /// Open (creating if needed) a run's journal for append.
    ///
    /// # Errors
    /// See [`Journal::open`].
    pub fn open(
        workspace: impl AsRef<Path>,
        run_id: impl Into<RunId>,
    ) -> Result<Self, JournalError> {
        let run_id = run_id.into();
        validate_run_id(run_id.as_str())?;
        let workspace = workspace.as_ref();
        let dir = checked_run_dir(workspace, &run_id, true)?;
        ensure_skarn_gitignored(workspace);

        let path = dir.join(JOURNAL_FILE);
        let existed = fs::symlink_metadata(&path).is_ok();
        let verified = load_verified(workspace, &run_id)?;
        let bytes = verified.bytes;
        let prefix = verified.prefix;
        let tail_is_torn = verified.tail_is_torn;
        let next_seq = verified.loaded.next_seq();
        let entries = verified.loaded.entries;
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(&path).map_err(|source| JournalError::Open {
            path: path.clone(),
            source,
        })?;
        if !existed {
            #[cfg(unix)]
            {
                let _ = File::open(&dir).and_then(|d| d.sync_all());
            }
        }
        if tail_is_torn {
            let repair = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|source| JournalError::Open {
                    path: path.clone(),
                    source,
                })?;
            repair
                .set_len(prefix as u64)
                .map_err(|source| JournalError::Open {
                    path: path.clone(),
                    source,
                })?;
            repair.sync_data().map_err(|source| JournalError::Open {
                path: path.clone(),
                source,
            })?;
        } else if prefix < bytes.len() {
            // A complete final record without a newline must not glue to an append.
            (&file)
                .write_all(b"\n")
                .and_then(|()| file.sync_data())
                .map_err(|source| JournalError::Open {
                    path: path.clone(),
                    source,
                })?;
        }
        Ok(Self {
            path,
            file,
            journal: Journal {
                run_id: Some(run_id),
                entries,
            },
            next_seq,
            poisoned: false,
        })
    }

    /// The journal file this handle appends to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The sequence number the next append will use.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// The in-memory mirror of the journal written so far.
    #[must_use]
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// Consume the writer, handing back the in-memory mirror for the report.
    #[must_use]
    pub fn into_journal(self) -> Journal {
        self.journal
    }

    /// The entries written so far (including those loaded on open).
    #[must_use]
    pub fn entries(&self) -> &[JournalEntry] {
        &self.journal.entries
    }

    /// Append one typed event as a single JSONL line, before the run
    /// proceeds. Returns the assigned sequence number.
    ///
    /// # Errors
    /// Serialization failure or an IO failure that prevented the line from
    /// reaching the file.
    pub fn append(&mut self, event: JournalEvent) -> Result<u64, JournalError> {
        let entry = event_to_entry(self.next_seq, event)?;
        self.write_entry(entry)
    }

    /// Append an already-shaped record (`kind` + `payload`), for 8a's
    /// identity/phase bookkeeping where the typed event is not needed.
    ///
    /// # Errors
    /// An IO failure that prevented the line from reaching the file.
    pub fn append_raw(
        &mut self,
        kind: impl Into<String>,
        payload: Value,
    ) -> Result<u64, JournalError> {
        let entry = JournalEntry {
            seq: self.next_seq,
            kind: kind.into(),
            payload,
        };
        self.write_entry(entry)
    }

    fn write_entry(&mut self, entry: JournalEntry) -> Result<u64, JournalError> {
        if self.poisoned {
            return Err(JournalError::Unsafe(
                "journal writer is poisoned after a prior write error; reopen to repair".into(),
            ));
        }
        let seq = entry.seq;
        let mut line = serde_json::to_string(&entry)?;
        line.push('\n');
        let result = self
            .file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.flush())
            // `flush` on a File is a no-op; durability is the sync. A workflow
            // step is orders of magnitude slower than this fsync.
            .and_then(|()| self.file.sync_data());
        if let Err(source) = result {
            self.poisoned = true;
            return Err(JournalError::Append {
                path: self.path.clone(),
                source,
            });
        }

        self.journal.entries.push(entry);
        self.next_seq = seq.saturating_add(1);
        Ok(seq)
    }
}
