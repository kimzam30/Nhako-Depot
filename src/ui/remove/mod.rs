//! Uninstall flow for one app or several: check what would happen, confirm, run in the progress
//! sheet, and say how it went.

mod dialog;

use super::operation::{self, Choice, Ending, Operation, Step};
use super::{State, reload, select, widgets};
use crate::packagekit;
use crate::system::{Outcome, home, plural, short};
use adw::prelude::*;
use depot_core::backend::{brew, manual, nix};
use depot_core::remove::{self as removal, RemovePlan};
use depot_core::updates::pk_split;
use depot_core::{Kind, Package};
use dialog::{Choices, confirm, listing};
use gtk::{gio, glib};
use std::process::Command;
use std::rc::Rc;

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn blocked(reason: impl Into<String>) -> RemovePlan {
    RemovePlan { blocked: Some(reason.into()), ..Default::default() }
}

/// Run a dry run twice, without and with "also remove what's left unused", and build a plan
/// from the two outputs.
fn dry_runs(kind: Kind, prog: &str, without: &[&str], with: &[&str], ids: &[String]) -> RemovePlan {
    let sim = |args: &[&str]| {
        Command::new(prog).args(args).arg("--").args(ids).env("LC_ALL", "C.UTF-8").env("LANGUAGE", "C").output()
    };
    let (Ok(a), Ok(b)) = (sim(without), sim(with)) else { return blocked(format!("{prog} isn't available.")) };
    for o in [&a, &b] {
        if let Some(r) = removal::refusal(&text(&o.stdout), &text(&o.stderr), o.status.success()) {
            return blocked(r);
        }
    }
    removal::plan_from_dry_runs(kind, ids, &text(&b.stdout), &text(&a.stdout))
}

/// Ask the package manager itself, for systems without PackageKit.
fn simulate(kind: Kind, ids: &[String]) -> RemovePlan {
    match kind {
        Kind::Deb => dry_runs(kind, "apt-get", &["-s", "remove"], &["-s", "remove", "--autoremove"], ids),
        Kind::Pacman => {
            dry_runs(kind, "pacman", &["-Rcp", "--print-format", "%n"], &["-Rcsp", "--print-format", "%n"], ids)
        }
        Kind::Rpm | Kind::Snap | Kind::Flatpak | Kind::AppImage | Kind::Manual => {
            blocked("Removing system packages here needs PackageKit, which isn't installed.")
        }
        Kind::Cargo | Kind::Npm | Kind::Pipx | Kind::Brew | Kind::Nix => {
            blocked("Removing system packages here needs PackageKit, which isn't installed.")
        }
    }
}

/// Architectures that fit any machine.
fn neutral(arch: &str) -> bool {
    matches!(arch, "" | "all" | "noarch" | "any")
}

/// PackageKit's id for an installed package, matched by name and architecture.
fn pk_target<'a>(found: &'a [packagekit::PkPackage], p: &Package) -> Option<&'a str> {
    found
        .iter()
        .find(|k| {
            matches!(pk_split(&k.id), Some((name, _, a, _))
                if name == p.name && (a == p.arch || neutral(a) || neutral(&p.arch)))
        })
        .map(|k| k.id.as_str())
}

