//! Main window: category sidebar, searchable card grid, and navigation to the detail page.

mod about;
mod detail;
mod install;
mod loading;
pub mod operation;
mod remove;
mod select;
mod self_update;
mod sidebar;
mod state;
#[cfg(debug_assertions)]
mod tour;
mod updates;
mod widgets;

#[cfg(debug_assertions)]
use state::Nav;
pub use state::{Item, State, item};

use crate::settings::{Settings, ViewMode};
use crate::system::plural;
use adw::prelude::*;
use depot_core::{Env, Inventory, Package};
use gtk::{gdk, gio, glib};
use state::{CATS, RUNTIMES};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

struct PreparedItem {
    i: usize,
    also: Vec<usize>,
    search: String,
    sort: String,
}

struct PreparedScan {
    inv: Inventory,
    items: Vec<PreparedItem>,
    counts: Vec<usize>,
}

fn prepare_scan(inv: Inventory) -> PreparedScan {
    let mut counts = vec![0usize; CATS.len()];
    let mut also: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut hidden: HashSet<usize> = HashSet::new();
    for g in &inv.duplicates {
        hidden.extend(&g[1..]);
        also.insert(g[0], g[1..].to_vec());
    }
    let items = (0..inv.packages.len())
        .filter(|i| !hidden.contains(i))
        .map(|i| {
            let group_also = also.remove(&i).unwrap_or_default();
            let p = &inv.packages[i];
            for (n, c) in CATS.iter().enumerate() {
                let matched = (c.pred)(p) || group_also.iter().any(|&j| (c.pred)(&inv.packages[j]));
                if matched {
                    counts[n] += 1;
                }
            }
            let search = std::iter::once(p)
                .chain(group_also.iter().map(|&j| &inv.packages[j]))
                .map(Package::search_text)
                .collect::<Vec<_>>()
                .join(" ");
            let sort = p.title.to_lowercase();
            PreparedItem { i, also: group_also, search, sort }
        })
        .collect();
    PreparedScan { inv, items, counts }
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

    let settings = Settings::load();
    let initial_mode = settings.view_mode;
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
    let drop_host = gtk::Overlay::builder().child(&nav).build();
    let drop_overlay = build_drop_overlay();
    drop_host.add_overlay(&drop_overlay);
    toasts.set_child(Some(&drop_host));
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
    let (sb, catlist, rows) = sidebar::build();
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

    let view_btn = |icon: &str, label: &str| {
        let b = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(label).build();
        b.update_property(&[gtk::accessible::Property::Label(label)]);
        b
    };
    let v_list = view_btn("view-list-symbolic", "List view");
    let v_med = view_btn("view-grid-symbolic", "Medium grid");
    let v_large = view_btn("view-app-grid-symbolic", "Large grid");
    let view_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    view_box.add_css_class("linked");
    view_box.append(&v_list);
    view_box.append(&v_med);
    view_box.append(&v_large);
    let view_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    view_slot.append(&view_box);
    hb.pack_end(&view_slot);
    tv.add_top_bar(&hb);
    let depot_update_banner = adw::Banner::builder().button_label("Update").build();
    tv.add_top_bar(&depot_update_banner);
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
    let list_factory = gtk::SignalListItemFactory::new();
    {
        let selection = selection.clone();
        list_factory.connect_setup(move |_, li| {
            let row = widgets::list_row();
            selection.setup(&row);
            li.downcast_ref::<gtk::ListItem>().expect("ListItem").set_child(Some(&row));
        });
    }
    {
        let selection = selection.clone();
        list_factory.connect_bind(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().expect("ListItem");
            if let (Some(obj), Some(row)) = (li.item(), li.child().and_downcast::<gtk::Overlay>()) {
                let it = item(&obj);
                let others = it.others().collect::<Vec<_>>();
                widgets::bind_list_row(&row, it.p(), &others);
                li.set_accessible_label(&widgets::card_label(it.p(), &others));
                selection.bound(&row, select::key(it.p()));
            }
        });
    }
    {
        let selection = selection.clone();
        list_factory.connect_teardown(move |_, li| {
            if let Some(row) =
                li.downcast_ref::<gtk::ListItem>().and_then(|li| li.child()).and_downcast::<gtk::Overlay>()
            {
                selection.forget(&row);
            }
        });
    }
    let list_model = gtk::NoSelection::new(Some(sorted.clone()));
    let list = gtk::ListView::builder()
        .model(&list_model)
        .factory(&list_factory)
        .single_click_activate(true)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    list.add_css_class("pkg-list");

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

    let catalog = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(150)
        .hhomogeneous(false)
        .build();
    catalog.add_named(
        &gtk::ScrolledWindow::builder().child(&grid).hscrollbar_policy(gtk::PolicyType::Never).build(),
        Some("cards"),
    );
    catalog.add_named(
        &gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).build(),
        Some("list"),
    );

    // sized by the page shown, not the widest one, so a wide page can't widen a phone window
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(200)
        .hhomogeneous(false)
        .build();
    stack.add_named(&loading::skeleton(initial_mode), Some("loading"));
    stack.add_named(&catalog, Some("grid"));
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
    phone.add_setter(&view_slot, "visible", Some(&false.to_value()));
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
        settings: RefCell::new(settings),
        store,
        filtered: filtered.clone(),
        stack,
        catalog,
        grid: grid.clone(),
        view_buttons: [v_list.clone(), v_med.clone(), v_large.clone()],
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
        depot_update_banner: depot_update_banner.clone(),
        depot_update: RefCell::new(None),
        unsupported,
        runtimes_banner: runtimes_banner.clone(),
        unused_runtimes: RefCell::new(Vec::new()),
        view,
        browse_tools: vec![
            search.clone().upcast(),
            sort_dd.clone().upcast(),
            view_box.upcast(),
            select.clone().upcast(),
        ],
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
            if st.rows.iter().any(|r| &r.row == row && r.nav == state::Nav::Advanced) {
                st.show_advanced.set(!st.show_advanced.get());
                sidebar::update_rows(&st);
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
            let on_updates = nav == state::Nav::Updates;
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
                state::Nav::Cat(i) => {
                    st.cat.set(i);
                    filter.changed(gtk::FilterChange::Different);
                    update_stack(&st);
                }
                state::Nav::Updates if st.updates.is_stale() => updates::check(&st, true),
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
        depot_update_banner.connect_button_clicked(move |_| self_update::prompt_install(&st));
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
        let activate_item = move |model: Option<gtk::SelectionModel>, pos: u32| {
            if let Some(obj) = model.and_then(|m| m.item(pos)) {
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
        };
        let act_grid = activate_item.clone();
        grid.connect_activate(move |g, pos| act_grid(g.model(), pos));
        list.connect_activate(move |l, pos| activate_item(l.model(), pos));
    }
    for (btn, mode) in [(&v_list, ViewMode::List), (&v_med, ViewMode::Medium), (&v_large, ViewMode::Large)] {
        let st = st.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                apply_view_mode(&st, mode);
            } else if st.settings.borrow().view_mode == mode {
                // keep the active button depressed if clicked again directly
                b.set_active(true);
            }
        });
    }
    shortcuts(&st, &win);
    install::accept_drops(&st, &drop_overlay);
    CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&st));

    sync_view_ui(&st, initial_mode);
    sidebar::update_rows(&st);
    updates::tick_clock(&st);
    win.present();
    reload(&st);
    self_update::check_startup(&st);
}

