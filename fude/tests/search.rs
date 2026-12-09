//! Ctrl+R: fuzzy history search favouring the current folder.

mod common;

use std::sync::{Arc, Mutex};

use fude::editor::search::{HistorySearch, SEARCH_MENU};
use fude::history::{History, fuzzy_score};
use reedline::{Completer as _, KeyCode, KeyModifiers, ReedlineEvent};

fn commands(h: &History, q: &str, folder: &str) -> Vec<String> {
    h.search(q, folder, 10)
        .into_iter()
        .map(|f| f.command)
        .collect()
}

#[test]
fn fuzzy_matches_characters_in_order() {
    assert!(fuzzy_score("gst", "git status").is_some());
    assert!(
        fuzzy_score("GST", "git status").is_some(),
        "case is ignored"
    );
    assert!(fuzzy_score("sg", "git status").is_none(), "order matters");
    // A whole-substring match beats a scattered one.
    assert!(fuzzy_score("stat", "git status") > fuzzy_score("stat", "s t a t"));
    // Word starts and short gaps beat long gaps.
    assert!(fuzzy_score("gs", "git status") > fuzzy_score("gs", "gxxxxxxxs"));
}

#[test]
fn this_folder_wins_then_recency_and_duplicates_collapse() {
    let mut h = History::in_memory();
    h.add("cargo test", "/proj");
    h.add("cargo build", "/other");
    h.add("cargo test --release", "/other");
    h.add("cargo build", "/other");
    let here = commands(&h, "cargo", "/proj");
    assert_eq!(here[0], "cargo test", "run in this folder");
    assert_eq!(here.len(), 3, "duplicates collapse: {here:?}");
    let elsewhere = commands(&h, "cargo", "/nowhere");
    assert_eq!(elsewhere[0], "cargo build", "newest first: {elsewhere:?}");
    // Fuzzy, and an empty query lists recent commands.
    assert_eq!(
        commands(&h, "ctst", "/x"),
        ["cargo test --release", "cargo test"]
    );
    assert_eq!(commands(&h, "", "/proj")[0], "cargo test");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_menu_replaces_the_whole_line_and_shows_where() {
    let shell = common::shell().await;
    let cwd = shell
        .lock()
        .await
        .working_dir()
        .to_string_lossy()
        .into_owned();
    let history = Arc::new(Mutex::new(History::in_memory()));
    history.lock().unwrap().add("git status", &cwd);
    history.lock().unwrap().add("git stash pop", "/elsewhere");
    let mut search = HistorySearch::new(shell, history);
    let result = search.complete("gst", 3);
    let found = result.suggestions();
    assert_eq!(found[0].value, "git status");
    assert_eq!(found[0].description.as_deref(), Some("here"));
    assert_eq!(found[1].description.as_deref(), Some("/elsewhere"));
    assert_eq!((found[0].span.start, found[0].span.end), (0, 3));
}

#[test]
fn ctrl_r_opens_the_search() {
    let kb = fude::editor::key_bindings_for_test();
    assert_eq!(
        kb.find_binding(KeyModifiers::CONTROL, KeyCode::Char('r')),
        Some(ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu(SEARCH_MENU.to_owned()),
            ReedlineEvent::MenuNext,
        ]))
    );
}
