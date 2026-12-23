use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app.ico");

    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }

    let manifest_dir = PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"),
    );
    let ico_path = manifest_dir.join("assets").join("app.ico");
    if !ico_path.exists() {
        panic!("Missing application icon at {}", ico_path.display());
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let rc_file = out_dir.join("app.rc");
    let res_file = out_dir.join("app.res");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.0".to_string());
    let (maj, min, pat) = parse_semver_tuple(&pkg_version);

    let rc_contents = format!(
        r#"1 ICON "{ico}"

1 VERSIONINFO
FILEVERSION {maj},{min},{pat},0
PRODUCTVERSION {maj},{min},{pat},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "AI Handoff MCP"
            VALUE "FileDescription", "AI Handoff MCP Desktop Hub"
            VALUE "FileVersion", "{ver}.0"
            VALUE "InternalName", "AI-Handoff-MCP"
            VALUE "OriginalFilename", "AI-Handoff-MCP.exe"
            VALUE "ProductName", "AI Handoff MCP"
            VALUE "ProductVersion", "{ver}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
        ico = ico_escaped,
        maj = maj,
        min = min,
        pat = pat,
        ver = pkg_version,
    );

    fs::write(&rc_file, rc_contents).expect("Failed to write app.rc");

    let rc_exe = find_rc_exe()
        .expect("Could not locate rc.exe in PATH or Windows Kits 10 bin/*/x64");

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status()
        .unwrap_or_else(|e| panic!("Failed to execute {}: {}", rc_exe.display(), e));

    if !status.success() {
        panic!(
            "rc.exe ({}) failed with exit code {:?}",
            rc_exe.display(),
            status.code()
        );
    }

    println!("cargo:rustc-link-arg-bins={}", res_file.display());
}

fn parse_semver_tuple(ver: &str) -> (u32, u32, u32) {
    let mut parts = ver.split('.').map(|s| {
        s.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    });
    (
        parts.next().unwrap_or(1),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if kits_bin.is_dir() {
        let mut versions: Vec<PathBuf> = fs::read_dir(kits_bin)
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort_by(|a, b| b.cmp(a));
        if let Some(latest) = versions.into_iter().next() {
            return Some(latest);
        }
    }

    None
}
