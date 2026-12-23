use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SERVER_PORT: u16 = 8123;
pub const DEFAULT_COMMAND_TIMEOUT: u64 = 30_000;
pub const DEFAULT_MAX_OUTPUT: u64 = 1_048_576;

const FORWARDING_HEADERS: [&str; 4] = [
    "x-forwarded-for",
    "cf-connecting-ip",
    "x-real-ip",
    "forwarded",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvConfig {
    pub port: u16,
    pub active_project: Option<String>,
    pub allowed_roots: Vec<String>,
    pub denied_paths: Vec<String>,
    pub shell_enabled: bool,
    pub command_timeout: u64,
    pub max_output: u64,
    pub api_key: String,
    pub data_dir_env: String,
    pub fallback_order: Vec<String>,
    pub autostart_server: bool,
    pub autostart_initialized: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicConfig {
    pub port: u16,
    pub active_project: Option<String>,
    pub allowed_roots: Vec<String>,
    pub denied_paths: Vec<String>,
    pub shell_enabled: bool,
    pub command_timeout: u64,
    pub max_output: u64,
    pub api_key: String,
    pub fallback_order: Vec<String>,
    pub autostart_server: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectedSensitive {
    pub path: String,
    pub label: String,
    pub locked: bool,
}

impl EnvConfig {
    pub fn to_public(&self) -> PublicConfig {
        PublicConfig {
            port: self.port,
            active_project: self.active_project.clone(),
            allowed_roots: self.allowed_roots.clone(),
            denied_paths: self.denied_paths.clone(),
            shell_enabled: self.shell_enabled,
            command_timeout: self.command_timeout,
            max_output: self.max_output,
            api_key: self.api_key.clone(),
            fallback_order: self.fallback_order.clone(),
            autostart_server: self.autostart_server,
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

pub fn normalize_key(p: &str) -> String {
    let trimmed = p.trim();
    let mut s = if cfg!(windows) {
        trimmed.replace('/', "\\")
    } else {
        trimmed.to_string()
    };

    // Strip Windows extended-length prefix if present
    if cfg!(windows) {
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            s = stripped.to_string();
        }
    }

    // Trim trailing separators except root paths like "C:\" or "/"
    while s.len() > 1 && (s.ends_with('\\') || s.ends_with('/')) {
        if cfg!(windows) && s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }

    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

pub fn clean_path_str(p: &str) -> String {
    let s = strip_quotes(p);
    if s.is_empty() {
        return String::new();
    }
    let mut out = if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    };
    if cfg!(windows) {
        if let Some(stripped) = out.strip_prefix(r"\\?\") {
            out = stripped.to_string();
        }
    }
    while out.len() > 1 && (out.ends_with('\\') || out.ends_with('/')) {
        if cfg!(windows) && out.len() == 3 && out.as_bytes()[1] == b':' {
            break;
        }
        out.pop();
    }
    out
}

pub fn canonical_clean_dir(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    clean_path_str(&resolved.to_string_lossy())
}

/// Returns true if `candidate` equals or is located inside any entry in `denied_paths`.
pub fn is_path_denied(candidate: &Path, denied_paths: &[String]) -> bool {
    let cand_raw = normalize_key(&candidate.to_string_lossy());
    let cand_canon = normalize_key(&canonical_clean_dir(candidate));
    let sep = if cfg!(windows) { '\\' } else { '/' };

    let matches_denied = |cand_key: &str, deny_key: &str| -> bool {
        if cand_key.is_empty() || deny_key.is_empty() {
            return false;
        }
        if cand_key == deny_key {
            return true;
        }
        let prefix = if deny_key.ends_with(sep) {
            deny_key.to_string()
        } else {
            format!("{}{}", deny_key, sep)
        };
        cand_key.starts_with(&prefix)
    };

    for entry in denied_paths {
        let deny_raw = normalize_key(entry);
        let deny_path = Path::new(entry);
        let deny_canon = if deny_path.exists() {
            normalize_key(&canonical_clean_dir(deny_path))
        } else {
            String::new()
        };

        if matches_denied(&cand_raw, &deny_raw)
            || matches_denied(&cand_canon, &deny_raw)
            || matches_denied(&cand_raw, &deny_canon)
            || matches_denied(&cand_canon, &deny_canon)
        {
            return true;
        }
    }
    false
}

pub fn unique_paths(list: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for raw in list {
        let cleaned = clean_path_str(&raw);
        if cleaned.is_empty() {
            continue;
        }
        let key = normalize_key(&cleaned);
        if seen.insert(key) {
            result.push(cleaned);
        }
    }
    result
}

pub fn split_path_list(value: &str) -> Vec<String> {
    if value.trim().is_empty() {
        return Vec::new();
    }
    value
        .split(|c| c == ';' || c == ',')
        .map(strip_quotes)
        .filter(|s| !s.is_empty())
        .collect()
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

pub fn parse_env_file(path: &Path) -> BTreeMap<String, String> {
    if !path.exists() {
        return BTreeMap::new();
    }
    match fs::read_to_string(path) {
        Ok(raw) => parse_env_content(&raw),
        Err(_) => BTreeMap::new(),
    }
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

pub fn serialize_env_config(env_file: &Path, cfg: &EnvConfig) -> String {
    let env_file_str = env_file.to_string_lossy().to_string();
    let mut deny_input = Vec::with_capacity(cfg.denied_paths.len() + 1);
    deny_input.push(env_file_str);
    deny_input.extend(cfg.denied_paths.iter().cloned());
    let deny_list = unique_paths(deny_input);
    let allowed_list = unique_paths(cfg.allowed_roots.clone());

    let active_project = cfg
        .active_project
        .as_deref()
        .map(clean_path_str)
        .filter(|s| !s.is_empty())
        .unwrap_or_default();

    let api_key = if cfg.api_key.trim().is_empty() {
        generate_key()
    } else {
        cfg.api_key.trim().to_string()
    };

    let timeout = if cfg.command_timeout > 0 {
        cfg.command_timeout
    } else {
        DEFAULT_COMMAND_TIMEOUT
    };
    let max_output = if cfg.max_output > 0 {
        cfg.max_output
    } else {
        DEFAULT_MAX_OUTPUT
    };

    let mut lines = vec![
        "# AI Handoff MCP — File cấu hình (100% Local-Only, quản lý bởi Rust Native Desktop App)".to_string(),
        "# Cảnh báo: KHÔNG chia sẻ file này hoặc đưa lên Git công khai.".to_string(),
        String::new(),
        "MCP_TRANSPORT=http".to_string(),
        format!("PORT={}", cfg.port),
        "MCP_HOST=127.0.0.1".to_string(),
        String::new(),
        "# Khóa xác thực Bearer (giữ bí mật)".to_string(),
        format!("MCP_API_KEY={}", format_env_value(&api_key)),
        "MCP_NO_AUTH=false".to_string(),
        String::new(),
        "# Dự án & Sandbox thư mục (phân tách bằng dấu phẩy)".to_string(),
        format!("MCP_ACTIVE_PROJECT={}", format_env_value(&active_project)),
        format!("MCP_ALLOWED_ROOTS={}", format_env_value(&allowed_list.join(","))),
        format!("MCP_DENY_PATHS={}", format_env_value(&deny_list.join(","))),
        String::new(),
        "# Thực thi lệnh shell".to_string(),
        format!("MCP_ENABLE_SHELL={}", if cfg.shell_enabled { "true" } else { "false" }),
        format!("MCP_COMMAND_TIMEOUT={}", timeout),
        format!("MCP_MAX_OUTPUT={}", max_output),
        String::new(),
        "# Chuyển tiếp & Tự khởi động".to_string(),
        format!(
            "MCP_FALLBACK_ORDER={}",
            crate::router::parse_fallback_order(Some(&cfg.fallback_order.join(","))).join(",")
        ),
        format!(
            "MCP_AUTOSTART_SERVER={}",
            if cfg.autostart_server { "true" } else { "false" }
        ),
        format!(
            "MCP_AUTOSTART_INITIALIZED={}",
            if cfg.autostart_initialized { "true" } else { "false" }
        ),
    ];

    if !cfg.data_dir_env.trim().is_empty() {
        lines.push(String::new());
        lines.push("# Thư mục dữ liệu".to_string());
        lines.push(format!("MCP_DATA_DIR={}", format_env_value(cfg.data_dir_env.trim())));
    }

    lines.push(String::new());
    lines.join("\n")
}

pub fn write_env_config(
    env_file: &Path,
    cfg: &EnvConfig,
    create_backup: bool,
) -> Result<Option<String>, String> {
    if let Some(parent) = env_file.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Không thể tạo thư mục .env: {}", e))?;
    }

    let backup_path = if create_backup && env_file.exists() {
        let stamp = Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ");
        let bp = format!("{}.backup.{}", env_file.to_string_lossy(), stamp);
        fs::copy(env_file, &bp).map_err(|e| format!("Không thể sao lưu .env cũ: {}", e))?;
        Some(bp)
    } else {
        None
    };

    let content = serialize_env_config(env_file, cfg);
    fs::write(env_file, content).map_err(|e| format!("Không thể ghi file .env: {}", e))?;
    Ok(backup_path)
}

pub fn read_config_from_env_file(env_file: &Path) -> EnvConfig {
    let map = parse_env_file(env_file);
    let port = map
        .get("PORT")
        .or_else(|| map.get("MCP_PORT"))
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p >= 1)
        .unwrap_or(DEFAULT_SERVER_PORT);

    let active_project = map
        .get("MCP_ACTIVE_PROJECT")
        .map(|s| clean_path_str(s))
        .filter(|s| !s.is_empty());

    let allowed_raw = map
        .get("MCP_ALLOWED_ROOTS")
        .map(|s| split_path_list(s))
        .unwrap_or_default();
    let allowed_roots = unique_paths(allowed_raw);

    let env_file_str = env_file.to_string_lossy().to_string();
    let mut deny_raw = vec![env_file_str];
    if let Some(d) = map.get("MCP_DENY_PATHS") {
        deny_raw.extend(split_path_list(d));
    }
    let denied_paths = unique_paths(deny_raw);

    EnvConfig {
        port,
        active_project,
        allowed_roots,
        denied_paths,
        shell_enabled: parse_bool(map.get("MCP_ENABLE_SHELL").map(String::as_str), true),
        command_timeout: parse_u64(
            map.get("MCP_COMMAND_TIMEOUT").map(String::as_str),
            DEFAULT_COMMAND_TIMEOUT,
        ),
        max_output: parse_u64(
            map.get("MCP_MAX_OUTPUT").map(String::as_str),
            DEFAULT_MAX_OUTPUT,
        ),
        api_key: map
            .get("MCP_API_KEY")
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
        data_dir_env: map
            .get("MCP_DATA_DIR")
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
        fallback_order: crate::router::parse_fallback_order(
            map.get("MCP_FALLBACK_ORDER").map(String::as_str),
        ),
        autostart_server: parse_bool(map.get("MCP_AUTOSTART_SERVER").map(String::as_str), true),
        autostart_initialized: parse_bool(
            map.get("MCP_AUTOSTART_INITIALIZED").map(String::as_str),
            false,
        ),
    }
}

pub fn detect_sensitive_paths(env_file: &Path) -> Vec<DetectedSensitive> {
    let home = home_dir();
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    let mut push = |path: PathBuf, label: &str, locked: bool, check_exists: bool| {
        if check_exists && fs::symlink_metadata(&path).is_err() {
            return;
        }
        let p_str = clean_path_str(&path.to_string_lossy());
        let key = normalize_key(&p_str);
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
        active_project: None,
        allowed_roots: Vec::new(),
        denied_paths: sensitive,
        shell_enabled: true,
        command_timeout: DEFAULT_COMMAND_TIMEOUT,
        max_output: DEFAULT_MAX_OUTPUT,
        api_key: generate_key(),
        data_dir_env: String::new(),
        fallback_order: vec!["app".to_string(), "cli".to_string()],
        autostart_server: true,
        autostart_initialized: false,
    };
    write_env_config(env_file, &cfg, false)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_roundtrip_preserves_windows_backslashes_and_active_project() {
        let env_file = PathBuf::from(r"C:\Users\ADMIN\AppData\ai-handoff\.env");
        let cfg = EnvConfig {
            port: 8125,
            active_project: Some(r"D:\My Projects\App One".to_string()),
            allowed_roots: vec![
                r"C:\Users\ADMIN\Source".to_string(),
                r"D:\My Projects\App One".to_string(),
            ],
            denied_paths: vec![r"C:\Users\ADMIN\.ssh".to_string()],
            shell_enabled: false,
            command_timeout: 45_000,
            max_output: 2_097_152,
            api_key: "api_secret_key".to_string(),
            data_dir_env: r"C:\Users\ADMIN\data".to_string(),
            fallback_order: vec!["cli".to_string(), "app".to_string()],
            autostart_server: false,
            autostart_initialized: true,
        };

        let serialized = serialize_env_config(&env_file, &cfg);
        assert!(serialized.contains(r#"MCP_ACTIVE_PROJECT="D:\My Projects\App One""#));
        assert!(serialized.contains(r#"MCP_ALLOWED_ROOTS="C:\Users\ADMIN\Source,D:\My Projects\App One""#));

        let parsed = parse_env_content(&serialized);
        let roots = split_path_list(parsed.get("MCP_ALLOWED_ROOTS").unwrap());
        assert_eq!(roots, vec![r"C:\Users\ADMIN\Source", r"D:\My Projects\App One"]);
        assert_eq!(parsed.get("MCP_ACTIVE_PROJECT").unwrap(), r"D:\My Projects\App One");
        assert_eq!(parsed.get("MCP_DATA_DIR").unwrap(), r"C:\Users\ADMIN\data");
        assert_eq!(parsed.get("PORT").unwrap(), "8125");
        assert_eq!(parsed.get("MCP_ENABLE_SHELL").unwrap(), "false");
        assert_eq!(parsed.get("MCP_FALLBACK_ORDER").unwrap(), "cli,app");
        assert_eq!(parsed.get("MCP_AUTOSTART_SERVER").unwrap(), "false");
        assert_eq!(parsed.get("MCP_AUTOSTART_INITIALIZED").unwrap(), "true");
    }

    #[test]
    fn env_file_always_locked_in_deny_paths_even_if_omitted() {
        let env_file = PathBuf::from(r"C:\work\ai-handoff\.env");
        let cfg = EnvConfig {
            port: 8123,
            active_project: None,
            allowed_roots: vec![],
            denied_paths: vec![], // intentionally omitted
            shell_enabled: true,
            command_timeout: 30_000,
            max_output: 1_048_576,
            api_key: "k2".to_string(),
            data_dir_env: String::new(),
            fallback_order: vec!["app".to_string(), "cli".to_string()],
            autostart_server: true,
            autostart_initialized: false,
        };

        let serialized = serialize_env_config(&env_file, &cfg);
        let parsed = parse_env_content(&serialized);
        let deny = split_path_list(parsed.get("MCP_DENY_PATHS").unwrap());
        assert_eq!(deny.len(), 1);
        assert_eq!(deny[0], r"C:\work\ai-handoff\.env");
        assert_eq!(parsed.get("MCP_ACTIVE_PROJECT").unwrap(), "");
        assert_eq!(parsed.get("MCP_ALLOWED_ROOTS").unwrap(), "");
    }

    #[test]
    fn fresh_env_init_leaves_active_project_and_allowed_roots_empty() {
        let stamp = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        let tmp_dir = std::env::temp_dir().join(format!("ahm_env_init_{}_{}", std::process::id(), stamp));
        let env_file = tmp_dir.join(".env");
        ensure_env_initialized(&env_file).unwrap();
        let cfg = read_config_from_env_file(&env_file);
        let _ = fs::remove_dir_all(&tmp_dir);

        assert!(cfg.active_project.is_none());
        assert!(cfg.allowed_roots.is_empty());
        assert_eq!(cfg.fallback_order, vec!["app", "cli"]);
        assert!(!cfg.api_key.is_empty());
        assert!(cfg.denied_paths.iter().any(|p| p.ends_with(".env")));
    }

    #[test]
    fn public_config_has_exact_v4_fields() {
        let cfg = EnvConfig {
            port: 8123,
            active_project: Some(r"C:\proj".to_string()),
            allowed_roots: vec![r"C:\proj".to_string()],
            denied_paths: vec![r"C:\proj\.env".to_string()],
            shell_enabled: true,
            command_timeout: 30_000,
            max_output: 1_048_576,
            api_key: "secret".to_string(),
            data_dir_env: String::new(),
            fallback_order: vec!["app".to_string(), "cli".to_string()],
            autostart_server: true,
            autostart_initialized: true,
        };
        let v = serde_json::to_value(cfg.to_public()).unwrap();
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 10);
        for key in [
            "port",
            "activeProject",
            "allowedRoots",
            "deniedPaths",
            "shellEnabled",
            "commandTimeout",
            "maxOutput",
            "apiKey",
            "fallbackOrder",
            "autostartServer",
        ] {
            assert!(obj.contains_key(key), "missing key: {}", key);
        }
    }

    #[test]
    fn is_path_denied_checks_exact_and_descendants_but_allows_parent() {
        let denied = vec![
            r"C:\Users\ADMIN\.ssh".to_string(),
            r"C:\ai-handoff-mcp\.env".to_string(),
        ];
        assert!(is_path_denied(Path::new(r"C:\Users\ADMIN\.ssh"), &denied));
        assert!(is_path_denied(Path::new(r"C:\Users\ADMIN\.ssh\keys"), &denied));
        assert!(is_path_denied(Path::new(r"C:\ai-handoff-mcp\.env"), &denied));
        assert!(!is_path_denied(Path::new(r"C:\ai-handoff-mcp"), &denied));
        assert!(!is_path_denied(Path::new(r"C:\Users\ADMIN\.ssh-notes"), &denied));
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
}
