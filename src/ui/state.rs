//! Shared UI state, category definitions, and list model item wrapper.

use super::{select, updates};
use crate::settings::Settings;
use adw::prelude::*;
use depot_core::{Kind, Package, Role};
use gtk::{gio, glib};
use std::cell::{Cell, Ref, RefCell};
use std::rc::Rc;

/// One app of the shared inventory plus precomputed keys, stored in the list model. An app
/// installed several ways is one item: the best copy, with the other copies in `also`.
pub struct Item {
    pub(super) all: Rc<Vec<Package>>,
    pub(super) i: usize,
    pub(super) also: Vec<usize>,
    pub(super) search: String,
    pub(super) sort: String,
}

impl Item {
    pub fn p(&self) -> &Package {
        &self.all[self.i]
    }

    /// The other copies of this app.
    pub fn others(&self) -> impl Iterator<Item = &Package> {
        self.also.iter().map(|&j| &self.all[j])
    }

    /// Whether any copy belongs in a category, so a Deb + Snap app shows under both.
    pub(super) fn matches(&self, pred: fn(&Package) -> bool) -> bool {
        pred(self.p()) || self.others().any(pred)
    }
}

pub fn item(o: &glib::Object) -> Ref<'_, Item> {
    o.downcast_ref::<glib::BoxedAnyObject>().expect("list item").borrow::<Item>()
}

pub(super) struct Cat {
    pub name: &'static str,
    pub icon: &'static str,
    pub advanced: bool,
    pub pred: fn(&Package) -> bool,
    /// Shown when the category is empty.
    pub empty: &'static str,
}

pub(super) const RUNTIMES: &str = "Runtimes & bases";

pub(super) const CATS: &[Cat] = &[
    Cat {
        name: "All apps",
        icon: "view-grid-symbolic",
        advanced: false,
        pred: |p| p.role == Role::App && !p.broken,
        empty: "Depot didn't find any apps with a launcher in your app menu.",
    },
    Cat {
        name: "Deb apps",
        icon: "system-software-install-symbolic",
        advanced: false,
        pred: |p| p.role == Role::App && p.kind == Kind::Deb,
        empty: "Apps from your system's software sources show up here.",
    },
    Cat {
        name: "RPM apps",
        icon: "system-software-install-symbolic",
        advanced: false,
        pred: |p| p.role == Role::App && p.kind == Kind::Rpm,
        empty: "Apps from your system's software sources show up here.",
    },
    Cat {
        name: "Pacman apps",
        icon: "system-software-install-symbolic",
        advanced: false,
        pred: |p| p.role == Role::App && p.kind == Kind::Pacman,
        empty: "Apps from your system's software sources show up here.",
    },
    Cat {
        name: "Snap apps",
        icon: "package-x-generic-symbolic",
        advanced: false,
        pred: |p| p.role == Role::App && p.kind == Kind::Snap,
        empty: "Apps from the Snap Store show up here.",
    },
    Cat {
        name: "Flatpak apps",
        icon: "view-app-grid-symbolic",
        advanced: false,
        pred: |p| p.role == Role::App && p.kind == Kind::Flatpak,
        empty: "Apps installed with Flatpak, usually from Flathub, show up here.",
    },
    Cat {
        name: "AppImages",
        icon: "application-x-executable-symbolic",
        advanced: false,
        pred: |p| p.kind == Kind::AppImage,
        empty: "Apps you downloaded as a single AppImage file show up here.",
    },
    Cat {
        name: "Manual installs",
        icon: "folder-download-symbolic",
        advanced: false,
        pred: |p| p.kind == Kind::Manual && !p.broken,
        empty: "Apps you downloaded and installed by hand show up here.",
    },
    Cat {
        name: "Broken launchers",
        icon: "dialog-warning-symbolic",
        advanced: false,
        pred: |p| p.broken,
        empty: "Good news: every entry in your app menu still starts its app.",
    },
    Cat {
        name: "Tools you installed",
        icon: "utilities-terminal-symbolic",
        advanced: true,
        pred: |p| p.role == Role::Tool && p.user_installed,
        empty: "Command-line tools you installed yourself show up here.",
    },
    Cat {
        name: "Developer tools",
        icon: "system-run-symbolic",
        advanced: true,
        pred: |p| p.kind.is_dev_tool(),
        empty: "Programs installed with cargo, npm, pipx, Homebrew or Nix show up here.",
    },
    Cat {
        name: "All system packages",
        icon: "applications-engineering-symbolic",
        advanced: true,
        pred: |p| p.role == Role::Tool && p.kind.is_native(),
        empty: "Libraries and tools from your system's software sources show up here.",
    },
    Cat {
        name: RUNTIMES,
        icon: "applications-system-symbolic",
        advanced: true,
        pred: |p| p.role == Role::Runtime,
        empty: "Shared runtimes that Flatpaks and Snaps need show up here.",
    },
];

