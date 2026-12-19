//! Running the package managers' own commands to read what they know.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Whether Depot is currently running inside a Flatpak sandbox.
pub fn in_flatpak() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// Resolve a host system path, mapping to `/run/host/...` when inside a Flatpak sandbox.
pub fn host_path(p: &str) -> PathBuf {
    host_path_with(in_flatpak(), p)
}

pub fn host_path_with(flatpak: bool, p: &str) -> PathBuf {
    if flatpak {
        let bridged = PathBuf::from(format!("/run/host{p}"));
        if bridged.exists() {
            return bridged;
        }
    }
    PathBuf::from(p)
}

/// How long any one command may take before Depot stops it and says so. Long enough for a slow
/// network check, short enough that a stuck tool never leaves a page spinning for good.
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// The most output read from one command (the full RPM file list is the largest, ~100 MB).
const MAX_OUTPUT: u64 = 512 * 1024 * 1024;

/// A command that couldn't be run, or ran and failed.
#[derive(Debug)]
pub struct Failed {
    /// One line saying what went wrong, with the command's own message.
    pub message: String,
    /// What it printed on stderr; `None` when it didn't start at all.
    pub stderr: Option<String>,
    /// What it printed on stdout before failing. Some commands report findings with a non-zero
    /// exit code (`npm outdated`).
    pub stdout: String,
}

impl From<Failed> for String {
    fn from(f: Failed) -> String {
        f.message
    }
}

/// Run `program` with English messages and return what it printed. `Ok(None)`: the program
/// isn't installed, so there's nothing of its kind to read.
/// Stopped after [`TIMEOUT`].
pub fn output<S: AsRef<OsStr>>(program: &str, args: &[S]) -> Result<Option<String>, Failed> {
    output_within(program, args, TIMEOUT)
}

/// [`output`], stopping the command once it has run for `limit`.
pub fn output_within<S: AsRef<OsStr>>(program: &str, args: &[S], limit: Duration) -> Result<Option<String>, Failed> {
    let flatpak = in_flatpak();
    let what = args.first().map(|a| format!("{program} {}", a.as_ref().to_string_lossy())).unwrap_or(program.into());
    let mut cmd = if flatpak {
        let mut c = Command::new("flatpak-spawn");
        c.args(["--host", "--env=LC_ALL=C.UTF-8", "--env=LANGUAGE=C", "--env=HOMEBREW_NO_AUTO_UPDATE=1", program]);
        c.args(args);
        c
    } else {
        let mut c = Command::new(program);
        c.args(args)
            .env("LC_ALL", "C.UTF-8")
            .env("LANGUAGE", "C")
            // Homebrew otherwise updates itself over the network before answering
            .env("HOMEBREW_NO_AUTO_UPDATE", "1");
        c
    };
    let spawned = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Failed {
                message: format!("Couldn't run {program}: {e}"),
                stderr: None,
                stdout: String::new(),
            });
        }
    };
    // read both pipes on their own threads, so a full stderr can't stall the command
    let pipe = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(r) = r {
                let _ = r.take(MAX_OUTPUT).read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = pipe(child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let err = pipe(child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            res => {
                let _ = child.kill();
                let _ = child.wait();
                // the readers are left behind: a helper the command started may still hold its pipes
                let message = match res {
                    Err(e) => format!("Couldn't wait for {what}: {e}"),
                    _ => format!("{what} took longer than {} seconds, so Depot stopped it.", limit.as_secs()),
                };
                return Err(Failed { message, stderr: None, stdout: String::new() });
            }
        }
    };
    let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    if status.success() {
        return Ok(Some(stdout));
    }
    if flatpak && status.code() == Some(127) {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).trim().to_string();
    let message =
        if stderr.is_empty() { format!("{what} failed ({status})") } else { format!("{what} failed: {stderr}") };
    Err(Failed { message, stderr: Some(stderr), stdout })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_programs_mean_nothing_to_read() {
        assert!(matches!(output("depot-no-such-program", &["x"]), Ok(None)));
    }

    #[test]
    fn stuck_commands_are_stopped() {
        let start = Instant::now();
        let f = output_within("sh", &["-c", "sleep 30"], Duration::from_millis(200)).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(f.message.contains("took longer"), "{}", f.message);
    }

    #[test]
    fn output_and_failures() {
        assert_eq!(output("sh", &["-c", "echo hi"]).unwrap().as_deref(), Some("hi\n"));
        let f = output("sh", &["-c", "echo found; echo oops >&2; exit 3"]).unwrap_err();
        assert_eq!(f.stdout, "found\n");
        assert_eq!(f.message, "sh -c failed: oops");
        assert_eq!(f.stderr.as_deref(), Some("oops"));
        let quiet = output("sh", &["-c", "exit 3"]).unwrap_err();
        assert!(quiet.message.starts_with("sh -c failed (exit status: 3"), "{}", quiet.message);
    }

    #[test]
    fn host_path_resolves_normally_outside_flatpak() {
        assert_eq!(host_path_with(false, "/var/lib/dpkg"), PathBuf::from("/var/lib/dpkg"));
        // when /run/host/... doesn't exist in test env, falls back to the original path
        assert_eq!(host_path_with(true, "/depot-nonexistent-host-path"), PathBuf::from("/depot-nonexistent-host-path"));
    }
}
