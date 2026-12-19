//! Installing an app someone downloaded (an AppImage, or a `.tar.gz`/`.tar.xz`/`.zip` archive)
//! so it shows in the app menu like any other app.
//!
//! [`stage`] looks inside the file without running anything from it: an AppImage's own launcher
//! and icon are read straight out of its file system, and an archive is checked entry by entry and
//! then unpacked into a hidden folder next to where it will live. [`install`] then moves it into
//! place and writes a launcher; [`discard`] throws the staging folder away if the user cancels.
//! What it installs is found again by the normal scan, as an AppImage or a hand-installed app, so
//! uninstalling works the same as for any other.

mod archive;
mod desktop;

pub use archive::{check_members, safe_member, squashfs_offset};
pub use desktop::{launcher_argv, programs, quote_exec};

use crate::backend::appimage;
use crate::command;
use std::io::Read;
use std::path::{Path, PathBuf};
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
pub(super) fn icon_dir(home: &Path) -> PathBuf {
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
            if let Some(dir) = archive::appimage_parts(&file, &s.staging) {
                let entry = desktop::top_desktop(&dir);
                desktop::apply_entry(&mut s, entry.as_ref(), &dir);
                if s.icon.is_none() {
                    s.icon = desktop::inside(&dir, &dir.join(".DirIcon")).filter(|p| desktop::is_image(p));
                }
            }
        }
        Format::Tar | Format::Zip => {
            let total = if format == Format::Tar { archive::check_tar(&file)? } else { archive::check_zip(&file)? };
            if total > MAX_UNPACKED {
                return Err(format!(
                    "This archive would unpack to {} GB, which is more than Depot installs.",
                    total >> 30
                ));
            }
            let opt = opt_dir(home);
            if let Some(free) = archive::free_space(&opt)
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
            archive::sanitize(&s.staging);
            let root = archive::single_folder(&s.staging).unwrap_or_else(|| s.staging.clone());
            let entry = desktop::find_desktop(&root);
            desktop::apply_entry(&mut s, entry.as_ref(), &root);
            let wanted = entry.as_ref().and_then(|e| e.argv().first().cloned());
            s.programs = programs(&root, &s.title, wanted.as_deref());
            if s.icon.is_none() {
                s.icon = desktop::find_icon(&root, &s.title);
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
    let icon = icon_src.as_ref().and_then(|i| desktop::copy_icon(i, &id, home));
    let mut exec = quote_exec(&program.to_string_lossy());
    if let Some(code) = &s.field_code {
        exec.push(' ');
        exec.push_str(code);
    }
    let categories =
        if s.categories.is_empty() { "Utility;".to_string() } else { format!("{};", s.categories.join(";")) };
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={exec}\nTerminal=false\nCategories={categories}\n",
        desktop::one_line(title)
    );
    if !s.comment.is_empty() {
        text.push_str(&format!("Comment={}\n", desktop::one_line(&s.comment)));
    }
    if let Some(i) = &icon {
        text.push_str(&format!("Icon={}\n", desktop::one_line(&i.to_string_lossy())));
    }
    if let Some(f) = &folder {
        // apps unpacked from archives often expect to start in their own folder
        text.push_str(&format!("Path={}\n", desktop::one_line(&f.to_string_lossy())));
    }
    text.push_str("X-Depot-Installed=true\n");
    if !s.sha256.is_empty() {
        text.push_str(&format!("X-Depot-SHA256={}\n", s.sha256));
    }
    let dir = launcher_dir(home);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    desktop::write_new(&launcher, &text)?;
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
}
