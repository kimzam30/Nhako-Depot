//! Main window: category sidebar, searchable card grid, and navigation to the detail page.

mod about;
mod detail;
mod install;
pub mod operation;
mod remove;
mod select;
#[cfg(debug_assertions)]
mod tour;
mod updates;
mod widgets;

use crate::system::plural;
use adw::prelude::*;
use depot_core::{Env, Inventory, Kind, Package, Role};
use gtk::{gdk, gio, glib};
use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// One app of the shared inventory plus precomputed keys, stored in the list model. An app
/// installed several ways is one item: the best copy, with the other copies in `also`.
pub struct Item {
    all: Rc<Vec<Package>>,
    i: usize,
    also: Vec<usize>,
    search: String,
    sort: String,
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
    fn matches(&self, pred: fn(&Package) -> bool) -> bool {
        pred(self.p()) || self.others().any(pred)
    }
}

pub fn item(o: &glib::Object) -> Ref<'_, Item> {
    o.downcast_ref::<glib::BoxedAnyObject>().expect("list item").borrow::<Item>()
}

struct Cat {
    name: &'static str,
    icon: &'static str,
    advanced: bool,
    pred: fn(&Package) -> bool,
    /// Shown when the category is empty.
    empty: &'static str,
}

const CATS: &[Cat] = &[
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

const RUNTIMES: &str = "Runtimes & bases";

/// What a sidebar row opens.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    Cat(usize),
    Updates,
    /// Shows or hides the advanced categories.
    Advanced,
}

struct SideRow {
    row: gtk::ListBoxRow,
    nav: Nav,
    count: gtk::Label,
    /// The row's name, which screen readers hear together with the count.
    name: String,
    /// Slides the row in and out.
    reveal: gtk::Revealer,
    chevron: Option<gtk::Image>,
}

pub struct State {
    pub win: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub nav: adw::NavigationView,
    pub main_page: adw::NavigationPage,
    store: gio::ListStore,
    filtered: gtk::FilterListModel,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    no_results: adw::StatusPage,
    failed: adw::StatusPage,
    search: gtk::SearchEntry,
    loading: Cell<bool>,
    /// A scan is running; `rescan` asks for another once it's done instead of running two at once.
    scanning: Cell<bool>,
    rescan: Cell<bool>,
    rows: Vec<SideRow>,
    show_advanced: Cell<bool>,
    cat: Rc<Cell<usize>>,
    /// Everything installed, as last read; update checks match against it.
    packages: RefCell<Rc<Vec<Package>>>,
    updates: updates::View,
    /// Shown when this distro's own packages can't be read yet.
    unsupported: adw::Banner,
    /// Offers to remove unused Flatpak runtimes, on the runtimes page.
    runtimes_banner: adw::Banner,
    /// Indices into `packages` of the Flatpak runtimes no app needs any more.
    unused_runtimes: RefCell<Vec<usize>>,
    /// "browse" (the grid) or "updates".
    view: gtk::Stack,
    browse_tools: Vec<gtk::Widget>,
    /// The grid's toolbar view, whose bottom bar is the selection bar.
    content: adw::ToolbarView,
    selection: Rc<select::Selection>,
    select: gtk::ToggleButton,
    select_all: gtk::Button,
    sel_label: gtk::Label,
    sel_remove: gtk::Button,
}

impl State {
    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    pub(crate) fn on_updates(&self) -> bool {
        self.view.visible_child_name().as_deref() == Some("updates")
    }
}

/// Grey placeholder cards shown while the inventory is read.
fn skeleton() -> gtk::Widget {
    let fb = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(8)
        .row_spacing(6)
        .column_spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .can_target(false)
        .valign(gtk::Align::Start)
        .build();
    for i in 0..12 {
        let b = gtk::Box::builder().width_request(210).height_request(190).build();
        b.add_css_class("card");
        b.add_css_class("skeleton");
        // a staggered start makes the shimmer travel across the grid
        b.add_css_class(&format!("skeleton-{}", i % 4));
        fb.append(&b);
    }
    gtk::ScrolledWindow::builder().child(&fb).hscrollbar_policy(gtk::PolicyType::Never).build().upcast()
}

