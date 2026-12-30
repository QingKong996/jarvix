#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(test)]
mod main_tests;
mod view;

use jarvix_gui::{hub, state};
use jarvix_transport::config::ConfigPaths;
#[cfg(target_os = "linux")]
use nsh_platform_linux as desktop;
#[cfg(target_os = "macos")]
use nsh_platform_macos as desktop;
#[cfg(target_os = "windows")]
use nsh_platform_windows as desktop;
use std::{
    fs,
    io::{self, Write},
    path,
    process::{ExitCode, Termination},
};

fn app_options() -> desktop::AppOptions {
    desktop::AppOptions {
        app_id: "dev.jarvix.desktop".into(),
        title: "Jarvix".into(),
        size: (1240, 800),
        ..Default::default()
    }
}

fn configure_icon(options: &mut desktop::AppOptions, home: &path::Path) -> io::Result<()> {
    #[cfg(windows)]
    let (extension, bytes) = (
        "ico",
        include_bytes!(concat!(env!("OUT_DIR"), "/jarvix.ico")),
    );
    #[cfg(not(windows))]
    let (extension, bytes) = (
        "png",
        include_bytes!(concat!(env!("OUT_DIR"), "/jarvix.png")),
    );

    let directory = path::absolute(home.join("cache/icons"))?;
    let icon = directory.join(format!("{}.{extension}", options.app_id));
    if fs::read(&icon).ok().as_deref() != Some(bytes.as_slice()) {
        fs::create_dir_all(&directory)?;
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(bytes)?;
        file.persist(&icon)?;
    }

    #[cfg(any(windows, target_os = "macos"))]
    {
        options.icon = Some(icon);
    }
    #[cfg(target_os = "linux")]
    {
        use desktop::gtk4::{IconTheme, gdk, glib};
        glib::idle_add_local_once(move || {
            if let Some(display) = gdk::Display::default() {
                IconTheme::for_display(&display).add_search_path(&directory);
            }
        });
    }
    Ok(())
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let (store, worker) = hub::Hub::open()?.start();
    let root = view::root(store.clone());
    let mut options = app_options();
    if let Some(home) = ConfigPaths::default_locations().jarvix_home
        && let Err(error) = configure_icon(&mut options, &home)
    {
        tracing::warn!("Could not load the desktop icon: {error}");
    }
    let status = desktop::run_app(desktop::AppSource::Rust(root), options);
    store.dispatch(hub::Action::Quit);
    runtime.block_on(worker)?;
    Ok(status.report())
}
