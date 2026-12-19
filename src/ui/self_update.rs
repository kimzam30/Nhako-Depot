//! 1-click Depot self-update banner, manual check, confirmation dialog, and installer.

use super::State;
use super::operation::{self, Ending, Operation};
use crate::self_update::{self, InstallMethod, ReleaseInfo};
use crate::system::Outcome;
use adw::prelude::*;
use gtk::{gio, glib};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

/// Check quietly on startup when auto-check is enabled (cached 24h, silent when offline).
pub fn check_startup(st: &Rc<State>) {
    if !st.settings.borrow().auto_check_updates {
        return;
    }
    let st = st.clone();
    glib::spawn_future_local(async move {
        let Ok(Ok(Some(rel))) = gio::spawn_blocking(|| self_update::check_latest(false)).await else {
            return;
        };
        show_banner(&st, rel);
    });
}

/// Check immediately when the user clicks "Check for Depot Updates".
pub fn check_manual(st: &Rc<State>) {
    st.toast("Checking for Depot updates…");
    let st = st.clone();
    glib::spawn_future_local(async move {
        match gio::spawn_blocking(|| self_update::check_latest(true)).await {
            Ok(Ok(Some(rel))) => {
                show_banner(&st, rel);
                prompt_install(&st);
            }
            Ok(Ok(None)) => st.toast("Depot is up to date."),
            _ => st.toast("Couldn't check for updates right now."),
        }
    });
}

fn show_banner(st: &State, rel: ReleaseInfo) {
    st.depot_update_banner.set_title(&format!("Depot {} is available", rel.version));
    *st.depot_update.borrow_mut() = Some(rel);
    st.depot_update_banner.set_revealed(true);
}

/// Ask before downloading and installing the new Depot release.
pub fn prompt_install(st: &Rc<State>) {
    let Some(rel) = st.depot_update.borrow().clone() else {
        check_manual(st);
        return;
    };
    let method = self_update::current_install_method();
    let notes: String = rel.body.trim().chars().take(500).collect();
    let body = if notes.is_empty() {
        format!("Install method: {}\nCurrent version: {}", method.label(), env!("CARGO_PKG_VERSION"))
    } else {
        format!("Install method: {}\n\n{notes}", method.label())
    };
    let d = adw::AlertDialog::builder().heading(format!("Update Depot to {}?", rel.version)).body(body).build();
    d.add_response("cancel", "Cancel");
    d.add_response("page", "Release page");
    d.add_response("update", "Update now");
    d.set_response_appearance("update", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("update"));
    d.set_close_response("cancel");
    let st2 = st.clone();
    d.connect_response(None, move |_, r| match r {
        "page" => {
            let url = rel.html_url.clone();
            let win = st2.win.clone();
            let toasts = st2.toasts.clone();
            gtk::UriLauncher::new(&url).launch(Some(&win), None::<&gio::Cancellable>, move |res| {
                if res.is_err() {
                    toasts.add_toast(adw::Toast::new(&format!("Open {url} in your browser.")));
                }
            });
        }
        "update" => start_install(&st2, rel.clone()),
        _ => {}
    });
    d.present(Some(&st.win));
}

