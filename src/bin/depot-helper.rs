//! Depot's root helper. pkexec starts it after the password is accepted; it runs only the few
//! package-manager commands `depot_core::helper::check` allows, with a clean environment, and for
//! apt refuses when a dry run shows more would go than the user confirmed.

use depot_core::helper::{self, AUTH_MARKER};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

/// The helper refused the command.
const REFUSED: u8 = 3;

fn clean(cmd: &mut Command) -> &mut Command {
    cmd.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .env("DEBIAN_FRONTEND", "noninteractive")
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let req = match helper::check(&argv) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("depot-helper refused: {e}");
            return ExitCode::from(REFUSED);
        }
    };
    let Some(program) = req.program_path() else {
        eprintln!("depot-helper: {} isn't installed.", req.program);
        return ExitCode::from(REFUSED);
    };
    println!("{AUTH_MARKER}");
    let _ = std::io::stdout().flush();
    if let Some(sim) = req.simulation() {
        let out = match clean(&mut Command::new(&program)).args(&sim).output() {
            Ok(o) => o,
            Err(e) => {
                eprintln!("depot-helper: couldn't check the removal first: {e}");
                return ExitCode::from(REFUSED);
            }
        };
        if !out.status.success() {
            let _ = std::io::stdout().write_all(&out.stdout);
            let _ = std::io::stdout().write_all(&out.stderr);
            return ExitCode::from(out.status.code().unwrap_or(1).clamp(1, 255) as u8);
        }
        let extra = helper::unexpected_removals(&String::from_utf8_lossy(&out.stdout), &req.names);
        if !extra.is_empty() {
            let shown = if extra.len() > 8 {
                format!("{} and {} more", extra[..8].join(", "), extra.len() - 8)
            } else {
                extra.join(", ")
            };
            eprintln!(
                "depot-helper refused: removing these now would also remove {}, which wasn't in the list you confirmed. \
                 Nothing was changed.",
                shown
            );
            return ExitCode::from(REFUSED);
        }
    }
    // only returns if the program couldn't be started
    let e = clean(&mut Command::new(&program)).args(&req.args).exec();
    eprintln!("depot-helper: couldn't start {}: {e}", req.program);
    ExitCode::from(REFUSED)
}
