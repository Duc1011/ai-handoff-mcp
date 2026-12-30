//! What the MCP file tools may open, judged the same way as src/sandbox.mjs, so the app can tell
//! the user in advance instead of letting the AI run into an error.

use crate::project::{clean_project_dir, is_same_or_inside};
use std::fs;
use std::io::Read;
use std::path::Path;

/// Limit of the `read_image` tool in src/tools-fs.mjs.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const PASTED_IMAGE_DIR: &str = ".ai-handoff-images";

#[derive(Debug, PartialEq, Eq)]
pub enum Access {
    Allowed,
    Outside,
    /// Inside a blocked path; carries that path.
    Blocked(String),
}

/// Real location with links resolved, or the path as written when it does not exist.
fn real(path: &str) -> String {
    let resolved = fs::canonicalize(path).map(|p| p.to_string_lossy().to_string());
    clean_project_dir(resolved.as_deref().unwrap_or(path))
}

/// The entry of `denied_paths` that covers this path, if any.
pub fn blocked_by<'a>(target: &str, denied_paths: &'a [String]) -> Option<&'a String> {
    let (written, resolved) = (clean_project_dir(target), real(target));
    denied_paths.iter().find(|deny| {
        is_same_or_inside(&written, deny) || is_same_or_inside(&resolved, deny) || is_same_or_inside(&resolved, &real(deny))
    })
}

pub fn check(target: &str, allowed_roots: &[String], denied_paths: &[String]) -> Access {
    if let Some(deny) = blocked_by(target, denied_paths) {
        return Access::Blocked(deny.clone());
    }
    let resolved = real(target);
    if allowed_roots.iter().any(|root| is_same_or_inside(&resolved, &real(root))) {
        Access::Allowed
    } else {
        Access::Outside
    }
}

pub fn image_extension(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("gif")
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Why `read_image` could not open this file, or `None` when it can.
#[cfg_attr(not(test), allow(dead_code))]
pub fn image_problem(path: &str, allowed_roots: &[String], denied_paths: &[String]) -> Option<String> {
    image_problem_for_lang(path, allowed_roots, denied_paths, "vi")
}

/// Same as `image_problem`, localized for `"vi"` or `"en"`.
pub fn image_problem_for_lang(
    path: &str,
    allowed_roots: &[String],
    denied_paths: &[String],
    lang: &str,
) -> Option<String> {
    let en = lang == "en";
    let Ok(meta) = fs::metadata(path) else {
        return Some(if en { "file not found" } else { "không tìm thấy file" }.to_string());
    };
    if !meta.is_file() {
        return Some(if en { "not an image file" } else { "không phải file ảnh" }.to_string());
    }
    match check(path, allowed_roots, denied_paths) {
        Access::Allowed => {}
        Access::Outside => {
            return Some(if en { "outside project folder" } else { "nằm ngoài thư mục dự án" }.to_string());
        }
        Access::Blocked(_) => {
            return Some(if en { "inside a blocked path" } else { "nằm trong đường dẫn bị khóa" }.to_string());
        }
    }
    if meta.len() > MAX_IMAGE_BYTES {
        return Some(if en { "larger than 10 MB" } else { "lớn hơn 10 MB" }.to_string());
    }
    let mut head = Vec::new();
    let read = fs::File::open(Path::new(path)).and_then(|f| f.take(12).read_to_end(&mut head));
    if read.is_err() || image_extension(&head).is_none() {
        return Some(
            if en {
                "not a valid PNG, JPEG, GIF, or WebP image"
            } else {
                "không phải ảnh PNG, JPEG, GIF hoặc WebP hợp lệ"
            }
            .to_string(),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn boundaries_and_blocked_paths_are_respected() {
        let allowed = list(&[r"C:\Users\ADMIN\Source"]);
        let denied = list(&[r"C:\Users\ADMIN\Source\secrets", r"C:\Users\ADMIN\.ssh"]);
        let access = |p: &str| check(p, &allowed, &denied);
        assert_eq!(access(r"C:\Users\ADMIN\Source"), Access::Allowed);
        assert_eq!(access(r"c:\users\admin\source\my-app"), Access::Allowed);
        assert_eq!(access(r"D:\Other\Project"), Access::Outside);
        assert_eq!(access(r"C:\Users\ADMIN\Source2"), Access::Outside, "a longer name is another folder");
        assert_eq!(access(r"C:\Users\ADMIN\Source\..\Source2"), Access::Outside);
        assert_eq!(access(r"C:\Users\ADMIN\Source\secrets\prod"), Access::Blocked(denied[0].clone()));
        assert_eq!(blocked_by(r"C:\Users\ADMIN\.ssh\keys", &denied), Some(&denied[1]));
        assert_eq!(blocked_by(r"C:\Users\ADMIN\.ssh-notes", &denied), None);
        assert_eq!(blocked_by(r"C:\Users\ADMIN", &denied), None, "the parent of a blocked folder is not blocked");
    }

    #[test]
    fn images_the_ai_cannot_read_are_explained() {
        let dir = TempDir::new("images");
        let project = dir.join("project");
        fs::create_dir_all(project.join("private")).unwrap();
        let png = b"\x89PNG\r\n\x1a\nrest-of-file";
        for (name, content) in [("project/ok.png", &png[..]), ("project/fake.png", b"not an image"), ("shot.png", png), ("project/private/x.png", png)] {
            fs::write(dir.join(name), content).unwrap();
        }
        let allowed = vec![project.to_string_lossy().to_string()];
        let denied = vec![project.join("private").to_string_lossy().to_string()];
        let problem = |rel: &str| image_problem(&dir.join(rel).to_string_lossy(), &allowed, &denied);
        assert_eq!(problem("project/ok.png"), None);
        assert!(problem("shot.png").unwrap().contains("ngoài thư mục dự án"));
        assert!(problem("project/private/x.png").unwrap().contains("bị khóa"));
        assert!(problem("project/fake.png").unwrap().contains("không phải ảnh"));
        assert!(problem("project/none.png").unwrap().contains("không tìm thấy"));

        // Verify EN localization of image_problem_for_lang.
        let problem_en = |rel: &str| {
            image_problem_for_lang(&dir.join(rel).to_string_lossy(), &allowed, &denied, "en")
        };
        assert_eq!(problem_en("project/ok.png"), None);
        assert_eq!(problem_en("shot.png").as_deref(), Some("outside project folder"));
        assert_eq!(problem_en("project/private/x.png").as_deref(), Some("inside a blocked path"));
        assert_eq!(
            problem_en("project/fake.png").as_deref(),
            Some("not a valid PNG, JPEG, GIF, or WebP image")
        );
        assert_eq!(problem_en("project/none.png").as_deref(), Some("file not found"));
    }

    #[test]
    fn image_extension_recognizes_png_jpeg_gif_and_webp() {
        assert_eq!(image_extension(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(image_extension(&[0xff, 0xd8, 0xff, 0xe0, 0x00]), Some("jpg"));
        assert_eq!(image_extension(b"GIF87a...."), Some("gif"));
        assert_eq!(image_extension(b"GIF89a...."), Some("gif"));
        assert_eq!(image_extension(b"RIFF\x24\x00\x00\x00WEBP"), Some("webp"));

        assert_eq!(image_extension(b"RIFF\x24\x00\x00\x00WEB"), None);
        assert_eq!(image_extension(b"RIFF\x24\x00\x00\x00AVI "), None);
        assert_eq!(image_extension(b"GIF88a...."), None);
        assert_eq!(image_extension(b"BM\x00\x00\x00\x00"), None);
        assert_eq!(image_extension(b""), None);
    }
}
