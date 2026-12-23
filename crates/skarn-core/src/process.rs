//! Cross-platform helper for spawning background child processes without
//! flashing a console window on Windows.
//!
//! On non-Windows targets the helpers are zero-cost no-ops so callers do not
//! need `#[cfg(windows)]` boilerplate at every spawn site.

use std::ffi::OsStr;
use std::process::Command;

/// Win32 `CREATE_NO_WINDOW` creation flag (`0x0800_0000`).
///
/// Prevents Windows from allocating or flashing a console window for a
/// background console child process.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Win32 `CREATE_NEW_PROCESS_GROUP` creation flag (`0x0000_0200`).
///
/// Places the child in its own process group so console control signals cannot
/// leak into the parent IDE process and process-tree termination behaves cleanly.
#[cfg(windows)]
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Combined Win32 creation flags for hidden background children that own a
/// process group (`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`).
#[cfg(windows)]
pub const fn no_window_group_flags() -> u32 {
    CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
}

/// Apply `CREATE_NO_WINDOW` to `cmd` on Windows; no-op elsewhere.
pub fn apply_no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Apply `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` in a single
/// `creation_flags` call on Windows so neither flag overwrites the other;
/// no-op elsewhere.
pub fn apply_no_window_group(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(no_window_group_flags());
    }
    cmd
}

/// Construct a `std::process::Command` pre-configured with `CREATE_NO_WINDOW`
/// on Windows.
pub fn hidden_std_command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    apply_no_window(&mut cmd);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_configure_std_command_cross_platform() {
        let mut cmd = hidden_std_command("echo");
        apply_no_window(&mut cmd);
        apply_no_window_group(&mut cmd);
        let _ = cmd.get_program();
    }

    #[cfg(windows)]
    #[test]
    fn windows_flags_combine_without_overwriting() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
        assert_eq!(CREATE_NEW_PROCESS_GROUP, 0x0000_0200);
        assert_eq!(
            no_window_group_flags(),
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        );
        assert_eq!(no_window_group_flags(), 0x0800_0200);
        assert_ne!(no_window_group_flags() & CREATE_NO_WINDOW, 0);
        assert_ne!(no_window_group_flags() & CREATE_NEW_PROCESS_GROUP, 0);
    }

    #[cfg(windows)]
    #[test]
    fn hidden_std_command_runs_cmd_echo_cleanly() {
        use std::process::Stdio;
        let mut cmd = hidden_std_command("cmd.exe");
        apply_no_window_group(&mut cmd);
        let output = cmd
            .args(["/C", "echo ok"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("spawn cmd.exe");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
    }
}