pub fn activate(app: &adw::Application) {
    if let Some(w) = app.active_window() {
        w.present();
        return;
    }
    gtk::Window::set_default_icon_name(crate::APP_ID);
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("../../data/style.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let cat = Rc::new(Cell::new(0usize));
    let query = Rc::new(RefCell::new(String::new()));
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let filter = {
        let (cat, query) = (cat.clone(), query.clone());
        gtk::CustomFilter::new(move |o| {
            let it = item(o);
            it.matches(CATS[cat.get()].pred) && query.borrow().split_whitespace().all(|w| it.search.contains(w))
        })
    };
    let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
    let sorted = gtk::SortListModel::new(Some(filtered.clone()), Some(sorter(0)));

    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("Depot")
        .default_width(1100)
        .default_height(720)
        // required by the narrow-window breakpoint; 360 px is GNOME's smallest phone width
        .width_request(360)
        .height_request(400)
        .build();
    let toasts = adw::ToastOverlay::new();
    let nav = adw::NavigationView::new();
    toasts.set_child(Some(&nav));
    win.set_content(Some(&toasts));
    // closing (the window's X, Ctrl+Q) while a package manager is working could leave it half done
    win.connect_close_request(|w| {
        if !operation::busy() {
            return glib::Propagation::Proceed;
        }
        let ask = adw::AlertDialog::new(
            Some("Depot is still working"),
            Some(
                "An install, update or removal is still running. Closing Depot now could stop it halfway \
                 and leave an app broken. Wait until it says it's done.",
            ),
        );
        ask.add_responses(&[("keep", "Keep Depot Open"), ("close", "Close Anyway")]);
        ask.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        ask.set_default_response(Some("keep"));
        ask.set_close_response("keep");
        let win = w.clone();
        ask.connect_response(None, move |_, r| {
            if r == "close" {
                win.destroy();
            }
        });
        ask.present(Some(w));
        glib::Propagation::Stop
    });

    // ---- sidebar
    let split = adw::OverlaySplitView::builder().sidebar_width_fraction(0.22).min_sidebar_width(210.0).build();
    let sb = adw::ToolbarView::new();
    sb.add_top_bar(
        &adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Depot", "Everything installed")).build(),
    );
    let catlist = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
    catlist.add_css_class("navigation-sidebar");
    let mut rows = Vec::new();
    let mut add_row = |name: &str, icon: &str, nav: Nav| {
        let row = gtk::ListBoxRow::new();
        let bx = gtk::Box::builder().spacing(10).margin_top(8).margin_bottom(8).margin_start(6).margin_end(6).build();
        let img = gtk::Image::from_icon_name(icon);
        bx.append(&img);
        bx.append(
            &gtk::Label::builder()
                .label(name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        let count = widgets::label("", &["dim-label", "caption", "count"]);
        bx.append(&count);
        let reveal = gtk::Revealer::builder()
            .child(&bx)
            .reveal_child(true)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(200)
            .build();
        row.set_child(Some(&reveal));
        let mut chevron = None;
        if nav == Nav::Advanced {
            row.set_selectable(false);
            row.set_tooltip_text(Some("Libraries, command-line tools and runtimes. Most people never need these."));
            img.add_css_class("chevron");
            chevron = Some(img);
        }
        catlist.append(&row);
        // the count is read as part of the row's name ("Flatpak, 12"), not as a separate number
        count.set_accessible_role(gtk::AccessibleRole::Presentation);
        row.update_property(&[gtk::accessible::Property::Label(name)]);
        let r = SideRow { row, nav, count, name: name.to_string(), reveal, chevron };
        hide_when_collapsed(&r);
        rows.push(r);
    };
    for (i, c) in CATS.iter().enumerate().filter(|(_, c)| !c.advanced) {
        add_row(c.name, c.icon, Nav::Cat(i));
        if i == 0 {
            add_row("Updates", "software-update-available-symbolic", Nav::Updates);
        }
    }
    add_row("Advanced", "pan-end-symbolic", Nav::Advanced);
    for (i, c) in CATS.iter().enumerate().filter(|(_, c)| c.advanced) {
        add_row(c.name, c.icon, Nav::Cat(i));
    }
    sb.set_content(Some(
        &gtk::ScrolledWindow::builder().child(&catlist).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build(),
    ));
    split.set_sidebar(Some(&sb));

    // ---- content
    let tv = adw::ToolbarView::new();
    let hb = adw::HeaderBar::new();
    let toggle = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .active(true)
        .tooltip_text("Show categories")
        .build();
    toggle.update_property(&[gtk::accessible::Property::Label("Show categories")]);
    toggle.bind_property("active", &split, "show-sidebar").bidirectional().build();
    hb.pack_start(&toggle);
    let add = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Install an app from a downloaded file (Ctrl+O)")
        .action_name("win.install")
        .build();
    add.update_property(&[gtk::accessible::Property::Label("Install from file")]);
    hb.pack_start(&add);
    let search = gtk::SearchEntry::builder().placeholder_text("Search installed software").hexpand(true).build();
    hb.set_title_widget(Some(&adw::Clamp::builder().maximum_size(420).child(&search).build()));
    let menu = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main menu")
        .menu_model(&about::menu())
        .primary(true)
        .build();
    menu.update_property(&[gtk::accessible::Property::Label("Main menu")]);
    hb.pack_end(&menu);
    let refresh = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Refresh (F5)").build();
    refresh.update_property(&[gtk::accessible::Property::Label("Refresh")]);
    hb.pack_end(&refresh);
    let upd = updates::View::new();
    hb.pack_end(&upd.update_all);
    let select =
        gtk::ToggleButton::builder().label("Select").tooltip_text("Select several apps to uninstall together").build();
    hb.pack_end(&select);
    let select_all =
        gtk::Button::builder().label("Select all").visible(false).tooltip_text("Tick every app shown (Ctrl+A)").build();
    let sort_dd = gtk::DropDown::from_strings(&["Name", "Size (largest first)"]);
    sort_dd.set_tooltip_text(Some("Sort by"));
    sort_dd.update_property(&[gtk::accessible::Property::Label("Sort by")]);
    // the phone layout hides this holder, and the Updates page the menu itself, so neither undoes
    // the other
    let sort_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sort_slot.append(&sort_dd);
    hb.pack_end(&sort_slot);
    tv.add_top_bar(&hb);
    let unsupported = adw::Banner::new(
        "Depot can't read this system's own packages yet, so apps that came with it may show up as manual installs.",
    );
    tv.add_top_bar(&unsupported);
    let runtimes_banner = adw::Banner::builder().button_label("Clean up").build();
    tv.add_top_bar(&runtimes_banner);

    // the selection bar, slid in from the bottom in selection mode
    let bar = gtk::ActionBar::new();
    let sel_label = widgets::label("", &["heading"]);
    // two lines on a phone rather than a wider window
    sel_label.set_wrap(true);
    sel_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    sel_label.set_lines(2);
    sel_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    sel_label.set_hexpand(true);
    bar.pack_start(&select_all);
    bar.pack_start(&sel_label);
    let sel_remove = gtk::Button::with_label("Uninstall");
    sel_remove.add_css_class("destructive-action");
    sel_remove.add_css_class("pill");
    bar.pack_end(&sel_remove);
    tv.add_bottom_bar(&bar);
    tv.set_reveal_bottom_bars(false);

    let selection = select::Selection::new();
    let factory = gtk::SignalListItemFactory::new();
    {
        let selection = selection.clone();
        factory.connect_setup(move |_, li| {
            let card = widgets::card();
            selection.setup(&card);
            li.downcast_ref::<gtk::ListItem>().expect("ListItem").set_child(Some(&card));
        });
    }
    {
        let selection = selection.clone();
        factory.connect_bind(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().expect("ListItem");
            if let (Some(obj), Some(card)) = (li.item(), li.child().and_downcast::<gtk::Overlay>()) {
                let it = item(&obj);
                let others = it.others().collect::<Vec<_>>();
                widgets::bind_card(&card, it.p(), &others);
                li.set_accessible_label(&widgets::card_label(it.p(), &others));
                selection.bound(&card, select::key(it.p()));
            }
        });
    }
    {
        let selection = selection.clone();
        factory.connect_teardown(move |_, li| {
            if let Some(card) =
                li.downcast_ref::<gtk::ListItem>().and_then(|li| li.child()).and_downcast::<gtk::Overlay>()
            {
                selection.forget(&card);
            }
        });
    }
    let grid = gtk::GridView::builder()
        .model(&gtk::NoSelection::new(Some(sorted.clone())))
        .factory(&factory)
        .single_click_activate(true)
        .min_columns(1)
        .max_columns(8)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();

    // sized by the page shown, not the widest one, so a wide page can't widen a phone window
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(200)
        .hhomogeneous(false)
        .build();
    stack.add_named(&skeleton(), Some("loading"));
    stack.add_named(
        &gtk::ScrolledWindow::builder().child(&grid).hscrollbar_policy(gtk::PolicyType::Never).build(),
        Some("grid"),
    );
    let empty = adw::StatusPage::builder().icon_name("folder-symbolic").build();
    stack.add_named(&empty, Some("empty"));
    let clear = gtk::Button::builder().label("Clear search").halign(gtk::Align::Center).build();
    clear.add_css_class("pill");
    let no_results = adw::StatusPage::builder().icon_name("system-search-symbolic").child(&clear).build();
    stack.add_named(&no_results, Some("no-results"));
    let retry = gtk::Button::builder().label("Try again").halign(gtk::Align::Center).build();
    retry.add_css_class("pill");
    retry.add_css_class("suggested-action");
    let failed = adw::StatusPage::builder()
        .icon_name("dialog-error-symbolic")
        .title("Couldn't read installed software")
        .child(&retry)
        .build();
    stack.add_named(&failed, Some("failed"));
    let view = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(200)
        .hhomogeneous(false)
        .build();
    view.add_named(&stack, Some("browse"));
    view.add_named(&upd.root, Some("updates"));
    tv.set_content(Some(&view));
    split.set_content(Some(&tv));

    // narrow windows: the sidebar slides over the grid instead of squeezing it
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        860.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
    narrow.add_setter(&toggle, "active", Some(&false.to_value()));
    // phones: the sort menu doesn't fit next to the search box
    let phone = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        500.0,
        adw::LengthUnit::Sp,
    ));
    phone.add_setter(&split, "collapsed", Some(&true.to_value()));
    phone.add_setter(&toggle, "active", Some(&false.to_value()));
    phone.add_setter(&sort_slot, "visible", Some(&false.to_value()));
    // Refresh is in the main menu too, and on F5 and Ctrl+R
    phone.add_setter(&refresh, "visible", Some(&false.to_value()));
    // so is Install from File (Ctrl+O); without this the header doesn't fit a 360 px phone
    phone.add_setter(&add, "visible", Some(&false.to_value()));
    win.add_breakpoint(narrow);
    win.add_breakpoint(phone);

    let main_page = adw::NavigationPage::new(&split, "Depot");
    nav.add(&main_page);

    let st = Rc::new(State {
        win: win.clone(),
        toasts,
        nav,
        main_page,
        store,
        filtered: filtered.clone(),
        stack,
        empty,
        no_results,
        failed,
        search: search.clone(),
        loading: Cell::new(true),
        scanning: Cell::new(false),
        rescan: Cell::new(false),
        rows,
        show_advanced: Cell::new(false),
        cat,
        packages: RefCell::new(Rc::new(Vec::new())),
        updates: upd,
        unsupported,
        runtimes_banner: runtimes_banner.clone(),
        unused_runtimes: RefCell::new(Vec::new()),
        view,
        browse_tools: vec![search.clone().upcast(), sort_dd.clone().upcast(), select.clone().upcast()],
        content: tv,
        selection,
        select: select.clone(),
        select_all: select_all.clone(),
        sel_label,
        sel_remove: sel_remove.clone(),
    });
    select::connect(&st);
    about::install(&st);
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("DEPOT_TOUR") {
        let (w, h) = tour::size();
        win.set_default_size(w, h);
        // Broadway reports no text DPI, which stops breakpoints in `sp` from ever matching
        if let Some(s) = gtk::Settings::default() {
            if s.gtk_xft_dpi() <= 0 {
                s.set_gtk_xft_dpi(96 * 1024);
            }
            // as on GNOME and phones; Broadway would show three window buttons
            s.set_gtk_decoration_layout(Some("appmenu:close"));
        }
        tour::start(&st, dir.into());
    }

    // ---- signals
    {
        let st = st.clone();
        filtered.connect_items_changed(move |_, _, _, _| {
            update_stack(&st);
            // what's shown changed: "Select all"/"Select none" and the hidden-ticks count follow
            if st.selection.on.get() {
                select::update_bar(&st);
            }
        });
    }
    {
        let filter = filter.clone();
        let st = st.clone();
        search.connect_search_changed(move |e| {
            *query.borrow_mut() = e.text().trim().to_lowercase();
            filter.changed(gtk::FilterChange::Different);
            update_stack(&st);
            // the grid changes out of sight of a screen reader still in the search box
            if !e.text().trim().is_empty() && !st.loading.get() {
                let n = st.filtered.n_items() as usize;
                let said =
                    if n == 0 { "No results".to_string() } else { format!("{} found", plural(n, "app", "apps")) };
                widgets::announce(e, &said);
            }
        });
    }
    {
        let search = search.clone();
        clear.connect_clicked(move |_| search.set_text(""));
    }
    {
        let st = st.clone();
        retry.connect_clicked(move |_| reload(&st));
    }
    {
        let st = st.clone();
        catlist.connect_row_activated(move |_, row| {
            if st.rows.iter().any(|r| &r.row == row && r.nav == Nav::Advanced) {
                st.show_advanced.set(!st.show_advanced.get());
                update_rows(&st);
            }
        });
    }
    {
        let st = st.clone();
        let split = split.clone();
        // the row last chosen, to go back to when the list changes it by itself
        let chosen: Rc<RefCell<Option<gtk::ListBoxRow>>> = Rc::new(RefCell::new(None));
        catlist.connect_row_selected(move |list, row| {
            let Some(row) = row else { return };
            // when a narrow window folds the sidebar away, GTK moves the keyboard focus into it,
            // and the list selects whatever gets the focus. Nobody can choose a row they can't
            // see, so such a change is undone instead of switching pages behind the user's back
            if split.is_collapsed() && !split.shows_sidebar() {
                let prev = chosen.borrow().clone();
                if let Some(prev) = prev
                    && &prev != row
                {
                    list.select_row(Some(&prev));
                    return;
                }
            }
            *chosen.borrow_mut() = Some(row.clone());
            let Some(nav) = st.rows.iter().find(|r| &r.row == row).map(|r| r.nav) else { return };
            let on_updates = nav == Nav::Updates;
            if on_updates {
                select::set_mode(&st, false);
            }
            st.view.set_visible_child_name(if on_updates { "updates" } else { "browse" });
            // selecting is for the app lists; on the Updates page the menu item would do nothing
            if let Some(a) = st.win.lookup_action("select").and_then(|a| a.downcast::<gio::SimpleAction>().ok()) {
                a.set_enabled(!on_updates);
            }
            for w in &st.browse_tools {
                w.set_visible(!on_updates);
            }
            st.updates.sync_ticks(on_updates);
            match nav {
                Nav::Cat(i) => {
                    st.cat.set(i);
                    filter.changed(gtk::FilterChange::Different);
                    update_stack(&st);
                }
                Nav::Updates if st.updates.is_stale() => updates::check(&st, true),
                _ => {}
            }
            update_runtimes_banner(&st);
            if split.is_collapsed() {
                split.set_show_sidebar(false);
            }
        });
    }
    catlist.select_row(Some(&st.rows[0].row));
    sort_dd.connect_selected_notify(move |dd| sorted.set_sorter(Some(&sorter(dd.selected()))));
    {
        let st = st.clone();
        refresh.connect_clicked(move |_| refresh_view(&st));
    }
    {
        let st = st.clone();
        runtimes_banner.connect_button_clicked(move |_| {
            let all = st.packages.borrow().clone();
            let picked = st.unused_runtimes.borrow().iter().map(|&i| all[i].clone()).collect();
            remove::clean_up_runtimes(&st, picked);
        });
    }
    {
        let s = st.clone();
        st.updates.update_all.connect_clicked(move |_| {
            let picked = s.updates.selected();
            updates::run(&s, picked);
        });
        let s = st.clone();
        st.updates.retry.connect_clicked(move |_| updates::check(&s, true));
    }
    {
        let st = st.clone();
        select.connect_toggled(move |b| select::set_mode(&st, b.is_active()));
    }
    {
        let st = st.clone();
        select_all.connect_clicked(move |_| select::select_all(&st));
    }
    {
        let st = st.clone();
        sel_remove.connect_clicked(move |_| select::remove_picked(&st));
    }
    {
        let st = st.clone();
        grid.connect_activate(move |g, pos| {
            if let Some(obj) = g.model().and_then(|m| m.item(pos)) {
                let it = item(&obj);
                let (p, others) = (it.p().clone(), it.others().cloned().collect());
                drop(it);
                if st.selection.on.get() {
                    select::toggle(&st, &p);
                } else if st.nav.visible_page().is_some_and(|v| v == st.main_page) {
                    // a quick double-click or a held Enter would otherwise open the page twice
                    detail::show(&st, p, others);
                }
            }
        });
    }
    shortcuts(&st, &win);
    install::accept_drops(&st);
    CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&st));

    update_rows(&st);
    updates::tick_clock(&st);
    win.present();
    reload(&st);
}

