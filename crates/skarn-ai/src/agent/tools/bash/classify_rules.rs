//! Per-command classification rules (`git`, `cargo`, destructive/read-only sets).

use super::classify::{is_path_outside_workspace, BashClassification};

pub(super) fn normalize_cmd_name(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let low = leaf.to_ascii_lowercase();
    low.strip_suffix(".exe").unwrap_or(&low).to_owned()
}

pub(super) fn is_network_fetch_cmd(cmd: &str) -> bool {
    matches!(
        cmd,
        "curl" | "wget" | "iwr" | "invoke-webrequest" | "irm" | "invoke-restmethod"
    )
}

pub(super) fn is_shell_or_interpreter(cmd: &str) -> bool {
    matches!(
        cmd,
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "fish"
            | "pwsh"
            | "powershell"
            | "cmd"
            | "iex"
            | "invoke-expression"
            | "python"
            | "python3"
            | "node"
            | "perl"
            | "ruby"
    )
}

pub(super) fn classify_segment_tokens(tokens: &[String]) -> BashClassification {
    let cmd = normalize_cmd_name(&tokens[0]);
    let args = &tokens[1..];

    // Environment assignment prefixes (`VAR=val cmd`) fail closed to HighRisk.
    if tokens[0].contains('=') {
        return BashClassification::high(
            "env_assignment_prefix",
            "Overrides environment variables",
        );
    }

    // Delete commands: distinguish out-of-workspace deletion.
    if matches!(
        cmd.as_str(),
        "rm" | "del" | "erase" | "rmdir" | "rd" | "remove-item" | "shred"
    ) {
        let outside = args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .any(|a| is_path_outside_workspace(a));
        return if outside {
            BashClassification::high("delete_outside_workspace", "Deletes outside workspace")
        } else {
            BashClassification::high("destructive_delete", "Deletes files destructively")
        };
    }

    // File-writing PowerShell/Unix commands targeting paths outside workspace.
    if matches!(
        cmd.as_str(),
        "new-item"
            | "set-content"
            | "add-content"
            | "out-file"
            | "clear-content"
            | "tee"
            | "truncate"
    ) {
        let outside = args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .any(|a| is_path_outside_workspace(a));
        return if outside {
            BashClassification::high("write_outside_workspace", "Writes outside workspace")
        } else {
            BashClassification::high("shell_file_write", "Writes files via shell")
        };
    }

    if matches!(cmd.as_str(), "setx") && args.iter().any(|a| a.eq_ignore_ascii_case("path")) {
        return BashClassification::high("path_mutation", "Modifies User PATH");
    }

    // Explicitly destructive, privileged, or code-eval commands.
    if matches!(
        cmd.as_str(),
        "rename-item"
            | "move-item"
            | "copy-item"
            | "mv"
            | "move"
            | "chmod"
            | "chown"
            | "icacls"
            | "kill"
            | "pkill"
            | "killall"
            | "taskkill"
            | "stop-process"
            | "shutdown"
            | "reboot"
            | "format"
            | "diskpart"
            | "dd"
            | "mkfs"
            | "reg"
            | "sc"
            | "net"
            | "sudo"
            | "su"
            | "runas"
            | "iex"
            | "invoke-expression"
            | "eval"
            | "exec"
            | "start-process"
            | "setx"
    ) {
        let label = match cmd.as_str() {
            "reg" => "Modifies system registry",
            "iex" | "invoke-expression" | "eval" | "exec" => "Evaluates dynamic script",
            "sudo" | "su" | "runas" => "Runs privileged command",
            _ => "Runs destructive or privileged command",
        };
        return BashClassification::high("destructive_or_privileged_command", label);
    }

    if cmd == "git" {
        return classify_git_command(args);
    }

    if cmd == "cargo" {
        return classify_cargo_command(args);
    }

    if cmd == "sed" || cmd == "perl" {
        if args.iter().any(|a| {
            a == "-i"
                || a.starts_with("--in-place")
                || (a.starts_with('-') && !a.starts_with("--") && a[1..].contains('i'))
        }) {
            return BashClassification::high("inplace_file_mutation", "Modifies files in place");
        }
        return BashClassification::standard("standard_command");
    }

    if cmd == "sort" {
        if args.iter().any(|a| {
            a == "-o" || a.starts_with("-o") || a == "--output" || a.starts_with("--output=")
        }) {
            return BashClassification::high("sort_output_file", "Writes files via shell");
        }
        return BashClassification::read_only();
    }

    if matches!(
        cmd.as_str(),
        "rustc" | "node" | "npm" | "npx" | "python" | "python3"
    ) {
        if matches!(
            args.first().map(String::as_str),
            Some("--version" | "-V" | "-v")
        ) && args.len() == 1
        {
            return BashClassification::read_only();
        }
        return BashClassification::standard("standard_command");
    }

    if matches!(
        cmd.as_str(),
        "echo"
            | "printf"
            | "write-output"
            | "write-host"
            | "rg"
            | "grep"
            | "egrep"
            | "fgrep"
            | "ls"
            | "dir"
            | "pwd"
            | "get-location"
            | "get-childitem"
            | "get-content"
            | "get-item"
            | "test-path"
            | "select-string"
            | "select-object"
            | "measure-object"
            | "cat"
            | "type"
            | "head"
            | "tail"
            | "wc"
            | "uniq"
            | "cut"
            | "tr"
            | "diff"
            | "stat"
            | "file"
            | "which"
            | "where"
            | "whoami"
            | "hostname"
            | "date"
            | "uname"
            | "true"
            | "false"
            | "basename"
            | "dirname"
            | "realpath"
            | "readlink"
            | "env"
            | "printenv"
    ) {
        return BashClassification::read_only();
    }

    BashClassification::standard("standard_command")
}

