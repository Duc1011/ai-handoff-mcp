use crate::project::{clean_project_dir, project_key, same_project};
use crate::storage::{atomic_write, read_text};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SERVER_PORT: u16 = 8123;
pub const DEFAULT_COMMAND_TIMEOUT: u64 = 30_000;
pub const DEFAULT_MAX_OUTPUT: u64 = 1_048_576;
/// 2 = v1.0.1: only the open project and MCP_EXTRA_ROOTS grant access, the shell starts off.
const CONFIG_VERSION: u32 = 2;
const MAX_RECENT_PROJECTS: usize = 8;
/// Placeholder in .env.example. The server refuses it, because anyone can read it on GitHub.
const SAMPLE_API_KEY: &str = "CHANGE_ME_GENERATE_32_BYTE_KEY";

const FORWARDING_HEADERS: [&str; 4] = [
    "x-forwarded-for",
    "cf-connecting-ip",
    "x-real-ip",
    "forwarded",
];

#[derive(Debug, Clone)]
pub struct EnvConfig {
    pub port: u16,
    pub active_project: Option<String>,
    /// Folders the user granted on purpose, on top of the open project.
    pub extra_roots: Vec<String>,
    /// Projects opened before. A convenience list only: it grants nothing.
    pub recent_projects: Vec<String>,
    pub denied_paths: Vec<String>,
    pub shell_enabled: bool,
    pub audit_detail: bool,
    pub command_timeout: u64,
    pub max_output: u64,
    pub api_key: String,
    pub data_dir_env: String,
    pub fallback_order: Vec<String>,
    pub autostart_server: bool,
    pub notifications_enabled: bool,
    pub language: String,
    /// Settings this app does not manage, written back unchanged.
    pub other: BTreeMap<String, String>,
}

impl Default for EnvConfig {
    fn default() -> Self {
        Self {
            port: 0,
            active_project: None,
            extra_roots: Vec::new(),
            recent_projects: Vec::new(),
            denied_paths: Vec::new(),
            shell_enabled: false,
            audit_detail: false,
            command_timeout: 0,
            max_output: 0,
            api_key: String::new(),
            data_dir_env: String::new(),
            fallback_order: Vec::new(),
            autostart_server: false,
            notifications_enabled: true,
            language: "vi".to_string(),
            other: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicConfig {
    pub port: u16,
    pub active_project: Option<String>,
    pub allowed_roots: Vec<String>,
    pub extra_roots: Vec<String>,
    pub recent_projects: Vec<String>,
    pub denied_paths: Vec<String>,
    pub shell_enabled: bool,
    pub audit_detail: bool,
    pub command_timeout: u64,
    pub max_output: u64,
    pub api_key: String,
    pub fallback_order: Vec<String>,
    pub autostart_server: bool,
    pub notifications_enabled: bool,
    pub language: String,
}

/// What changed when settings from v1.0.0 were upgraded, shown once in the app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeNotice {
    /// Folders the AI could reach until now, besides the open project.
    pub removed_roots: Vec<String>,
    pub shell_disabled: bool,
    /// v1.0.0 registered itself to start with Windows without asking.
    pub starts_with_windows: bool,
    /// hub.json that only the v1.0.0 desktop app used because MCP_DATA_DIR pointed elsewhere.
    #[serde(default)]
    pub separate_history: Option<String>,
}

impl UpgradeNotice {
    pub fn has_news(&self) -> bool {
        !self.removed_roots.is_empty() || self.shell_disabled || self.starts_with_windows || self.separate_history.is_some()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectedSensitive {
    pub path: String,
    pub label: String,
    pub locked: bool,
}

impl EnvConfig {
    pub fn has_private_key(&self) -> bool {
        !matches!(self.api_key.trim(), "" | SAMPLE_API_KEY)
    }

    /// The one rule for folder access, same as in src/config.mjs: the open project plus the
    /// folders granted on purpose. Opening another project therefore drops the previous one.
    pub fn allowed_roots(&self) -> Vec<String> {
        unique_paths(self.active_project.iter().chain(&self.extra_roots).cloned().collect())
    }

    /// Open a project. Extra folders were granted for the previous one, so they do not carry over.
    pub fn open_project(&mut self, dir: &str) -> Vec<String> {
        let is_new = !self.active_project.as_deref().is_some_and(|p| same_project(p, dir));
        let dropped = if is_new { std::mem::take(&mut self.extra_roots) } else { Vec::new() };
        self.active_project = Some(dir.to_string());
        let mut recent = vec![dir.to_string()];
        recent.append(&mut self.recent_projects);
        self.recent_projects = unique_paths(recent);
        self.recent_projects.truncate(MAX_RECENT_PROJECTS);
        dropped
    }

    pub fn to_public(&self) -> PublicConfig {
        PublicConfig {
            port: self.port,
            active_project: self.active_project.clone(),
            allowed_roots: self.allowed_roots(),
            extra_roots: self.extra_roots.clone(),
            recent_projects: self.recent_projects.clone(),
            denied_paths: self.denied_paths.clone(),
            shell_enabled: self.shell_enabled,
            audit_detail: self.audit_detail,
            command_timeout: self.command_timeout,
            max_output: self.max_output,
            api_key: self.api_key.clone(),
            fallback_order: self.fallback_order.clone(),
            autostart_server: self.autostart_server,
            notifications_enabled: self.notifications_enabled,
            language: normalize_language(Some(&self.language)),
        }
    }
}

pub fn generate_key() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS RNG failed");
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    for i in 0..max_len {
        let ab = if i < a.len() { a[i] } else { 0 };
        let bb = if i < b.len() { b[i] } else { 0 };
        diff |= ab ^ bb;
    }
    diff == 0
}

pub fn validate_app_token(provided: Option<&str>, expected: &str) -> bool {
    match provided {
        Some(token) if !expected.is_empty() => constant_time_eq(token.as_bytes(), expected.as_bytes()),
        _ => false,
    }
}

pub fn is_forwarding_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    FORWARDING_HEADERS.iter().any(|h| *h == lower)
}

pub fn has_forwarding_header<'a>(header_names: impl IntoIterator<Item = &'a str>) -> bool {
    header_names.into_iter().any(is_forwarding_header)
}

pub fn strip_quotes(str_val: &str) -> String {
    let s = str_val.trim();
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return s[1..s.len() - 1].trim().to_string();
        }
    }
    s.to_string()
}

