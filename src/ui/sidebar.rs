//! Category sidebar construction, visibility toggling, and count badges.

use super::state::{CATS, Nav, SideRow, State};
use super::widgets;
use adw::prelude::*;
use gtk::glib;

/// Build the sidebar toolbar view and its category rows.
pub(super) fn build() -> (adw::ToolbarView, gtk::ListBox, Vec<SideRow>) {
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
    (sb, catlist, rows)
}

/// Show or hide sidebar rows: advanced ones follow the toggle, empty ones hide (except "All apps").
/// Rows slide in and out rather than jumping.
pub(super) fn update_rows(st: &State) {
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

/// Show the number of pending updates next to "Updates", with a little bounce when it changes.
pub(super) fn update_counts(st: &State) {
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
pub(super) fn set_count(r: &SideRow, text: &str) {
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
