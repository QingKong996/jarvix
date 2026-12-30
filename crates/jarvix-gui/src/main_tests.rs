use super::*;

#[test]
fn desktop_options_use_the_jarvix_window_identity_and_initial_size() {
    let options = app_options();
    assert_eq!(options.app_id, "dev.jarvix.desktop");
    assert_eq!(options.title, "Jarvix");
    assert_eq!(options.size, (1240, 800));
}

#[test]
fn desktop_icon_is_installed_reused_and_repaired_in_the_application_cache() {
    use std::time::{Duration, SystemTime};

    let home = tempfile::tempdir().unwrap();
    let mut options = app_options();
    configure_icon(&mut options, home.path()).unwrap();
    let ext = if cfg!(windows) { "ico" } else { "png" };
    let icon = home
        .path()
        .join(format!("cache/icons/dev.jarvix.desktop.{ext}"));
    #[cfg(any(windows, target_os = "macos"))]
    assert_eq!(options.icon.as_ref(), Some(&icon));
    let expected = fs::read(&icon).unwrap();
    assert!(!expected.is_empty());
    let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&icon)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    configure_icon(&mut options, home.path()).unwrap();
    assert_eq!(fs::metadata(&icon).unwrap().modified().unwrap(), stamp);
    fs::write(&icon, b"old icon").unwrap();
    configure_icon(&mut options, home.path()).unwrap();
    assert_eq!(fs::read(&icon).unwrap(), expected);
}
