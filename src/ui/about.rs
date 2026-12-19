//! The main menu: keyboard shortcuts, privacy, and the About window with its legal notices.
//!
//! GPLv3 asks interactive programs to show "Appropriate Legal Notices" (copyright, that there is
//! no warranty, and where the licence is); the About window's Legal page does that.

use super::State;
use adw::prelude::*;
use gtk::gio;
use std::rc::Rc;

const REPO: &str = "https://github.com/kimzam30/Nhako-Depot";
const WEBSITE: &str = "https://nhako.com";
const GITHUB_PROFILE: &str = "https://github.com/kimzam30";

/// The AppStream metadata, whose newest release notes are also the About window's "What's New".
const METAINFO: &str = include_str!("../../data/dev.kimzam.Depot.metainfo.xml");

const PRIVACY: &str = "Depot has no accounts, no ads and no tracking, and it never sends anything about you \
or your computer anywhere.\n\nTo check for updates, it asks the software sources your computer already uses \
(through PackageKit, Snap and Flatpak), the same way the Software app does. It can also check GitHub Releases \
for newer versions of Depot itself (which you can turn off in the menu). Everything else Depot shows is \
read from your own computer and stays there.\n\nThe report file made by \"depot --list-only\" stays on your \
computer unless you choose to share it. It lists app names and the folders they're installed in, which can \
include your username.";

const TRADEMARKS: &str = "Debian, Ubuntu, Fedora, Arch Linux, openSUSE, Snap, Snapcraft, Flatpak, Flathub, \
GNOME and Linux are trademarks of their respective owners. Depot isn't affiliated with or endorsed by any of \
them; their names are used only to say which kinds of software Depot works with.";

const WARRANTY: &str = "Depot is free software: you can share and change it under the terms of the GNU General \
Public License, version 3 or (at your option) any later version.\n\nIt comes with absolutely no warranty. \
Depot always shows what an uninstall or update will change before it happens and uses your system's own \
package manager to do it, but you decide what to remove.";

const SHORTCUTS: &str = r#"<interface>
  <object class="GtkShortcutsWindow" id="shortcuts">
    <property name="modal">True</property>
    <child>
      <object class="GtkShortcutsSection">
        <child>
          <object class="GtkShortcutsGroup">
            <property name="title">General</property>
            <child><object class="GtkShortcutsShortcut"><property name="title">Search</property><property name="accelerator">&lt;Control&gt;f</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Refresh</property><property name="accelerator">F5 &lt;Control&gt;r</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Install an app from a file</property><property name="accelerator">&lt;Control&gt;o</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Go back</property><property name="accelerator">Escape</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Keyboard shortcuts</property><property name="accelerator">&lt;Control&gt;question</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Quit</property><property name="accelerator">&lt;Control&gt;q</property></object></child>
          </object>
        </child>
        <child>
          <object class="GtkShortcutsGroup">
            <property name="title">Selecting apps</property>
            <child><object class="GtkShortcutsShortcut"><property name="title">Start selecting with this app</property><property name="accelerator">&lt;Control&gt;Pointer_Button1</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Select every app shown</property><property name="accelerator">&lt;Control&gt;a</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Stop selecting</property><property name="accelerator">Escape</property></object></child>
          </object>
        </child>
      </object>
    </child>
  </object>
</interface>"#;

/// The main menu's items.
pub fn menu() -> gio::Menu {
    let m = gio::Menu::new();
    let top = gio::Menu::new();
    top.append(Some("Install from File…"), Some("win.install"));
    top.append(Some("Refresh"), Some("win.refresh"));
    top.append(Some("Select Apps"), Some("win.select"));
    m.append_section(None, &top);
    let view = gio::Menu::new();
    view.append(Some("List View"), Some("win.view-mode::list"));
    view.append(Some("Medium Grid"), Some("win.view-mode::medium"));
    view.append(Some("Large Grid"), Some("win.view-mode::large"));
    m.append_section(Some("View"), &view);
    let help = gio::Menu::new();
    help.append(Some("Check for Depot Updates"), Some("win.check-depot-update"));
    help.append(Some("Auto-check Depot Updates"), Some("win.auto-update-check"));
    help.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
    help.append(Some("Privacy"), Some("win.privacy"));
    help.append(Some("Report a Problem"), Some("win.report"));
    help.append(Some("About Depot"), Some("win.about"));
    m.append_section(None, &help);
    m
}

