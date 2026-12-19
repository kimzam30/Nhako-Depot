mod packagekit;
mod self_update;
mod settings;
mod system;
mod ui;
mod updates;

use gtk::prelude::*;
use gtk::{gio, glib};

pub const APP_ID: &str = "dev.kimzam.Depot";

const HELP: &str = "Usage: depot [OPTION]

  --list-only               Print everything installed as JSON and exit
  --updates [--refresh]     Print available updates as JSON and exit
  --simulate-remove NAME    Show what removing a system package would remove (changes nothing)
  --simulate-update         Show what installing all system updates would touch (changes nothing)
  --unused-runtimes         Print the Flatpak runtimes no app needs any more as JSON (changes nothing)
  --version                 Print the version
  --help                    Show this help

  depot FILE                Open the window and offer to install FILE
                            (an AppImage, .tar.gz, .tar.xz, .tar.bz2, .tar.zst or .zip)";

fn print_json(v: &impl serde::Serialize) {
    match serde_json::to_string_pretty(v) {
        Ok(s) => println!("{s}"),
        Err(e) => eprintln!("{e}"),
    }
}

/// Diagnostics that run without a window. Returns `None` when the GUI should start.
fn headless(args: &[String]) -> Option<glib::ExitCode> {
    let flag = args.get(1)?.as_str();
    let ctx = glib::MainContext::default();
    match flag {
        "--list-only" => print_json(&depot_core::scan(&depot_core::Env::system())),
        "--unused-runtimes" => {
            let inv = depot_core::scan(&depot_core::Env::system());
            let unused: Vec<&depot_core::Package> = inv.unused_runtimes.iter().map(|&i| &inv.packages[i]).collect();
            print_json(&unused);
        }
        "--updates" => {
            let inv = depot_core::scan(&depot_core::Env::system());
            let refresh = args.iter().any(|a| a == "--refresh");
            print_json(&ctx.block_on(updates::check(refresh, &inv.packages)));
        }
        "--simulate-remove" => {
            let Some(name) = args.get(2) else {
                eprintln!("--simulate-remove needs a package name");
                return Some(glib::ExitCode::FAILURE);
            };
            let r = ctx.block_on(async {
                let ids = packagekit::resolve_installed(std::slice::from_ref(name)).await?;
                let ids: Vec<String> = ids.into_iter().map(|p| p.id).collect();
                if ids.is_empty() {
                    return Ok(None);
                }
                packagekit::simulate_remove(&ids, true).await.map(Some)
            });
            let r = match r {
                Ok(None) => {
                    eprintln!("{name} isn't installed as a system package");
                    return Some(glib::ExitCode::FAILURE);
                }
                r => r.map(Option::unwrap_or_default),
            };
            match r {
                Ok(pk) => pk.iter().for_each(|p| println!("{:>2} {}", p.info, p.id)),
                Err(e) => {
                    eprintln!("error {}: {e}", e.code);
                    return Some(glib::ExitCode::FAILURE);
                }
            }
        }
        "--simulate-update" => {
            let r = ctx.block_on(async {
                let ids: Vec<String> = packagekit::get_updates().await?.into_iter().map(|p| p.id).collect();
                // nothing to update: nothing would change
                if ids.is_empty() {
                    return Ok(Vec::new());
                }
                packagekit::simulate_update(&ids).await
            });
            match r {
                Ok(pk) => pk.iter().for_each(|p| println!("{:>2} {}", p.info, p.id)),
                Err(e) => {
                    eprintln!("error {}: {e}", e.code);
                    return Some(glib::ExitCode::FAILURE);
                }
            }
        }
        "--version" => println!("depot {}", env!("CARGO_PKG_VERSION")),
        "--help" | "-h" => println!("{HELP}"),
        // a mistyped option would otherwise quietly open the window
        f if f.starts_with('-') => {
            eprintln!("depot: unknown option {f}\n\n{HELP}");
            return Some(glib::ExitCode::from(2));
        }
        _ => return None,
    }
    Some(glib::ExitCode::SUCCESS)
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = headless(&args) {
        return code;
    }
    // a file to install can be handed over even when Depot is already open: GTK passes it to
    // the running copy
    let app = adw::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::HANDLES_OPEN).build();
    app.connect_activate(ui::activate);
    app.connect_open(|app, files, _| ui::open_files(app, files));
    // our own flags are handled above; don't let GTK reject them. Plain arguments are files.
    let files: Vec<String> =
        args.iter().take(1).chain(args.iter().skip(1).filter(|a| !a.starts_with('-'))).cloned().collect();
    app.run_with_args(&files)
}
