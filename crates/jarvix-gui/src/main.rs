#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod view;

use jarvix_gui::{hub, state};
#[cfg(target_os = "linux")]
use nsh_platform_linux as desktop;
#[cfg(target_os = "macos")]
use nsh_platform_macos as desktop;
#[cfg(target_os = "windows")]
use nsh_platform_windows as desktop;
use std::process::{ExitCode, Termination};

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let (store, worker) = hub::Hub::open()?.start();
    let root = view::root(store.clone());
    let options = desktop::AppOptions {
        app_id: "dev.jarvix.desktop".into(),
        title: "Jarvix".into(),
        size: (1240, 800),
        ..Default::default()
    };
    let status = desktop::run_app(desktop::AppSource::Rust(root), options);
    store.dispatch(hub::Action::Quit);
    runtime.block_on(worker)?;
    Ok(status.report())
}
