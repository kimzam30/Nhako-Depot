//! Desktop entry discovery, icon matching, program scoring, and launcher writing.

use super::{Staged, icon_dir, slug};
use crate::desktop::{DesktopEntry, split_exec};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Use what an app's own launcher says about it.
pub(super) fn apply_entry(s: &mut Staged, entry: Option<&DesktopEntry>, dir: &Path) {
    let Some(e) = entry else { return };
    if !e.name.is_empty() {
        s.title = e.name.clone();
    }
    s.comment = if e.comment.is_empty() { e.generic_name.clone() } else { e.comment.clone() };
    s.categories = e.categories.clone();
    s.field_code = e.exec.split_whitespace().find(|w| matches!(*w, "%U" | "%u" | "%F" | "%f")).map(str::to_string);
    if !e.icon.is_empty() {
        s.icon = icon_named(dir, &e.icon);
    }
}

/// The launcher at the top of an AppImage.
pub(super) fn top_desktop(dir: &Path) -> Option<DesktopEntry> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut found: Vec<PathBuf> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "desktop")).collect();
    found.sort();
    found.into_iter().find_map(|p| {
        let id = p.file_name()?.to_string_lossy().into_owned();
        DesktopEntry::load(&p, id).filter(|e| e.is_application)
    })
}

/// A launcher an archive brings, near its top.
pub(super) fn find_desktop(root: &Path) -> Option<DesktopEntry> {
    let mut found = Vec::new();
    walk(root, 3, &mut |p, _| {
        if p.extension().is_some_and(|x| x == "desktop") {
            found.push(p.to_path_buf());
        }
    });
    found.sort_by_key(|p| p.components().count());
    found.into_iter().find_map(|p| {
        let id = p.file_name()?.to_string_lossy().into_owned();
        DesktopEntry::load(&p, id).filter(|e| e.is_application)
    })
}

/// Visit every file below `dir`, `depth` folder levels deep, without following links.
fn walk(dir: &Path, depth: u8, f: &mut dyn FnMut(&Path, u8)) {
    fn go(dir: &Path, depth: u8, level: u8, f: &mut dyn FnMut(&Path, u8)) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Ok(t) = e.file_type() else { continue };
            let p = e.path();
            if t.is_dir() {
                if level < depth {
                    go(&p, depth, level + 1, f);
                }
            } else if t.is_file() {
                f(&p, level);
            }
        }
    }
    go(dir, depth, 0, f);
}

/// `p`, if it really is inside `root` once links are followed.
pub(super) fn inside(root: &Path, p: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(p).ok()?;
    let root = std::fs::canonicalize(root).ok()?;
    (real.starts_with(&root) && real.is_file()).then_some(real)
}

pub(super) fn is_image(p: &Path) -> bool {
    let mut h = [0u8; 8];
    let Ok(n) = std::fs::File::open(p).and_then(|mut f| f.read(&mut h)) else { return false };
    let h = &h[..n];
    h.starts_with(b"\x89PNG") || h.starts_with(b"<?xml") || h.starts_with(b"<svg") || h.starts_with(b"/* XPM")
}

/// The icon file for `Icon=` value `icon`: a path inside `dir`, a file next to the launcher, or
/// the largest one in the bundled hicolor theme.
fn icon_named(dir: &Path, icon: &str) -> Option<PathBuf> {
    let p = Path::new(icon);
    if p.is_absolute() {
        return None;
    }
    if icon.contains('/') {
        return inside(dir, &dir.join(p)).filter(|p| is_image(p));
    }
    let mut best: Option<(u32, PathBuf)> = None;
    walk(dir, 8, &mut |f, _| {
        let stem = f.file_stem().and_then(|s| s.to_str());
        let ext = f.extension().and_then(|s| s.to_str()).unwrap_or("");
        if stem != Some(icon) || !matches!(ext, "png" | "svg" | "xpm") || !is_image(f) {
            return;
        }
        let rank = if ext == "svg" { u32::MAX } else { png_size(f).unwrap_or(1) };
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((rank, f.to_path_buf()));
        }
    });
    best.and_then(|(_, p)| inside(dir, &p))
}

/// An icon an archive brings without a launcher: an image named after the app, or `icon.png`.
pub(super) fn find_icon(root: &Path, title: &str) -> Option<PathBuf> {
    let want = [slug(title), title.to_lowercase(), "icon".into(), "logo".into()];
    let mut best: Option<(usize, u32, PathBuf)> = None;
    walk(root, 4, &mut |f, _| {
        let Some(stem) = f.file_stem().and_then(|s| s.to_str()) else { return };
        let ext = f.extension().and_then(|s| s.to_str()).unwrap_or("");
        let Some(rank) = want.iter().position(|w| stem.eq_ignore_ascii_case(w)) else { return };
        if !matches!(ext, "png" | "svg") || !is_image(f) {
            return;
        }
        let size = if ext == "svg" { u32::MAX } else { png_size(f).unwrap_or(1) };
        if best.as_ref().is_none_or(|(r, s, _)| rank < *r || (rank == *r && size > *s)) {
            best = Some((rank, size, f.to_path_buf()));
        }
    });
    best.and_then(|(_, _, p)| inside(root, &p))
}