/// The folder's real location (links resolved), written the way settings and history store it.
pub fn canonical_clean_dir(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    clean_project_dir(&resolved.to_string_lossy())
}

pub fn unique_paths(list: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let cleaned = list.iter().map(|raw| clean_project_dir(raw));
    cleaned.filter(|path| !path.is_empty() && seen.insert(project_key(path))).collect()
}

/// Folder lists are separated by `,` or `;`. Those characters are legal in folder names
/// ("C,C++,C#"), so a list with such a name is written with `|`, which Windows never allows.
pub fn split_path_list(value: &str) -> Vec<String> {
    let separators: &[char] = if value.contains('|') { &['|'] } else { &[';', ','] };
    value.split(separators).map(strip_quotes).filter(|s| !s.is_empty()).collect()
}

fn join_path_list(paths: &[String]) -> String {
    if !paths.iter().any(|p| p.contains([',', ';'])) {
        return paths.join(",");
    }
    let joined = paths.join("|");
    if paths.len() == 1 {
        joined + "|"
    } else {
        joined
    }
}

/// Parse `.env` content verbatim without unescaping Windows backslashes inside quotes,
/// matching `src/config.mjs`.
pub fn parse_env_content(raw: &str) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    for original_line in raw.lines() {
        let line = original_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let without_export = line
            .strip_prefix("export ")
            .map(str::trim)
            .unwrap_or(line);
        let Some(eq_idx) = without_export.find('=') else {
            continue;
        };
        if eq_idx == 0 {
            continue;
        }
        let key = without_export[..eq_idx].trim();
        if key.is_empty() {
            continue;
        }
        let mut value = without_export[eq_idx + 1..].trim().to_string();
        if value.len() >= 2 {
            let bytes = value.as_bytes();
            if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
                || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
            {
                value = value[1..value.len() - 1].to_string();
            } else {
                // Strip inline comment starting with whitespace + '#'
                let mut comment_pos = None;
                let mut prev_ws = false;
                for (i, ch) in value.char_indices() {
                    if prev_ws && ch == '#' {
                        comment_pos = Some(i);
                        break;
                    }
                    prev_ws = ch.is_whitespace();
                }
                if let Some(idx) = comment_pos {
                    value = value[..idx].trim().to_string();
                }
            }
        }
        result.insert(key.to_string(), value);
    }
    result
}