thread_local! {
    /// The window's state, for files handed to the app from outside after it started.
    static CURRENT: RefCell<std::rc::Weak<State>> = const { RefCell::new(std::rc::Weak::new()) };
}

/// Files given on the command line or through "Open With": show the window, then offer to
/// install them.
pub fn open_files(app: &adw::Application, files: &[gio::File]) {
    activate(app);
    let paths: Vec<std::path::PathBuf> = files.iter().filter_map(|f| f.path()).collect();
    if let Some(st) = CURRENT.with(|c| c.borrow().upgrade()) {
        install::open_paths(&st, &paths);
    }
}

/// Refresh the page that's showing: re-check updates, or re-read what's installed.
fn refresh_view(st: &Rc<State>) {
    // Depot reads everything again by itself once the change is done
    if operation::busy() {
        st.toast("Depot will refresh when it's done.");
        return;
    }
    if st.on_updates() {
        updates::check(st, true);
    } else {
        reload(st);
    }
}

fn shortcuts(st: &Rc<State>, win: &adw::ApplicationWindow) {
    let ctrl = gtk::ShortcutController::new();
    ctrl.set_scope(gtk::ShortcutScope::Global);
    let add = |trigger: &str, f: Box<dyn Fn() -> bool>| {
        ctrl.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(gtk::CallbackAction::new(
                move |_, _| {
                    if f() { glib::Propagation::Stop } else { glib::Propagation::Proceed }
                },
            )),
        ));
    };
    {
        let st = st.clone();
        add(
            "<Control>f",
            Box::new(move || {
                // the search box isn't there on the Updates page or an app's page
                if !st.search.is_mapped() {
                    return false;
                }
                st.search.grab_focus();
                true
            }),
        );
    }
    for key in ["F5", "<Control>r"] {
        let st = st.clone();
        add(
            key,
            Box::new(move || {
                refresh_view(&st);
                true
            }),
        );
    }
    {
        let st = st.clone();
        add(
            "<Control>a",
            Box::new(move || {
                // in the search box, Ctrl+A selects its text as usual. The focus is on the text
                // field inside the search box, never the box itself, so ask about either
                let in_search = gtk::prelude::GtkWindowExt::focus(&st.win)
                    .is_some_and(|f| f == *st.search.upcast_ref::<gtk::Widget>() || f.is_ancestor(&st.search));
                if !st.selection.on.get() || in_search {
                    return false;
                }
                select::select_all(&st);
                true
            }),
        );
    }
    {
        let st = st.clone();
        add(
            "Escape",
            Box::new(move || {
                let on_main = st.nav.visible_page().is_some_and(|p| p == st.main_page);
                if !on_main {
                    st.nav.pop();
                    true
                } else if st.selection.on.get() {
                    select::set_mode(&st, false);
                    true
                } else {
                    false
                }
            }),
        );
    }
    win.add_controller(ctrl);
}