/// A PNG's width, from its header.
fn png_size(p: &Path) -> Option<u32> {
    let mut h = [0u8; 24];
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut h)).ok()?;
    h.starts_with(b"\x89PNG").then(|| u32::from_be_bytes([h[16], h[17], h[18], h[19]]))
}

/// Names that are never the app itself.
const NOT_THE_APP: &[&str] =
    &["uninstall", "update", "updater", "crash", "crashpad", "sandbox", "helper", "install", "setup", "repair"];

/// Programs in an unpacked app, best guess first: named like the app, near the top, compiled
/// rather than a helper script. `wanted` is the program the app's own launcher names.
pub fn programs(root: &Path, title: &str, wanted: Option<&str>) -> Vec<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let wanted = wanted.map(|w| w.rsplit('/').next().unwrap_or(w).to_lowercase());
    let names = [slug(title), title.to_lowercase().replace(' ', "")];
    let mut found: Vec<(i64, PathBuf)> = Vec::new();
    walk(root, 4, &mut |f, depth| {
        let runnable = std::fs::metadata(f).is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
        let in_lib = f.strip_prefix(root).ok().is_some_and(|r| {
            r.components().any(|c| matches!(c.as_os_str().to_str(), Some("lib" | "lib64" | "libexec")))
        });
        let name = f.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !runnable || in_lib || name.contains(".so") || name.ends_with(".desktop") {
            return;
        }
        let mut head = [0u8; 4];
        let n = std::fs::File::open(f).and_then(|mut h| h.read(&mut head)).unwrap_or(0);
        let elf = n == 4 && &head == b"\x7fELF";
        let script = n >= 2 && &head[..2] == b"#!";
        if !elf && !script {
            return;
        }
        let stem = name.trim_end_matches(".sh").to_string();
        let mut score = 0i64 - 10 * i64::from(depth);
        if wanted.as_deref() == Some(name.as_str()) {
            score += 1000;
        }
        if names.iter().any(|n| *n == stem || n.replace('-', "") == stem) {
            score += 100;
        } else if names.iter().any(|n| stem.contains(n.as_str()) || n.contains(stem.as_str())) {
            score += 40;
        }
        if elf {
            score += 10;
        }
        if f.parent().and_then(|p| p.file_name()).is_some_and(|d| d == "bin") {
            score += 5;
        }
        if NOT_THE_APP.iter().any(|w| stem.contains(w)) {
            score -= 200;
        }
        found.push((score, f.to_path_buf()));
    });
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().map(|(_, p)| p).collect()
}

/// One argument written for an `Exec=` line: quoted when it has to be, with the spec's escapes.
pub fn quote_exec(arg: &str) -> String {
    const RESERVED: &[char] =
        &[' ', '\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`', '='];
    let arg = arg.replace('%', "%%");
    let quoted = if arg.contains(RESERVED) {
        let mut q = String::from('"');
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                q.push('\\');
            }
            q.push(c);
        }
        q.push('"');
        q
    } else {
        arg
    };
    // the value as a whole is a desktop-entry string, where a backslash is written twice
    quoted.replace('\\', "\\\\")
}

/// A value for a launcher key on one line.
pub(super) fn one_line(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', " ").replace('\r', "").replace('\t', " ").trim().to_string()
}

/// Copy the icon into the user's hicolor theme as `depot-<id>`.
pub(super) fn copy_icon(src: &Path, id: &str, home: &Path) -> Option<PathBuf> {
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("png").to_lowercase();
    let size = match ext.as_str() {
        "svg" => "scalable".to_string(),
        _ => {
            let w = png_size(src).unwrap_or(256).clamp(16, 1024);
            format!("{w}x{w}")
        }
    };
    let dir = icon_dir(home).join(size).join("apps");
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("depot-{id}.{ext}"));
    std::fs::copy(src, &dest).ok()?;
    Some(dest)
}

/// Write `text` to a file that must not exist yet.
pub(super) fn write_new(p: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("Couldn't add the app to the menu: {e}"))
}

/// The arguments a launcher written by [`super::install`] runs (for tests and checks).
pub fn launcher_argv(text: &str) -> Vec<String> {
    let exec = text.lines().find_map(|l| l.strip_prefix("Exec=")).unwrap_or("");
    split_exec(exec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quoting_survives_a_round_trip() {
        for p in
            ["/home/k/.local/opt/foo/foo", "/home/k/my apps/foo", "/home/k/a\"b$c`d\\e/x", "/home/k/100%/x", "/h/a=b"]
        {
            let line = format!("[Desktop Entry]\nExec={}\n", quote_exec(p));
            assert_eq!(launcher_argv(&line), [p], "{line}");
        }
    }
}
