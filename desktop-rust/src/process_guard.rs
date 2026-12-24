//! Is the program on our port a server this very installation left behind?
//!
//! If the desktop app is ended from outside, its Node server keeps running and holds the port. It
//! may be stopped only when every fact matches the note written at start-up: process id and creation
//! time (together unique on a running system), same installation and port, and a desktop app that
//! has really exited. Anything else is someone else's program and is only reported.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRecord {
    /// Random id that only this server process reports on /health.
    pub instance_id: String,
    pub pid: u32,
    pub created: u64,
    pub parent_pid: u32,
    pub parent_created: u64,
    pub port: u16,
    pub server_file: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PortHolder {
    /// Our own server from a desktop app that is gone: safe to stop.
    Leftover(u32),
    /// Not provably ours. The text says who holds the port, for the user.
    Other(String),
}

pub fn record_path(data_dir: &Path) -> PathBuf {
    data_dir.join("server-process.json")
}

/// Note down the server just started, so a later launch can recognise it.
pub fn remember_server(data_dir: &Path, instance_id: &str, pid: u32, port: u16, server_file: &Path) {
    let parent_pid = std::process::id();
    let (Some(created), Some(parent_created)) = (system::creation_time(pid), system::creation_time(parent_pid)) else {
        return;
    };
    let record = ServerRecord {
        instance_id: instance_id.to_string(),
        pid,
        created,
        parent_pid,
        parent_created,
        port,
        server_file: server_file.to_string_lossy().to_string(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&record) {
        let _ = crate::storage::atomic_write(&record_path(data_dir), &json);
    }
}

pub fn forget_server(data_dir: &Path) {
    let _ = fs::remove_file(record_path(data_dir));
}

/// `server_pid(port, instance_id)` asks whatever answers on the port whether it is that server.
pub fn who_holds_port(
    data_dir: &Path,
    port: u16,
    server_file: &Path,
    server_pid: impl Fn(u16, &str) -> Option<u32>,
) -> PortHolder {
    let record: Option<ServerRecord> =
        fs::read_to_string(record_path(data_dir)).ok().and_then(|raw| serde_json::from_str(&raw).ok());
    let owner = system::port_owner(port).or_else(|| server_pid(port, &record.as_ref()?.instance_id));
    match judge(owner, record.as_ref(), port, &server_file.to_string_lossy(), system::creation_time) {
        Ok(pid) => PortHolder::Leftover(pid),
        Err(reason) => {
            let who = match owner {
                Some(pid) => {
                    format!("{} (PID {})", system::process_name(pid).unwrap_or_else(|| "một chương trình".to_string()), pid)
                }
                None => "một chương trình khác".to_string(),
            };
            PortHolder::Other(format!("{} đang dùng cổng này{}", who, reason))
        }
    }
}

/// The decision itself, separate from Windows so that every case can be tested.
fn judge(
    owner: Option<u32>,
    record: Option<&ServerRecord>,
    port: u16,
    server_file: &str,
    creation_time: impl Fn(u32) -> Option<u64>,
) -> Result<u32, &'static str> {
    let (Some(pid), Some(r)) = (owner, record) else {
        return Err("");
    };
    let is_our_server = r.pid == pid
        && r.port == port
        && r.server_file.eq_ignore_ascii_case(server_file)
        && creation_time(pid) == Some(r.created);
    if !is_our_server {
        return Err("");
    }
    if creation_time(r.parent_pid) == Some(r.parent_created) {
        return Err(", thuộc một cửa sổ AI Handoff MCP khác vẫn đang mở");
    }
    Ok(pid)
}

#[cfg(windows)]
mod system {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const STILL_ACTIVE: u32 = 259;

    struct Process(HANDLE);

    impl Process {
        fn open(pid: u32) -> Option<Self> {
            // SAFETY: plain call without pointers; a null result means the process cannot be opened.
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            (!handle.is_null()).then_some(Self(handle))
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: the handle came from OpenProcess and is closed exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Creation time of a process that is still running, in 100 ns units.
    pub fn creation_time(pid: u32) -> Option<u64> {
        let process = Process::open(pid)?;
        let mut code = 0u32;
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the handle is valid and every pointer refers to a live local of the right type.
        let ok = unsafe {
            GetExitCodeProcess(process.0, &mut code) != 0
                && GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) != 0
        };
        (ok && code == STILL_ACTIVE)
            .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    pub fn process_name(pid: u32) -> Option<String> {
        let process = Process::open(pid)?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        // SAFETY: `length` holds the capacity of `buffer`; the call writes at most that many units.
        let ok = unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut length) };
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        (ok != 0).then(|| path.rsplit('\\').next().unwrap_or(&path).to_string())
    }

