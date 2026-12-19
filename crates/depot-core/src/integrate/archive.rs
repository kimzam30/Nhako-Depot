//! Archive inspection, safety validation, and AppImage extraction helpers.

use super::SLOW;
use crate::command;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Where an AppImage's own file system starts: right after the ELF program at its front, which
/// ends with its section table.
pub fn squashfs_offset(file: &Path) -> Option<u64> {
    let mut h = [0u8; 64];
    std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut h)).ok()?;
    if !h.starts_with(b"\x7fELF") {
        return None;
    }
    let le = h[5] == 1;
    let u16_at = |i: usize| {
        let b = [h[i], h[i + 1]];
        u64::from(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |i: usize| {
        let b = [h[i], h[i + 1], h[i + 2], h[i + 3]];
        u64::from(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let u64_at = |i: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&h[i..i + 8]);
        if le { u64::from_le_bytes(b) } else { u64::from_be_bytes(b) }
    };
    let (shoff, entsize, num) = match h[4] {
        2 => (u64_at(0x28), u16_at(0x3a), u16_at(0x3c)),
        1 => (u32_at(0x20), u16_at(0x2e), u16_at(0x30)),
        _ => return None,
    };
    shoff.checked_add(entsize.checked_mul(num)?)
}

/// Copy an AppImage's launcher and icons out of its file system into `staging`, without running
/// it. `None` when that can't be done (no `unsquashfs`, or an old type-1 AppImage).
pub(super) fn appimage_parts(file: &Path, staging: &Path) -> Option<PathBuf> {
    let offset = squashfs_offset(file)?.to_string();
    let out = staging.join("contents");
    let args: [&std::ffi::OsStr; 10] = [
        "-q".as_ref(),
        "-no-xattrs".as_ref(),
        "-d".as_ref(),
        out.as_os_str(),
        "-o".as_ref(),
        offset.as_ref(),
        file.as_os_str(),
        "*.desktop".as_ref(),
        ".DirIcon".as_ref(),
        "usr/share/icons".as_ref(),
    ];
    // the icons at the top are named after the app; ask for them separately, as a missing
    // pattern doesn't fail the rest
    command::output_within("unsquashfs", &args, SLOW).ok().flatten()?;
    let _ = command::output_within(
        "unsquashfs",
        &[
            "-q",
            "-f",
            "-no-xattrs",
            "-d",
            &out.to_string_lossy(),
            "-o",
            &offset,
            &file.to_string_lossy(),
            "*.png",
            "*.svg",
        ],
        SLOW,
    );
    sanitize(&out);
    out.is_dir().then_some(out)
}

/// The only thing in `dir`, when that is a folder: most archives wrap the app in one.
pub(super) fn single_folder(dir: &Path) -> Option<PathBuf> {
    let mut rd = std::fs::read_dir(dir).ok()?;
    let first = rd.next()?.ok()?;
    if rd.next().is_some() {
        return None;
    }
    first.file_type().ok().filter(|t| t.is_dir()).map(|_| first.path())
}

/// Make an unpacked tree safe to keep: links pointing outside it, and anything that isn't a
/// plain file, folder or link, are deleted.
pub(super) fn sanitize(root: &Path) {
    fn go(root: &Path, dir: &Path) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                go(root, &p);
            } else if t.is_symlink() {
                let ok = std::fs::read_link(&p).ok().is_some_and(|target| {
                    !target.is_absolute() && normalize(&dir.join(&target)).is_some_and(|n| n.starts_with(root))
                });
                if !ok {
                    let _ = std::fs::remove_file(&p);
                }
            } else if !t.is_file() {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    go(root, root);
}

/// `p` with `.` and `..` worked out on paper; `None` if it climbs above `/`.
fn normalize(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    Some(out)
}

/// An entry name an archive may hold: relative, without `..`.
pub fn safe_member(name: &str) -> bool {
    let p = Path::new(name);
    !name.is_empty()
        && !p.is_absolute()
        && !p.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir))
}