fn build_drop_overlay() -> gtk::Box {
    let bx = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .can_target(false)
        .visible(false)
        .build();
    bx.add_css_class("drop-overlay");
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .vexpand(true)
        .build();
    inner.add_css_class("drop-card");
    let icon = gtk::Image::builder().icon_name("document-save-symbolic").pixel_size(56).build();
    inner.append(&icon);
    inner.append(&widgets::label("Drop to install app", &["title-2"]));
    inner.append(&widgets::label("AppImage, .tar.gz, .tar.xz, .tar.bz2, .tar.zst, or .zip", &["dim-label"]));
    bx.append(&inner);
    bx
}

fn sync_view_ui(st: &State, mode: ViewMode) {
    st.catalog.set_visible_child_name(if mode == ViewMode::List { "list" } else { "cards" });
    if mode == ViewMode::Large {
        st.grid.add_css_class("view-large");
        st.grid.set_max_columns(6);
    } else {
        st.grid.remove_css_class("view-large");
        st.grid.set_max_columns(8);
    }
    let idx = match mode {
        ViewMode::List => 0,
        ViewMode::Medium => 1,
        ViewMode::Large => 2,
    };
    for (i, b) in st.view_buttons.iter().enumerate() {
        let should = i == idx;
        if b.is_active() != should {
            b.set_active(should);
        }
    }
    let state_str = match mode {
        ViewMode::List => "list",
        ViewMode::Medium => "medium",
        ViewMode::Large => "large",
    };
    if let Some(a) = st.win.lookup_action("view-mode").and_then(|a| a.downcast::<gio::SimpleAction>().ok()) {
        a.set_state(&glib::Variant::from(state_str));
    }
}

