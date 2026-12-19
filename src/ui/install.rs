//! "Install from file": add a downloaded AppImage or app archive to the app menu.
//!
//! Picking a file (the header button, Ctrl+O, dropping it on the window, or `depot FILE`) opens a
//! dialog that first looks inside it without running anything, then shows what was found and asks
//! two things every time: where the app should go, and whether the user trusts where the file came
//! from. Installing runs in the progress window like every other change.

use super::operation::{self, Ending, Operation};
use super::{State, reload, widgets};
use crate::system::{home, short};
use adw::prelude::*;
use depot_core::integrate::{self, Format, Place, Staged};
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The file patterns the picker offers.
const PATTERNS: &[&str] = &[
    "*.AppImage",
    "*.appimage",
    "*.tar.gz",
    "*.tgz",
    "*.tar.xz",
    "*.txz",
    "*.tar.bz2",
    "*.tbz2",
    "*.tar.zst",
    "*.zip",
];

/// Ask for a file, then [`open`] it.
pub fn pick(st: &Rc<State>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Apps (AppImage, .tar.gz, .tar.xz, .zip…)"));
    for p in PATTERNS {
        filter.add_pattern(p);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let downloads = glib::user_special_dir(glib::UserDirectory::Downloads).map(gio::File::for_path);
    let dialog = gtk::FileDialog::builder()
        .title("Install an App from a File")
        .accept_label("Open")
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    if let Some(d) = downloads {
        dialog.set_initial_folder(Some(&d));
    }
    let st = st.clone();
    dialog.open(Some(&st.win.clone()), None::<&gio::Cancellable>, move |r| {
        if let Ok(f) = r
            && let Some(p) = f.path()
        {
            open(&st, p);
        }
    });
}

/// Let files dropped on the window be installed, showing `overlay` while hovering.
pub fn accept_drops(st: &Rc<State>, overlay: &gtk::Box) {
    let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    {
        let ov = overlay.downgrade();
        target.connect_enter(move |_, _, _| {
            if let Some(ov) = ov.upgrade() {
                ov.set_visible(true);
            }
            gdk::DragAction::COPY
        });
    }
    {
        let ov = overlay.downgrade();
        target.connect_leave(move |_| {
            if let Some(ov) = ov.upgrade() {
                ov.set_visible(false);
            }
        });
    }
    let w = Rc::downgrade(st);
    let ov = overlay.downgrade();
    target.connect_drop(move |_, value, _, _| {
        if let Some(ov) = ov.upgrade() {
            ov.set_visible(false);
        }
        let (Some(st), Ok(list)) = (w.upgrade(), value.get::<gdk::FileList>()) else { return false };
        match list.files().first().and_then(|f| f.path()) {
            Some(p) => {
                open(&st, p);
                true
            }
            None => false,
        }
    });
    st.win.add_controller(target);
}

/// The install dialog's parts that change once the file has been looked at.
struct Form {
    dialog: adw::Dialog,
    stack: gtk::Stack,
    failed: adw::StatusPage,
    content: gtk::Box,
    install: gtk::Button,
    staged: RefCell<Option<Staged>>,
    place: Cell<Option<Place>>,
    trusted: Cell<bool>,
    title: adw::EntryRow,
    program: RefCell<Option<adw::ComboRow>>,
    /// Set once the dialog has handed the staged files on, so closing it doesn't throw them away.
    handed_over: Cell<bool>,
    closed: Cell<bool>,
}

/// Look inside `file` and show what installing it would do.
pub fn open(st: &Rc<State>, file: PathBuf) {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // a fixed height: the dialog would otherwise keep the small size of the "Looking inside" page
    let dialog = adw::Dialog::builder().title("Install App").content_width(480).content_height(640).build();
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
    let spinner = gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).build();
    spinner.update_property(&[gtk::accessible::Property::Label("Looking inside the file")]);
    stack.add_named(
        &adw::StatusPage::builder()
            .title("Looking inside…")
            .description(format!("Depot is checking {name}. Nothing in it is run."))
            .child(&spinner)
            .build(),
        Some("loading"),
    );
    let failed = adw::StatusPage::builder().icon_name("dialog-error-symbolic").title("Can't install this file").build();
    stack.add_named(&failed, Some("failed"));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(12)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(560)
        .build();
    stack.add_named(&scroller, Some("form"));

    let cancel = gtk::Button::with_label("Cancel");
    let install = gtk::Button::builder().label("Install").sensitive(false).build();
    install.add_css_class("suggested-action");
    let hb = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    hb.pack_start(&cancel);
    hb.pack_end(&install);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&hb);
    tv.set_content(Some(&stack));
    dialog.set_child(Some(&tv));

    let form = Rc::new(Form {
        dialog: dialog.clone(),
        stack,
        failed,
        content,
        install: install.clone(),
        staged: RefCell::new(None),
        place: Cell::new(None),
        trusted: Cell::new(false),
        title: adw::EntryRow::builder().title("Name in the app menu").build(),
        program: RefCell::new(None),
        handed_over: Cell::new(false),
        closed: Cell::new(false),
    });
    {
        let d = dialog.clone();
        cancel.connect_clicked(move |_| {
            d.close();
        });
    }
    {
        // cancelled or closed: throw away what was unpacked
        let form = form.clone();
        dialog.connect_closed(move |_| {
            form.closed.set(true);
            if !form.handed_over.get()
                && let Some(s) = form.staged.borrow_mut().take()
            {
                glib::spawn_future_local(async move {
                    let _ = gio::spawn_blocking(move || integrate::discard(&s)).await;
                });
            }
        });
    }
    {
        let (form, st) = (form.clone(), st.clone());
        install.connect_clicked(move |_| start(&st, &form));
    }
    dialog.present(Some(&st.win));

    let form = form.clone();
    glib::spawn_future_local(async move {
        let h = home();
        let staged = gio::spawn_blocking(move || integrate::stage(&file, &h)).await;
        let staged = staged.unwrap_or_else(|_| Err("Depot crashed while looking inside the file.".into()));
        // closed while it was looking: nothing is wanted any more
        if form.closed.get() {
            if let Ok(s) = staged {
                let _ = gio::spawn_blocking(move || integrate::discard(&s)).await;
            }
            return;
        }
        match staged {
            Ok(s) => fill(&form, s),
            Err(e) => {
                form.failed.set_description(Some(&e));
                form.stack.set_visible_child_name("failed");
                widgets::announce(&form.dialog, &format!("Can't install this file. {e}"));
            }
        }
    });
}

