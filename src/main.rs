//! Atlas desktop application entry point and map screen.
//!
//! Screen-specific rendering lives in sibling modules. This module owns cross-tab
//! navigation and passes shared state (such as a save snapshot) to those screens.
// Use the GUI subsystem in packaged Windows builds; diagnostics remain in
// Atlas logs rather than a separate console window.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod audio;
mod aurora;
mod base_floorplan;
mod base_planner;
mod base_planner_collision;
mod base_planner_energy;
mod base_planner_rules;
mod biome_mesh;
mod common;
mod companion;
mod companion_data;
mod companion_model;
mod crafting;
mod crafting_model;
mod crafting_model_cache;
mod data_manager;
mod debug;
// Cross-platform resource parsers are unit-tested on every OS but only
// called on their own platform, so dead-code warnings are expected here.
#[allow(dead_code)]
mod debug_resources;
mod dialogs;
mod encyclopedia;
mod estimates;
mod events;
mod filters;
mod format;
mod game_icon;
mod game_profile;
mod grids;
mod icon_cache;
mod identifiers;
mod import_failures;
mod import_registry;
mod inspect;
mod map3d;
mod map_imports;
mod map_profile_view;
mod maps;
mod mcp;
mod mesh_depth;
mod overlays;
mod persistence;
mod planning;
mod process;
mod python_setup;
mod reachability;
mod reference_cache;
mod relaunch;
mod resource_estimates;
mod runtime_log;
mod save_map;
mod saves;
mod setup;
mod split_data;
mod status_bar;
mod storage;
mod structures;
mod terrain_colours;
mod ui_polish;
mod web_map;
mod worker;
use atlas_core::*;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Stroke, Vec2};
use std::collections::{BTreeMap, BTreeSet};
mod app;
mod map_screen;
#[cfg(test)]
use app::*;
use map_screen::*;

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Windows release builds have no console; keep a diagnosable log.
        let _ = std::fs::create_dir_all(setup::app_dir());
        let _ = std::fs::write(
            setup::app_dir().join("atlas-panic.log"),
            format!("Atlas panicked: {info}\n"),
        );
        previous(info);
    }));
}
fn main() -> eframe::Result {
    crate::process::suppress_windows_error_dialogs();
    // Missing HOME/APPDATA (or a relative ATLAS_HOME) must not fall
    // back to a temporary folder where imported data would vanish.
    if let Some(error) = setup::root_error() {
        eprintln!("Atlas: {error}");
        dialogs::show_error(&error);
        std::process::exit(1);
    }
    install_panic_hook();
    if std::env::args().any(|a| a == "--prepare-python") {
        match crate::python_setup::prepare_python_file(
            &setup::resources(),
            &setup::app_dir().join("tools"),
        ) {
            Ok(path) => {
                let _ = std::fs::create_dir_all(setup::app_dir());
                let _ = std::fs::write(
                    setup::app_dir().join("atlas-python-setup.log"),
                    format!("Python ready: {}\n", path.display()),
                );
                println!("{}", path.display());
            }
            Err(error) => {
                eprintln!("Atlas Python setup failed: {error}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // Debug options are global. A --log launch turns the runtime log
    // on and persists that, so later launches without the flag keep
    // logging until Settings -> Debug turns it off.
    let app_dir = setup::app_dir();
    let mut debug_options = debug::Options::load(&app_dir);
    if let Some(path) = runtime_log::launch_request() {
        debug_options.runtime_log = true;
        // Plain --log (including a rejected empty --log=) means the
        // default location, clearing any explicit path; an explicit
        // path replaces it. An empty path is never persisted.
        debug_options.runtime_log_path = path.filter(|path| !path.as_os_str().is_empty());
        debug_options.save(&app_dir);
    }
    crate::maps::set_depth_params(debug_options.depth);
    runtime_log::init(debug_options.runtime_log, debug_options.log_path(&app_dir));
    if std::env::args().any(|a| a == "--mcp") {
        if let Err(error) = mcp::stdio() {
            eprintln!("{error}");
        }
        return Ok(());
    }
    if std::env::args().any(|a| a == "--enable-mcp") {
        // MCP is unfinished: the launch flags cannot bypass the
        // Settings -> Unfinished -> AI Control (MCP) toggle.
        let allow_changes = std::env::args().any(|a| a == "--mcp-allow-changes");
        match mcp::apply_cli_flags(
            mcp::Config::load(),
            true,
            allow_changes,
            mcp::unfinished_enabled(),
        ) {
            Some(config) => config.save(),
            None => eprintln!(
                "--enable-mcp ignored: enable Settings -> Unfinished -> AI Control (MCP) in Atlas first."
            ),
        }
    }
    if std::env::args().nth(1).as_deref() == Some("--atlas-base-benchmark") {
        if let Err(error) = base_planner::benchmark_cpu(
            std::env::args_os()
                .skip(2)
                .map(std::path::PathBuf::from)
                .collect(),
        ) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--mesh-depth-prototype") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let result = if args.first().map(String::as_str) == Some("--benchmark") {
            mesh_depth::benchmark()
        } else {
            mesh_depth::run(&args)
        };
        match result {
            Ok(message) => println!("{message}"),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--atlas-export-worker") {
        return map3d::run_export_worker(std::env::args_os().nth(2).map(std::path::PathBuf::from));
    }
    if let Err(error) = relaunch::wait_for_previous() {
        eprintln!("{error}");
        return Ok(());
    }
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([1450.0, 930.0])
        .with_min_inner_size([1050.0, 680.0]);
    // macOS obtains the Dock icon from CFBundleIconFile (Atlas.icns).
    // An explicit empty icon suppresses eframe's default-icon fallback while
    // leaving the native bundle icon untouched (omitting it uses the egui logo).
    #[cfg(target_os = "macos")]
    let viewport = viewport.with_icon(egui::IconData::default());
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport.with_icon(egui::IconData {
        rgba: include_bytes!("../assets/atlas-icon.rgba").to_vec(),
        width: 256,
        height: 256,
    });
    eframe::run_native(
        "Atlas",
        eframe::NativeOptions {
            viewport,
            // egui memory (panel widths/heights, section open state,
            // scroll positions) and window geometry persist here, in
            // Atlas's own app directory, instead of resetting every
            // launch or landing in eframe's platform default folder.
            persistence_path: Some(setup::app_dir().join("egui-state.ron")),
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(mcp::Application::new(cc)))),
    )
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod interface_tests;