fn classify_git_command(args: &[String]) -> BashClassification {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--version" || arg == "-v" {
            return BashClassification::read_only();
        }
        if arg == "-c"
            || arg.starts_with("-c")
            || arg == "--config-env"
            || arg.starts_with("--config-env=")
            || arg == "--exec-path"
            || arg.starts_with("--exec-path=")
        {
            return BashClassification::high(
                "git_exec_or_config_override",
                "Overrides git execution config",
            );
        }
        if arg == "--no-pager" || arg == "-P" || arg == "--no-optional-locks" {
            i += 1;
            continue;
        }
        if arg == "-C" {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }

    let Some(sub) = args.get(i).map(|s| s.to_ascii_lowercase()) else {
        return BashClassification::read_only();
    };
    let rest = &args[i + 1..];

    match sub.as_str() {
        "status" | "log" | "show" | "cat-file" | "rev-parse" | "rev-list" | "ls-files"
        | "ls-tree" | "describe" | "shortlog" | "blame" | "grep" | "merge-base" | "name-rev"
        | "show-ref" | "for-each-ref" | "version" => BashClassification::read_only(),
        "diff" => {
            if rest
                .iter()
                .any(|a| a == "--output" || a.starts_with("--output="))
            {
                BashClassification::high("git_diff_output_file", "Writes files via git diff")
            } else {
                BashClassification::read_only()
            }
        }
        "branch" => {
            if is_readonly_git_branch(rest) {
                BashClassification::read_only()
            } else {
                BashClassification::high("git_branch_mutation", "Mutates git branches")
            }
        }
        "tag" => {
            if is_readonly_git_tag(rest) {
                BashClassification::read_only()
            } else {
                BashClassification::high("git_tag_mutation", "Mutates git tags")
            }
        }
        "remote" => match rest.first().map(String::as_str) {
            None | Some("-v" | "--verbose" | "show" | "get-url") => BashClassification::read_only(),
            _ => BashClassification::high("git_remote_mutation", "Mutates git remotes"),
        },
        "config" => {
            let is_read = rest.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "--get" | "--get-all" | "--get-regexp" | "--list" | "-l"
                )
            });
            if is_read {
                BashClassification::read_only()
            } else {
                BashClassification::high("git_config_mutation", "Mutates git config")
            }
        }
        "stash" => match rest.first().map(String::as_str) {
            Some("list" | "show") => BashClassification::read_only(),
            _ => BashClassification::high("git_stash_mutation", "Mutates git stash"),
        },
        "worktree" => match rest.first().map(String::as_str) {
            Some("list") => BashClassification::read_only(),
            _ => BashClassification::high("git_worktree_mutation", "Mutates git worktrees"),
        },
        "push" => {
            if rest
                .iter()
                .any(|a| a == "--force" || a == "-f" || a == "--force-with-lease")
            {
                BashClassification::high("git_force_push", "Force pushes git history")
            } else {
                BashClassification::high("git_mutating_command", "Mutates git state")
            }
        }
        "reset" => {
            if rest.iter().any(|a| a == "--hard") {
                BashClassification::high("git_hard_reset", "Hard-resets git working tree")
            } else {
                BashClassification::high("git_mutating_command", "Mutates git state")
            }
        }
        "clean" => {
            if rest.iter().any(|a| a.starts_with('-') && a.contains('f')) {
                BashClassification::high("git_clean_force", "Removes untracked files")
            } else {
                BashClassification::high("git_mutating_command", "Mutates git state")
            }
        }
        "checkout" | "switch" | "restore" | "rebase" | "merge" | "cherry-pick" | "revert"
        | "commit" | "am" | "apply" | "rm" | "mv" | "gc" | "prune" | "filter-branch"
        | "filter-repo" | "update-ref" => {
            BashClassification::high("git_mutating_command", "Mutates git state")
        }
        _ => BashClassification::standard("git_standard_command"),
    }
}

