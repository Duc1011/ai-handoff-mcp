use crate::process::hide_window;
use crate::storage::atomic_write;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "AIHandoffMCP";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct InstanceLock {
    port: u16,
    focus_token: String,
    pid: u32,
}

fn reg_command() -> Command {
    let mut cmd = Command::new("reg.exe");
    hide_window(&mut cmd);
    cmd
}

pub fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\" --minimized", exe_path.to_string_lossy())
}

/// The command Windows runs at sign-in under this app's name, whichever copy registered it.
pub fn registered_command() -> Option<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (key, name) = (wide(RUN_KEY.trim_start_matches(r"HKCU\")), wide(VALUE_NAME));
        let mut buffer = [0u16; 2048];
        let mut bytes = std::mem::size_of_val(&buffer) as u32;
        // SAFETY: both strings end with 0 and `bytes` holds the size of `buffer` in bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status == 0 {
            let text = &buffer[..bytes as usize / 2];
            return Some(String::from_utf16_lossy(text).trim_end_matches('\0').to_string());
        }
    }
    None
}

pub fn is_autostart_enabled() -> bool {
    registered_command().is_some()
}

pub fn set_autostart(exe_path: &Path, enabled: bool) -> Result<(), String> {
    if enabled {
        let cmd_value = format_autostart_command(exe_path);
        let output = reg_command()
            .args([
                "add",
                RUN_KEY,
                "/v",
                VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &cmd_value,
                "/f",
            ])
            .output()
            .map_err(|e| format!("Không thể gọi reg.exe: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let msg = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!("Không thể bật khởi động cùng Windows: {}", msg));
        }
        Ok(())
    } else {
        if !is_autostart_enabled() {
            return Ok(());
        }
        let output = reg_command()
            .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
            .output()
            .map_err(|e| format!("Không thể gọi reg.exe: {}", e))?;

        if !output.status.success() {
            // Re-check to handle missing-value errors cleanly regardless of Windows locale
            if !is_autostart_enabled() {
                return Ok(());
            }
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let msg = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!("Không thể tắt khởi động cùng Windows: {}", msg));
        }
        Ok(())
    }
}

pub fn instance_lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join("app-instance.json")
}

pub fn write_instance_lock(data_dir: &Path, port: u16, focus_token: &str) -> Result<(), String> {
    write_instance_lock_with_pid(data_dir, port, focus_token, std::process::id())
}

fn write_instance_lock_with_pid(
    data_dir: &Path,
    port: u16,
    focus_token: &str,
    pid: u32,
) -> Result<(), String> {
    let lock = InstanceLock {
        port,
        focus_token: focus_token.to_string(),
        pid,
    };
    let json = serde_json::to_string_pretty(&lock)
        .map_err(|e| format!("Không thể serialize app-instance.json: {}", e))?;
    atomic_write(&instance_lock_path(data_dir), &json)
}

fn read_instance_lock(data_dir: &Path) -> Option<InstanceLock> {
    let raw = fs::read_to_string(instance_lock_path(data_dir)).ok()?;
    serde_json::from_str::<InstanceLock>(&raw).ok()
}

pub fn clear_instance_lock(data_dir: &Path) {
    clear_instance_lock_for_pid(data_dir, std::process::id());
}

fn clear_instance_lock_for_pid(data_dir: &Path, expected_pid: u32) {
    let path = instance_lock_path(data_dir);
    if !path.exists() {
        return;
    }
    if let Some(lock) = read_instance_lock(data_dir) {
        if lock.pid == expected_pid {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn try_focus_existing_instance(data_dir: &Path) -> bool {
    let Some(lock) = read_instance_lock(data_dir) else {
        return false;
    };
    if lock.port == 0 || lock.focus_token.is_empty() || lock.pid == std::process::id() {
        return false;
    }

    let url = format!("http://127.0.0.1:{}/api/focus", lock.port);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(600))
        .build();

    match agent
        .post(&url)
        .set("X-Focus-Token", &lock.focus_token)
        .call()
    {
        Ok(resp) => resp.status() == 200,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;

    #[test]
    fn autostart_command_formatting_quotes_path_and_adds_minimized() {
        let p = PathBuf::from(r"C:\Program Files\AI Handoff\AI-Handoff-MCP.exe");
        assert_eq!(
            format_autostart_command(&p),
            r#""C:\Program Files\AI Handoff\AI-Handoff-MCP.exe" --minimized"#
        );
    }

    #[test]
    fn instance_lock_roundtrip_and_pid_safe_clear() {
        let temp = TempDir::new("instance_lock");
        let dir = temp.path().to_path_buf();
        assert_eq!(instance_lock_path(&dir), dir.join("app-instance.json"));

        write_instance_lock_with_pid(&dir, 45678, "tok-abc-123", 11111).unwrap();
        let raw = fs::read_to_string(instance_lock_path(&dir)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["port"], 45678);
        assert_eq!(val["focusToken"], "tok-abc-123");
        assert_eq!(val["pid"], 11111);

        // Non-matching PID must NOT clobber the live instance's lock
        clear_instance_lock_for_pid(&dir, 99999);
        assert!(instance_lock_path(&dir).exists());

        // Matching PID removes the lock cleanly
        clear_instance_lock_for_pid(&dir, 11111);
        assert!(!instance_lock_path(&dir).exists());

        // Missing-file clear is a safe no-op
        clear_instance_lock_for_pid(&dir, 11111);
    }
}