/// Dry-run removing these native packages with PackageKit, or with the package manager itself
/// when PackageKit isn't installed.
async fn plan_native(pkgs: &[Package]) -> RemovePlan {
    let kind = pkgs[0].kind;
    let names: Vec<String> = pkgs.iter().map(|p| p.name.clone()).collect();
    if packagekit::available().await
        && let Ok(found) = packagekit::resolve_installed(&names).await
    {
        let targets: Option<Vec<String>> = pkgs.iter().map(|p| pk_target(&found, p).map(str::to_string)).collect();
        if let Some(targets) = targets {
            // two dry runs tell apart what must go with them and what is merely left unused
            let with = packagekit::simulate_remove(&targets, true).await;
            let without = packagekit::simulate_remove(&targets, false).await;
            let pairs = |l: Vec<packagekit::PkPackage>| l.into_iter().map(|k| (k.info, k.id)).collect::<Vec<_>>();
            match (with, without) {
                (Ok(with), Ok(without)) => {
                    return removal::plan_from_packagekit(kind, &targets, &pairs(with), &pairs(without));
                }
                (_, Err(e))
                    if matches!(
                        e.code,
                        packagekit::ERROR_DEP_RESOLUTION_FAILED | packagekit::ERROR_CANNOT_REMOVE_SYSTEM_PACKAGE
                    ) =>
                {
                    return blocked(removal::SYSTEM_NEEDS_IT);
                }
                _ => {}
            }
        }
    }
    let ids: Vec<String> = pkgs.iter().map(|p| p.id.clone()).collect();
    gio::spawn_blocking(move || simulate(kind, &ids)).await.unwrap_or_else(|_| blocked("The check crashed."))
}

/// Homebrew won't remove a formula another installed one needs; say so before asking, unless
/// what needs it is being removed too.
async fn brew_in_use(pkgs: &[Package]) -> Option<String> {
    let names: Vec<String> = pkgs.iter().filter(|p| p.kind == Kind::Brew).map(|p| p.id.clone()).collect();
    if names.is_empty() {
        return None;
    }
    let found = gio::spawn_blocking(move || {
        let mut found = Vec::new();
        for n in &names {
            let users: Vec<String> =
                brew::needed_by(n).unwrap_or_default().into_iter().filter(|u| !names.contains(u)).collect();
            if !users.is_empty() {
                found.push(format!("{n} is needed by {}", users.join(", ")));
            }
        }
        found
    })
    .await
    .unwrap_or_default();
    (!found.is_empty())
        .then(|| format!("Homebrew can't remove it while other software needs it: {}.", found.join("; ")))
}

/// Show a button as busy ("Checking…") until the returned guard is dropped.
struct Busy(gtk::Button, Option<gtk::Widget>);

const BUSY: &str = "depot-checking";

/// Whether `b` is showing "Checking…" for an uninstall that hasn't been confirmed yet.
pub fn checking(b: &gtk::Button) -> bool {
    b.child().is_some_and(|c| c.widget_name() == BUSY)
}

impl Busy {
    fn new(b: &gtk::Button) -> Busy {
        let old = b.child();
        let bx = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).name(BUSY).build();
        bx.append(&gtk::Spinner::builder().spinning(true).build());
        bx.append(&gtk::Label::new(Some("Checking…")));
        b.set_child(Some(&bx));
        b.set_sensitive(false);
        widgets::announce(b, "Checking what would change");
        Busy(b.clone(), old)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.set_child(self.1.as_ref());
        self.0.set_sensitive(true);
    }
}

/// Start uninstalling `pkgs`: work out what would happen, then ask. `button` shows the check.
pub fn start(st: &Rc<State>, pkgs: Vec<Package>, button: Option<&gtk::Button>) {
    start_with(st, pkgs, button, None);
}

/// [`start`], with the boxes in the confirmation ticked the way they were last time (`prev`).
fn start_with(st: &Rc<State>, pkgs: Vec<Package>, button: Option<&gtk::Button>, prev: Option<Choices>) {
    if pkgs.is_empty() {
        return;
    }
    let busy = button.map(Busy::new);
    let st = st.clone();
    glib::spawn_future_local(async move {
        let natives: Vec<Package> = pkgs.iter().filter(|p| p.kind.is_native()).cloned().collect();
        let mut plan = if natives.is_empty() { RemovePlan::default() } else { plan_native(&natives).await };
        if plan.blocked.is_none() {
            plan.blocked = brew_in_use(&pkgs).await;
        }
        drop(busy);
        confirm(&st, Rc::new(pkgs), plan, prev.as_ref());
    });
}

