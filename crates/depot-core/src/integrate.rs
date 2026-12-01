//! Installing an app someone downloaded (an AppImage, or a `.tar.gz`/`.tar.xz`/`.zip` archive)
//! so it shows in the app menu like any other app.
//!
//! [`stage`] looks inside the file without running anything from it: an AppImage's own launcher
//! and icon are read straight out of its file system, and an archive is checked entry by entry and
//! then unpacked into a hidden folder next to where it will live. [`install`] then moves it into
//! place and writes a launcher; [`discard`] throws the staging folder away if the user cancels.
//! What it installs is found again by the normal scan, as an AppImage or a hand-installed app, so
//! uninstalling works the same as for any other.

use crate::backend::appimage;
use crate::command;
use crate::desktop::{DesktopEntry, split_exec};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// What kind of file was picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    AppImage,
    /// A tar archive, plain or compressed with gzip, xz, bzip2 or zstd.
    Tar,
    Zip,
}

/// The most an archive may unpack to.
const MAX_UNPACKED: u64 = 8 * 1024 * 1024 * 1024;

/// Archive endings, longest first, so `Foo-1.0.tar.gz` is called Foo.
const ENDINGS: &[&str] = &[
    ".tar.gz",
    ".tar.xz",
    ".tar.bz2",
    ".tar.zst",
    ".tgz",
    ".txz",
    ".tbz2",
    ".tbz",
    ".tzst",
    ".tar",
    ".zip",
    ".appimage",
];

/// Ask the user's tools for no more than this per step.
const SLOW: Duration = Duration::from_secs(15 * 60);

/// Which format `path` is, from its first bytes (the name can lie).
pub fn format_of(path: &Path) -> Option<Format> {
    if appimage::is_appimage(path) {
        return Some(Format::AppImage);
    }
    let mut head = [0u8; 512];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    let h = &head[..n];
    let tar = h.len() >= 262 && &h[257..262] == b"ustar";
    if h.starts_with(b"PK\x03\x04") {
        Some(Format::Zip)
    } else if tar
        || h.starts_with(&[0x1f, 0x8b])
        || h.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0])
        || h.starts_with(b"BZh")
        || h.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
    {
        Some(Format::Tar)
    } else {
        None
    }
}

/// A short, safe name for files Depot writes: `Foo Bar 2` → `foo-bar-2`.
pub fn slug(title: &str) -> String {
    let mut s = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() { "app".into() } else { s }
}

/// The app's name and version from the downloaded file's name.
pub fn name_from_file(file: &Path) -> (String, String) {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_lowercase();
    let stem = ENDINGS.iter().find(|e| lower.ends_with(*e)).map_or(name.as_str(), |e| &name[..name.len() - e.len()]);
    let (title, version) = appimage::parse_name(stem);
    // `firefox-128.tar.bz2` is Firefox in the app menu; a name with capitals of its own keeps them
    let title = if title.chars().any(char::is_uppercase) {
        title
    } else {
        let mut c = title.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    };
    (title, version)
}

/// Everything known about a picked file, unpacked and ready to install.
#[derive(Clone, Debug)]
pub struct Staged {
    pub format: Format,
    /// The file that was picked.
    pub file: PathBuf,
    pub title: String,
    pub version: String,
    pub comment: String,
    /// `Categories=` for the launcher, from the app's own launcher when it has one.
    pub categories: Vec<String>,
    /// The field code the app's own launcher passes files with (`%U`, `%F`), if any.
    pub field_code: Option<String>,
    /// Size of the file picked.
    pub size: u64,
    /// SHA-256 of the file picked, to compare with the one on the download page.
    pub sha256: String,
    /// Programs that could be the app, best guess first (inside the staging folder for archives;
    /// the AppImage itself for an AppImage).
    pub programs: Vec<PathBuf>,
    /// The app's icon, inside the staging folder.
    pub icon: Option<PathBuf>,
    /// The unpacked app (archives), inside `staging`.
    pub root: Option<PathBuf>,
    /// Depot's own scratch folder for this file; [`discard`] or [`install`] removes it.
    pub staging: PathBuf,
}

/// Where a picked file ends up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// AppImage: moved into `~/Applications`. Archive: unpacked into `~/.local/opt`, and the
    /// download is no longer needed (the app moves it to the Trash).
    Move,
    /// AppImage: left where it is and started from there. Archive: unpacked into `~/.local/opt`,
    /// and the download is left alone.
    Keep,
}

