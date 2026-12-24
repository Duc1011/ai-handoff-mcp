//! Starting, reading and ending other programs.

use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{channel, Receiver};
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

/// Why a command gave no output.
#[derive(Debug)]
pub enum NoOutput {
    NotStarted(io::Error),
    /// It was ended after the time limit, and may have done its work or not.
    TooSlow,
}

/// Run a short command without a window. Returns nothing if it cannot start or does not end in time, so
/// that one stuck program cannot hold up the app.
pub fn output_within(cmd: &mut Command, limit: Duration) -> Option<Output> {
    run_within(cmd, limit).ok()
}

/// The same, for a command where it matters why there is no output.
pub fn run_within(cmd: &mut Command, limit: Duration) -> Result<Output, NoOutput> {
    let deadline = Instant::now() + limit;
    let mut child = hide_window(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(NoOutput::NotStarted)?;
    let (stdout, stderr) = (read_all(child.stdout.take()), read_all(child.stderr.take()));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            _ => {
                kill_and_reap(&mut child);
                return Err(NoOutput::TooSlow);
            }
        }
    };
    // Something it left running can keep a pipe open: do not wait for that.
    let collect = |bytes: Receiver<Vec<u8>>| bytes.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    Ok(Output { status, stdout: collect(stdout), stderr: collect(stderr) })
}

fn read_all(pipe: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (done, bytes) = channel();
    if let Some(mut pipe) = pipe {
        thread::spawn(move || {
            let mut read = Vec::new();
            let _ = pipe.read_to_end(&mut read);
            let _ = done.send(read);
        });
    }
    bytes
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

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(unix: &str, windows: &str) -> Command {
        let (program, flag, line) = if cfg!(windows) { ("cmd", "/c", windows) } else { ("sh", "-c", unix) };
        let mut cmd = Command::new(program);
        cmd.args([flag, line]);
        cmd
    }

    #[test]
    fn a_command_that_does_not_end_is_given_up() {
        let limit = Duration::from_secs(20);
        let quick = output_within(&mut shell("echo one; echo two >&2", "echo one& echo two>&2"), limit).unwrap();
        assert_eq!(String::from_utf8_lossy(&quick.stdout).trim(), "one");
        assert_eq!(String::from_utf8_lossy(&quick.stderr).trim(), "two");
        assert!(quick.status.success());

        let started = Instant::now();
        let stuck = output_within(&mut shell("exec sleep 30", "ping -n 30 127.0.0.1"), Duration::from_millis(300));
        assert!(stuck.is_none() && started.elapsed() < Duration::from_secs(15));
        assert!(matches!(run_within(&mut Command::new("no-such-program-here"), limit), Err(NoOutput::NotStarted(_))));
    }
}