/// Empty when the file does not exist. A file that cannot be read is an error: treating it as empty
/// would replace the user's settings and key with defaults on the next save.
fn parse_env_file(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let raw = read_text(path).map_err(|e| format!("Không thể đọc {}: {}", path.display(), e))?;
    Ok(raw.map(|text| parse_env_content(&text)).unwrap_or_default())
}

/// Format an `.env` value safely while preserving Windows backslashes verbatim.
pub fn format_env_value(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let needs_quotes = raw.chars().any(|c| {
        c.is_whitespace() || matches!(c, ';' | '#' | '"' | '\'' | '\\' | '=')
    });
    if !needs_quotes {
        return raw.to_string();
    }
    if !raw.contains('"') {
        return format!("\"{}\"", raw);
    }
    if !raw.contains('\'') {
        return format!("'{}'", raw);
    }
    format!("\"{}\"", raw.replace('"', ""))
}

pub fn normalize_language(raw: Option<&str>) -> String {
    let cleaned = raw.unwrap_or("").trim().to_ascii_lowercase();
    if cleaned == "en" || cleaned.starts_with("en-") || cleaned.starts_with("en_") {
        "en".to_string()
    } else {
        "vi".to_string()
    }
}

pub fn parse_bool(value: Option<&str>, fallback: bool) -> bool {
    let Some(v) = value else {
        return fallback;
    };
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        "" => fallback,
        _ => fallback,
    }
}

pub fn parse_u64(value: Option<&str>, fallback: u64) -> u64 {
    value
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(fallback)
}

pub fn home_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("HOME") {
        return PathBuf::from(p);
    }
    PathBuf::from(".")
}

const MANAGED_KEYS: [&str; 22] = [
    "MCP_TRANSPORT", "PORT", "MCP_PORT", "MCP_HOST", "MCP_API_KEY", "MCP_NO_AUTH", "MCP_ACTIVE_PROJECT",
    "MCP_EXTRA_ROOTS", "MCP_ALLOWED_ROOTS", "MCP_RECENT_PROJECTS", "MCP_DENY_PATHS", "MCP_ENABLE_SHELL",
    "MCP_COMMAND_TIMEOUT", "MCP_MAX_OUTPUT", "MCP_AUDIT_DETAIL", "MCP_FALLBACK_ORDER", "MCP_AUTOSTART_SERVER",
    "MCP_AUTOSTART_INITIALIZED", "MCP_NOTIFICATIONS", "MCP_LANG", "MCP_DATA_DIR", "MCP_CONFIG_VERSION",
];