fn sorter(mode: u32) -> gtk::CustomSorter {
    if mode == 1 {
        gtk::CustomSorter::new(|a, b| item(b).p().size.cmp(&item(a).p().size).into())
    } else {
        gtk::CustomSorter::new(|a, b| item(a).sort.cmp(&item(b).sort).into())
    }
}

/// Grid, or the right empty page: nothing in this category, or nothing matching the search.
fn update_stack(st: &State) {
    if st.loading.get() || st.stack.visible_child_name().as_deref() == Some("failed") && st.store.n_items() == 0 {
        return;
    }
    if st.filtered.n_items() > 0 {
        st.stack.set_visible_child_name("grid");
        return;
    }
    let q = st.search.text();
    let q = q.trim();
    if q.is_empty() {
        let c = &CATS[st.cat.get()];
        let title =
            if st.cat.get() == 0 { "No apps found".to_string() } else { format!("No {} here", c.name.to_lowercase()) };
        st.empty.set_title(&title);
        st.empty.set_description(Some(c.empty));
        st.empty.set_icon_name(Some(c.icon));
        st.stack.set_visible_child_name("empty");
    } else {
        st.no_results.set_title(&format!("No results for “{q}”"));
        st.no_results.set_description(Some(&format!(
            "Nothing in {} matches. Try a shorter word, or look in All apps.",
            CATS[st.cat.get()].name
        )));
        st.stack.set_visible_child_name("no-results");
    }
}