fn action(st: &Rc<State>, name: &str, f: impl Fn(&Rc<State>) + 'static) {
    let a = gio::SimpleAction::new(name, None);
    let st2 = Rc::downgrade(st);
    a.connect_activate(move |_, _| {
        if let Some(st) = st2.upgrade() {
            f(&st);
        }
    });
    st.win.add_action(&a);
}

/// Add the menu's actions to the window.
pub fn install(st: &Rc<State>) {
    action(st, "about", about);
    action(st, "privacy", privacy);
    action(st, "shortcuts", |st| {
        let b = gtk::Builder::from_string(SHORTCUTS);
        if let Some(w) = b.object::<gtk::ShortcutsWindow>("shortcuts") {
            w.set_transient_for(Some(&st.win));
            w.present();
        }
    });
    action(st, "report", |st| open(st, &format!("{REPO}/issues")));
    // the selection bar belongs to the app grid, not the Updates page
    // turned off while the Updates page shows (see the sidebar's row handler)
    action(st, "select", |st| super::select::set_mode(st, true));
    action(st, "quit", |st| st.win.close());
    action(st, "install", super::install::pick);
    action(st, "refresh", super::refresh_view);
    action(st, "check-depot-update", super::self_update::check_manual);
    let auto_check = gio::SimpleAction::new_stateful(
        "auto-update-check",
        None,
        &gtk::glib::Variant::from(st.settings.borrow().auto_check_updates),
    );
    {
        let st2 = Rc::downgrade(st);
        auto_check.connect_activate(move |a, _| {
            let Some(st) = st2.upgrade() else { return };
            let next = {
                let mut s = st.settings.borrow_mut();
                s.auto_check_updates = !s.auto_check_updates;
                s.save();
                s.auto_check_updates
            };
            a.set_state(&gtk::glib::Variant::from(next));
        });
    }
    st.win.add_action(&auto_check);
    let initial_mode = match st.settings.borrow().view_mode {
        crate::settings::ViewMode::List => "list",
        crate::settings::ViewMode::Medium => "medium",
        crate::settings::ViewMode::Large => "large",
    };
    let view_action = gio::SimpleAction::new_stateful(
        "view-mode",
        Some(gtk::glib::VariantTy::STRING),
        &gtk::glib::Variant::from(initial_mode),
    );
    {
        let st2 = Rc::downgrade(st);
        view_action.connect_activate(move |_, param| {
            let Some(st) = st2.upgrade() else { return };
            let Some(val) = param.and_then(|v| v.str()) else { return };
            let mode = match val {
                "list" => crate::settings::ViewMode::List,
                "large" => crate::settings::ViewMode::Large,
                _ => crate::settings::ViewMode::Medium,
            };
            super::apply_view_mode(&st, mode);
        });
    }
    st.win.add_action(&view_action);
    if let Some(app) = st.win.application() {
        app.set_accels_for_action("win.shortcuts", &["<Control>question"]);
        app.set_accels_for_action("win.quit", &["<Control>q"]);
        app.set_accels_for_action("win.install", &["<Control>o"]);
    }
}

fn open(st: &State, url: &str) {
    let (win, toasts) = (st.win.clone(), st.toasts.clone());
    let url = url.to_string();
    gtk::UriLauncher::new(&url).launch(Some(&win), None::<&gio::Cancellable>, move |r| {
        // no browser set up: say so, and where to go, instead of doing nothing
        if r.is_err() {
            toasts.add_toast(adw::Toast::new(&format!("Couldn't open a web browser. The page is {url}")));
        }
    });
}

fn privacy(st: &Rc<State>) {
    let d = adw::AlertDialog::builder().heading("Your privacy").body(PRIVACY).build();
    d.add_response("policy", "Read the full policy");
    d.add_response("close", "Close");
    d.set_default_response(Some("close"));
    d.set_close_response("close");
    let st2 = st.clone();
    d.connect_response(Some("policy"), move |_, _| open(&st2, &format!("{REPO}/blob/main/docs/PRIVACY.md")));
    d.present(Some(&st.win));
}

