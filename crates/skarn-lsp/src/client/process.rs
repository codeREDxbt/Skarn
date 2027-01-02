#[cfg(windows)]
use std::path::Path;

use skarn_core::SkarnError;

use super::LaunchedServer;
use crate::registry::ServerSpec;

/// The environment variables that can carry the Skarn gateway key.
///
/// The desktop keeps the key in the keyring and never copies it into its
/// own environment; a user-exported `SKARN_API_KEY`/`SELORA_API_KEY`/`OPENAI_API_KEY` would // skarn-v1-migration-compat
/// still be inherited by a child, so every spawned server strips all of them.
/// Everything else — `PATH`, `SystemRoot`, the user's toolchain env — stays
/// inherited: `env_clear` would break `node`/`cargo` lookups.
const KEY_ENV_VARS: [&str; 3] = [
    "SKARN_API_KEY",
    "SELORA_API_KEY", // skarn-v1-migration-compat
    "OPENAI_API_KEY",
];

/// Drop the gateway-key variables from a child command's inherited env.
fn strip_key_env(command: &mut tokio::process::Command) {
    for name in KEY_ENV_VARS {
        command.env_remove(name);
    }
}

/// Launch a real server process: piped stdin/stdout, stderr to null (a
/// chatty server would block on an unread pipe), no console window on
/// Windows. This is the default launcher for [`crate::manager`].
///
/// `kill_on_drop(true)` means a torn-down runtime (app exit, panic) reaps
/// the server instead of orphaning rust-analyzer / typescript-language-server.
pub fn spawn_process(spec: &ServerSpec) -> Result<LaunchedServer, SkarnError> {
    #[cfg(windows)]
    if is_batch_script(&spec.program) {
        validate_batch_inputs(&spec.program, &spec.args)?;
    }
    let mut command = server_command(&spec.program, &spec.args);
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // `launch_command` applies `CREATE_NO_WINDOW` on Windows.
    let mut child = command.spawn().map_err(SkarnError::Io)?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| SkarnError::Lsp("server stdin was not piped".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SkarnError::Lsp("server stdout was not piped".into()))?;
    Ok(LaunchedServer {
        reader: Box::new(stdout),
        writer: Box::new(stdin),
        child: Some(child),
    })
}

/// The command that launches `program` with `args`.
///
/// On Windows a `.cmd`/`.bat` file (npm's
/// `typescript-language-server.cmd`) is a shell script, not an executable
/// image — `CreateProcess` refuses it. Route those through `cmd.exe /C`.
fn server_command(program: &str, args: &[String]) -> tokio::process::Command {
    let mut command = launch_command(program, args);
    strip_key_env(&mut command);
    command
}

/// The bare launch command, before the child-env hardening.
fn launch_command(program: &str, args: &[String]) -> tokio::process::Command {
    #[cfg(windows)]
    {
        if is_batch_script(program) {
            let mut command = tokio::process::Command::new("cmd.exe");
            command.arg("/C").raw_arg(batch_command_line(program, args));
            skarn_core::apply_no_window(command.as_std_mut());
            return command;
        }
    }
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    skarn_core::apply_no_window(command.as_std_mut());
    command
}

#[cfg(windows)]
fn is_batch_script(program: &str) -> bool {
    Path::new(program)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        })
}

/// Reject characters that `cmd.exe /C` expands or interprets even inside
/// double quotes (`\0`, `\r`, `\n`, `"`, `%`, `!`).
#[cfg(windows)]
fn validate_batch_inputs(program: &str, args: &[String]) -> Result<(), SkarnError> {
    for value in std::iter::once(program).chain(args.iter().map(String::as_str)) {
        if value.contains(['\0', '\r', '\n', '"', '%', '!']) {
            return Err(SkarnError::Lsp(
                "Windows batch LSP command or argument contains unsafe cmd.exe characters".into(),
            ));
        }
    }
    Ok(())
}

/// One `cmd.exe /C` command line: the quoted script path plus its args,
/// wrapped in one extra pair of quotes. `cmd` strips that outer pair (its
/// documented `/C` behavior when the command line starts and ends with a
/// quote), leaving the quoted path intact for paths with spaces.
#[cfg(windows)]
pub(super) fn batch_command_line(program: &str, args: &[String]) -> String {
    let mut line = String::with_capacity(program.len() + 2);
    line.push('"');
    push_quoted_argument(&mut line, program, true);
    for arg in args {
        line.push(' ');
        push_quoted_argument(&mut line, arg, false);
    }
    line.push('"');
    line
}

/// Quote one argument for `cmd.exe` + `CommandLineToArgvW`: plain tokens
/// stay bare, anything with spaces or shell metacharacters is quoted with
/// the backslash/quote rules the child parses back.
#[cfg(windows)]
fn push_quoted_argument(line: &mut String, arg: &str, force: bool) {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|ch| !(ch.is_ascii_alphanumeric() || "-_.:/\\+=,@".contains(ch)));
    if !force && !needs_quotes {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                line.push('\\');
            }
            '"' => {
                // 2n+1 backslashes, the last escaping the quote.
                for _ in 0..=backslashes {
                    line.push('\\');
                }
                line.push('"');
                backslashes = 0;
            }
            _ => {
                backslashes = 0;
                line.push(ch);
            }
        }
    }
    // 2n backslashes before the closing quote, so a trailing `\` cannot
    // escape it.
    for _ in 0..backslashes {
        line.push('\\');
    }
    line.push('"');
}
