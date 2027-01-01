//! Process containment, capture, and PowerShell decoding helpers for `world.run`.

use std::{
    io::Read,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use skarn_workflow::HostError;

use crate::workflows_process::WorldProcess;

/// Stop a `world.run` tree: terminate the Job Object first (authoritative),
/// then kill and reap the direct child as a fallback, then read the job's
/// membership back.
///
/// Returns the job's failure, if any, so the caller can still report a typed
/// containment error next to the timeout/cancel/wait failure it already has.
/// A job that still lists a process after the kill is a containment failure:
/// the caller reports it and the run fails.
pub(super) fn stop_process_tree(child: &mut WorldProcess) -> Option<HostError> {
    let containment = child.terminate_job().err();
    child.kill_and_reap();
    merge_containment(containment, audit_quiet_job(child))
}

pub(super) fn merge_containment(
    first: Option<HostError>,
    second: Option<HostError>,
) -> Option<HostError> {
    match (first, second) {
        (Some(first), Some(second)) => Some(HostError::new(format!(
            "{}; additionally: {}",
            first.message, second.message
        ))),
        (Some(error), None) | (None, Some(error)) => Some(error),
        (None, None) => None,
    }
}

/// Wait (bounded) for the stopped job to become empty, then report any member
/// that is still listed.
///
/// `TerminateJobObject` returns before every process object has necessarily
/// left the job, so a short poll avoids a false failure after a clean kill.
/// The bound is deliberately small: a process that is still a member after it
/// is a real leftover, and the caller must fail closed rather than continue.
pub(super) fn audit_quiet_job(child: &WorldProcess) -> Option<HostError> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.audit() {
            Ok(audit) if audit.active.is_empty() => return None,
            Ok(audit) if Instant::now() >= deadline => {
                return Some(HostError::new(format!(
                    "`world.run` Job Object still holds {} process(es) after the run ({:?}); \
                     descendant processes could survive, so the run failed",
                    audit.active.len(),
                    audit.active
                )));
            }
            Ok(_) => {}
            Err(error) => return Some(error),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Append a containment failure to the primary `world.run` failure.
pub(super) fn with_containment(
    message: impl Into<String>,
    containment: Option<HostError>,
) -> HostError {
    let message = message.into();
    match containment {
        Some(error) => HostError::new(format!("{message}; additionally: {}", error.message)),
        None => HostError::new(message),
    }
}

/// `pwsh` when it resolves on PATH, else Windows PowerShell.
pub(super) fn powershell_program() -> &'static str {
    static PROGRAM: OnceLock<&'static str> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        if program_on_path("pwsh") {
            "pwsh"
        } else {
            "powershell"
        }
    })
}

fn program_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let extensions: &[&str] = if cfg!(windows) {
        &["exe", "cmd", "bat", "com"]
    } else {
        &[""]
    };
    std::env::split_paths(&path).any(|directory| {
        extensions.iter().any(|extension| {
            let candidate = if extension.is_empty() {
                directory.join(name)
            } else {
                directory.join(format!("{name}.{extension}"))
            };
            candidate.is_file()
        })
    })
}

/// Read `reader` while charging every captured byte to the shared budget, so
/// stdout+stderr together never exceed the configured cap. Reads continue
/// after the budget is exhausted (and bytes are discarded) so the child never
/// blocks on a full pipe.
pub(super) fn spawn_capture<R: Read + Send + 'static>(
    mut reader: R,
    budget: Arc<Mutex<usize>>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let take = {
                        let mut remaining = budget
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let take = read.min(*remaining);
                        *remaining -= take;
                        take
                    };
                    captured.extend_from_slice(&chunk[..take]);
                }
                Err(_) => break,
            }
        }
        captured
    })
}

pub(super) fn join_capture(handle: Option<std::thread::JoinHandle<Vec<u8>>>) -> Option<Vec<u8>> {
    handle.and_then(|handle| handle.join().ok())
}

/// Decode a child's bytes: Windows PowerShell writes UTF-16LE when its stdout
/// is redirected, `pwsh` and native commands write UTF-8. A UTF-16 BOM or a
/// run of NUL high bytes picks the wide decode; everything else is lossy UTF-8.
pub(super) fn decode_process_text(bytes: &[u8]) -> String {
    let looks_wide = bytes.len() >= 2
        && bytes.len().is_multiple_of(2)
        && (bytes.starts_with(&[0xFF, 0xFE]) || {
            let all_pairs = bytes.as_chunks::<2>().0;
            let pairs = all_pairs.len().min(128);
            let zeros = all_pairs
                .iter()
                .take(128)
                .filter(|pair| pair[1] == 0)
                .count();
            pairs > 0 && zeros * 2 > pairs
        });
    let text = if looks_wide {
        let body = if bytes.starts_with(&[0xFF, 0xFE]) {
            &bytes[2..]
        } else {
            bytes
        };
        let units: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.trim_start_matches('\u{feff}').to_owned()
}