/// "12 MB", or nothing for an empty size.
fn size(n: u64) -> String {
    glib::format_size(n).to_string()
}

fn row(title: &str, value: &str) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(title).subtitle(value).subtitle_selectable(true).build();
    r.add_css_class("property");
    r
}

/// One of the two "where should it go" choices.
fn place_row(title: &str, subtitle: &str, group: Option<&gtk::CheckButton>) -> (adw::ActionRow, gtk::CheckButton) {
    let check = gtk::CheckButton::new();
    if let Some(g) = group {
        check.set_group(Some(g));
    }
    let r = adw::ActionRow::builder().title(title).subtitle(subtitle).activatable_widget(&check).build();
    r.add_prefix(&check);
    (r, check)
}

fn fill(form: &Rc<Form>, s: Staged) {
    let content = &form.content;
    // ---- what it is
    let head = gtk::Box::builder().spacing(14).build();
    let icon = match &s.icon {
        Some(i) => gtk::Image::from_gicon(&gio::FileIcon::new(&gio::File::for_path(i))),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    icon.set_pixel_size(64);
    icon.add_css_class("icon-dropshadow");
    head.append(&icon);
    let kind = match s.format {
        Format::AppImage => "AppImage",
        Format::Tar | Format::Zip => "App archive",
    };
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .spacing(2)
        .build();
    let t = widgets::wrapped(&s.title, &["title-2"]);
    words.append(&t);
    let sub = if s.version.is_empty() { kind.to_string() } else { format!("{kind}, version {}", s.version) };
    words.append(&widgets::wrapped(&sub, &["dim-label"]));
    if !s.comment.is_empty() {
        words.append(&widgets::wrapped(&s.comment, &[]));
    }
    head.append(&words);
    content.append(&head);

    // ---- name and program
    let g = adw::PreferencesGroup::new();
    form.title.set_text(&s.title);
    g.add(&form.title);
    if s.programs.len() > 1
        && let Some(root) = &s.root
    {
        let names: Vec<String> =
            s.programs.iter().map(|p| p.strip_prefix(root).unwrap_or(p).to_string_lossy().into_owned()).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let combo = adw::ComboRow::builder()
            .title("Program to start")
            .subtitle("Depot's best guess is first")
            .model(&gtk::StringList::new(&refs))
            .build();
        g.add(&combo);
        *form.program.borrow_mut() = Some(combo);
    }
    content.append(&g);

    // ---- where it goes: asked every time, nothing chosen in advance
    let dir = s.file.parent().map(short).unwrap_or_default();
    let (move_t, move_s, keep_t, keep_s) = match s.format {
        Format::AppImage => (
            "Move it to your Applications folder".to_string(),
            format!("It goes to {}, so {dir} stays tidy.", short(&home().join("Applications"))),
            "Leave it where it is".to_string(),
            format!("It stays in {dir}. Moving or deleting it there later breaks the app."),
        ),
        Format::Tar | Format::Zip => (
            "Unpack it, then move the download to the Trash".to_string(),
            format!("The app goes to {}. The download isn't needed after that.", short(&home().join(".local/opt"))),
            "Unpack it and keep the download".to_string(),
            format!("The app goes to {}, and the download stays in {dir}.", short(&home().join(".local/opt"))),
        ),
    };
    let where_ = adw::PreferencesGroup::builder().title("Where should it go?").build();
    let (mr, mc) = place_row(&move_t, &move_s, None);
    let (kr, kc) = place_row(&keep_t, &keep_s, Some(&mc));
    where_.add(&mr);
    where_.add(&kr);
    content.append(&where_);

    // ---- trust
    let trust = adw::PreferencesGroup::builder().title("Before you install").build();
    let (tr, tc) = place_row(
        "I trust where this file came from",
        "An app installed like this can do anything you can. Only install files from the app's own website.",
        None,
    );
    trust.add(&tr);
    content.append(&trust);

    // ---- details
    let about = adw::PreferencesGroup::builder().title("File details").build();
    about.add(&row("File", &short(&s.file)));
    about.add(&row("Size", &size(s.size)));
    if !s.sha256.is_empty() {
        let r = row("SHA-256", &s.sha256);
        r.set_tooltip_text(Some("Compare this with the checksum on the download page, if it lists one"));
        about.add(&r);
    }
    content.append(&about);

    let update = {
        let form = form.clone();
        move || form.install.set_sensitive(form.place.get().is_some() && form.trusted.get())
    };
    {
        let (form, update) = (form.clone(), update.clone());
        mc.connect_toggled(move |c| {
            if c.is_active() {
                form.place.set(Some(Place::Move));
            }
            update();
        });
    }
    {
        let (form, update) = (form.clone(), update.clone());
        kc.connect_toggled(move |c| {
            if c.is_active() {
                form.place.set(Some(Place::Keep));
            }
            update();
        });
    }
    {
        let form = form.clone();
        tc.connect_toggled(move |c| {
            form.trusted.set(c.is_active());
            update();
        });
    }
    *form.staged.borrow_mut() = Some(s);
    form.stack.set_visible_child_name("form");
    widgets::announce(&form.dialog, "Choose where the app should go, then confirm you trust the file.");
}

/// Install what the dialog shows, in the progress window.
fn start(st: &Rc<State>, form: &Rc<Form>) {
    let (Some(place), Some(s)) = (form.place.get(), form.staged.borrow().clone()) else { return };
    let title = form.title.text().trim().to_string();
    let title = if title.is_empty() { s.title.clone() } else { title };
    let program = form
        .program
        .borrow()
        .as_ref()
        .and_then(|c| s.programs.get(c.selected() as usize).cloned())
        .or_else(|| s.programs.first().cloned());
    let Some(program) = program else { return };
    form.handed_over.set(true);
    form.dialog.close();
    let op = Operation::show(&st.win, &format!("Installing {title}"), &[]);
    op.checking(&format!("Adding {title} to your app menu…"));
    let st = st.clone();
    glib::spawn_future_local(async move {
        let s2 = s.clone();
        let t = title.clone();
        let res = gio::spawn_blocking(move || {
            let r = integrate::install(&s2, place, &t, &program, &home());
            if r.is_err() {
                integrate::discard(&s2);
            }
            r
        })
        .await
        .unwrap_or_else(|_| Err("Depot crashed while installing.".into()));
        let r = match res {
            Ok(done) => {
                // an unpacked archive's download isn't needed any more, if that's what was chosen
                let mut body = format!("Find {} in your app menu.", done.title);
                if place == Place::Move
                    && s.format != Format::AppImage
                    && gio::File::for_path(&s.file).trash_future(glib::Priority::DEFAULT).await.is_err()
                {
                    body.push_str(" The download couldn't be moved to the Trash, so it's still in your Downloads.");
                }
                operation::Result {
                    ending: Ending::Success,
                    heading: format!("{} is installed", done.title),
                    body,
                    details: format!("Program: {}\nLauncher: {}", short(&done.program), short(&done.launcher)),
                    retry: false,
                }
            }
            Err(e) => operation::Result {
                ending: Ending::Failed,
                heading: format!("Couldn't install {title}"),
                body: e,
                details: String::new(),
                retry: false,
            },
        };
        let _ = op.finish(r).await;
        reload(&st);
    });
}

/// Files handed to Depot from outside (`depot FILE`, "Open With"): install the first.
pub fn open_paths(st: &Rc<State>, paths: &[PathBuf]) {
    if let Some(p) = paths.iter().find(|p| Path::new(p).is_file()) {
        open(st, p.clone());
    }
}
