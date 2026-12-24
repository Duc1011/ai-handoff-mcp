//! Starting, reading and ending other programs.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Keep a console program from flashing a window.
pub fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// End a program together with everything it started.
pub fn kill_process_tree(pid: u32) {
    let mut cmd = if cfg!(windows) {
        let mut taskkill = Command::new("taskkill");
        taskkill.args(["/PID", &pid.to_string(), "/T", "/F"]);
        taskkill
    } else {
        let mut kill = Command::new("kill");
        kill.args(["-TERM", &pid.to_string()]);
        kill
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let _ = hide_window(&mut cmd).status();
}

/// End a child program and wait until it is gone, so that its port and files are free again.
pub fn kill_and_reap(child: &mut Child) {
    // An ended program's id may already belong to another one.
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    kill_process_tree(child.id());
    let deadline = Instant::now() + Duration::from_secs(4);
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Hand over a program's output line by line until it closes the pipe.
pub fn for_each_line(pipe: impl Read, mut handle: impl FnMut(&str)) {
    let mut reader = BufReader::new(pipe);
    let mut raw = Vec::new();
    while matches!(reader.read_until(b'\n', &mut raw), Ok(n) if n > 0) {
        handle(&String::from_utf8_lossy(&raw));
        raw.clear();
    }
}
