//! What Depot's root helper (`depot-helper`, started through pkexec) agrees to run. Instead of a
//! general root shell, the password unlocks only these few package-manager commands, with
//! package names checked one by one.

use std::path::PathBuf;

/// Printed by the helper once the password was accepted, before any work starts, so the progress
/// window can tell the password prompt apart from the work.
pub const AUTH_MARKER: &str = "@@depot-authorized@@";

/// Where packages install the helper; the polkit action names this exact path.
pub const PATH: &str = "/usr/libexec/depot/depot-helper";

/// A command the helper agreed to run.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    /// The program's name (`apt-get`, `pacman`, `snap`), looked up only in system folders.
    pub program: &'static str,
    /// Its arguments, exactly as asked for.
    pub args: Vec<String>,
    /// The packages named.
    pub names: Vec<String>,
}

impl Request {
    /// The program in the system folders, never from the caller's `PATH`.
    pub fn program_path(&self) -> Option<PathBuf> {
        ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
            .iter()
            .map(|d| PathBuf::from(d).join(self.program))
            .find(|p| p.is_file())
    }

    /// For apt removals: the same command as a dry run (`-s` in place of `-y`), whose output says
    /// what would really be removed right now.
    pub fn simulation(&self) -> Option<Vec<String>> {
        (self.program == "apt-get" && self.args.iter().any(|a| matches!(a.as_str(), "remove" | "purge")))
            .then(|| self.args.iter().map(|a| if a == "-y" { "-s".into() } else { a.clone() }).collect())
    }
}

/// A package name as apt, pacman and snap write them (`libfoo1:amd64`, `gtk+3`, `python3.12`).
/// Nothing that could be read as an option or a path.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with(['-', '.'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '_' | ':' | '@' | '~' | '-'))
}

/// A local `.deb` or `.rpm` file path for Depot itself, used only for self-upgrades.
pub fn valid_depot_package(s: &str, ext: &str) -> bool {
    if !s.starts_with('/') || s.len() > 512 || s.chars().any(char::is_control) {
        return false;
    }
    let p = std::path::Path::new(s);
    if p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    (name.starts_with("depot_") || name.starts_with("depot-"))
        && name.ends_with(ext)
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// Check a command line against the few the helper runs. `argv` is everything after the
/// helper's own name.
pub fn check(argv: &[String]) -> Result<Request, String> {
    let a: Vec<&str> = argv.iter().map(String::as_str).collect();
    let dash = a.iter().position(|x| *x == "--").ok_or("The command has no package list.")?;
    let (head, names) = (&a[..dash], &a[dash + 1..]);
    if let Some((program, ext)) = match head {
        ["apt-get", "-o", "DPkg::Lock::Timeout=120", "install", "-y"] => Some(("apt-get", ".deb")),
        ["dnf", "install", "-y"] => Some(("dnf", ".rpm")),
        _ => None,
    } {
        if names.len() != 1 || !valid_depot_package(names[0], ext) {
            return Err("Depot's helper only installs a single verified Depot package.".into());
        }
        return Ok(Request {
            program,
            args: a[1..].iter().map(|s| s.to_string()).collect(),
            names: names.iter().map(|s| s.to_string()).collect(),
        });
    }
    let program = match head {
        ["apt-get", "-o", "DPkg::Lock::Timeout=120", "remove" | "purge", "-y"] => "apt-get",
        ["pacman", "-R", "--noconfirm"] | ["pacman", "-R", "--noconfirm", "--nosave"] => "pacman",
        ["snap", "remove"] | ["snap", "remove", "--purge"] | ["snap", "refresh"] => "snap",
        _ => return Err(format!("Depot's helper doesn't run \"{}\".", head.join(" "))),
    };
    if names.is_empty() {
        return Err("The command names no packages.".into());
    }
    if let Some(bad) = names.iter().find(|n| !valid_name(n)) {
        return Err(format!("\"{bad}\" isn't a package name."));
    }
    Ok(Request {
        program,
        args: a[1..].iter().map(|s| s.to_string()).collect(),
        names: names.iter().map(|s| s.to_string()).collect(),
    })
}

/// Packages an apt dry run would remove that the command didn't name: what changed since the
/// user confirmed the list. Names may carry an `:arch`.
pub fn unexpected_removals(simulation: &str, names: &[String]) -> Vec<String> {
    let base = |n: &str| n.split(':').next().unwrap_or(n).to_string();
    let named: Vec<String> = names.iter().map(|n| base(n)).collect();
    let mut v: Vec<String> = simulation
        .lines()
        .filter_map(|l| l.strip_prefix("Remv ").or_else(|| l.strip_prefix("Purg "))?.split_whitespace().next())
        .map(base)
        .filter(|n| !named.contains(n))
        .collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn only_depots_own_commands_pass() {
        for ok in [
            "apt-get -o DPkg::Lock::Timeout=120 remove -y -- app libapp:amd64",
            "apt-get -o DPkg::Lock::Timeout=120 purge -y -- gtk+3",
            "apt-get -o DPkg::Lock::Timeout=120 install -y -- /tmp/depot_0.6.0_amd64.deb",
            "dnf install -y -- /tmp/depot-0.6.0-1.x86_64.rpm",
            "pacman -R --noconfirm --nosave -- foo bar",
            "snap remove --purge -- spotify",
            "snap refresh -- firefox",
        ] {
            assert!(check(&v(ok)).is_ok(), "{ok}");
        }
        for bad in [
            "sh -c id",
            "apt-get install -y -- evil",
            "apt-get -o DPkg::Lock::Timeout=120 install -y -- /tmp/evil.deb",
            "apt-get -o DPkg::Lock::Timeout=120 install -y -- /tmp/../depot_0.6.0_amd64.deb",
            "apt-get -o DPkg::Lock::Timeout=120 install -y -- /tmp/depot_0.6.0_amd64.deb /tmp/depot_0.6.1_amd64.deb",
            "dnf install -y -- /tmp/depot_0.6.0_amd64.deb",
            "dnf install -y -- evil",
            "apt-get -o DPkg::Pre-Invoke=sh remove -y -- app",
            "apt-get -o DPkg::Lock::Timeout=120 remove -y app",
            "apt-get -o DPkg::Lock::Timeout=120 remove -y --",
            "pacman -Syu --noconfirm -- x",
            "snap remove -- ../../etc",
            "snap remove -- --purge",
            "snap install -- x",
        ] {
            assert!(check(&v(bad)).is_err(), "{bad}");
        }
        let inst = check(&v("apt-get -o DPkg::Lock::Timeout=120 install -y -- /tmp/depot_0.6.0_amd64.deb")).unwrap();
        assert!(inst.simulation().is_none());
    }

    #[test]
    fn apt_dry_run_and_surprises() {
        let r = check(&v("apt-get -o DPkg::Lock::Timeout=120 remove -y -- app")).unwrap();
        assert_eq!(r.simulation().unwrap().join(" "), "-o DPkg::Lock::Timeout=120 remove -s -- app");
        assert!(check(&v("snap refresh -- x")).unwrap().simulation().is_none());
        let sim = "Remv app [1]\nRemv app-data:amd64 [1]\nPurg libnew [2]\nInst x\n";
        assert_eq!(unexpected_removals(sim, &v("app app-data")), ["libnew"]);
        assert!(unexpected_removals("Remv app [1]\n", &v("app:amd64")).is_empty());
    }
}
