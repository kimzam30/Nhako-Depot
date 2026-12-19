//! Uninstall confirmation dialogs and listing helpers.

use super::super::{State, widgets};
use super::run;
use crate::system::{home, plural, short};
use adw::prelude::*;
use depot_core::remove::RemovePlan;
use depot_core::{Kind, Package};
use std::collections::BTreeMap;
use std::rc::Rc;

/// What the user chose in the confirmation.
#[derive(Clone, Default)]
pub(super) struct Choices {
    pub orphans: bool,
    /// The user unticked "Also remove N packages", so "Try again" leaves it unticked.
    pub orphans_unticked: bool,
    pub purge: Vec<Kind>,
    pub unused_runtimes: bool,
}

pub(super) fn listing(lines: &[String]) -> gtk::ScrolledWindow {
    // long paths wrap rather than run off the side of a phone
    let l = gtk::Label::builder()
        .label(lines.join("\n"))
        .xalign(0.0)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    l.add_css_class("monospace");
    let sc = gtk::ScrolledWindow::builder()
        .child(&l)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(40)
        .max_content_height(160)
        .propagate_natural_height(true)
        .build();
    sc.add_css_class("card");
    sc
}

/// Where Depot remembers that the first-uninstall note was shown.
fn notice_flag() -> std::path::PathBuf {
    let config = depot_core::xdg_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"));
    config.join("depot/removal-notice-shown")
}

fn group_name(k: Kind) -> &'static str {
    match k {
        Kind::Deb | Kind::Rpm | Kind::Pacman => "System packages",
        Kind::Snap => "Snaps",
        Kind::Flatpak => "Flatpaks",
        Kind::AppImage | Kind::Manual => "Moved to the Trash",
        Kind::Cargo => "Cargo programs",
        Kind::Npm => "npm packages",
        Kind::Pipx => "pipx apps",
        Kind::Brew => "Homebrew packages",
        Kind::Nix => "Nix packages",
    }
}