pub(super) fn apply_view_mode(st: &State, mode: ViewMode) {
    if st.settings.borrow().view_mode == mode {
        sync_view_ui(st, mode);
        return;
    }
    {
        let mut s = st.settings.borrow_mut();
        s.view_mode = mode;
        s.save();
    }
    sync_view_ui(st, mode);
    let label = match mode {
        ViewMode::List => "Switched to list view",
        ViewMode::Medium => "Switched to medium grid",
        ViewMode::Large => "Switched to large grid",
    };
    widgets::announce(&st.win, label);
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

pub fn reload(st: &Rc<State>) {
    if st.scanning.replace(true) {
        st.rescan.set(true);
        return;
    }
    widgets::clear_icon_cache();
    st.loading.set(true);
    // a rescan after an uninstall keeps the grid in place instead of flashing placeholders
    if st.store.n_items() == 0 {
        st.stack.set_visible_child_name("loading");
    }
    let st = st.clone();
    glib::spawn_future_local(async move {
        let prepared = gio::spawn_blocking(|| prepare_scan(depot_core::scan(&Env::system()))).await;
        st.scanning.set(false);
        if st.rescan.take() {
            // something changed while this scan ran (e.g. an uninstall finished); read it again
            reload(&st);
            return;
        }
        match prepared {
            Ok(prepared) => loaded(&st, prepared),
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

pub(super) fn update_counts(st: &State) {
    sidebar::update_counts(st);
}

fn loaded(st: &Rc<State>, prepared: PreparedScan) {
    let PreparedScan { inv, items, counts } = prepared;
    if !inv.system_packages && !st.unsupported.is_revealed() {
        widgets::announce(&st.unsupported, &st.unsupported.title());
    }
    st.unsupported.set_revealed(!inv.system_packages);
    let all = Rc::new(inv.packages);
    *st.packages.borrow_mut() = all.clone();
    *st.unused_runtimes.borrow_mut() = inv.unused_runtimes;
    update_runtimes_banner(st);
    let items: Vec<glib::BoxedAnyObject> = items
        .into_iter()
        .map(|p| {
            glib::BoxedAnyObject::new(Item { all: all.clone(), i: p.i, also: p.also, search: p.search, sort: p.sort })
        })
        .collect();
    st.store.splice(0, st.store.n_items(), &items);
    for r in &st.rows {
        if let state::Nav::Cat(i) = r.nav {
            sidebar::set_count(r, &counts[i].to_string());
        }
    }
    st.loading.set(false);
    sidebar::update_rows(st);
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