    /// Process listening on this IPv4 port.
    pub fn port_owner(port: u16) -> Option<u32> {
        let mut size = 0u32;
        let query = |table: *mut core::ffi::c_void, size: &mut u32| {
            // SAFETY: `table` is null (size query) or a buffer of `size` bytes.
            unsafe { GetExtendedTcpTable(table, size, 0, u32::from(AF_INET), TCP_TABLE_OWNER_PID_LISTENER, 0) }
        };
        query(std::ptr::null_mut(), &mut size);
        // The table can grow between the two calls, so leave some room. u32 keeps it aligned.
        size += 4096;
        let mut buffer = vec![0u32; size as usize / 4 + 1];
        if query(buffer.as_mut_ptr().cast(), &mut size) != NO_ERROR {
            return None;
        }
        let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
        // SAFETY: on success the buffer holds the entry count followed by that many rows. The type
        // declares a single row, so the pointer is taken without going through a reference to it.
        let rows: &[MIB_TCPROW_OWNER_PID] = unsafe {
            std::slice::from_raw_parts(std::ptr::addr_of!((*table).table).cast(), (*table).dwNumEntries as usize)
        };
        let row = rows.iter().find(|row| u16::from_be(row.dwLocalPort as u16) == port)?;
        // 0 means that the system does not know.
        (row.dwOwningPid != 0).then_some(row.dwOwningPid)
    }
}

/// The app is made for Windows. This part lets the rest be developed and tested elsewhere.
#[cfg(not(windows))]
mod system {
    pub fn creation_time(pid: u32) -> Option<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
        stat.rsplit(')').next()?.split_whitespace().nth(19)?.parse().ok()
    }

    pub fn process_name(_pid: u32) -> Option<String> {
        None
    }

    pub fn port_owner(_port: u16) -> Option<u32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r"C:\ai-handoff-mcp\src\server.mjs";

    fn record() -> ServerRecord {
        ServerRecord {
            instance_id: "id".to_string(),
            pid: 40,
            created: 1000,
            parent_pid: 30,
            parent_created: 900,
            port: 8123,
            server_file: FILE.to_string(),
        }
    }

    fn running(list: &'static [(u32, u64)]) -> impl Fn(u32) -> Option<u64> {
        move |pid| list.iter().find(|(p, _)| *p == pid).map(|(_, t)| *t)
    }

    #[test]
    fn only_a_fully_matching_leftover_may_be_stopped() {
        let r = record();
        assert_eq!(judge(Some(40), Some(&r), 8123, FILE, running(&[(40, 1000)])), Ok(40));
        // Windows reused the desktop app's old process id: that app is still gone.
        assert_eq!(judge(Some(40), Some(&r), 8123, FILE, running(&[(40, 1000), (30, 5000)])), Ok(40));
    }

    #[test]
    fn anything_uncertain_is_left_running() {
        let r = record();
        let alive = [(40u32, 1000u64), (30, 900)];
        let lookup = |pid: u32| alive.iter().find(|(p, _)| *p == pid).map(|(_, t)| *t);
        assert!(judge(Some(40), Some(&r), 8123, FILE, lookup).is_err(), "its desktop app still runs");
        assert!(judge(Some(40), Some(&r), 8123, FILE, running(&[(40, 2000)])).is_err(), "process id was reused");
        assert!(judge(Some(41), Some(&r), 8123, FILE, running(&[(41, 1000)])).is_err(), "another process");
        assert!(judge(Some(40), Some(&r), 9000, FILE, running(&[(40, 1000)])).is_err(), "another port");
        let other = r"D:\copy\ai-handoff-mcp\src\server.mjs";
        assert!(judge(Some(40), Some(&r), 8123, other, running(&[(40, 1000)])).is_err(), "another installation");
        assert!(judge(Some(40), None, 8123, FILE, running(&[(40, 1000)])).is_err(), "no record (v1.0.0 server)");
        assert!(judge(None, Some(&r), 8123, FILE, running(&[(40, 1000)])).is_err(), "owner unknown");
    }

    #[test]
    fn this_process_has_a_stable_creation_time() {
        let me = std::process::id();
        let first = system::creation_time(me);
        assert!(first.is_some());
        assert_eq!(first, system::creation_time(me));
        assert_eq!(system::creation_time(u32::MAX - 7), None);
    }

    #[cfg(windows)]
    #[test]
    fn finds_the_process_listening_on_a_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(system::port_owner(port), Some(std::process::id()));
        assert!(system::process_name(std::process::id()).unwrap().ends_with(".exe"));
        drop(listener);
    }
}