/// What [`install`] wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub title: String,
    /// The launcher in the app menu.
    pub launcher: PathBuf,
    /// The program the launcher starts.
    pub program: PathBuf,
    /// The app's folder (archives).
    pub folder: Option<PathBuf>,
    pub icon: Option<PathBuf>,
}

/// Folders Depot uses below `home`.
fn opt_dir(home: &Path) -> PathBuf {
    home.join(".local/opt")
}
fn apps_dir(home: &Path) -> PathBuf {
    home.join("Applications")
}
fn launcher_dir(home: &Path) -> PathBuf {
    crate::inventory::xdg_dir("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")).join("applications")
}
fn icon_dir(home: &Path) -> PathBuf {
    home.join(".local/share/icons/hicolor")
}

/// A new, empty folder inside `parent` whose name starts with a dot (hidden from file managers).
/// Ones left behind by a Depot that has since closed (it crashed, or was killed mid-way) are
/// cleared away first.
fn scratch(parent: &Path, what: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
    let prefix = format!(".depot-{what}-");
    for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pid = name.strip_prefix(&prefix).and_then(|r| r.split('-').next()).and_then(|p| p.parse::<u32>().ok());
        if let Some(pid) = pid
            && pid != std::process::id()
            && !Path::new(&format!("/proc/{pid}")).exists()
            && e.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    for n in 0..1000 {
        let p = parent.join(format!(".depot-{what}-{}-{n}", std::process::id()));
        match std::fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Couldn't create a folder in {}: {e}", parent.display())),
        }
    }
    Err(format!("Couldn't create a folder in {}.", parent.display()))
}

fn sha256(file: &Path) -> String {
    command::output_within("sha256sum", &[file.as_os_str()], SLOW)
        .ok()
        .flatten()
        .and_then(|t| t.split_whitespace().next().map(str::to_string))
        .unwrap_or_default()
}

/// Look inside `file` and get it ready to install. Nothing from the file is run.
pub fn stage(file: &Path, home: &Path) -> Result<Staged, String> {
    let file = std::fs::canonicalize(file).map_err(|e| format!("Couldn't open {}: {e}", file.display()))?;
    let meta = std::fs::metadata(&file).map_err(|e| format!("Couldn't open {}: {e}", file.display()))?;
    if !meta.is_file() {
        return Err("That isn't a file Depot can install.".into());
    }
    let format = format_of(&file).ok_or(
        "Depot can install AppImages and apps packed as .tar.gz, .tar.xz, .tar.bz2, .tar.zst or .zip. \
         This file is none of those.",
    )?;
    let (title, version) = name_from_file(&file);
    let mut s = Staged {
        format,
        file: file.clone(),
        title,
        version,
        comment: String::new(),
        categories: Vec::new(),
        field_code: None,
        size: meta.len(),
        sha256: sha256(&file),
        programs: Vec::new(),
        icon: None,
        root: None,
        staging: PathBuf::new(),
    };
    match format {
        Format::AppImage => {
            s.staging = scratch(&home.join(".cache/depot"), "appimage")?;
            s.programs = vec![file.clone()];
            if let Some(dir) = appimage_parts(&file, &s.staging) {
                let entry = top_desktop(&dir);
                apply_entry(&mut s, entry.as_ref(), &dir);
                if s.icon.is_none() {
                    s.icon = inside(&dir, &dir.join(".DirIcon")).filter(|p| is_image(p));
                }
            }
        }
        Format::Tar | Format::Zip => {
            let total = if format == Format::Tar { check_tar(&file)? } else { check_zip(&file)? };
            if total > MAX_UNPACKED {
                return Err(format!(
                    "This archive would unpack to {} GB, which is more than Depot installs.",
                    total >> 30
                ));
            }
            let opt = opt_dir(home);
            if let Some(free) = free_space(&opt)
                && total.saturating_mul(11) / 10 > free
            {
                return Err("There isn't enough free space to unpack this app.".into());
            }
            s.staging = scratch(&opt, "unpack")?;
            let unpacked = if format == Format::Tar {
                command::output_within(
                    "tar",
                    &[
                        "-xf".as_ref(),
                        file.as_os_str(),
                        "-C".as_ref(),
                        s.staging.as_os_str(),
                        "--no-same-owner".as_ref(),
                        "--no-same-permissions".as_ref(),
                        "--delay-directory-restore".as_ref(),
                    ],
                    SLOW,
                )
            } else {
                command::output_within(
                    "unzip",
                    &["-q".as_ref(), "-o".as_ref(), file.as_os_str(), "-d".as_ref(), s.staging.as_os_str()],
                    SLOW,
                )
            };
            match unpacked {
                Ok(Some(_)) => {}
                Ok(None) => {
                    discard(&s);
                    let tool = if format == Format::Tar { "tar" } else { "unzip" };
                    return Err(format!("Unpacking this needs the {tool} program, which isn't installed."));
                }
                Err(e) => {
                    discard(&s);
                    return Err(format!("Couldn't unpack the archive: {}", e.message));
                }
            }
            sanitize(&s.staging);
            let root = single_folder(&s.staging).unwrap_or_else(|| s.staging.clone());
            let entry = find_desktop(&root);
            apply_entry(&mut s, entry.as_ref(), &root);
            let wanted = entry.as_ref().and_then(|e| e.argv().first().cloned());
            s.programs = programs(&root, &s.title, wanted.as_deref());
            if s.icon.is_none() {
                s.icon = find_icon(&root, &s.title);
            }
            s.root = Some(root);
            if s.programs.is_empty() {
                discard(&s);
                return Err("Depot couldn't find a program to start in this archive. It may be source code, \
                            or need installing some other way: look for a README in it."
                    .into());
            }
        }
    }
    Ok(s)
}