async fn trash_manual(p: &Package, with_data: bool) -> Outcome {
    let plan = p.manual.clone().unwrap_or_default();
    let mut targets = plan.files.clone();
    if with_data {
        targets.extend(plan.data.iter().cloned());
    }
    // the safety checks resolve links and read files, so they run off the main thread
    let checked = gio::spawn_blocking(move || {
        let h = home();
        let shared = manual::app_roots(&h);
        targets
            .into_iter()
            // already gone: nothing to do
            .filter(|t| std::fs::symlink_metadata(t).is_ok())
            .map(|t| {
                let ok = removal::safe_target(&t, &h, &shared);
                (t, ok)
            })
            .collect::<Vec<_>>()
    })
    .await;
    let Ok(checked) = checked else {
        return Outcome::failed("Depot couldn't check which files are safe to move to the Trash.");
    };
    let mut errors = Vec::new();
    for (t, ok) in &checked {
        // checked again right before it goes, so a folder swapped for a link since the first
        // check can't send something else to the Trash
        let again = {
            let t = t.clone();
            gio::spawn_blocking(move || {
                let h = home();
                removal::safe_target(&t, &h, &manual::app_roots(&h))
            })
            .await
            .unwrap_or(false)
        };
        if !ok || !again {
            errors.push(format!("Refused to touch {}", t.display()));
            continue;
        }
        if let Err(e) = gio::File::for_path(t).trash_future(glib::Priority::DEFAULT).await {
            errors.push(format!("{}: {}", short(t), e.message()));
        }
    }
    if errors.is_empty() {
        Outcome::Done
    } else {
        Outcome::Failed { summary: "Some files couldn't be moved to the Trash.".into(), details: errors.join("\n") }
    }
}

