//! Branded loading screen and view-aware placeholder cards shown while the inventory is read.

use crate::settings::ViewMode;
use adw::prelude::*;
use gtk::glib;
use std::time::Duration;

/// Branded loading header + view-aware shimmer placeholders while the inventory is read.
pub fn skeleton(mode: ViewMode) -> gtk::Widget {
    let outer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(20)
        .margin_bottom(12)
        .build();

    let hero =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).halign(gtk::Align::Center).build();
    let mascot = gtk::Image::builder().icon_name(crate::APP_ID).pixel_size(72).build();
    mascot.add_css_class("loading-mascot");
    mascot.add_css_class("icon-dropshadow");
    hero.append(&mascot);

    let title = gtk::Label::new(Some("Scanning your apps…"));
    title.add_css_class("title-3");
    hero.append(&title);

    let bar = gtk::ProgressBar::builder().width_request(200).halign(gtk::Align::Center).build();
    bar.add_css_class("loading-bar");
    hero.append(&bar);

    let b = bar.downgrade();
    let timer = std::cell::Cell::new(Some(glib::timeout_add_local(Duration::from_millis(90), move || {
        let Some(bar) = b.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if bar.is_mapped() {
            bar.pulse();
        }
        glib::ControlFlow::Continue
    })));
    outer.connect_destroy(move |_| {
        if let Some(id) = timer.take() {
            id.remove();
        }
    });
    outer.append(&hero);

    match mode {
        ViewMode::List => {
            let list = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .margin_start(12)
                .margin_end(12)
                .can_target(false)
                .build();
            for i in 0..8 {
                let b = gtk::Box::builder().height_request(56).build();
                b.add_css_class("card");
                b.add_css_class("skeleton");
                b.add_css_class(&format!("skeleton-{}", i % 4));
                list.append(&b);
            }
            outer.append(&list);
        }
        ViewMode::Medium | ViewMode::Large => {
            let (w, h) = if mode == ViewMode::Large { (260, 230) } else { (210, 190) };
            let fb = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .homogeneous(true)
                .min_children_per_line(1)
                .max_children_per_line(if mode == ViewMode::Large { 6 } else { 8 })
                .row_spacing(6)
                .column_spacing(6)
                .margin_start(12)
                .margin_end(12)
                .can_target(false)
                .valign(gtk::Align::Start)
                .build();
            for i in 0..12 {
                let b = gtk::Box::builder().width_request(w).height_request(h).build();
                b.add_css_class("card");
                b.add_css_class("skeleton");
                b.add_css_class(&format!("skeleton-{}", i % 4));
                fb.append(&b);
            }
            outer.append(&fb);
        }
    }

    gtk::ScrolledWindow::builder().child(&outer).hscrollbar_policy(gtk::PolicyType::Never).build().upcast()
}
