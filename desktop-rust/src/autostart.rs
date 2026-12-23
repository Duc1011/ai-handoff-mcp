use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\" --minimized", exe_path.to_string_lossy())
}

pub fn is_autostart_enabled() -> bool {
    let Ok(output) = reg_command()
        .args(["query", RUN_KEY, "/v", VALUE_NAME])
        .output()
    else {
        return false;
    };
    output.status.success()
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
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("Không thể tạo thư mục {}: {}", data_dir.display(), e))?;

    let lock = InstanceLock {
        port,
        focus_token: focus_token.to_string(),
        pid,
    };
    let json = serde_json::to_string_pretty(&lock)
        .map_err(|e| format!("Không thể serialize app-instance.json: {}", e))?;

    let target = instance_lock_path(data_dir);
    let tmp = data_dir.join(format!("app-instance.json.tmp.{}", pid));
    fs::write(&tmp, json.as_bytes())
        .map_err(|e| format!("Không thể ghi file tạm lock: {}", e))?;

    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Không thể cập nhật app-instance.json: {}", err));
    }

    Ok(())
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
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ai_handoff_autostart_test_{}_{}_{}",
            label,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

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
        let dir = make_temp_dir("lock");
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

        let _ = fs::remove_dir_all(&dir);
    }
}