/// Check every entry of a tar archive before unpacking it, and add up its size.
pub(super) fn check_tar(file: &Path) -> Result<u64, String> {
    let fail = |e: command::Failed| format!("This archive can't be read: {}", e.message);
    let names = command::output_within("tar", &["-tf".as_ref(), file.as_os_str()], SLOW)
        .map_err(fail)?
        .ok_or("Unpacking this needs the tar program, which isn't installed.")?;
    let long = command::output_within("tar", &["--numeric-owner".as_ref(), "-tvf".as_ref(), file.as_os_str()], SLOW)
        .map_err(fail)?
        .unwrap_or_default();
    check_members(
        names.lines(),
        long.lines().map(|l| {
            let mut w = l.split_whitespace();
            let kind = w.next().and_then(|m| m.chars().next()).unwrap_or('?');
            let size = w.nth(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            (kind, size)
        }),
    )
}

/// Check every entry of a zip archive, and its unpacked size.
pub(super) fn check_zip(file: &Path) -> Result<u64, String> {
    let fail = |e: command::Failed| format!("This archive can't be read: {}", e.message);
    let names = command::output_within("unzip", &["-Z1".as_ref(), file.as_os_str()], SLOW)
        .map_err(fail)?
        .ok_or("Unpacking this needs the unzip program, which isn't installed.")?;
    // `-Zl`: one line per entry, starting with its Unix permissions (`l` for a link)
    let long =
        command::output_within("unzip", &["-Zl".as_ref(), file.as_os_str()], SLOW).map_err(fail)?.unwrap_or_default();
    let kinds =
        long.lines().filter(|l| l.len() > 10 && l.as_bytes()[1..10].iter().all(|b| b"rwxsStT-".contains(b))).map(|l| {
            let mut w = l.split_whitespace();
            let kind = w.next().and_then(|m| m.chars().next()).unwrap_or('-');
            let size = w.nth(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            (kind, size)
        });
    check_members(names.lines(), kinds)
}

/// Refuse archives with entries that could write outside the folder they're unpacked into, or
/// that aren't plain files, folders or links. Returns the total size.
pub fn check_members<'a>(
    names: impl Iterator<Item = &'a str>,
    kinds: impl Iterator<Item = (char, u64)>,
) -> Result<u64, String> {
    let mut n = 0;
    for name in names {
        n += 1;
        if !safe_member(name) {
            return Err(format!(
                "Depot won't unpack this archive: it has a file ({name}) that would land outside its own folder."
            ));
        }
    }
    if n == 0 {
        return Err("This archive is empty.".into());
    }
    let mut total: u64 = 0;
    for (kind, size) in kinds {
        if !matches!(kind, '-' | 'd' | 'l' | 'h') {
            return Err(
                "Depot won't unpack this archive: it holds device or special files, which apps never need.".into()
            );
        }
        total = total.saturating_add(size);
    }
    Ok(total)
}

/// Free bytes on the disk holding `dir` (or the nearest folder above it that exists).
pub(super) fn free_space(dir: &Path) -> Option<u64> {
    let existing = dir.ancestors().find(|a| a.is_dir())?;
    let out = command::output("df", &["--output=avail".as_ref(), "-B1".as_ref(), existing.as_os_str()]).ok()??;
    out.lines().nth(1)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_that_escape_are_refused() {
        let ok = |names: &[&str]| check_members(names.iter().copied(), std::iter::empty());
        assert!(ok(&["foo/", "foo/bin/foo"]).is_ok());
        for bad in ["../evil", "foo/../../evil", "/etc/passwd"] {
            assert!(ok(&["foo/", bad]).is_err(), "{bad}");
        }
        assert!(ok(&[]).is_err());
        let kinds = |k: &[(char, u64)]| check_members(["a"].into_iter(), k.iter().copied());
        assert_eq!(kinds(&[('-', 10), ('d', 0), ('l', 0)]), Ok(10));
        assert!(kinds(&[('c', 0)]).is_err(), "devices are refused");
    }

    #[test]
    fn links_out_of_the_tree_are_removed() {
        let root = std::env::temp_dir().join(format!("depot-sanitize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("app/lib")).unwrap();
        std::fs::write(root.join("app/lib/real"), "x").unwrap();
        std::os::unix::fs::symlink("lib/real", root.join("app/good")).unwrap();
        std::os::unix::fs::symlink("../../../etc/passwd", root.join("app/up")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("app/abs")).unwrap();
        sanitize(&root);
        assert!(root.join("app/good").symlink_metadata().is_ok());
        assert!(root.join("app/up").symlink_metadata().is_err());
        assert!(root.join("app/abs").symlink_metadata().is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