/// On the runtimes page, offer to remove the Flatpak runtimes no app needs any more.
fn update_runtimes_banner(st: &State) {
    let unused = st.unused_runtimes.borrow();
    let on_page = !st.on_updates() && CATS[st.cat.get()].name == RUNTIMES;
    if on_page && !unused.is_empty() {
        let all = st.packages.borrow();
        let size: u64 = unused.iter().map(|&i| all[i].size).sum();
        let what = if unused.len() == 1 {
            "1 shared runtime isn't used by any app".to_string()
        } else {
            format!("{} shared runtimes aren't used by any app", unused.len())
        };
        st.runtimes_banner.set_title(&format!("{what} ({})", glib::format_size(size)));
    }
    let show = on_page && !unused.is_empty();
    if show && !st.runtimes_banner.is_revealed() {
        widgets::announce(&st.runtimes_banner, &st.runtimes_banner.title());
    }
    st.runtimes_banner.set_revealed(show);
}

/// Show or hide sidebar rows: advanced ones follow the toggle, empty ones hide (except "All apps").
/// Rows slide in and out rather than jumping.
fn update_rows(st: &State) {
    let adv = st.show_advanced.get();
    for r in &st.rows {
        let show = match r.nav {
            Nav::Updates => true,
            Nav::Advanced => {
                r.row.update_state(&[gtk::accessible::State::Expanded(Some(adv))]);
                if let Some(c) = &r.chevron {
                    if adv {
                        c.add_css_class("open");
                    } else {
                        c.remove_css_class("open");
                    }
                }
                true
            }
            Nav::Cat(i) => {
                let empty = !st.loading.get() && r.count.text() == "0";
                let selected = i == st.cat.get();
                selected || ((!CATS[i].advanced || adv) && (i == 0 || !empty))
            }
        };
        if show {
            r.row.set_visible(true);
            r.reveal.set_reveal_child(true);
        } else {
            r.reveal.set_reveal_child(false);
        }
    }
}