fn is_readonly_git_branch(rest: &[String]) -> bool {
    let mut expect_pattern = false;
    let mut expect_flag_val = false;
    for arg in rest {
        if expect_flag_val {
            expect_flag_val = false;
            continue;
        }
        let a = arg.as_str();
        if a == "--" {
            return expect_pattern;
        }
        if matches!(
            a,
            "-d" | "-D"
                | "-m"
                | "-M"
                | "-c"
                | "-C"
                | "-f"
                | "--delete"
                | "--move"
                | "--copy"
                | "--force"
                | "--set-upstream-to"
                | "-u"
                | "--unset-upstream"
                | "--edit-description"
                | "--create-reflog"
        ) || a.starts_with("--set-upstream-to=")
        {
            return false;
        }
        if matches!(
            a,
            "--show-current"
                | "-a"
                | "--all"
                | "-r"
                | "--remotes"
                | "-v"
                | "-vv"
                | "--verbose"
                | "--no-color"
                | "--no-column"
                | "--no-abbrev"
                | "--ignore-case"
                | "-i"
                | "--quiet"
                | "-q"
        ) || a.starts_with("--format=")
            || a.starts_with("--sort=")
            || a.starts_with("--color=")
            || a.starts_with("--column=")
            || a.starts_with("--abbrev=")
            || a.starts_with("--contains=")
            || a.starts_with("--no-contains=")
            || a.starts_with("--merged=")
            || a.starts_with("--no-merged=")
            || a.starts_with("--points-at=")
        {
            continue;
        }
        if matches!(a, "-l" | "--list") {
            expect_pattern = true;
            continue;
        }
        if matches!(
            a,
            "--contains"
                | "--no-contains"
                | "--merged"
                | "--no-merged"
                | "--points-at"
                | "--sort"
                | "--format"
        ) {
            expect_flag_val = true;
            continue;
        }
        if a.starts_with('-') {
            return false;
        }
        if !expect_pattern {
            // Bare positional argument creates a branch (`git branch new-name`).
            return false;
        }
    }
    true
}

fn is_readonly_git_tag(rest: &[String]) -> bool {
    if rest.is_empty() {
        return true;
    }
    let mut expect_pattern = false;
    let mut expect_flag_val = false;
    for arg in rest {
        if expect_flag_val {
            expect_flag_val = false;
            continue;
        }
        let a = arg.as_str();
        if matches!(
            a,
            "-d" | "-D"
                | "-a"
                | "--annotate"
                | "-s"
                | "--sign"
                | "-u"
                | "-f"
                | "--force"
                | "-m"
                | "-F"
                | "--file"
                | "--edit"
                | "-e"
        ) || a.starts_with("-m")
            || a.starts_with("-u")
            || a.starts_with("--local-user=")
        {
            return false;
        }
        if matches!(a, "-l" | "--list" | "-v" | "--verify") {
            expect_pattern = true;
            continue;
        }
        if matches!(
            a,
            "-n" | "--contains"
                | "--no-contains"
                | "--merged"
                | "--no-merged"
                | "--points-at"
                | "--sort"
                | "--format"
        ) {
            expect_flag_val = true;
            continue;
        }
        if a.starts_with("--format=")
            || a.starts_with("--sort=")
            || a.starts_with("--color=")
            || a.starts_with("--contains=")
            || a.starts_with("--no-contains=")
            || a.starts_with("--merged=")
            || a.starts_with("--no-merged=")
            || a.starts_with("--points-at=")
            || a.starts_with("-n")
            || matches!(a, "--no-color" | "--no-column" | "-i" | "--ignore-case")
        {
            continue;
        }
        if a.starts_with('-') {
            return false;
        }
        if !expect_pattern {
            return false;
        }
    }
    true
}

fn classify_cargo_command(args: &[String]) -> BashClassification {
    let Some(sub) = args.first().map(|s| s.to_ascii_lowercase()) else {
        return BashClassification::standard("cargo_standard");
    };
    match sub.as_str() {
        "check" | "tree" | "metadata" | "version" | "--version" | "-v" | "-V" => {
            BashClassification::read_only()
        }
        "publish" | "yank" | "install" | "uninstall" => {
            BashClassification::high("cargo_mutating_command", "Publishes or modifies packages")
        }
        _ => BashClassification::standard("cargo_standard"),
    }
}