pub fn serialize_env_config(env_file: &Path, cfg: &EnvConfig) -> String {
    let mut deny_list = vec![env_file.to_string_lossy().to_string()];
    deny_list.extend(cfg.denied_paths.iter().cloned());
    let deny_list = unique_paths(deny_list);
    let active_project = cfg.active_project.as_deref().map(clean_project_dir).unwrap_or_default();
    let api_key = if cfg.has_private_key() { cfg.api_key.trim().to_string() } else { generate_key() };
    let or_default = |value: u64, default: u64| if value > 0 { value } else { default };
    let list = |paths: &[String]| format_env_value(&join_path_list(paths));

    let mut lines = vec![
        "# AI Handoff MCP — File cấu hình (quản lý bởi ứng dụng desktop)".to_string(),
        "# Cảnh báo: KHÔNG chia sẻ file này hoặc đưa lên Git công khai.".to_string(),
        String::new(),
        "MCP_TRANSPORT=http".to_string(),
        format!("PORT={}", cfg.port),
        "MCP_HOST=127.0.0.1".to_string(),
        String::new(),
        "# Khóa xác thực Bearer (giữ bí mật)".to_string(),
        format!("MCP_API_KEY={}", format_env_value(&api_key)),
        String::new(),
        "# Dự án đang mở và các thư mục cấp thêm quyền. AI chỉ đọc / sửa file trong các thư mục này.".to_string(),
        format!("MCP_ACTIVE_PROJECT={}", format_env_value(&active_project)),
        format!("MCP_EXTRA_ROOTS={}", list(&cfg.extra_roots)),
        "# Bản ghi lại quyền đang áp dụng cho phiên bản cũ. Muốn cấp thêm, sửa MCP_EXTRA_ROOTS.".to_string(),
        format!("MCP_ALLOWED_ROOTS={}", list(&cfg.allowed_roots())),
        format!("MCP_DENY_PATHS={}", list(&deny_list)),
        "# Các dự án đã mở gần đây, chỉ để mở lại nhanh, không cấp quyền".to_string(),
        format!("MCP_RECENT_PROJECTS={}", list(&cfg.recent_projects)),
        String::new(),
        "# Lệnh shell chạy với toàn bộ quyền của tài khoản Windows, không bị giới hạn trong thư mục dự án".to_string(),
        format!("MCP_ENABLE_SHELL={}", cfg.shell_enabled),
        format!("MCP_COMMAND_TIMEOUT={}", or_default(cfg.command_timeout, DEFAULT_COMMAND_TIMEOUT)),
        format!("MCP_MAX_OUTPUT={}", or_default(cfg.max_output, DEFAULT_MAX_OUTPUT)),
        String::new(),
        "# true: Audit Log lưu cả nội dung tham số (lệnh, đoạn mã, tóm tắt)".to_string(),
        format!("MCP_AUDIT_DETAIL={}", cfg.audit_detail),
        String::new(),
        "# Chuyển tiếp & Tự khởi động".to_string(),
        format!(
            "MCP_FALLBACK_ORDER={}",
            crate::router::parse_fallback_order(Some(&cfg.fallback_order.join(","))).join(",")
        ),
        format!("MCP_AUTOSTART_SERVER={}", cfg.autostart_server),
        format!("MCP_NOTIFICATIONS={}", cfg.notifications_enabled),
        format!("MCP_LANG={}", normalize_language(Some(&cfg.language))),
        "# Giữ lại để v1.0.0 không tự đăng ký khởi động cùng Windows".to_string(),
        "MCP_AUTOSTART_INITIALIZED=true".to_string(),
        format!("MCP_CONFIG_VERSION={}", CONFIG_VERSION),
    ];

    if !cfg.data_dir_env.trim().is_empty() {
        lines.push(String::new());
        lines.push("# Thư mục dữ liệu".to_string());
        lines.push(format!("MCP_DATA_DIR={}", format_env_value(cfg.data_dir_env.trim())));
    }
    if !cfg.other.is_empty() {
        lines.push(String::new());
        lines.push("# Thiết lập khác".to_string());
        lines.extend(cfg.other.iter().map(|(k, v)| format!("{}={}", k, format_env_value(v))));
    }

    lines.push(String::new());
    lines.join("\n")
}

pub fn write_env_config(
    env_file: &Path,
    cfg: &EnvConfig,
    create_backup: bool,
) -> Result<Option<String>, String> {
    let backup_path = if create_backup && env_file.exists() {
        let stamp = Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ");
        let bp = format!("{}.backup.{}", env_file.to_string_lossy(), stamp);
        fs::copy(env_file, &bp).map_err(|e| format!("Không thể sao lưu .env cũ: {}", e))?;
        Some(bp)
    } else {
        None
    };
    // Running servers re-read .env when it changes, so they must never see a half-written file.
    atomic_write(env_file, &serialize_env_config(env_file, cfg))?;
    Ok(backup_path)
}

pub fn read_config(env_file: &Path) -> Result<EnvConfig, String> {
    Ok(config_from_map(env_file, parse_env_file(env_file)?))
}