/// Throw away what [`stage`] unpacked.
pub fn discard(s: &Staged) {
    if !s.staging.as_os_str().is_empty()
        && s.staging.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".depot-"))
    {
        let _ = std::fs::remove_dir_all(&s.staging);
    }
}

/// Use what an app's own launcher says about it.
fn apply_entry(s: &mut Staged, entry: Option<&DesktopEntry>, dir: &Path) {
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
fn appimage_parts(file: &Path, staging: &Path) -> Option<PathBuf> {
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

/// The launcher at the top of an AppImage.
fn top_desktop(dir: &Path) -> Option<DesktopEntry> {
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
fn find_desktop(root: &Path) -> Option<DesktopEntry> {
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
fn inside(root: &Path, p: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(p).ok()?;
    let root = std::fs::canonicalize(root).ok()?;
    (real.starts_with(&root) && real.is_file()).then_some(real)
}

fn is_image(p: &Path) -> bool {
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
fn find_icon(root: &Path, title: &str) -> Option<PathBuf> {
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

/// The only thing in `dir`, when that is a folder: most archives wrap the app in one.
fn single_folder(dir: &Path) -> Option<PathBuf> {
    let mut rd = std::fs::read_dir(dir).ok()?;
    let first = rd.next()?.ok()?;
    if rd.next().is_some() {
        return None;
    }
    first.file_type().ok().filter(|t| t.is_dir()).map(|_| first.path())
}

/// Make an unpacked tree safe to keep: links pointing outside it, and anything that isn't a
/// plain file, folder or link, are deleted.
fn sanitize(root: &Path) {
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
fn check_tar(file: &Path) -> Result<u64, String> {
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
fn check_zip(file: &Path) -> Result<u64, String> {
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
fn free_space(dir: &Path) -> Option<u64> {
    let existing = dir.ancestors().find(|a| a.is_dir())?;
    let out = command::output("df", &["--output=avail".as_ref(), "-B1".as_ref(), existing.as_os_str()]).ok()??;
    out.lines().nth(1)?.trim().parse().ok()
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
fn one_line(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', " ").replace('\r', "").replace('\t', " ").trim().to_string()
}

/// Put the staged app in place and add it to the app menu. `program` is one of
/// [`Staged::programs`]; `title` is the name the user chose.
pub fn install(s: &Staged, place: Place, title: &str, program: &Path, home: &Path) -> Result<Installed, String> {
    let title = if title.trim().is_empty() { s.title.trim() } else { title.trim() };
    let id = slug(title);
    let launcher = launcher_dir(home).join(format!("depot-{id}.desktop"));
    if launcher.exists() {
        return Err(format!("{title} is already in your app menu. Uninstall it in Depot first to install this copy."));
    }
    // the icon of an unpacked app moves with it
    let mut icon_src = s.icon.clone();
    let (program, folder) = match s.format {
        Format::AppImage => {
            let target = match place {
                Place::Keep => s.file.clone(),
                Place::Move => {
                    let name = s.file.file_name().ok_or("The file has no name.")?;
                    let dir = apps_dir(home);
                    let target = dir.join(name);
                    if target != s.file {
                        if target.exists() {
                            return Err(format!(
                                "There's already a file called {} in {}.",
                                name.to_string_lossy(),
                                dir.display()
                            ));
                        }
                        std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
                        move_file(&s.file, &target)?;
                    }
                    target
                }
            };
            make_runnable(&target)?;
            (target, None)
        }
        Format::Tar | Format::Zip => {
            let root = s.root.as_ref().ok_or("Nothing was unpacked.")?;
            let rel = program.strip_prefix(root).map_err(|_| "That program isn't part of this app.".to_string())?;
            let dest = opt_dir(home).join(&id);
            if dest.exists() {
                return Err(format!(
                    "There's already a folder called {id} in {}. Uninstall that app in Depot first.",
                    opt_dir(home).display()
                ));
            }
            std::fs::rename(root, &dest).map_err(|e| format!("Couldn't move the app into place: {e}"))?;
            icon_src = s.icon.as_ref().map(|i| i.strip_prefix(root).map_or_else(|_| i.clone(), |r| dest.join(r)));
            let prog = dest.join(rel);
            make_runnable(&prog)?;
            (prog, Some(dest))
        }
    };
    let icon = icon_src.as_ref().and_then(|i| copy_icon(i, &id, home));
    let mut exec = quote_exec(&program.to_string_lossy());
    if let Some(code) = &s.field_code {
        exec.push(' ');
        exec.push_str(code);
    }
    let categories =
        if s.categories.is_empty() { "Utility;".to_string() } else { format!("{};", s.categories.join(";")) };
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={exec}\nTerminal=false\nCategories={categories}\n",
        one_line(title)
    );
    if !s.comment.is_empty() {
        text.push_str(&format!("Comment={}\n", one_line(&s.comment)));
    }
    if let Some(i) = &icon {
        text.push_str(&format!("Icon={}\n", one_line(&i.to_string_lossy())));
    }
    if let Some(f) = &folder {
        // apps unpacked from archives often expect to start in their own folder
        text.push_str(&format!("Path={}\n", one_line(&f.to_string_lossy())));
    }
    text.push_str("X-Depot-Installed=true\n");
    if !s.sha256.is_empty() {
        text.push_str(&format!("X-Depot-SHA256={}\n", s.sha256));
    }
    let dir = launcher_dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    write_new(&launcher, &text)?;
    discard(s);
    // the menu notices new launchers by itself; this only makes it quicker where the tool exists
    let _ = command::output("update-desktop-database", &["-q".as_ref(), dir.as_os_str()]);
    Ok(Installed { title: title.to_string(), launcher, program, folder, icon })
}

fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        // another disk: copy, then remove the original only once the copy is complete
        Err(e) if e.raw_os_error() == Some(18) => {
            std::fs::copy(from, to).map_err(|e| {
                let _ = std::fs::remove_file(to);
                format!("Couldn't copy the file into place: {e}")
            })?;
            std::fs::remove_file(from)
                .map_err(|e| format!("The app was copied, but the download couldn't be removed: {e}"))
        }
        Err(e) => Err(format!("Couldn't move the file into place: {e}")),
    }
}

fn make_runnable(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let m = std::fs::metadata(p).map_err(|e| format!("Couldn't open {}: {e}", p.display()))?;
    let mode = m.permissions().mode();
    // runnable by its owner; the "others" bits are left as they were
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode | 0o100 | ((mode & 0o044) >> 2)))
        .map_err(|e| format!("Couldn't make {} runnable: {e}", p.display()))
}

/// Copy the icon into the user's hicolor theme as `depot-<id>`.
fn copy_icon(src: &Path, id: &str, home: &Path) -> Option<PathBuf> {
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
fn write_new(p: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(p)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("Couldn't add the app to the menu: {e}"))
}

/// The arguments a launcher written by [`install`] runs (for tests and checks).
pub fn launcher_argv(text: &str) -> Vec<String> {
    let exec = text.lines().find_map(|l| l.strip_prefix("Exec=")).unwrap_or("");
    split_exec(exec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_slugs() {
        assert_eq!(name_from_file(Path::new("/d/Obsidian-1.5.3.AppImage")), ("Obsidian".into(), "1.5.3".into()));
        assert_eq!(name_from_file(Path::new("/d/firefox-128.0.tar.bz2")).0, "Firefox");
        assert_eq!(name_from_file(Path::new("/d/Godot_v4.3-stable_linux.x86_64.zip")).0, "Godot");
        assert_eq!(slug("Foo Bar  2!"), "foo-bar-2");
        assert_eq!(slug("???"), "app");
    }

    #[test]
    fn exec_quoting_survives_a_round_trip() {
        for p in
            ["/home/k/.local/opt/foo/foo", "/home/k/my apps/foo", "/home/k/a\"b$c`d\\e/x", "/home/k/100%/x", "/h/a=b"]
        {
            let line = format!("[Desktop Entry]\nExec={}\n", quote_exec(p));
            assert_eq!(launcher_argv(&line), [p], "{line}");
        }
    }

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
