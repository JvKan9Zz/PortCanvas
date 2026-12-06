//! Board-wide code-execution exclusivity guard across LAN devices and terminals.
use crate::{desktop::python, ssh::SshConnection};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictSource {
    OtherDevice,
    OtherTab,
    ExternalTerminal,
    CurrentTab,
}

impl ConflictSource {
    pub fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Self::OtherDevice, false) => "局域网其他电脑的终端",
            (Self::OtherDevice, true) => "Another computer's terminal on LAN",
            (Self::OtherTab, false) => "本机其他终端标签",
            (Self::OtherTab, true) => "Another terminal tab on this computer",
            (Self::ExternalTerminal, false) => "设备外部终端会话",
            (Self::ExternalTerminal, true) => "External terminal session on the device",
            (Self::CurrentTab, false) => "当前终端标签",
            (Self::CurrentTab, true) => "Current terminal tab",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveExecution {
    pub source: ConflictSource,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub pane: String,
    pub pid: u32,
    pub command: String,
}

#[derive(Deserialize)]
struct GuardReply {
    #[serde(default)]
    active: Vec<ActiveExecution>,
}

/// Query the connected board in real time (zero lock files, zero disk writes) for active code executions.
pub async fn check_active_execution(
    connection: &SshConnection,
    current_session: Option<&str>,
    own_sessions: &[String],
    include_self: bool,
) -> Result<Vec<ActiveExecution>> {
    let config = json!({
        "currentSession": current_session.unwrap_or(""),
        "ownSessions": own_sessions,
        "includeSelf": include_self,
    });
    let command = python(
        include_str!("../resources/run-guard.py"),
        json!(["run-guard", config.to_string()]),
    )?;
    let (output, _) = connection
        .exec(&command, 131_072, Duration::from_secs(4))
        .await
        .context("检测设备运行状态失败。")?;
    let reply: GuardReply =
        serde_json::from_str(output.trim()).context("无法解析设备运行状态检测结果。")?;
    Ok(reply.active)
}

pub fn format_conflict_dialog(conflicts: &[ActiveExecution], english: bool) -> (String, String) {
    let title = if english {
        "Cannot Launch Program".to_owned()
    } else {
        "无法启动程序".to_owned()
    };
    let mut lines = Vec::new();
    if english {
        lines.push("Another program is already running on this device. Launch was blocked to prevent hardware contention or loss of control:".to_owned());
    } else {
        lines.push("检测到该设备当前已有正在执行的程序，为避免多终端同时控制硬件导致冲突或失控，本次启动已被拦截：".to_owned());
    }
    lines.push(String::new());
    for item in conflicts.iter().take(3) {
        let cmd = sanitize_display(&item.command);
        if english {
            lines.push(format!(
                "• {} · PID {}\n  {}",
                item.source.label(true),
                item.pid,
                cmd
            ));
        } else {
            lines.push(format!(
                "• {} · PID {}\n  {}",
                item.source.label(false),
                item.pid,
                cmd
            ));
        }
    }
    if conflicts.len() > 3 {
        let extra = conflicts.len() - 3;
        if english {
            lines.push(format!("… and {extra} more active process(es)."));
        } else {
            lines.push(format!("… 以及其他 {extra} 个运行中进程。"));
        }
    }
    lines.push(String::new());
    if english {
        lines.push("Wait for the active program to finish or stop it from its own terminal before launching.".to_owned());
    } else {
        lines.push("请等待对方程序结束或在其所在终端停止后再试。".to_owned());
    }
    (title, lines.join("\n"))
}

pub fn format_ai_conflict_error(conflicts: &[ActiveExecution]) -> String {
    let mut lines = vec![
        "运行互斥拦截：未执行该命令。检测到目标设备当前已有正在执行的程序：".to_owned(),
    ];
    for item in conflicts.iter().take(3) {
        lines.push(format!(
            "- [{}] PID {}: {}",
            item.source.label(false),
            item.pid,
            sanitize_display(&item.command)
        ));
    }
    if conflicts.len() > 3 {
        lines.push(format!("- …以及其他 {} 个运行中进程", conflicts.len() - 3));
    }
    lines.push(
        "请直接向用户汇报上述占用来源、运行命令和 PID，提醒等待当前程序结束或在其原终端停止后再试；不要尝试绕过拦截或擅自终止其他终端/设备的进程。"
            .to_owned(),
    );
    lines.join("\n")
}

