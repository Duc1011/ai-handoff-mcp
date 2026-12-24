//! How a project folder is identified. Must give the same answer as src/project-scope.mjs: both are
//! checked against tests/fixtures/project-keys.json.

fn looks_like_windows_path(value: &str) -> bool {
    let b = value.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    (drive && (b.len() == 2 || matches!(b[2], b'\\' | b'/'))) || value.starts_with(r"\\")
}

/// Resolve `.` and `..` and drop empty segments. `rooted` paths never climb above their root.
fn resolve_segments<'a>(segments: impl Iterator<Item = &'a str>, rooted: bool) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for segment in segments {
        match segment {
            "" | "." => {}
            ".." if out.last().is_some_and(|last| *last != "..") => {
                out.pop();
            }
            ".." if rooted => {}
            other => out.push(other),
        }
    }
    out
}

fn clean_windows(value: &str) -> String {
    let value = value.replace('/', "\\");
    let (root, rest) = if let Some(unc) = value.strip_prefix(r"\\") {
        // \\server\share is the root; everything after it is a normal path.
        let mut parts = unc.splitn(3, '\\');
        let (server, share) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        (format!(r"\\{}\{}", server, share), parts.next().unwrap_or("").to_string())
    } else if looks_like_windows_path(&value) {
        (format!("{}:", &value[..1]), value[2..].to_string())
    } else {
        (String::new(), value.clone())
    };
    let rooted = !root.is_empty() || rest.starts_with('\\');
    let body = resolve_segments(rest.split('\\'), rooted).join("\\");
    match (root.is_empty(), body.is_empty()) {
        (true, _) if rooted => format!("\\{}", body),
        (true, _) => body,
        (false, true) if root.ends_with(':') => format!("{}\\", root),
        (false, true) => root,
        (false, false) => format!("{}\\{}", root, body),
    }
}

fn clean_posix(value: &str) -> String {
    let rooted = value.starts_with('/');
    let body = resolve_segments(value.split('/'), rooted).join("/");
    if rooted {
        format!("/{}", body)
    } else {
        body
    }
}

/// Tidy a folder path for storage and display: separators, `.`/`..`, trailing slash, `\\?\` prefix.
pub fn clean_project_dir(dir: &str) -> String {
    let mut value = dir.trim();
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            value = value[1..value.len() - 1].trim();
            break;
        }
    }
    if value.is_empty() {
        return String::new();
    }
    let unprefixed = match (value.strip_prefix(r"\\?\UNC\"), value.strip_prefix(r"\\?\")) {
        (Some(rest), _) => format!(r"\\{}", rest),
        (None, Some(rest)) => rest.to_string(),
        (None, None) => value.to_string(),
    };
    if cfg!(windows) || looks_like_windows_path(&unprefixed) {
        clean_windows(&unprefixed)
    } else {
        clean_posix(&unprefixed)
    }
}

/// Comparison key: two spellings of the same folder have the same key. Empty for "no project".
pub fn project_key(dir: &str) -> String {
    let clean = clean_project_dir(dir);
    if cfg!(windows) || looks_like_windows_path(&clean) {
        clean.to_lowercase()
    } else {
        clean
    }
}

pub fn same_project(a: &str, b: &str) -> bool {
    let key = project_key(a);
    !key.is_empty() && key == project_key(b)
}

/// True when `child` is `parent` itself or something below it.
pub fn is_same_or_inside(child: &str, parent: &str) -> bool {
    let (c, p) = (project_key(child), project_key(parent));
    if c.is_empty() || p.is_empty() {
        return false;
    }
    let sep = if cfg!(windows) || looks_like_windows_path(&p) { '\\' } else { '/' };
    c == p || c.strip_prefix(p.trim_end_matches(sep)).is_some_and(|rest| rest.starts_with(sep))
}

/// Last part of the path, for titles.
pub fn folder_name(dir: &str) -> String {
    let clean = clean_project_dir(dir);
    let name = clean.rsplit(['\\', '/']).find(|part| !part.is_empty()).map(str::to_string);
    name.unwrap_or(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_match_the_node_implementation() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/project-keys.json")).unwrap();
        assert!(cases.len() > 10);
        for case in cases {
            if case["platform"] == "posix" && cfg!(windows) {
                continue;
            }
            let input = case["input"].as_str().unwrap();
            assert_eq!(clean_project_dir(input), case["clean"].as_str().unwrap(), "clean {:?}", input);
            assert_eq!(project_key(input), case["key"].as_str().unwrap(), "key {:?}", input);
        }
    }

    #[test]
    fn different_folders_are_never_the_same_project() {
        assert!(same_project(r"C:\Work\App", "c:/work/app/"));
        assert!(!same_project(r"C:\Work\App", r"C:\Work\App2"));
        assert!(!same_project("", ""));
        assert!(is_same_or_inside(r"C:\Work\App\src", "c:/work/app"));
        assert!(is_same_or_inside(r"D:\x", r"D:\"));
        assert!(!is_same_or_inside(r"C:\Work\App2", r"C:\Work\App"));
        assert!(!is_same_or_inside(r"C:\Work", r"C:\Work\App"));
        assert_eq!(folder_name(r"C:\Work\Đồ án cơ sở\"), "Đồ án cơ sở");
        assert_eq!(folder_name(r"D:\"), "D:");
    }
}