pub(super) fn confirm(st: &Rc<State>, pkgs: Rc<Vec<Package>>, plan: RemovePlan, prev: Option<&Choices>) {
    if let Some(reason) = &plan.blocked {
        let heading = if pkgs.len() == 1 { "Can't uninstall" } else { "Can't uninstall these apps" };
        let body = if pkgs.len() == 1 {
            reason.clone()
        } else {
            format!("{reason}\n\nUntick those in your selection and try again.")
        };
        let d = adw::AlertDialog::builder().heading(heading).body(body).build();
        d.add_response("close", "Close");
        d.present(Some(&st.win));
        return;
    }
    let single = pkgs.len() == 1;
    let p = &pkgs[0];
    let mplan = p.manual.clone().unwrap_or_default();
    let full_manual = p.removes_program();
    let extra = &plan.deps;
    let heading = if !single {
        format!("Uninstall {} apps?", pkgs.len())
    } else {
        match (p.kind, full_manual, p.broken) {
            (Kind::Manual, _, true) => format!("Remove the leftover {} launcher?", p.title),
            (Kind::Manual, false, _) => format!("Remove the {} launcher?", p.title),
            _ => format!("Uninstall {}?", p.title),
        }
    };
    let body = if !single {
        "Here's everything that will change. Nothing happens until you press the button below.".to_string()
    } else {
        match p.kind {
            Kind::Manual if p.broken => {
                "The program it started is already gone. The launcher will be moved to the Trash.".to_string()
            }
            Kind::AppImage | Kind::Manual if full_manual => "These files will be moved to the Trash:".to_string(),
            Kind::Manual => {
                format!(
                    "Only the launcher is moved to the Trash. The program itself ({}) is left untouched.",
                    p.location
                )
            }
            Kind::Snap | Kind::Flatpak => "This removes the app from your computer.".to_string(),
            _ if extra.is_empty() => "This removes it from your computer.".to_string(),
            _ => format!(
                "This removes it from your computer, along with {} that need{} it:",
                plural(extra.len(), "package", "packages"),
                if extra.len() == 1 { "s" } else { "" }
            ),
        }
    };
    let d = adw::AlertDialog::builder().heading(heading).body(body).build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    if single {
        let lines: Vec<String> = if p.kind.trashes() {
            mplan.files.iter().map(|f| short(f)).collect()
        } else {
            let mut e = extra.clone();
            e.sort();
            e
        };
        if !lines.is_empty() && (!p.kind.trashes() || full_manual) {
            content.append(&listing(&lines));
        }
    } else {
        let mut by_group: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for q in pkgs.iter() {
            let mut line = q.title.clone();
            if q.kind.trashes()
                && let Some(m) = &q.manual
            {
                for f in &m.files {
                    line.push_str(&format!("\n  {}", short(f)));
                }
            }
            by_group.entry(group_name(q.kind)).or_default().push(line);
        }
        for (g, lines) in by_group {
            content.append(&widgets::wrapped(&format!("{g} ({})", lines.len()), &["heading"]));
            content.append(&listing(&lines));
        }
        if !extra.is_empty() {
            content.append(&widgets::wrapped(
                &format!("Also removed, because they need these apps ({})", extra.len()),
                &["heading"],
            ));
            content.append(&listing(extra));
        }
    }
    let orphans = &plan.orphans;
    let clean = widgets::check(&format!(
        "Also remove {} that nothing else needs any more",
        plural(orphans.len(), "package", "packages")
    ));
    clean.set_active(!prev.is_some_and(|c| c.orphans_unticked));
    clean.set_tooltip_text(Some("These were installed automatically for other software that is no longer here."));
    if !orphans.is_empty() {
        content.append(&clean);
        content.append(&listing(orphans));
    }

    // one "also delete settings" box per kind that can do it; dnf has no way to delete settings files
    let kinds: Vec<Kind> = {
        // AppImages and manual installs share one "settings and data" box
        let mut k: Vec<Kind> = pkgs.iter().map(|q| if q.kind.trashes() { Kind::Manual } else { q.kind }).collect();
        k.sort_by_key(|k| k.css());
        k.dedup();
        k
    };
    let mut purges: Vec<(Kind, gtk::CheckButton)> = Vec::new();
    for &k in &kinds {
        let label = match k {
            Kind::Snap => "Don't keep a backup snapshot of its data".to_string(),
            // apt's purge removes the package's files in /etc, not anything in your home folder
            Kind::Deb => "Also delete its system-wide settings files".to_string(),
            Kind::Pacman => "Don't keep backups of system-wide settings files you changed".to_string(),
            Kind::Flatpak => "Also delete its data and settings".to_string(),
            Kind::Manual => {
                let data: Vec<String> = pkgs
                    .iter()
                    .filter(|q| q.kind.trashes())
                    .flat_map(|q| q.manual.iter().flat_map(|m| m.data.iter().map(|d| short(d))))
                    .collect();
                if data.is_empty() {
                    continue;
                }
                format!("Also move its settings and data to the Trash ({})", data.join(", "))
            }
            // their own tools keep no settings to delete, or can't
            Kind::Rpm | Kind::AppImage => continue,
            Kind::Cargo | Kind::Npm | Kind::Pipx | Kind::Brew | Kind::Nix => continue,
        };
        let label = if single { label } else { label.replace("its ", "their ").replace(" of its", " of their") };
        let c = widgets::check(&label);
        c.set_active(prev.is_some_and(|p| p.purge.contains(&k)));
        if !single {
            c.set_tooltip_text(Some(&format!("For the {} in this list", group_name(k).to_lowercase())));
        }
        content.append(&c);
        purges.push((k, c));
    }
    let unused = widgets::check("Also remove shared Flatpak runtimes that no app uses any more");
    unused.set_tooltip_text(Some("Frees space. Apps that need a runtime again download it when they're installed."));
    unused.set_active(prev.is_some_and(|c| c.unused_runtimes));
    if kinds.contains(&Kind::Flatpak) {
        content.append(&unused);
    }
    let flag = notice_flag();
    if !flag.exists() {
        content.append(&widgets::wrapped(
            "Depot uses your system's own package manager. It always shows what will change before anything \
             happens, and files you installed by hand go to the Trash so you can restore them.",
            &["caption", "dim-label"],
        ));
    }
    d.set_extra_child(Some(&content));
    d.add_response("cancel", "Cancel");
    let only_manual = kinds == [Kind::Manual];
    let (deps_n, orphans_n, apps_n) = (extra.len(), orphans.len(), pkgs.len());
    let native_single = single && p.kind.is_native();
    let action = move |with_orphans: bool| {
        let n = 1 + deps_n + if with_orphans { orphans_n } else { 0 };
        if only_manual {
            "Move to Trash".to_string()
        } else if apps_n > 1 {
            format!("Uninstall {apps_n} apps")
        } else if native_single && n > 1 {
            format!("Uninstall {n} packages")
        } else {
            "Uninstall".to_string()
        }
    };
    d.add_response("remove", &action(clean.is_active()));
    {
        // weak: the box is inside the dialog, so a strong reference would keep the dialog alive forever
        let d = d.downgrade();
        clean.connect_toggled(move |c| {
            if let Some(d) = d.upgrade() {
                d.set_response_label("remove", &action(c.is_active()));
            }
        });
    }
    d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.present(Some(&st.win));
    let st = st.clone();
    d.connect_response(None, move |_, r| {
        if r != "remove" {
            return;
        }
        if let Some(dir) = flag.parent() {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(&flag, "");
        }
        let choices = Choices {
            // only the leftovers that were listed, and only if the box was shown and ticked
            orphans: !plan.orphans.is_empty() && clean.is_active(),
            orphans_unticked: !plan.orphans.is_empty() && !clean.is_active(),
            purge: purges.iter().filter(|(_, c)| c.is_active()).map(|(k, _)| *k).collect(),
            unused_runtimes: unused.is_active(),
        };
        run(&st, pkgs.clone(), plan.clone(), choices);
    });
}