fn sanitize_display(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let compact = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() > 140 {
        format!("{}…", compact.chars().take(139).collect::<String>())
    } else if compact.is_empty() {
        "(unknown)".to_owned()
    } else {
        compact
    }
}

/// Returns true iff `raw` launches user code/scripts/programs (as opposed to read-only inspection,
/// navigation, file/git commands, control signals, or `--version`/`--help` queries).
pub fn is_code_execution_command(raw: &str) -> bool {
    let stripped = raw
        .replace("\x1b[200~", "")
        .replace("\x1b[201~", "");
    if stripped.trim().is_empty() {
        return false;
    }
    // Never block interactive control signals such as Ctrl+C / Ctrl+D / Ctrl+Z / Ctrl+\.
    if stripped
        .bytes()
        .any(|b| matches!(b, 0x03 | 0x04 | 0x1a | 0x1c))
    {
        return false;
    }
    split_shell_segments(&stripped)
        .into_iter()
        .any(|segment| classify_segment(&segment, 0))
}

fn split_shell_segments(input: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut at_word_start = true;

    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            at_word_start = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            current.push(ch);
            at_word_start = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            current.push(ch);
            at_word_start = false;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                current.push(ch);
                at_word_start = false;
            }
            '\'' => {
                in_single = true;
                current.push(ch);
                at_word_start = false;
            }
            '"' => {
                in_double = true;
                current.push(ch);
                at_word_start = false;
            }
            '#' if at_word_start => {
                // Skip comment until end of line.
                for next in chars.by_ref() {
                    if next == '\n' || next == '\r' {
                        if !current.trim().is_empty() {
                            segments.push(std::mem::take(&mut current));
                        }
                        break;
                    }
                }
                at_word_start = true;
            }
            ';' | '\n' | '\r' => {
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
                at_word_start = true;
            }
            '&' => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
                at_word_start = true;
            }
            '|' => {
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
                at_word_start = true;
            }
            c if c.is_whitespace() => {
                current.push(c);
                at_word_start = true;
            }
            other => {
                current.push(other);
                at_word_start = false;
            }
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

fn tokenize_shell(segment: &str) -> Vec<String> {
    let trimmed = segment
        .trim()
        .trim_start_matches(['(', '{', '!'])
        .trim_end_matches([')', '}'])
        .trim();
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in trimmed.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            has_token = true;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                cur.push(ch);
            }
            has_token = true;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                has_token = true;
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    tokens.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            other => {
                cur.push(other);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }
    tokens
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((name, _)) = tok.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .enumerate()
            .all(|(i, c)| (i == 0 && (c.is_ascii_alphabetic() || c == '_')) || (i > 0 && (c.is_ascii_alphanumeric() || c == '_')))
}

fn strip_wrappers<'a>(tokens: &'a [String]) -> &'a [String] {
    let mut i = 0;
    let n = tokens.len();
    while i < n {
        while i < n && is_env_assignment(&tokens[i]) {
            i += 1;
        }
        if i >= n {
            break;
        }
        let base = basename_lower(&tokens[i]);
        match base.as_str() {
            "sudo" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-u" | "-g" | "-p" | "-C" | "-D" | "-h" | "-r" | "-t" | "-U")
                        && i < n
                    {
                        i += 1;
                    } else if opt == "--" {
                        break;
                    }
                }
            }
            "env" => {
                i += 1;
                while i < n && (tokens[i].starts_with('-') || is_env_assignment(&tokens[i])) {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-u" | "-C" | "-S") && i < n {
                        i += 1;
                    } else if opt == "--" {
                        break;
                    }
                }
            }
            "timeout" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-k" | "-s" | "--kill-after" | "--signal") && i < n {
                        i += 1;
                    } else if opt == "--" {
                        break;
                    }
                }
                if i < n {
                    i += 1; // duration
                }
            }
            "nice" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if opt == "-n" && i < n {
                        i += 1;
                    }
                }
            }
            "ionice" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-c" | "-n" | "-p" | "-P" | "-u") && i < n {
                        i += 1;
                    }
                }
            }
            "stdbuf" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-i" | "-o" | "-e") && i < n {
                        i += 1;
                    }
                }
            }
            "xvfb-run" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-n" | "-e" | "-f" | "-l" | "-p" | "-s" | "-w") && i < n {
                        i += 1;
                    }
                }
            }
            "taskset" => {
                i += 1;
                let mut saw_list = false;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if matches!(opt, "-c" | "--cpu-list") && i < n {
                        i += 1;
                        saw_list = true;
                    }
                }
                if !saw_list && i < n {
                    i += 1;
                }
            }
            "chrt" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    i += 1;
                }
                if i < n && tokens[i].chars().all(|c| c.is_ascii_digit()) {
                    i += 1;
                }
            }
            "nohup" | "time" | "setsid" | "command" | "exec" => {
                i += 1;
                while i < n && tokens[i].starts_with('-') {
                    let opt = tokens[i].as_str();
                    i += 1;
                    if opt == "--" {
                        break;
                    }
                }
            }
            _ => break,
        }
    }
    &tokens[i..]
}