/// A row whose slide-out finished leaves the list entirely, so it takes no space or focus.
fn hide_when_collapsed(r: &SideRow) {
    let row = r.row.clone();
    r.reveal.connect_child_revealed_notify(move |rv| {
        if !rv.reveals_child() && !rv.is_child_revealed() {
            row.set_visible(false);
        }
    });
}

pub fn reload(st: &Rc<State>) {
    if st.scanning.replace(true) {
        st.rescan.set(true);
        return;
    }
    st.loading.set(true);
    // a rescan after an uninstall keeps the grid in place instead of flashing placeholders
    if st.store.n_items() == 0 {
        st.stack.set_visible_child_name("loading");
    }
    let st = st.clone();
    glib::spawn_future_local(async move {
        let inv = gio::spawn_blocking(|| depot_core::scan(&Env::system())).await;
        st.scanning.set(false);
        if st.rescan.take() {
            // something changed while this scan ran (e.g. an uninstall finished); read it again
            reload(&st);
            return;
        }
        match inv {
            Ok(inv) => loaded(&st, inv),
            Err(_) => {
                st.loading.set(false);
                st.failed.set_description(Some(
                    "Something went wrong while Depot was looking at your computer. If it keeps happening, \
                     please report it: the guide's \"Reporting a problem\" section says how.",
                ));
                st.stack.set_visible_child_name("failed");
                // an update check waiting for this scan runs now, against what was read before,
                // instead of leaving the Updates page on "Checking…" for good
                if let Some(refresh) = st.updates.take_queued() {
                    updates::check(&st, refresh);
                }
            }
        }
    });
}

