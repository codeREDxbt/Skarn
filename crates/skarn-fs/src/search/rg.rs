use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::builtin::{advance_byte_to_char, bounded_hit, read_bounded_line};
use super::json::{lookup, Json};
use super::types::{MatchSpan, SearchCancel, SearchError, SearchHit};
use super::{MAX_HITS, MAX_HIT_LINE_CHARS, MAX_RG_RECORD_BYTES, MAX_TOTAL_HIT_BYTES};

const MAX_RG_STDERR_BYTES: u64 = 64 * 1024;
const RG_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Apply `CREATE_NO_WINDOW` to background `rg` subprocesses on Windows.
/// `skarn-fs` does not depend on `skarn-core` to keep the crate graph minimal.
fn apply_no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

/// Whether an `rg` binary resolves on PATH (probed once per process).
pub(super) fn rg_on_path() -> bool {
    static RG: OnceLock<bool> = OnceLock::new();
    *RG.get_or_init(|| {
        let mut command = Command::new("rg");
        command.arg("--version").stdin(std::process::Stdio::null());
        apply_no_window(&mut command);
        command.output().is_ok_and(|output| output.status.success())
    })
}

/// The environment variables that can carry the Skarn gateway key.
///
/// The desktop keeps the key in the keyring and never copies it into its
/// own environment; a user-exported `SKARN_API_KEY`/`SELORA_API_KEY`/`OPENAI_API_KEY` would // skarn-v1-migration-compat
/// still be inherited by this child, so all are stripped. Everything else
/// (above all `PATH`, without which `rg` cannot be found) stays inherited.
pub(super) const KEY_ENV_VARS: [&str; 3] = [
    "SKARN_API_KEY",
    "SELORA_API_KEY", // skarn-v1-migration-compat
    "OPENAI_API_KEY",
];

/// Run the literal engine through `rg`.
pub(super) fn run_rg(
    root: &Path,
    source: &str,
    cancel: &SearchCancel,
    deadline: Instant,
) -> Result<Vec<SearchHit>, SearchError> {
    run_rg_source(root, source, cancel, deadline)
}

/// Kills and attempts to reap the child on drop (cancellation, early error, or
/// panic). Never holds the mutex across a blocking wait so the watchdog cannot
/// deadlock against teardown.
struct ChildKiller {
    child: Arc<Mutex<Child>>,
    finished: Arc<AtomicBool>,
}

impl Drop for ChildKiller {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Relaxed);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.try_wait();
        }
    }
}

fn kill_and_reap(
    child: &Arc<Mutex<Child>>,
    timeout: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    if let Ok(mut guard) = child.lock() {
        let _ = guard.kill();
    }
    wait_bounded(child, timeout)
}

fn wait_bounded(
    child: &Arc<Mutex<Child>>,
    timeout: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        let polled = {
            let mut guard = child
                .lock()
                .map_err(|_| std::io::Error::other("ripgrep child lock poisoned"))?;
            guard.try_wait()
        }?;
        if let Some(status) = polled {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            if let Ok(mut guard) = child.lock() {
                let _ = guard.kill();
                return guard.try_wait().and_then(|opt| {
                    opt.ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "ripgrep child did not exit within teardown timeout",
                        )
                    })
                });
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "ripgrep child did not exit within teardown timeout",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Run one regex source through `rg` in JSON mode. The caller built the
/// source with `engine::rg_source`, the same shape the built-in engine compiles,
/// so both paths share literal escaping, case folding and word edges.
///
/// A watchdog thread kills the child when `cancel` is set or `deadline`
/// passes: the stdout read itself can block for minutes, so the read loop
/// cannot be the thing that notices.
pub(super) fn run_rg_source(
    root: &Path,
    source: &str,
    cancel: &SearchCancel,
    deadline: Instant,
) -> Result<Vec<SearchHit>, SearchError> {
    let mut command = Command::new("rg");
    // A search subprocess never needs the gateway key.
    for name in KEY_ENV_VARS {
        command.env_remove(name);
    }
    command
        .arg("--json") // line-delimited JSON events
        .arg("--no-config") // never surprising RIPGREP_CONFIG_PATH behavior
        .arg("--no-require-git") // the builtin applies .gitignore everywhere
        // A missing `rg` regex feature must fail loudly rather than silently
        // fall back to a different matcher.
        .arg("--engine")
        .arg("default")
        .arg("--")
        .arg(source)
        .arg(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    apply_no_window(&mut command);

    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SearchError::Rg("ripgrep produced no stdout pipe".into()))?;
    let stderr = child.stderr.take();
    // Drain stderr concurrently with a hard byte cap: a full pipe would block
    // rg's exit, and an unbounded read risks OOM.
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    let _stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(stderr) = stderr {
            let _ = std::io::Read::read_to_end(
                &mut std::io::Read::take(stderr, MAX_RG_STDERR_BYTES),
                &mut buf,
            );
        }
        let _ = stderr_tx.send(String::from_utf8_lossy(&buf).into_owned());
    });

    let child = Arc::new(Mutex::new(child));
    let finished = Arc::new(AtomicBool::new(false));
    let timed_out_flag = Arc::new(AtomicBool::new(false));
    let killer = ChildKiller {
        child: Arc::clone(&child),
        finished: Arc::clone(&finished),
    };
    // The watchdog is the only way cancellation reaches a blocked read.
    let watchdog = {
        let child = Arc::clone(&child);
        let finished = Arc::clone(&finished);
        let timed_out_flag = Arc::clone(&timed_out_flag);
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            while !finished.load(Ordering::Relaxed) {
                if cancel.is_cancelled() || Instant::now() >= deadline {
                    if !cancel.is_cancelled() {
                        timed_out_flag.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut child) = child.lock() {
                        let _ = child.kill();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        })
    };

    // Stream records and stop at the cap: `Command::output` would buffer every
    // match in a monorepo-sized result set.
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, stdout);
    let mut record = Vec::new();
    let mut hits = Vec::new();
    let mut total_bytes = 0usize;
    let mut capped = false;
    let mut read_aborted = false;
    loop {
        let read = read_bounded_line(&mut reader, &mut record, MAX_RG_RECORD_BYTES);
        let overflow = match read {
            Ok(None) => break,
            Ok(Some((overflow, _))) => overflow,
            Err(_) => {
                read_aborted = true;
                break; // the child died; classified after the wait
            }
        };
        if cancel.is_cancelled() {
            break;
        }
        if overflow {
            continue; // an unrepresentable record: skip it
        }
        let Ok(line) = std::str::from_utf8(&record) else {
            continue; // skip non-UTF-8 record
        };
        if let Some(hit) = parse_rg_line(line) {
            let hit = bounded_hit(hit);
            total_bytes = total_bytes.saturating_add(hit.line_text.len());
            hits.push(hit);
            if hits.len() >= MAX_HITS || total_bytes >= MAX_TOTAL_HIT_BYTES {
                capped = true;
                break;
            }
        }
    }
    // Close stdout immediately so a capped/cancelled child cannot stall on a full pipe.
    drop(reader);
    let status = if capped || cancel.is_cancelled() || read_aborted {
        kill_and_reap(&child, RG_TEARDOWN_TIMEOUT)?
    } else {
        wait_bounded(
            &child,
            deadline
                .saturating_duration_since(Instant::now())
                .max(RG_TEARDOWN_TIMEOUT),
        )?
    };
    drop(killer); // release the watchdog; the child is already reaped
    let _ = watchdog.join();
    // Bounded stderr wait so a grandchild inheriting the stderr pipe cannot hang us.
    let stderr = stderr_rx
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or_default();
    if cancel.is_cancelled() {
        return Err(SearchError::Cancelled);
    }
    let timed_out = timed_out_flag.load(Ordering::Relaxed);
    // rg exits 1 for "no matches" (a normal outcome); anything other than
    // 0/1 is a real failure to surface (no silent fallback — PLAN.md §8).
    // A deliberate kill after a cap (hits, bytes, deadline) is not a failure.
    if !capped && !timed_out && !status.success() && status.code() != Some(1) {
        return Err(SearchError::Rg(format!(
            "exit {}: {}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".into()),
            stderr.trim()
        )));
    }
    Ok(hits)
}