/// What the "Troubleshooting" page shows, for bug reports.
fn debug_info(st: &State) -> String {
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| "unknown".into());
    let pkgs = st.packages.borrow();
    let mut kinds: Vec<String> = Vec::new();
    for k in depot_core::Kind::ALL {
        let n = pkgs.iter().filter(|p| p.kind == k).count();
        if n > 0 {
            kinds.push(format!("{}: {n}", k.badge()));
        }
    }
    format!(
        "Depot {}\nSystem: {os}\nGTK {}.{}.{}, libadwaita {}.{}.{}\nInstalled: {}\n",
        env!("CARGO_PKG_VERSION"),
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
        kinds.join(", ")
    )
}

/// The newest release's version and notes from the metadata, so the About window and software
/// centres say the same thing.
fn latest_release() -> Option<(&'static str, String)> {
    let releases = &METAINFO[METAINFO.find("<releases>")?..];
    let newest = &releases[releases.find("<release ")?..];
    let version = newest.split_once("version=\"")?.1.split('"').next()?;
    let notes = newest.split_once("<description>")?.1.split_once("</description>")?.0;
    Some((version, notes.split_whitespace().collect::<Vec<_>>().join(" ")))
}

fn about(st: &Rc<State>) {
    let (version, notes) = latest_release().unwrap_or((env!("CARGO_PKG_VERSION"), String::new()));
    let d = adw::AboutDialog::builder()
        .application_icon(crate::APP_ID)
        .application_name("Depot")
        .developer_name("kimzam30")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("See every app on your Linux computer in one place. Keep them up to date, and remove the ones you don't need.")
        .website(WEBSITE)
        .issue_url(format!("{REPO}/issues"))
        .support_url(format!("{REPO}/blob/main/docs/GUIDE.md"))
        .copyright("© 2026 kimzam30")
        .license_type(gtk::License::Gpl30)
        .developers([format!("Code by kimzam30 {GITHUB_PROFILE}")])
        .artists(["kimzam30 (the penguin mascot)"])
        .debug_info(debug_info(st))
        .debug_info_filename("depot-debug-info.txt")
        .release_notes_version(version)
        .release_notes(&notes)
        .build();
    d.add_link("GitHub", GITHUB_PROFILE);
    d.add_link("nhako.com", WEBSITE);
    d.add_link("Source Code", REPO);
    d.add_credit_section(
        Some("Credits"),
        &[&format!("Code by kimzam30 {GITHUB_PROFILE}"), &format!("nhako.com {WEBSITE}")],
    );
    // AdwAboutDialog asks for 360 px, and a dialog keeps 30 px of window on each side: on a
    // 360 px phone that pushed its right edge off the screen
    d.set_width_request(300);
    d.add_legal_section("No warranty", Some("© 2026 kimzam30"), gtk::License::Gpl30, Some(WARRANTY));
    d.add_legal_section("Privacy", None, gtk::License::Custom, Some(PRIVACY));
    d.add_legal_section("Trademarks", None, gtk::License::Custom, Some(TRADEMARKS));
    d.add_legal_section(
        "Artwork",
        Some("© 2026 kimzam30"),
        gtk::License::Custom,
        Some("The penguin mascot and the app icon were made for Depot and are shared under the same licence as the program (GPL-3.0-or-later)."),
    );
    d.add_legal_section(
        "Rust libraries",
        None,
        gtk::License::Custom,
        Some(&format!(
            "Depot is built with these open-source libraries, each under the licence shown. MIT and Apache-2.0 licence texts: https://opensource.org/license/mit and https://www.apache.org/licenses/LICENSE-2.0\n\n{}",
            include_str!("../../data/third-party.txt")
        )),
    );
    d.add_legal_section(
        "GTK and libadwaita",
        None,
        gtk::License::Lgpl21,
        Some("Depot's window is drawn with GTK and libadwaita, which are shared under the GNU Lesser General Public License, version 2.1 or later."),
    );
    d.present(Some(&st.win));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notes_come_from_the_metadata_for_this_version() {
        let (version, notes) = latest_release().unwrap();
        assert_eq!(version, env!("CARGO_PKG_VERSION"), "add this version to the metainfo's <releases>");
        assert!(notes.starts_with("<ul>") && notes.ends_with("</ul>"), "{notes}");
    }
}