fn config_from_map(env_file: &Path, map: BTreeMap<String, String>) -> EnvConfig {
    let get = |key: &str| map.get(key).map(String::as_str);
    let paths = |key: &str| unique_paths(get(key).map(split_path_list).unwrap_or_default());
    let port = get("PORT")
        .or_else(|| get("MCP_PORT"))
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p >= 1)
        .unwrap_or(DEFAULT_SERVER_PORT);

    let mut denied_paths = vec![env_file.to_string_lossy().to_string()];
    denied_paths.extend(paths("MCP_DENY_PATHS"));

    EnvConfig {
        port,
        active_project: get("MCP_ACTIVE_PROJECT").map(clean_project_dir).filter(|s| !s.is_empty()),
        extra_roots: paths("MCP_EXTRA_ROOTS"),
        recent_projects: paths("MCP_RECENT_PROJECTS"),
        denied_paths: unique_paths(denied_paths),
        shell_enabled: parse_bool(get("MCP_ENABLE_SHELL"), false),
        audit_detail: parse_bool(get("MCP_AUDIT_DETAIL"), false),
        command_timeout: parse_u64(get("MCP_COMMAND_TIMEOUT"), DEFAULT_COMMAND_TIMEOUT),
        max_output: parse_u64(get("MCP_MAX_OUTPUT"), DEFAULT_MAX_OUTPUT),
        api_key: get("MCP_API_KEY").map(|s| s.trim().to_string()).unwrap_or_default(),
        data_dir_env: get("MCP_DATA_DIR").map(|s| s.trim().to_string()).unwrap_or_default(),
        fallback_order: crate::router::parse_fallback_order(get("MCP_FALLBACK_ORDER")),
        autostart_server: parse_bool(get("MCP_AUTOSTART_SERVER"), true),
        notifications_enabled: parse_bool(get("MCP_NOTIFICATIONS"), true),
        language: normalize_language(get("MCP_LANG")),
        other: map
            .iter()
            .filter(|(k, _)| !MANAGED_KEYS.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

/// Settings from v1.0.0 kept access to every project ever opened and had the shell on without
/// asking. Reset both once, keep a backup, and report what changed so the user can undo it.
pub fn upgrade_env_file(env_file: &Path) -> Result<Option<UpgradeNotice>, String> {
    let map = parse_env_file(env_file)?;
    let version = map.get("MCP_CONFIG_VERSION").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(1);
    if map.is_empty() || version >= CONFIG_VERSION {
        return Ok(None);
    }
    let old_roots = unique_paths(map.get("MCP_ALLOWED_ROOTS").map(|s| split_path_list(s)).unwrap_or_default());
    let shell_was_on = parse_bool(map.get("MCP_ENABLE_SHELL").map(String::as_str), true);

    let mut cfg = config_from_map(env_file, map);
    let active = cfg.active_project.clone().unwrap_or_default();
    // A folder such as "C,C++,C#" was split into pieces by v1.0.0; only real folders are worth showing.
    let is_folder = |r: &String| Path::new(r).is_absolute() && Path::new(r).is_dir();
    let removed_roots: Vec<String> =
        old_roots.into_iter().filter(|r| !same_project(r, &active) && is_folder(r)).collect();
    let known = cfg.active_project.iter().chain(&removed_roots).chain(&cfg.recent_projects).cloned().collect();
    cfg.recent_projects = unique_paths(known);
    cfg.recent_projects.truncate(MAX_RECENT_PROJECTS);
    cfg.shell_enabled = false;
    write_env_config(env_file, &cfg, true)?;
    Ok(Some(UpgradeNotice { removed_roots, shell_disabled: shell_was_on, ..UpgradeNotice::default() }))
}

/// Same rule as src/config.mjs, so the desktop app and every server use one data folder.
pub fn resolve_data_dir(root_dir: &Path, data_dir_env: &str) -> PathBuf {
    let raw = strip_quotes(data_dir_env);
    if raw.is_empty() {
        return root_dir.join("data");
    }
    let expanded = match raw.strip_prefix('~') {
        Some("") => home_dir(),
        Some(rest) if rest.starts_with(['/', '\\']) => home_dir().join(&rest[1..]),
        _ => root_dir.join(&raw),
    };
    PathBuf::from(clean_project_dir(&expanded.to_string_lossy()))
}

pub fn detect_sensitive_paths(env_file: &Path) -> Vec<DetectedSensitive> {
    let home = home_dir();
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    let mut push = |path: PathBuf, label: &str, locked: bool, check_exists: bool| {
        if check_exists && fs::symlink_metadata(&path).is_err() {
            return;
        }
        let p_str = clean_project_dir(&path.to_string_lossy());
        let key = project_key(&p_str);
        if seen.insert(key) {
            out.push(DetectedSensitive {
                path: p_str,
                label: label.to_string(),
                locked,
            });
        }
    };

    push(
        env_file.to_path_buf(),
        "File .env của server (bắt buộc khóa)",
        true,
        false,
    );

    let home_sensitive = [
        ".ssh",
        ".gnupg",
        ".aws",
        ".azure",
        ".kube",
        ".docker",
        ".config\\gcloud",
        ".config\\gh",
        ".npmrc",
        ".pypirc",
        ".netrc",
        ".git-credentials",
        ".mozilla",
    ];
    for rel in home_sensitive {
        push(home.join(rel), rel, false, true);
    }

    if cfg!(windows) {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        let app_data = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));

        let win_paths = [
            (local_app_data.join("Google").join("Chrome").join("User Data"), "Chrome User Data"),
            (local_app_data.join("Chromium").join("User Data"), "Chromium User Data"),
            (local_app_data.join("Microsoft").join("Edge").join("User Data"), "Edge User Data"),
            (local_app_data.join("BraveSoftware").join("Brave-Browser").join("User Data"), "Brave User Data"),
            (app_data.join("Mozilla").join("Firefox"), "Firefox Profile"),
            (app_data.join("Microsoft").join("Credentials"), "Windows Credentials (Roaming)"),
            (app_data.join("Microsoft").join("Protect"), "Windows Protect (Roaming)"),
            (local_app_data.join("Microsoft").join("Credentials"), "Windows Credentials (Local)"),
            (local_app_data.join("Microsoft").join("Protect"), "Windows Protect (Local)"),
        ];
        for (p, label) in win_paths {
            push(p, label, false, true);
        }
    }

    out
}