/// What a sidebar row opens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Nav {
    Cat(usize),
    Updates,
    /// Shows or hides the advanced categories.
    Advanced,
}

pub(super) struct SideRow {
    pub row: gtk::ListBoxRow,
    pub nav: Nav,
    pub count: gtk::Label,
    /// The row's name, which screen readers hear together with the count.
    pub name: String,
    /// Slides the row in and out.
    pub reveal: gtk::Revealer,
    pub chevron: Option<gtk::Image>,
}

pub struct State {
    pub win: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub nav: adw::NavigationView,
    pub main_page: adw::NavigationPage,
    pub(super) settings: RefCell<Settings>,
    pub(super) store: gio::ListStore,
    pub(super) filtered: gtk::FilterListModel,
    pub(super) stack: gtk::Stack,
    pub(super) catalog: gtk::Stack,
    pub(super) grid: gtk::GridView,
    pub(super) view_buttons: [gtk::ToggleButton; 3],
    pub(super) empty: adw::StatusPage,
    pub(super) no_results: adw::StatusPage,
    pub(super) failed: adw::StatusPage,
    pub(super) search: gtk::SearchEntry,
    pub(super) loading: Cell<bool>,
    /// A scan is running; `rescan` asks for another once it's done instead of running two at once.
    pub(super) scanning: Cell<bool>,
    pub(super) rescan: Cell<bool>,
    pub(super) rows: Vec<SideRow>,
    pub(super) show_advanced: Cell<bool>,
    pub(super) cat: Rc<Cell<usize>>,
    /// Everything installed, as last read; update checks match against it.
    pub(super) packages: RefCell<Rc<Vec<Package>>>,
    pub(super) updates: updates::View,
    /// Shown when a newer release of Depot itself is available.
    pub(super) depot_update_banner: adw::Banner,
    pub(super) depot_update: RefCell<Option<crate::self_update::ReleaseInfo>>,
    /// Shown when this distro's own packages can't be read yet.
    pub(super) unsupported: adw::Banner,
    /// Offers to remove unused Flatpak runtimes, on the runtimes page.
    pub(super) runtimes_banner: adw::Banner,
    /// Indices into `packages` of the Flatpak runtimes no app needs any more.
    pub(super) unused_runtimes: RefCell<Vec<usize>>,
    /// "browse" (the grid) or "updates".
    pub(super) view: gtk::Stack,
    pub(super) browse_tools: Vec<gtk::Widget>,
    /// The grid's toolbar view, whose bottom bar is the selection bar.
    pub(super) content: adw::ToolbarView,
    pub(super) selection: Rc<select::Selection>,
    pub(super) select: gtk::ToggleButton,
    pub(super) select_all: gtk::Button,
    pub(super) sel_label: gtk::Label,
    pub(super) sel_remove: gtk::Button,
}

impl State {
    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    pub(crate) fn on_updates(&self) -> bool {
        self.view.visible_child_name().as_deref() == Some("updates")
    }
}