// -----------------------------------------------------------------------------
// rg JSON output
// -----------------------------------------------------------------------------

/// Reduce one `rg --json` record. `None` for every non-match, malformed, or
/// non-UTF-8 record.
pub(super) fn parse_rg_line(line: &str) -> Option<SearchHit> {
    if line.trim().is_empty() {
        return None;
    }
    let value = Json::parse(line).ok()?;
    let record = value.as_object()?;
    if lookup(record, "type").and_then(Json::as_str) != Some("match") {
        return None;
    }
    let data = lookup(record, "data").and_then(Json::as_object)?;
    let path = json_text(lookup(data, "path"))?;
    let line_text = json_text(lookup(data, "lines"))?;
    let line_number = lookup(data, "line_number")
        .and_then(Json::as_u64)
        .and_then(|n| usize::try_from(n).ok())?;
    let submatches = lookup(data, "submatches").and_then(Json::as_array)?;

    // Display text: trim the trailing newline rg includes in `lines`.
    let line_text = line_text.trim_end_matches(['\r', '\n']);
    let mut spans = Vec::new();
    let mut cursor_byte = 0usize;
    let mut cursor_char = 0usize;
    for submatch in submatches {
        let Some(fields) = submatch.as_object() else {
            continue;
        };
        let (Some(start), Some(end)) = (
            lookup(fields, "start")
                .and_then(Json::as_u64)
                .and_then(|n| usize::try_from(n).ok()),
            lookup(fields, "end")
                .and_then(Json::as_u64)
                .and_then(|n| usize::try_from(n).ok()),
        ) else {
            continue;
        };
        if end <= start {
            continue;
        }
        let Some(c_start) =
            advance_byte_to_char(line_text, start, &mut cursor_byte, &mut cursor_char)
        else {
            continue;
        };
        if c_start >= MAX_HIT_LINE_CHARS {
            break;
        }
        let Some(c_end) = advance_byte_to_char(line_text, end, &mut cursor_byte, &mut cursor_char)
        else {
            continue;
        };
        if c_end > c_start {
            spans.push(MatchSpan {
                start: c_start,
                end: c_end,
            });
        }
    }
    if spans.is_empty() {
        return None; // a match whose spans we cannot place is useless
    }
    Some(SearchHit {
        path: PathBuf::from(path),
        line_number,
        line_text: line_text.to_owned(),
        spans,
    })
}

/// The `{"text": "…"}` payload of an rg JSON field, when the value is
/// text (rg uses `{"bytes": "<base64>"}` for non-UTF-8 data, which we
/// skip).
fn json_text(value: Option<&Json>) -> Option<&str> {
    value
        .and_then(Json::as_object)
        .and_then(|fields| lookup(fields, "text"))
        .and_then(Json::as_str)
}

/// Convert rg's byte span over `line` into a char span.
#[cfg(test)]
pub(super) fn byte_span_to_char_span(line: &str, start: u64, end: u64) -> Option<MatchSpan> {
    let start = usize::try_from(start).ok()?;
    let end = usize::try_from(end).ok()?;
    if end <= start {
        return None;
    }
    let start = super::builtin::byte_to_char(line, start)?;
    let end = super::builtin::byte_to_char(line, end)?;
    (end > start).then_some(MatchSpan { start, end })
}