fn basename_lower(cmd: &str) -> String {
    cmd.rsplit('/').next().unwrap_or(cmd).to_ascii_lowercase()
}

fn is_python_binary(base: &str) -> bool {
    matches!(
        base,
        "python" | "python2" | "python3" | "pypy" | "pypy3" | "ipython" | "ipython3"
    ) || base
        .strip_prefix("python3.")
        .or_else(|| base.strip_prefix("python2."))
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn classify_python(args: &[String]) -> bool {
    let mut i = 0;
    let n = args.len();
    while i < n {
        let a = args[i].as_str();
        if matches!(a, "-V" | "--version" | "-h" | "--help") {
            return false;
        }
        if a == "-c" {
            return i + 1 < n && !args[i + 1].trim().is_empty();
        }
        if a == "-m" {
            let Some(module) = args.get(i + 1).map(|s| s.to_ascii_lowercase()) else {
                return false;
            };
            if module == "pip" {
                let sub = args.get(i + 2).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
                return !sub.is_empty()
                    && !matches!(
                        sub.as_str(),
                        "list" | "show" | "freeze" | "check" | "debug" | "config" | "help"
                            | "-v" | "--version" | "-h" | "--help"
                    );
            }
            return !matches!(
                module.as_str(),
                "sysconfig"
                    | "site"
                    | "platform"
                    | "json.tool"
                    | "py_compile"
                    | "compileall"
                    | "venv"
                    | "ensurepip"
                    | "inspect"
            );
        }
        if matches!(a, "-W" | "-X" | "--check-hash-based-pycs") {
            i += 2;
            continue;
        }
        if a == "--" {
            i += 1;
            break;
        }
        if a.starts_with('-') && a != "-" {
            i += 1;
            continue;
        }
        break;
    }
    i < n
}

fn classify_shell(args: &[String], depth: usize) -> bool {
    let mut i = 0;
    let n = args.len();
    while i < n {
        let a = args[i].as_str();
        if matches!(a, "--version" | "--help" | "-n") {
            return false;
        }
        if matches!(a, "--rcfile" | "--init-file" | "-o" | "+o") {
            i += 2;
            continue;
        }
        if a == "-c" {
            if depth >= 3 {
                return false;
            }
            return args
                .get(i + 1)
                .is_some_and(|inner| split_shell_segments(inner).into_iter().any(|seg| classify_segment(&seg, depth + 1)));
        }
        if a == "--" {
            i += 1;
            break;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    i < n
}

fn classify_segment(segment: &str, depth: usize) -> bool {
    let tokens = tokenize_shell(segment);
    let tokens = strip_wrappers(&tokens);
    let Some((cmd, args)) = tokens.split_first() else {
        return false;
    };
    let base = basename_lower(cmd);

    // Explicit safe commands (even when invoked with paths or arguments containing `.py` etc.).
    if matches!(
        base.as_str(),
        "source" | "." | "cd" | "ls" | "ll" | "la" | "pwd" | "cat" | "tac" | "head" | "tail"
            | "less" | "more" | "man" | "vim" | "vi" | "nvim" | "nano" | "emacs" | "echo"
            | "printf" | "mkdir" | "rmdir" | "rm" | "cp" | "mv" | "touch" | "chmod" | "chown"
            | "ln" | "find" | "fd" | "grep" | "egrep" | "fgrep" | "rg" | "awk" | "sed" | "ps"
            | "pgrep" | "pstree" | "top" | "htop" | "btop" | "kill" | "pkill" | "killall"
            | "git" | "tmux" | "screen" | "clear" | "reset" | "history" | "export" | "unset"
            | "alias" | "unalias" | "which" | "whereis" | "type" | "file" | "stat" | "df" | "du"
            | "free" | "uptime" | "uname" | "whoami" | "id" | "hostname" | "date" | "ip"
            | "ifconfig" | "iwconfig" | "ping" | "curl" | "wget" | "tar" | "zip" | "unzip"
            | "apt" | "apt-get" | "dpkg" | "pip" | "pip3" | "systemctl" | "service"
            | "journalctl" | "dmesg" | "lsusb" | "lspci" | "lsblk" | "v4l2-ctl" | "i2cdetect"
            | "ssh" | "sftp" | "scp" | "rsync" | "exit" | "logout" | "true" | "false" | "wc"
            | "sort" | "uniq" | "cut" | "tr" | "diff" | "cmp" | "md5sum" | "sha256sum" | "tree"
            | "sleep"
    ) {
        return false;
    }

    // Script interpreters.
    if is_python_binary(&base) {
        return classify_python(args);
    }
    if matches!(base.as_str(), "bash" | "sh" | "dash" | "zsh" | "fish" | "ash") {
        return classify_shell(args, depth);
    }
    if base == "pytest" {
        return !args
            .iter()
            .any(|a| matches!(a.as_str(), "-V" | "--version" | "-h" | "--help" | "--collect-only"));
    }
    if base == "uv" {
        return args.first().map(String::as_str) == Some("run");
    }
    if matches!(base.as_str(), "node" | "nodejs" | "ts-node" | "tsx") {
        return args
            .first()
            .is_some_and(|a| !matches!(a.as_str(), "-v" | "--version" | "-h" | "--help"));
    }
    if matches!(base.as_str(), "deno" | "bun") {
        return args.first().is_some_and(|a| {
            matches!(a.as_str(), "run" | "test" | "exec" | "dev")
                || (!a.starts_with('-') && !matches!(a.as_str(), "info" | "fmt" | "lint" | "check" | "install" | "add"))
        });
    }
    if matches!(
        base.as_str(),
        "ruby" | "perl" | "lua" | "luajit" | "php" | "julia" | "rscript"
    ) {
        return args
            .first()
            .is_some_and(|a| !matches!(a.as_str(), "-v" | "-V" | "--version" | "-h" | "--help"));
    }
    if base == "java" {
        return !args.is_empty()
            && !args
                .iter()
                .take(2)
                .any(|a| matches!(a.as_str(), "-version" | "--version" | "-h" | "-help" | "--help"));
    }
    if base == "dotnet" {
        return args
            .first()
            .is_some_and(|a| matches!(a.as_str(), "run" | "test") || a.ends_with(".dll"));
    }

    // Robotics and build/dev runners.
    if matches!(base.as_str(), "rosrun" | "roslaunch") {
        return args
            .first()
            .is_none_or(|a| !matches!(a.as_str(), "-h" | "--help"));
    }
    if base == "ros2" {
        return matches!(args.first().map(String::as_str), Some("run" | "launch"));
    }
    if base == "cargo" {
        return matches!(args.first().map(String::as_str), Some("run" | "test" | "bench"));
    }
    if base == "go" {
        return matches!(args.first().map(String::as_str), Some("run" | "test"));
    }
    if matches!(base.as_str(), "npm" | "pnpm" | "yarn") {
        return matches!(
            args.first().map(String::as_str),
            Some("run" | "start" | "dev" | "test" | "exec")
        );
    }
    if base == "make" {
        return args
            .iter()
            .any(|a| !a.starts_with('-') && matches!(a.as_str(), "run" | "start" | "test" | "launch" | "sim"));
    }

    // Direct execution of user-local paths or executable scripts/binaries.
    if cmd.starts_with("./")
        || cmd.starts_with("../")
        || cmd.starts_with("~/")
        || cmd.starts_with("/home/")
        || cmd.starts_with("/root/")
        || cmd.starts_with("/tmp/")
        || cmd.starts_with("/var/tmp/")
        || cmd.starts_with("/mnt/")
        || cmd.starts_with("/media/")
        || cmd.starts_with("/data/")
    {
        return true;
    }
    if cmd.ends_with(".py")
        || cmd.ends_with(".sh")
        || cmd.ends_with(".out")
        || cmd.ends_with(".bin")
        || cmd.ends_with(".elf")
    {
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_code_launches_with_wrappers_chaining_and_paths() {
        for cmd in [
            "python3 main.py",
            "python3 -u /home/bcsh/p_wheel_combat/match_main.py",
            "sudo -E python3 match.py",
            "PYTHONPATH=. nohup python3 -m my_robot.main",
            "cd /home/bcsh/p_wheel_combat && python3 main.py",
            "source /opt/ros/noetic/setup.bash && roslaunch robot bringup.launch",
            "ros2 run demo_nodes_cpp talker",
            "bash start_robot.sh",
            "sh ./run.sh",
            "./build/wheel_combat",
            "/home/bcsh/bin/controller",
            "~/run_match",
            "timeout 30 python3 -c \"import time; time.sleep(10)\"",
            "bash -c 'python3 match.py'",
            "cargo run --release",
            "npm run start",
            "node server.js",
            "pytest tests/test_motor.py",
            "make run",
            "\x1b[200~python3 main.py\x1b[201~",
        ] {
            assert!(
                is_code_execution_command(cmd),
                "expected code execution: {cmd}"
            );
        }
    }

    #[test]
    fn allows_non_code_commands_queries_signals_and_editors() {
        for cmd in [
            "",
            "   ",
            "\x03",
            "\x04",
            "ls -la",
            "ls ./main.py",
            "cd /home/bcsh/p_wheel_combat",
            "cat main.py",
            "vim /home/bcsh/main.py",
            "nano run.sh",
            "git status",
            "git diff main.py",
            "echo \"python3 main.py\"",
            "python3 --version",
            "python3 -V",
            "python3 --help",
            "python3 -m pip list",
            "python3 -m pip freeze",
            "python3 -m py_compile main.py",
            "python3",
            "bash",
            "bash -n start.sh",
            "bash -c 'ls -la && pwd'",
            "source ~/.bashrc",
            "ros2 topic list",
            "ros2 node list",
            "cargo check",
            "cargo build",
            "make -j4",
            "ps aux | grep python3",
            "htop",
            "i2cdetect -y 1",
            "v4l2-ctl --list-devices",
            "# python3 main.py",
            "kill -2 1234",
        ] {
            assert!(
                !is_code_execution_command(cmd),
                "expected non-code pass-through: {cmd}"
            );
        }
    }

    #[test]
    fn formats_user_dialog_and_ai_refusal_clearly() {
        let conflicts = vec![ActiveExecution {
            source: ConflictSource::OtherDevice,
            session: "wcs-1111111111111111-logs".into(),
            pane: "%1".into(),
            pid: 1842,
            command: "python3 /home/bcsh/match_main.py".into(),
        }];
        let (title_zh, body_zh) = format_conflict_dialog(&conflicts, false);
        assert_eq!(title_zh, "无法启动程序");
        assert!(body_zh.contains("局域网其他电脑的终端"));
        assert!(body_zh.contains("1842"));
        assert!(body_zh.contains("match_main.py"));

        let (title_en, body_en) = format_conflict_dialog(&conflicts, true);
        assert_eq!(title_en, "Cannot Launch Program");
        assert!(body_en.contains("Another computer's terminal on LAN"));

        let ai_msg = format_ai_conflict_error(&conflicts);
        assert!(ai_msg.contains("运行互斥拦截"));
        assert!(ai_msg.contains("1842"));
        assert!(ai_msg.contains("不要尝试绕过拦截"));
    }
}
