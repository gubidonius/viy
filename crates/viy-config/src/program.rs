//! Finding and running a helper program: the first executable on the PATH
//! that a project folder cannot plant, and a child's output within a
//! deadline.

use std::ffi::OsStr;
use std::io;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Child;
use std::process::Output;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use std::time::Instant;

/// The first executable file called `name` in the absolute directories of
/// `path` (a `PATH` value), as `shutil.which` finds one. Empty and relative
/// entries name the working directory, which in a project folder may hold
/// a program the model wrote, so they are skipped, as rpctl's main drops
/// them from PATH (7fe286b).
pub fn find_executable(path: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| {
            file.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// Waits for `child` and for its output, both within `timeout`; kills the
/// child when it runs over. Output still held open after the child exits
/// (by a process it left behind) counts against the same deadline.
pub fn wait_with_timeout(mut child: Child, timeout: Duration) -> io::Result<Output> {
    let deadline = Instant::now() + timeout;
    let timed_out = || {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("timed out after {} seconds", timeout.as_secs()),
        )
    };
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let status = loop {
        let exited = child.try_wait();
        if let Ok(Some(status)) = exited {
            break status;
        }
        if exited.is_err() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(exited.err().unwrap_or_else(timed_out));
        }
        thread::sleep(Duration::from_millis(10));
    };
    let collect = |rx: mpsc::Receiver<Vec<u8>>| {
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| timed_out())
    };
    Ok(Output {
        status,
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    })
}

#[cfg(test)]
#[path = "program_tests.rs"]
mod tests;
