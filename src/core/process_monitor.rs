//! Which Claude Desktop windows are running, and with which data folder.
//! Reads process command lines straight from Windows (no PowerShell/WMI): a few ms.
//!
//! Fails closed: what can't be read is reported as unknown, never as "not running".
use std::path::PathBuf;

use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME, HANDLE, UNICODE_STRING};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use super::cmdline;
use super::paths::normalize;
use super::time::filetime_ms;

#[derive(Clone, Debug, PartialEq)]
pub enum WindowDir {
    /// No --user-data-dir: Desktop's default folder.
    Main,
    Dir(PathBuf),
    /// A Desktop process whose command line couldn't be read.
    Unknown,
}

#[derive(Clone, Debug)]
pub struct DesktopProcess {
    pub pid: u32,
    pub dir: WindowDir,
}

/// A Code conversation Desktop is running right now: its bundled CLI process, started with
/// --resume=<id>. Only the command line and exe path are read; never the process
/// environment, which holds the account's sign-in token.
#[derive(Clone, Debug)]
pub struct CodeSession {
    pub session_id: String,
    pub data_dir: PathBuf,
    /// Filled by the caller.
    pub account_id: String,
    pub started_ms: i64,
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned handle, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn claude_pids() -> Result<Vec<u32>, String> {
    pids_of(&["claude.exe"])
}

/// Pids of every process with one of these names.
fn pids_of(names: &[&str]) -> Result<Vec<u32>, String> {
    // SAFETY: standard Toolhelp enumeration; `pe` lives on our stack with its size set.
    unsafe {
        let snap = Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|e| e.message())?);
        let mut pe = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut out = Vec::new();
        let mut next = Process32FirstW(snap.0, &mut pe);
        while next.is_ok() {
            let n = pe.szExeFile.iter().position(|c| *c == 0).unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..n]);
            if names.iter().any(|x| name.eq_ignore_ascii_case(x)) {
                out.push(pe.th32ProcessID);
            }
            next = Process32NextW(snap.0, &mut pe);
        }
        match next {
            Err(e) if e.code() != ERROR_NO_MORE_FILES.to_hresult() => Err(e.message()),
            _ => Ok(out),
        }
    }
}

enum Opened {
    Ok(Handle, String),
    /// Ended meanwhile, or another Windows user's (it can't touch this user's files).
    Irrelevant,
    Unreadable,
}

fn open(pid: u32) -> Opened {
    // SAFETY: plain queries on a handle we own; buffers outlive the calls.
    unsafe {
        let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => Handle(h),
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Opened::Irrelevant,
            Err(_) => {
                let (mut theirs, mut ours) = (0, 0);
                let known = ProcessIdToSessionId(pid, &mut theirs).is_ok() && ProcessIdToSessionId(GetCurrentProcessId(), &mut ours).is_ok();
                return if known && theirs != ours { Opened::Irrelevant } else { Opened::Unreadable };
            }
        };
        let mut buf = vec![0u16; 32_768];
        let mut n = buf.len() as u32;
        match QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n) {
            Ok(()) => Opened::Ok(h, String::from_utf16_lossy(&buf[..n as usize])),
            Err(_) => Opened::Unreadable,
        }
    }
}

fn command_line(h: &Handle) -> Option<String> {
    const COMMAND_LINE: PROCESSINFOCLASS = PROCESSINFOCLASS(60); // Windows 8.1+
    let mut need = 0u32;
    // SAFETY: a size query, then a query into a buffer of that size, aligned for UNICODE_STRING.
    // The returned pointer is checked to lie inside that buffer before it is read.
    unsafe {
        let _ = NtQueryInformationProcess(h.0, COMMAND_LINE, std::ptr::null_mut(), 0, &mut need);
        if need == 0 || need > 1 << 20 {
            return None;
        }
        let mut buf = vec![0u64; (need as usize).div_ceil(8)];
        let bytes = buf.len() * 8;
        if NtQueryInformationProcess(h.0, COMMAND_LINE, buf.as_mut_ptr().cast(), bytes as u32, &mut need).is_err()
            || bytes < size_of::<UNICODE_STRING>()
        {
            return None;
        }
        let us = &*buf.as_ptr().cast::<UNICODE_STRING>();
        let (base, at, len) = (buf.as_ptr() as usize, us.Buffer.0 as usize, us.Length as usize);
        if at < base || at + len > base + bytes || !at.is_multiple_of(2) {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(us.Buffer.0, len / 2)))
    }
}

pub fn list_desktop_processes() -> Result<Vec<DesktopProcess>, String> {
    let mut out = Vec::new();
    for pid in claude_pids()? {
        let (h, exe) = match open(pid) {
            Opened::Ok(h, exe) => (h, exe),
            Opened::Irrelevant => continue,
            Opened::Unreadable => {
                out.push(DesktopProcess { pid, dir: WindowDir::Unknown });
                continue;
            }
        };
        // Also a Desktop installed somewhere new: Electron's app package sits beside it (the
        // CLI, also claude.exe, has none).
        let electron = || std::path::Path::new(&exe).parent().is_some_and(|d| d.join("resources").join("app.asar").is_file());
        if !cmdline::is_desktop_exe(&exe) && !electron() {
            continue;
        }
        let dir = match command_line(&h) {
            None => WindowDir::Unknown,
            Some(cmd) => match cmdline::user_data_dir_arg(&cmd) {
                Some(d) => WindowDir::Dir(normalize(&d)),
                // A helper process without the flag says nothing about which window it serves.
                None if cmdline::is_helper(&cmd) => continue,
                None => WindowDir::Main,
            },
        };
        out.push(DesktopProcess { pid, dir });
    }
    Ok(out)
}

/// Conversations started fresh in this run carry no id on their command line and are
/// skipped; Desktop resumes them with one after a restart.
pub fn list_code_sessions() -> Vec<CodeSession> {
    let mut out = Vec::new();
    for pid in claude_pids().unwrap_or_default() {
        let Opened::Ok(h, exe) = open(pid) else { continue };
        let Some(dir) = cmdline::cli_data_dir(&exe) else { continue };
        let Some(id) = command_line(&h).and_then(|c| cmdline::resume_arg(&c)) else { continue };
        out.push(CodeSession { session_id: id, data_dir: normalize(&dir), account_id: String::new(), started_ms: creation_ms(&h) });
    }
    out
}

/// Conversations running right now, also those started fresh: Claude Code notes each of its
/// processes in ~/.claude/sessions/<pid>.json.
pub fn running_session_ids(sessions_dir: &std::path::Path) -> Vec<String> {
    // Installed through npm it runs in Node.
    let pids = pids_of(&["claude.exe", "node.exe", "bun.exe"]);
    let noted = std::fs::read_dir(sessions_dir).into_iter().flatten().flatten().filter_map(|e| {
        let pid: u32 = e.file_name().to_str()?.strip_suffix(".json")?.parse().ok()?;
        // The note of a process that crashed stays behind. Unknown what runs: count it.
        if pids.as_ref().is_ok_and(|p| !p.contains(&pid)) {
            return None;
        }
        let j: serde_json::Value = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
        Some(j.get("sessionId")?.as_str()?.to_string())
    });
    noted.chain(list_code_sessions().into_iter().map(|s| s.session_id)).collect()
}

fn creation_ms(h: &Handle) -> i64 {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: four out-structs on our stack.
    if unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) }.is_err() {
        return 0;
    }
    filetime_ms((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) as i64
}