pub fn ensure_env_initialized(env_file: &Path) -> Result<(), String> {
    if env_file.exists() {
        return Ok(());
    }

    let sensitive: Vec<String> = detect_sensitive_paths(env_file)
        .into_iter()
        .map(|s| s.path)
        .collect();

    let cfg = EnvConfig {
        port: DEFAULT_SERVER_PORT,
        denied_paths: sensitive,
        api_key: generate_key(),
        autostart_server: true,
        ..EnvConfig::default()
    };
    write_env_config(env_file, &cfg, false)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn reread(env_file: &Path, text: &str) -> EnvConfig {
        config_from_map(env_file, parse_env_content(text))
    }

    #[test]
    fn env_roundtrip_preserves_windows_backslashes_and_every_setting() {
        let env_file = PathBuf::from(r"C:\Users\ADMIN\AppData\ai-handoff\.env");
        let cfg = EnvConfig {
            port: 8125,
            active_project: Some(r"D:\My Projects\App One".to_string()),
            extra_roots: strings(&[r"C:\Users\ADMIN\Source"]),
            recent_projects: strings(&[r"D:\My Projects\App One", r"D:\Old"]),
            denied_paths: strings(&[r"C:\Users\ADMIN\.ssh"]),
            shell_enabled: true,
            audit_detail: true,
            command_timeout: 45_000,
            max_output: 2_097_152,
            api_key: "api_secret_key".to_string(),
            data_dir_env: r"C:\Users\ADMIN\data".to_string(),
            fallback_order: strings(&["cli", "app"]),
            autostart_server: false,
            notifications_enabled: false,
            language: "vi".to_string(),
            other: BTreeMap::from([("MCP_SHELL_ENV_ALLOW".to_string(), "FOO,BAR".to_string())]),
        };

        let text = serialize_env_config(&env_file, &cfg);
        assert!(text.contains(r#"MCP_ACTIVE_PROJECT="D:\My Projects\App One""#));
        assert!(text.contains(r#"MCP_ALLOWED_ROOTS="D:\My Projects\App One,C:\Users\ADMIN\Source""#));

        let back = reread(&env_file, &text);
        assert_eq!(back.port, 8125);
        assert_eq!(back.active_project, cfg.active_project);
        assert_eq!(back.extra_roots, cfg.extra_roots);
        assert_eq!(back.recent_projects, cfg.recent_projects);
        assert_eq!(back.denied_paths, strings(&[r"C:\Users\ADMIN\AppData\ai-handoff\.env", r"C:\Users\ADMIN\.ssh"]));
        assert!(back.shell_enabled && back.audit_detail && !back.autostart_server && !back.notifications_enabled);
        assert_eq!(back.to_public().notifications_enabled, false);
        assert_eq!((back.command_timeout, back.max_output), (45_000, 2_097_152));
        assert_eq!(back.api_key, "api_secret_key");
        assert_eq!(back.data_dir_env, cfg.data_dir_env);
        assert_eq!(back.fallback_order, strings(&["cli", "app"]));
        assert_eq!(back.other, cfg.other);
    }

    #[test]
    fn v1_1_0_env_without_notifications_key_defaults_to_enabled() {
        let env_file = PathBuf::from(r"C:\app\.env");
        let v110 = "PORT=8123\nMCP_API_KEY=secret_key\nMCP_CONFIG_VERSION=2\n";
        let cfg = reread(&env_file, v110);
        assert!(cfg.notifications_enabled);
        assert!(cfg.to_public().notifications_enabled);
        let pub_json = serde_json::to_value(cfg.to_public()).unwrap();
        assert_eq!(pub_json["notificationsEnabled"], serde_json::json!(true));
    }

    #[test]
    fn folder_names_with_commas_survive_the_env_file() {
        let env_file = PathBuf::from(r"C:\app\.env");
        let cfg = EnvConfig {
            port: 8123,
            active_project: Some(r"C:\Users\ADMIN\C,C++,C#".to_string()),
            denied_paths: strings(&[r"C:\Users\ADMIN\C,C++,C#\secret"]),
            ..EnvConfig::default()
        };
        let back = reread(&env_file, &serialize_env_config(&env_file, &cfg));
        assert_eq!(back.active_project, cfg.active_project);
        assert_eq!(back.allowed_roots(), strings(&[r"C:\Users\ADMIN\C,C++,C#"]));
        assert_eq!(back.denied_paths, strings(&[r"C:\app\.env", r"C:\Users\ADMIN\C,C++,C#\secret"]));
        // A single name of this kind must not be split either.
        assert_eq!(split_path_list(&join_path_list(&cfg.denied_paths)), cfg.denied_paths);
    }

    #[test]
    fn opening_another_project_drops_access_to_the_previous_one() {
        let mut cfg = EnvConfig::default();
        cfg.open_project(r"C:\A");
        cfg.extra_roots = strings(&[r"D:\libs"]);
        assert_eq!(cfg.allowed_roots(), strings(&[r"C:\A", r"D:\libs"]));

        assert!(cfg.open_project("c:/a/").is_empty(), "reopening the same project keeps its extra folders");
        assert_eq!(cfg.extra_roots.len(), 1);

        assert_eq!(cfg.open_project(r"C:\B"), strings(&[r"D:\libs"]));
        assert_eq!(cfg.allowed_roots(), strings(&[r"C:\B"]));
        assert_eq!(cfg.recent_projects.len(), 2);
    }

    #[test]
    fn settings_from_v1_0_0_lose_old_grants_and_the_silent_shell() {
        let dir = TempDir::new("env_upgrade");
        let env_file = dir.join(".env");
        let folder = |name: &str| {
            fs::create_dir_all(dir.join(name)).unwrap();
            canonical_clean_dir(&dir.join(name))
        };
        let (a, b, split) = (folder("a"), folder("b"), folder("C,C++,C#"));
        let v1 = [
            "PORT=9001\nMCP_API_KEY=keep_me\nMCP_NO_AUTH=false".to_string(),
            format!("MCP_ACTIVE_PROJECT=\"{}\"\nMCP_ALLOWED_ROOTS=\"{},{},{},{}\"", b, b, a, split, dir.join("gone").display()),
            "MCP_DENY_PATHS=\"/home/me/.ssh\"\nMCP_ENABLE_SHELL=true\nMCP_AUTOSTART_INITIALIZED=true\n".to_string(),
        ]
        .join("\n");
        fs::write(&env_file, &v1).unwrap();

        let notice = upgrade_env_file(&env_file).unwrap().expect("an upgrade happened");
        assert_eq!(notice.removed_roots, [a.clone()], "missing folders and pieces of names are not listed");
        assert!(notice.shell_disabled);

        let cfg = read_config(&env_file).unwrap();
        assert_eq!((cfg.port, cfg.api_key.as_str()), (9001, "keep_me"));
        assert_eq!(cfg.allowed_roots(), [b.clone()]);
        assert_eq!(cfg.recent_projects, [b, a]);
        assert!(cfg.denied_paths.iter().any(|p| p.ends_with(".ssh")));
        assert!(!cfg.shell_enabled);

        let backups = fs::read_dir(dir.path()).unwrap().flatten();
        let backup = backups.into_iter().find(|e| e.file_name().to_string_lossy().contains(".backup.")).unwrap();
        assert_eq!(fs::read_to_string(backup.path()).unwrap(), v1);
        assert_eq!(upgrade_env_file(&env_file).unwrap(), None, "only once");
    }

    #[test]
    fn env_file_always_locked_in_deny_paths_even_if_omitted() {
        let env_file = PathBuf::from(r"C:\work\ai-handoff\.env");
        let text = serialize_env_config(&env_file, &EnvConfig { port: 8123, ..EnvConfig::default() });
        let back = reread(&env_file, &text);
        assert_eq!(back.denied_paths, strings(&[r"C:\work\ai-handoff\.env"]));
        assert_eq!(back.active_project, None);
        assert!(back.allowed_roots().is_empty());
    }

    #[test]
    fn first_run_grants_nothing_and_keeps_the_shell_off() {
        let dir = TempDir::new("env_init");
        let env_file = dir.join(".env");
        ensure_env_initialized(&env_file).unwrap();
        let cfg = read_config(&env_file).unwrap();
        assert!(cfg.active_project.is_none());
        assert!(cfg.allowed_roots().is_empty());
        assert!(!cfg.shell_enabled && !cfg.audit_detail);
        assert_eq!(cfg.fallback_order, vec!["app", "cli"]);
        assert!(!cfg.api_key.is_empty());
        assert!(cfg.denied_paths.iter().any(|p| p.ends_with(".env")));
        assert_eq!(upgrade_env_file(&env_file).unwrap(), None);
    }

    #[test]
    fn a_missing_or_sample_key_is_replaced_when_the_settings_are_saved() {
        let env_file = PathBuf::from("/x/.env");
        let example = parse_env_content(include_str!("../../.env.example"));
        assert_eq!(example["MCP_API_KEY"], SAMPLE_API_KEY);
        for key in ["", SAMPLE_API_KEY] {
            let cfg = EnvConfig { api_key: key.to_string(), ..EnvConfig::default() };
            assert!(!cfg.has_private_key());
            let saved = reread(&env_file, &serialize_env_config(&env_file, &cfg));
            assert!(saved.has_private_key() && saved.api_key.len() >= 32);
        }
    }

    #[test]
    fn data_folder_follows_the_same_rule_as_the_server() {
        let root = if cfg!(windows) { r"C:\app" } else { "/opt/app" };
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(resolve_data_dir(Path::new(root), " "), Path::new(root).join("data"));
        assert_eq!(resolve_data_dir(Path::new(root), "store/../kho"), PathBuf::from(format!("{}{}kho", root, sep)));
        assert_eq!(resolve_data_dir(Path::new(root), "~/kho"), home_dir().join("kho"));
        let absolute = if cfg!(windows) { r"D:\kho" } else { "/srv/kho" };
        assert_eq!(resolve_data_dir(Path::new(root), absolute), PathBuf::from(absolute));
    }

    #[test]
    fn token_validation_constant_time_and_forwarding_headers() {
        let secret = generate_key();
        assert!(validate_app_token(Some(&secret), &secret));
        assert!(!validate_app_token(Some("wrong"), &secret));
        assert!(!validate_app_token(None, &secret));
        assert!(!validate_app_token(Some(""), &secret));
        assert!(!validate_app_token(Some(&secret[..secret.len() - 1]), &secret));

        assert!(has_forwarding_header(["Host", "X-Forwarded-For"]));
        assert!(has_forwarding_header(["cf-connecting-ip"]));
        assert!(has_forwarding_header(["X-REAL-IP"]));
        assert!(has_forwarding_header(["Forwarded"]));
        assert!(!has_forwarding_header(["Host", "Content-Type", "X-App-Token"]));
    }

    #[test]
    fn language_defaults_to_vi_normalizes_en_and_roundtrips() {
        assert_eq!(normalize_language(None), "vi");
        assert_eq!(normalize_language(Some("")), "vi");
        assert_eq!(normalize_language(Some("vi")), "vi");
        assert_eq!(normalize_language(Some("fr")), "vi");
        assert_eq!(normalize_language(Some("EN")), "en");
        assert_eq!(normalize_language(Some("en-US")), "en");
        assert_eq!(normalize_language(Some("en_GB")), "en");

        let env_file = PathBuf::from(r"C:\work\ai-handoff\.env");
        let default_cfg = reread(&env_file, "PORT=8123\n");
        assert_eq!(default_cfg.language, "vi");

        let cfg = EnvConfig { port: 8123, language: "en".to_string(), ..EnvConfig::default() };
        let serialized = serialize_env_config(&env_file, &cfg);
        assert!(serialized.contains("MCP_LANG=en"));
        let back = reread(&env_file, &serialized);
        assert_eq!(back.language, "en");
        assert_eq!(back.to_public().language, "en");
    }
}
