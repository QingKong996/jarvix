use super::*;
use jarvix_transport::directory::clean_path;
use std::fs;

#[test]
fn multi_root_index_omits_local_children_and_includes_other_workspace_paths() {
    let main = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let roots = [clean_path(main.path()), clean_path(extra.path())];
    let cwd = roots[0].as_path();
    fs::create_dir(cwd.join("src")).unwrap();
    fs::write(cwd.join("src/local.rs"), "").unwrap();
    fs::write(cwd.join("top.rs"), "").unwrap();
    fs::write(extra.path().join("other.rs"), "").unwrap();
    let (tx, rx) = mpsc::channel();
    let mut query = "rs".to_owned();
    let paths = workspace_paths(cwd, Some(&roots), &rx, &mut query).unwrap();
    assert!(paths.iter().any(|path| path == "src/local.rs"));
    assert!(!paths.iter().any(|path| path == "top.rs" || path == "src/"));
    assert!(paths.contains(&roots[1].join("other.rs").display().to_string()));
    assert!(paths.contains(&display_path(cwd, &roots[1], true)));
    assert_eq!(display_path(cwd, cwd, true), "./");
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let top = candidates(cwd, Some(&roots), "", &paths, &mut matcher);
    assert!(top.iter().any(|p| p == "src/"));
    assert!(top.contains(&display_path(cwd, &roots[1], true)));
    assert!(!top.iter().any(|p| p == "./"));
    let nested = candidates(cwd, Some(&roots), "src/loc", &paths, &mut matcher);
    assert_eq!(nested, ["src/local.rs"]);
    tx.send("src/".to_owned()).unwrap();
    assert!(workspace_paths(cwd, Some(&roots), &rx, &mut query).is_none());
    assert_eq!(query, "src/");
}

#[test]
fn explicit_prefix_can_reveal_ignored_files_and_large_results_are_capped() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path();
    fs::create_dir(cwd.join("src")).unwrap();
    fs::write(cwd.join(".ignore"), "src/hidden.txt\n").unwrap();
    fs::write(cwd.join("src/hidden.txt"), "").unwrap();
    fs::write(cwd.join("src/regular.txt"), "").unwrap();
    assert_eq!(children(cwd, &cwd.join("src"), ""), ["src/regular.txt"]);
    assert!(
        children(cwd, &cwd.join("src"), "hid")
            .iter()
            .any(|p| p == "src/hidden.txt")
    );
    let index: Vec<_> = (0..MAX_RESULTS + 3)
        .map(|n| format!("src/match{n}"))
        .collect();
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let matches = candidates(cwd, None, "match", &index, &mut matcher);
    assert_eq!(matches.len(), MAX_RESULTS);
}

#[tokio::test]
async fn clearing_a_search_drops_cached_results_for_the_same_query() {
    let root = tempfile::tempdir().unwrap();
    let search = FileSearch::default();
    for name in ["item-before", "item-after"] {
        let path = root.path().join(name);
        fs::write(&path, "").unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Some(result) = search.search(root.path(), "item") {
                    break result;
                }
                search.ready.notified().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(result, [name]);
        fs::remove_file(path).unwrap();
        search.clear();
    }
}

#[cfg(unix)]
#[test]
fn file_links_are_not_directories_and_external_targets_are_filtered() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let cwd = clean_path(root.path());
    let cwd = cwd.as_path();
    fs::create_dir(cwd.join("src")).unwrap();
    fs::create_dir(cwd.join("docs")).unwrap();
    fs::write(cwd.join("target.txt"), "").unwrap();
    symlink(cwd.join("target.txt"), cwd.join("src/link")).unwrap();
    symlink(cwd.join("docs"), cwd.join("src/manual")).unwrap();
    symlink(outside.path(), cwd.join("src/external")).unwrap();
    let (_tx, rx) = mpsc::channel();
    let mut paths = workspace_paths(cwd, Some(&[cwd.to_owned()]), &rx, &mut "link".into()).unwrap();
    paths.sort();
    assert_eq!(paths, ["src/link", "src/manual/"]);
    let local = children(cwd, &cwd.join("src"), "link");
    assert!(local.iter().any(|p| p == "src/link"));
    assert!(local.iter().any(|p| p == "src/manual/"));
}
