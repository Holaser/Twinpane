//! Recognising Claude Desktop processes and which data folder each one uses.
use std::path::PathBuf;

fn find_ci(hay: &str, needle: &str, from: usize) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    (from..h.len().checked_sub(n.len())? + 1).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Value of --user-data-dir in a command line, or None when absent. Handles
/// `--user-data-dir="C:\a b"`, `"--user-data-dir=C:\a b"` and `--user-data-dir=C:\ab`.
pub fn user_data_dir_arg(cmd: &str) -> Option<PathBuf> {
    const FLAG: &str = "--user-data-dir=";
    let mut from = 0;
    while let Some(i) = find_ci(cmd, FLAG, from) {
        from = i + 1;
        let before = cmd[..i].chars().next_back();
        // Only at the start of an argument, never inside another one's value.
        if !matches!(before, None | Some(' ' | '\t' | '"')) {
            continue;
        }
        let rest = &cmd[i + FLAG.len()..];
        let value = if before == Some('"') {
            rest.split('"').next()
        } else if let Some(q) = rest.strip_prefix('"') {
            q.split('"').next()
        } else {
            rest.split([' ', '\t']).next()
        };
        return value.filter(|v| !v.is_empty()).map(PathBuf::from);
    }
    None
}

/// A Chromium helper process (renderer, gpu, crashpad…), not the app itself.
pub fn is_helper(cmd: &str) -> bool {
    find_ci(cmd, "--type=", 0).is_some()
}

fn parts(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).collect()
}

fn starts_ci(s: &str, prefix: &str) -> bool {
    s.len() > prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// True only for the Desktop app's own claude.exe (Store or classic installer), not for
/// the Claude Code CLI that ships inside Desktop's data folder.
pub fn is_desktop_exe(exe: &str) -> bool {
    match parts(exe).as_slice() {
        [.., apps, pkg, app, file]
            if apps.eq_ignore_ascii_case("WindowsApps")
                && starts_ci(pkg, "Claude_")
                && app.eq_ignore_ascii_case("app")
                && file.eq_ignore_ascii_case("claude.exe") =>
        {
            true
        }
        [.., root, ver, file] => {
            root.eq_ignore_ascii_case("AnthropicClaude") && starts_ci(ver, "app-") && file.eq_ignore_ascii_case("claude.exe")
        }
        _ => false,
    }
}

/// For the CLI Desktop runs Code conversations with
/// (`<data dir>\claude-code\<ver>\<build>\claude.exe`): that data dir.
pub fn cli_data_dir(exe: &str) -> Option<PathBuf> {
    let p = parts(exe);
    let n = p.len();
    if n < 6 || is_desktop_exe(exe) || !p[n - 1].eq_ignore_ascii_case("claude.exe") || !p[n - 4].eq_ignore_ascii_case("claude-code") {
        return None;
    }
    Some(PathBuf::from(p[..n - 4].join("\\")))
}

/// Value of --resume (`--resume=<id>` or `--resume <id>`) when it is a uuid.
pub fn resume_arg(cmd: &str) -> Option<String> {
    let mut args = cmd.split([' ', '\t']).filter(|s| !s.is_empty()).map(|a| a.trim_matches('"'));
    while let Some(a) = args.next() {
        let v = if a == "--resume" { args.next() } else { a.strip_prefix("--resume=").map(|v| v.trim_matches('"')) };
        if let Some(v) = v
            && is_uuid(v)
        {
            return Some(v.to_string());
        }
    }
    None
}

pub fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() })
}