/// Show the number of pending updates next to "Updates", with a little bounce when it changes.
fn update_counts(st: &State) {
    let n = st.updates.count();
    for r in &st.rows {
        if r.nav == Nav::Updates {
            let text = if n == 0 { String::new() } else { n.to_string() };
            if r.count.text() != text {
                set_count(r, &text);
                bump(&r.count);
            }
        }
    }
    st.updates.sync_ticks(st.on_updates());
}

/// Show a row's count, and tell screen readers along with the row's name.
fn set_count(r: &SideRow, text: &str) {
    r.count.set_text(text);
    let label = if text.is_empty() { r.name.clone() } else { format!("{}, {text}", r.name) };
    r.row.update_property(&[gtk::accessible::Property::Label(&label)]);
}

/// Replay the "count changed" animation on a label.
fn bump(l: &gtk::Label) {
    l.remove_css_class("bump");
    l.add_css_class("bump");
    let l = l.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(450), move || {
        if let Some(l) = l.upgrade() {
            l.remove_css_class("bump");
        }
    });
}

fn loaded(st: &Rc<State>, inv: Inventory) {
    let mut counts = vec![0usize; CATS.len()];
    if !inv.system_packages && !st.unsupported.is_revealed() {
        widgets::announce(&st.unsupported, &st.unsupported.title());
    }
    st.unsupported.set_revealed(!inv.system_packages);
    let all = Rc::new(inv.packages);
    *st.packages.borrow_mut() = all.clone();
    *st.unused_runtimes.borrow_mut() = inv.unused_runtimes;
    update_runtimes_banner(st);
    // an app installed several ways gets one card, under its best copy
    let mut also: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut hidden: HashSet<usize> = HashSet::new();
    for g in inv.duplicates {
        hidden.extend(&g[1..]);
        also.insert(g[0], g[1..].to_vec());
    }
    let items: Vec<glib::BoxedAnyObject> = (0..all.len())
        .filter(|i| !hidden.contains(i))
        .map(|i| {
            let it = Item {
                all: all.clone(),
                i,
                also: also.remove(&i).unwrap_or_default(),
                search: String::new(),
                sort: String::new(),
            };
            for (n, c) in CATS.iter().enumerate() {
                if it.matches(c.pred) {
                    counts[n] += 1;
                }
            }
            let search =
                std::iter::once(it.p()).chain(it.others()).map(Package::search_text).collect::<Vec<_>>().join(" ");
            let sort = it.p().title.to_lowercase();
            glib::BoxedAnyObject::new(Item { search, sort, ..it })
        })
        .collect();
    st.store.splice(0, st.store.n_items(), &items);
    for r in &st.rows {
        if let Nav::Cat(i) = r.nav {
            set_count(r, &counts[i].to_string());
        }
    }
    st.loading.set(false);
    update_rows(st);
    update_stack(st);
    select::prune(st);
    for w in inv.warnings {
        st.toast(&w);
    }
    // keep the Updates count current. Asking the stores is slow and uses the network, so only
    // when asked for or when the last answer is old; otherwise just drop what's no longer installed.
    match st.updates.take_queued() {
        Some(refresh) => updates::check(st, refresh),
        None if st.updates.is_stale() => updates::check(st, false),
        None => updates::prune(st),
    }
}