/// How one step of an uninstall is done. Its items are indices into the list being removed.
enum How {
    PackageKit(Vec<String>),
    Command { cmd: Vec<String>, root: bool },
    Trash { with_data: bool },
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Removes the Flatpak runtimes no app needs from one installation. Flatpak itself decides
/// which those are, and asks for the password for the system-wide installation.
fn unused_runtimes_cmd(system: bool) -> Vec<String> {
    args(&["flatpak", "uninstall", "--unused", "-y", "--noninteractive", if system { "--system" } else { "--user" }])
}

/// Removes exactly `refs` (`id/arch/branch`) from one installation, as runtimes.
fn runtime_uninstall_cmd(system: bool, refs: &[&str]) -> Vec<String> {
    let mut cmd = args(&[
        "flatpak",
        "uninstall",
        "--runtime",
        "-y",
        "--noninteractive",
        if system { "--system" } else { "--user" },
    ]);
    cmd.push("--".into());
    cmd.extend(refs.iter().map(|r| r.to_string()));
    cmd
}

/// A developer tool's own uninstall command, and whether it takes only one package per call.
fn tool_uninstall(kind: Kind) -> Option<(Vec<String>, bool)> {
    match kind {
        Kind::Cargo => Some((args(&["cargo", "uninstall", "--"]), false)),
        Kind::Npm => Some((args(&["npm", "uninstall", "-g", "--"]), false)),
        Kind::Pipx => Some((args(&["pipx", "uninstall", "--"]), true)),
        Kind::Brew => Some((args(&["brew", "uninstall", "--"]), false)),
        Kind::Nix => Some((args(&["nix", nix::FEATURES[0], nix::FEATURES[1], "profile", "remove"]), false)),
        Kind::Deb | Kind::Rpm | Kind::Pacman | Kind::Snap | Kind::Flatpak | Kind::AppImage | Kind::Manual => None,
    }
}

/// The steps that remove `pkgs` as planned and chosen.
fn steps(pkgs: &[Package], plan: &RemovePlan, c: &Choices) -> Vec<Step<How>> {
    let purge = |k: Kind| c.purge.contains(&k);
    let (orphans, orphan_pk_ids) =
        if c.orphans { (plan.orphans.clone(), plan.orphan_pk_ids.clone()) } else { (Vec::new(), Vec::new()) };
    // every kind is sorted into a step here, so a new kind can't be quietly left out
    let (mut natives, mut snaps, mut flats_system, mut flats_user, mut trashed) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (i, p) in pkgs.iter().enumerate() {
        match p.kind {
            Kind::Deb | Kind::Rpm | Kind::Pacman => natives.push(i),
            Kind::Snap => snaps.push(i),
            Kind::Flatpak if p.system => flats_system.push(i),
            Kind::Flatpak => flats_user.push(i),
            Kind::AppImage | Kind::Manual => trashed.push(i),
            // each removed with its own command, below
            Kind::Cargo | Kind::Npm | Kind::Pipx | Kind::Brew | Kind::Nix => {}
        }
    }

    let mut out = Vec::new();
    if !natives.is_empty() {
        let kind = pkgs[natives[0]].kind;
        let ids: Vec<String> = natives.iter().map(|&i| pkgs[i].id.clone()).collect();
        let packagekit = || How::PackageKit(plan.pk_ids.iter().chain(&orphan_pk_ids).cloned().collect());
        // PackageKit can't purge settings files, so purging goes through apt or pacman
        let how = if !plan.pk_ids.is_empty() && !purge(kind) {
            packagekit()
        } else {
            match kind {
                Kind::Deb => {
                    How::Command { cmd: removal::apt_command(&ids, purge(kind), &plan.deps, &orphans), root: true }
                }
                Kind::Pacman => {
                    How::Command { cmd: removal::pacman_command(&ids, purge(kind), &plan.deps, &orphans), root: true }
                }
                // RPM is only ever removed through PackageKit (see `simulate`); the rest aren't native
                Kind::Rpm | Kind::Snap | Kind::Flatpak | Kind::AppImage | Kind::Manual => packagekit(),
                Kind::Cargo | Kind::Npm | Kind::Pipx | Kind::Brew | Kind::Nix => packagekit(),
            }
        };
        out.push(Step { items: natives, work: how });
    }
    if !snaps.is_empty() {
        let mut cmd = args(&["snap", "remove"]);
        if purge(Kind::Snap) {
            cmd.push("--purge".into());
        }
        cmd.push("--".into());
        cmd.extend(snaps.iter().map(|&i| pkgs[i].id.clone()));
        out.push(Step { items: snaps, work: How::Command { cmd, root: true } });
    }
    for (system, flats) in [(true, flats_system), (false, flats_user)] {
        if flats.is_empty() {
            continue;
        }
        let scope = if system { "--system" } else { "--user" };
        let mut cmd = args(&["flatpak", "uninstall", "-y", "--noninteractive", scope]);
        if purge(Kind::Flatpak) {
            cmd.push("--delete-data".into());
        }
        cmd.push("--".into());
        cmd.extend(flats.iter().map(|&i| pkgs[i].id.clone()));
        // Flatpak asks for the password itself for apps installed for everyone
        out.push(Step { items: flats, work: How::Command { cmd, root: false } });
        if c.unused_runtimes {
            out.push(Step { items: Vec::new(), work: How::Command { cmd: unused_runtimes_cmd(system), root: false } });
        }
    }
    for kind in Kind::ALL {
        let Some((base, one_each)) = tool_uninstall(kind) else { continue };
        let items: Vec<usize> = (0..pkgs.len()).filter(|&i| pkgs[i].kind == kind).collect();
        let groups: Vec<Vec<usize>> = if one_each { items.into_iter().map(|i| vec![i]).collect() } else { vec![items] };
        for items in groups.into_iter().filter(|g| !g.is_empty()) {
            let mut cmd = base.clone();
            cmd.extend(items.iter().map(|&i| pkgs[i].id.clone()));
            // developer tools install for you alone, so their own commands never need a password
            out.push(Step { items, work: How::Command { cmd, root: false } });
        }
    }
    for i in trashed {
        out.push(Step { items: vec![i], work: How::Trash { with_data: purge(Kind::Manual) } });
    }
    out
}

/// Names for the sheet's checklist; copies of one app say how each was installed.
fn item_names(pkgs: &[Package]) -> Vec<String> {
    pkgs.iter()
        .map(|p| {
            if pkgs.iter().filter(|q| q.title == p.title).count() > 1 {
                format!("{} ({})", p.title, p.kind.badge())
            } else {
                p.title.clone()
            }
        })
        .collect()
}

fn run(st: &Rc<State>, pkgs: Rc<Vec<Package>>, plan: RemovePlan, choices: Choices) {
    let only_manual = pkgs.iter().all(|p| p.kind.trashes());
    let title = match (pkgs.len(), only_manual) {
        (1, true) => format!("Moving {} to the Trash", pkgs[0].title),
        (1, false) => format!("Uninstalling {}", pkgs[0].title),
        (n, _) => format!("Uninstalling {n} apps"),
    };
    let op = Operation::show(&st.win, &title, &item_names(&pkgs));
    let st = st.clone();
    glib::spawn_future_local(async move {
        let steps = steps(&pkgs, &plan, &choices);
        let note = |how: &How| if matches!(how, How::Trash { .. }) { "Moved to Trash" } else { "Removed" };
        let ran = operation::run_steps(&op, pkgs.len(), steps, note, async |step: &Step<How>| {
            let first = step.items.first().map(|&i| pkgs[i].title.clone()).unwrap_or_default();
            match &step.work {
                How::PackageKit(ids) => {
                    op.progress("Preparing…", None);
                    let cancel = gio::Cancellable::new();
                    let report = operation::pk_reporter(&op, &cancel, |n| format!("Removing {n}…"));
                    match packagekit::remove(ids, false, false, &cancel, report).await {
                        Ok(_) => Outcome::Done,
                        Err(e) => e.outcome(),
                    }
                }
                How::Command { cmd, root } => {
                    let working = match step.items.len() {
                        0 => "Removing unused runtimes…".to_string(),
                        1 => format!("Removing {first}…"),
                        n => format!("Removing {n} apps…"),
                    };
                    operation::command(&op, cmd, *root, &working).await
                }
                How::Trash { with_data } => {
                    op.progress(&format!("Moving {first} to the Trash…"), None);
                    trash_manual(&pkgs[step.items[0]], *with_data).await
                }
            }
        })
        .await;
        let (removed, failures) = (ran.done, ran.failures);
        let changed = removed.iter().any(|&r| r);
        let left: Vec<Package> = pkgs.iter().zip(&removed).filter(|(_, r)| !**r).map(|(p, _)| p.clone()).collect();
        let r = result(&pkgs, &removed, &failures);
        let retry = op.finish(r).await == Choice::Retry;
        if changed {
            st.nav.pop_to_page(&st.main_page);
            select::finish(&st);
            reload(&st);
        }
        if retry {
            op.close();
            start_with(&st, left, None, Some(choices));
        }
    });
}

/// Ask before removing the Flatpak runtimes no app needs any more, then remove them.
pub fn clean_up_runtimes(st: &Rc<State>, runtimes: Vec<Package>) {
    if runtimes.is_empty() {
        return;
    }
    let size: u64 = runtimes.iter().map(|p| p.size).sum();
    let heading = format!("Remove {}?", plural(runtimes.len(), "unused runtime", "unused runtimes"));
    let d = adw::AlertDialog::builder()
        .heading(heading)
        .body(format!(
            "No installed app needs these any more. This frees about {}. An app that needs one again \
             downloads it when it's installed.",
            glib::format_size(size)
        ))
        .build();
    let lines: Vec<String> = runtimes.iter().map(runtime_line).collect();
    d.set_extra_child(Some(&listing(&lines)));
    d.add_response("cancel", "Cancel");
    d.add_response("remove", "Remove");
    d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.present(Some(&st.win));
    let st = st.clone();
    d.connect_response(Some("remove"), move |_, _| run_clean_up(&st, Rc::new(runtimes.clone())));
}

/// "GNOME Platform 48, for everyone (1.1 GB)": which copy, for whom, and how big.
fn runtime_line(p: &Package) -> String {
    let who = if p.system { "for everyone" } else { "only for you" };
    let size = if p.size > 0 { format!(" ({})", glib::format_size(p.size)) } else { String::new() };
    format!("{} {}, {who}{size}", p.name, p.revision)
}

fn run_clean_up(st: &Rc<State>, runtimes: Rc<Vec<Package>>) {
    if runtimes.is_empty() {
        return;
    }
    let names: Vec<String> = runtimes.iter().map(runtime_line).collect();
    let op = Operation::show(&st.win, "Removing unused runtimes", &names);
    let st = st.clone();
    glib::spawn_future_local(async move {
        // one step per installation, system-wide first
        let steps: Vec<Step<bool>> = [true, false]
            .into_iter()
            .map(|system| Step {
                items: (0..runtimes.len()).filter(|&i| runtimes[i].system == system).collect(),
                work: system,
            })
            .filter(|s| !s.items.is_empty())
            .collect();
        let ran = operation::run_steps(
            &op,
            runtimes.len(),
            steps,
            |_| "Removed",
            async |step: &Step<bool>| {
                // exactly the runtimes the user was shown, not whatever Flatpak counts as unused now
                let refs: Vec<&str> = step.items.iter().map(|&i| runtimes[i].id.as_str()).collect();
                operation::command(&op, &runtime_uninstall_cmd(step.work, &refs), false, "Removing unused runtimes…")
                    .await
            },
        )
        .await;
        let (removed, failures) = (ran.done, ran.failures);
        let mut r = result(&runtimes, &removed, &failures);
        let done = removed.iter().filter(|&&d| d).count();
        // `result` speaks of apps; say runtimes instead
        r.heading = match (r.ending, runtimes.len()) {
            (Ending::Success, 1) => "The unused runtime was removed".into(),
            (Ending::Success, _) => "Unused runtimes were removed".into(),
            (Ending::Partial, n) => format!("{done} of {n} runtimes were removed"),
            (Ending::Failed, _) => "Couldn't remove the unused runtimes".into(),
            (Ending::Cancelled | Ending::AuthRejected, _) => r.heading,
        };
        let changed = done > 0;
        let retry = op.finish(r).await == Choice::Retry;
        if changed {
            reload(&st);
        }
        if retry {
            op.close();
            let left: Vec<Package> =
                runtimes.iter().zip(&removed).filter(|(_, r)| !**r).map(|(p, _)| p.clone()).collect();
            run_clean_up(&st, Rc::new(left));
        }
    });
}

/// The result page: what was removed and what wasn't, in plain words.
fn result(pkgs: &[Package], removed: &[bool], failures: &[(Vec<usize>, Outcome)]) -> operation::Result {
    let n = pkgs.len();
    let done = removed.iter().filter(|&&r| r).count();
    let freed: u64 = pkgs.iter().zip(removed).filter(|(_, r)| **r).map(|(p, _)| p.size).sum();
    let freed = if freed > 0 { format!("About {} freed.", glib::format_size(freed)) } else { String::new() };
    let to_trash = pkgs.iter().zip(removed).any(|(p, r)| *r && p.kind.trashes());
    let restore = if to_trash { " You can restore what went to the Trash from the Trash." } else { "" };
    let cancelled = failures.iter().any(|(_, o)| matches!(o, Outcome::Cancelled));
    let auth_rejected = failures.iter().any(|(_, o)| matches!(o, Outcome::AuthRejected));
    let summary = failures
        .iter()
        .find_map(|(_, o)| if let Outcome::Failed { summary, .. } = o { Some(summary.clone()) } else { None })
        .unwrap_or_default();
    let details: Vec<String> = failures
        .iter()
        .filter_map(|(items, o)| {
            let Outcome::Failed { details, .. } = o else { return None };
            let names: Vec<&str> = items.iter().map(|&i| pkgs[i].title.as_str()).collect();
            Some(if names.is_empty() { details.clone() } else { format!("{}:\n{details}", names.join(", ")) })
        })
        .collect();
    let not_removed: Vec<&str> =
        pkgs.iter().zip(removed).filter(|(_, r)| !**r).map(|(p, _)| p.title.as_str()).collect();
    // a step that covers no app itself (removing unused runtimes afterwards)
    let extra_failed = failures.iter().any(|(items, o)| items.is_empty() && matches!(o, Outcome::Failed { .. }));
    let extra_cancelled =
        failures.iter().any(|(items, o)| items.is_empty() && matches!(o, Outcome::Cancelled | Outcome::AuthRejected));
    let (ending, heading, body) = if done == n {
        let heading = match (n, pkgs[0].kind) {
            (1, k) if k.trashes() => format!("{} was moved to the Trash", pkgs[0].title),
            (1, _) => format!("{} was uninstalled", pkgs[0].title),
            _ => format!("{n} apps were uninstalled"),
        };
        let mut body = format!("{freed}{restore}");
        if extra_failed {
            body.push_str(&format!(" The unused runtimes couldn't be removed. {summary}"));
        } else if extra_cancelled {
            body.push_str(" Removing the unused runtimes was cancelled.");
        }
        // anything left undone stays on screen instead of closing by itself
        let ending = if extra_failed || extra_cancelled { Ending::Partial } else { Ending::Success };
        (ending, heading, body.trim().to_string())
    } else if done == 0 && auth_rejected {
        (
            Ending::AuthRejected,
            "Password rejected".to_string(),
            "Your password wasn't accepted, or you don't have permission to make this change. Nothing has changed yet."
                .to_string(),
        )
    } else if done == 0 && cancelled {
        (
            Ending::Cancelled,
            "Nothing was changed".to_string(),
            "Nothing was removed: the password wasn't entered, or the uninstall was cancelled.".to_string(),
        )
    } else if done == 0 {
        let heading = if n == 1 { format!("Couldn't uninstall {}", pkgs[0].title) } else { "Uninstall failed".into() };
        (Ending::Failed, heading, summary)
    } else {
        let what = if auth_rejected {
            "The password wasn't accepted for the remaining items."
        } else if cancelled {
            "You cancelled before the rest were removed."
        } else {
            summary.as_str()
        };
        (
            Ending::Partial,
            format!("{done} of {n} apps were removed"),
            format!(
                "{} {} still installed. {what}",
                not_removed.join(", "),
                if not_removed.len() == 1 { "is" } else { "are" }
            ),
        )
    };
    // "Try again" retries the apps still installed, so there's nothing to retry once they're all gone
    let retry = ending != Ending::Success && done < n;
    operation::Result { ending, heading, body, details: details.join("\n\n"), retry }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_clean_up_names_exactly_the_listed_refs() {
        let cmd = runtime_uninstall_cmd(true, &["org.gnome.Platform/x86_64/48"]);
        assert_eq!(
            cmd.join(" "),
            "flatpak uninstall --runtime -y --noninteractive --system -- org.gnome.Platform/x86_64/48"
        );
        assert!(!cmd.iter().any(|a| a == "--unused"));
    }

    fn pkg(kind: Kind, id: &str) -> Package {
        let mut p = Package::new(kind, id);
        p.title = id.into();
        p
    }

    #[test]
    fn one_step_per_tool_and_one_per_trashed_app() {
        let mut fs = pkg(Kind::Flatpak, "org.x.A");
        fs.system = true;
        let pkgs = vec![
            pkg(Kind::Deb, "vlc"),
            pkg(Kind::Snap, "spotify"),
            pkg(Kind::Snap, "code"),
            fs,
            pkg(Kind::Manual, "t1"),
            pkg(Kind::Manual, "t2"),
            pkg(Kind::AppImage, "t3"),
        ];
        let plan = RemovePlan { pk_ids: vec!["vlc;1;amd64;installed".into()], ..Default::default() };
        let s = steps(&pkgs, &plan, &Choices::default());
        let items: Vec<Vec<usize>> = s.iter().map(|s| s.items.clone()).collect();
        assert_eq!(items, vec![vec![0], vec![1, 2], vec![3], vec![4], vec![5], vec![6]]);
        assert!(matches!(s[5].work, How::Trash { .. }), "AppImages go to the Trash");
        assert!(matches!(&s[0].work, How::PackageKit(ids) if ids.len() == 1));
        match &s[1].work {
            How::Command { cmd, root } => {
                assert!(*root);
                assert_eq!(cmd, &args(&["snap", "remove", "--", "spotify", "code"]));
            }
            _ => panic!("snaps go through one command"),
        }
    }

    #[test]
    fn developer_tools_use_their_own_commands_without_a_password() {
        let pkgs = vec![
            pkg(Kind::Pipx, "black"),
            pkg(Kind::Cargo, "ripgrep"),
            pkg(Kind::Pipx, "httpie"),
            pkg(Kind::Cargo, "bat"),
            pkg(Kind::Npm, "typescript"),
        ];
        let s = steps(&pkgs, &RemovePlan::default(), &Choices::default());
        let cmds: Vec<(Vec<usize>, String)> = s
            .iter()
            .map(|s| match &s.work {
                How::Command { cmd, root: false } => (s.items.clone(), cmd.join(" ")),
                _ => panic!("developer tools run as you"),
            })
            .collect();
        assert_eq!(
            cmds,
            [
                (vec![1, 3], "cargo uninstall -- ripgrep bat".to_string()),
                (vec![4], "npm uninstall -g -- typescript".to_string()),
                (vec![0], "pipx uninstall -- black".to_string()),
                (vec![2], "pipx uninstall -- httpie".to_string()),
            ]
        );
    }

    #[test]
    fn purging_a_deb_goes_through_apt() {
        let pkgs = vec![pkg(Kind::Deb, "vlc")];
        let plan = RemovePlan { pk_ids: vec!["vlc;1;amd64;installed".into()], ..Default::default() };
        let c = Choices { purge: vec![Kind::Deb], ..Default::default() };
        assert!(
            matches!(&steps(&pkgs, &plan, &c)[0].work, How::Command { cmd, .. } if cmd.iter().any(|a| a == "purge"))
        );
    }

    #[test]
    fn partial_results_name_what_is_left() {
        let pkgs = vec![pkg(Kind::Snap, "a"), pkg(Kind::Manual, "b")];
        let r = result(&pkgs, &[false, true], &[(vec![0], Outcome::failed("error: snap has running apps"))]);
        assert!(r.ending == Ending::Partial && r.retry);
        assert!(r.body.starts_with("a is still installed."), "{}", r.body);
        let all = result(&pkgs, &[true, true], &[]);
        assert!(all.ending == Ending::Success && all.heading == "2 apps were uninstalled");
        let none = result(&pkgs[..1], &[false], &[(vec![0], Outcome::Cancelled)]);
        assert!(none.ending == Ending::Cancelled);
        let rejected = result(&pkgs[..1], &[false], &[(vec![0], Outcome::AuthRejected)]);
        assert!(rejected.ending == Ending::AuthRejected && rejected.retry && rejected.heading == "Password rejected");
        // every app went, but the clean-up afterwards didn't: say so, with nothing to retry
        let cleanup = result(&pkgs, &[true, true], &[(vec![], Outcome::failed("flatpak: error"))]);
        assert!(cleanup.ending == Ending::Partial && !cleanup.retry);
        assert!(cleanup.body.contains("unused runtimes couldn't be removed"), "{}", cleanup.body);
        let stopped = result(&pkgs, &[true, true], &[(vec![], Outcome::Cancelled)]);
        assert!(stopped.ending == Ending::Partial && !stopped.retry && !stopped.body.contains(" are still installed"));
    }
}