fn start_install(st: &Rc<State>, rel: ReleaseInfo) {
    let method = self_update::current_install_method();
    let op = Operation::show(&st.win, &format!("Updating Depot to {}", rel.version), &[]);
    let st = st.clone();
    glib::spawn_future_local(async move {
        let outcome = match method {
            InstallMethod::Flatpak => {
                let cmd = ["flatpak", "update", "-y", "--noninteractive", "dev.kimzam.Depot"].map(String::from);
                operation::command(&op, &cmd, false, "Updating Depot…").await
            }
            ref other => {
                let Some(asset) = self_update::pick_asset(other, &rel.assets).cloned() else {
                    let msg = format!(
                        "No {} download was found on this release. You can download it from {}.",
                        other.label(),
                        rel.html_url
                    );
                    let _ = op
                        .finish(operation::Result {
                            ending: Ending::Failed,
                            heading: "No matching update file".into(),
                            body: msg,
                            details: String::new(),
                            retry: false,
                        })
                        .await;
                    return;
                };
                op.progress(&format!("Downloading {}…", asset.name), None);
                let rel_dl = rel.clone();
                let dl = gio::spawn_blocking(move || self_update::download_and_verify(&rel_dl, &asset)).await;
                let path = match dl {
                    Ok(Ok(p)) => p,
                    Ok(Err(e)) => {
                        let _ = op
                            .finish(operation::Result {
                                ending: Ending::Failed,
                                heading: "Couldn't download update".into(),
                                body: e,
                                details: String::new(),
                                retry: false,
                            })
                            .await;
                        return;
                    }
                    Err(_) => {
                        let _ = op
                            .finish(operation::Result {
                                ending: Ending::Failed,
                                heading: "Update download crashed".into(),
                                body: "Something went wrong while downloading the update.".into(),
                                details: String::new(),
                                retry: false,
                            })
                            .await;
                        return;
                    }
                };
                match other {
                    InstallMethod::Deb => {
                        let cmd = [
                            "apt-get".into(),
                            "-o".into(),
                            "DPkg::Lock::Timeout=120".into(),
                            "install".into(),
                            "-y".into(),
                            "--".into(),
                            path.to_string_lossy().into_owned(),
                        ];
                        operation::command(&op, &cmd, true, "Installing Depot…").await
                    }
                    InstallMethod::Rpm => {
                        let cmd = [
                            "dnf".into(),
                            "install".into(),
                            "-y".into(),
                            "--".into(),
                            path.to_string_lossy().into_owned(),
                        ];
                        operation::command(&op, &cmd, true, "Installing Depot…").await
                    }
                    InstallMethod::AppImage(target) => {
                        op.progress("Replacing AppImage…", None);
                        let target = target.clone();
                        match gio::spawn_blocking(move || replace_appimage(&path, &target)).await {
                            Ok(Ok(())) => Outcome::Done,
                            Ok(Err(e)) => Outcome::failed(e),
                            Err(_) => Outcome::failed("AppImage replacement crashed."),
                        }
                    }
                    InstallMethod::Local(_) => {
                        op.progress("Installing update…", None);
                        match gio::spawn_blocking(move || install_tarball(&path)).await {
                            Ok(Ok(())) => Outcome::Done,
                            Ok(Err(e)) => Outcome::failed(e),
                            Err(_) => Outcome::failed("Tarball installation crashed."),
                        }
                    }
                    InstallMethod::Flatpak => Outcome::Done,
                }
            }
        };
        let r = match outcome {
            Outcome::Done => {
                st.depot_update_banner.set_revealed(false);
                operation::Result {
                    ending: Ending::Success,
                    heading: format!("Depot {} is installed", rel.version),
                    body: "Restart Depot to use the new version.".into(),
                    details: String::new(),
                    retry: false,
                }
            }
            Outcome::Cancelled => operation::Result {
                ending: Ending::Cancelled,
                heading: "Update cancelled".into(),
                body: "Depot wasn't changed.".into(),
                details: String::new(),
                retry: false,
            },
            Outcome::AuthRejected => operation::Result {
                ending: Ending::AuthRejected,
                heading: "Password rejected".into(),
                body: "Your password wasn't accepted. Depot wasn't changed.".into(),
                details: String::new(),
                retry: false,
            },
            Outcome::Failed { summary, details } => operation::Result {
                ending: Ending::Failed,
                heading: "Couldn't update Depot".into(),
                body: summary,
                details,
                retry: false,
            },
        };
        let _ = op.finish(r).await;
    });
}

fn replace_appimage(downloaded: &Path, target: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let parent = target.parent().ok_or("Invalid AppImage path.")?;
    let tmp = parent.join(format!(".depot-update-{}.AppImage", std::process::id()));
    std::fs::copy(downloaded, &tmp).map_err(|e| format!("Couldn't copy new AppImage: {e}"))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Couldn't make AppImage executable: {e}"))?;
    std::fs::rename(&tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't replace AppImage: {e}")
    })
}

fn install_tarball(archive: &Path) -> Result<(), String> {
    let dir = archive.parent().ok_or("Invalid download path.")?.join("unpacked");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create scratch folder: {e}"))?;
    let out = Command::new("tar")
        .args(["-xf"])
        .arg(archive)
        .args(["-C"])
        .arg(&dir)
        .args(["--no-same-owner", "--no-same-permissions"])
        .output()
        .map_err(|e| format!("Couldn't run tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("Couldn't unpack update: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let installer = find_installer(&dir).ok_or("No install.sh found inside update tarball.")?;
    let workdir = installer.parent().unwrap_or(&dir);
    let res = Command::new("/bin/sh")
        .arg(&installer)
        .current_dir(workdir)
        .output()
        .map_err(|e| format!("Couldn't run install.sh: {e}"))?;
    if !res.status.success() {
        return Err(format!("install.sh failed: {}", String::from_utf8_lossy(&res.stderr)));
    }
    Ok(())
}

fn find_installer(root: &Path) -> Option<PathBuf> {
    let top = root.join("install.sh");
    if top.is_file() {
        return Some(top);
    }
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let cand = e.path().join("install.sh");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}
