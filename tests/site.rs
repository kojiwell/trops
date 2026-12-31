//! The front page of the website, and what it shares with the README.

use std::fs;
use std::path::Path;

/// The front page. It is not in the package on crates.io, so there is nothing
/// to check there.
fn front_page() -> Option<String> {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    if !docs.join("book").exists() {
        return None;
    }
    Some(fs::read_to_string(docs.join("site/index.html")).unwrap())
}

/// The versions in the lines that install trops.
fn versions(text: &str) -> Vec<&str> {
    text.split("cargo install trops --version ")
        .skip(1)
        .map(|rest| rest.split([' ', '<', '\n']).next().unwrap())
        .collect()
}

#[test]
fn install_commands_have_the_current_version() {
    let page = front_page();
    let texts = [Some(include_str!("../README.md")), page.as_deref()];
    for text in texts.into_iter().flatten() {
        let found = versions(text);
        assert!(!found.is_empty());
        for version in found {
            assert_eq!(version, env!("CARGO_PKG_VERSION"));
        }
    }
}

#[test]
fn front_page_loads_nothing_from_other_sites() {
    let Some(page) = front_page() else { return };
    // Links may lead to other sites, but nothing may be loaded from there.
    for loads in ["src=", "@import", "fetch(", "stylesheet"] {
        assert!(!page.contains(loads), "{loads} is on the front page");
    }
    // The font is a file of this website.
    let font = "fonts/jetbrains-mono.woff2";
    let site = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/site");
    assert!(site.join(font).exists());
    assert!(site.join("fonts/LICENSE").exists());
    for start in ["url(\"", "rel=\"preload\" href=\""] {
        let found: Vec<_> = page.split(start).skip(1).collect();
        assert_eq!(found.len(), 1, "{start}");
        assert!(found[0].starts_with(&format!("{font}\"")), "{start}");
    }
    assert_eq!(page.matches("url(").count(), 1);
}

#[test]
fn the_example_shows_the_records_of_its_list() {
    let Some(page) = front_page() else { return };
    let rows: Vec<_> = page.split("data-show=\"").skip(1).collect();
    assert!(!rows.is_empty());
    for row in rows {
        let name = row.split('"').next().unwrap();
        // The time comes first, and then the ID.
        let id = row.split("<span>").nth(2).unwrap();
        let id = id.split('<').next().unwrap();
        let details = page.split(&format!("<pre id=\"{name}\"")).nth(1).unwrap();
        let command = details.split("</span>").next().unwrap();
        assert!(
            command.ends_with(&format!("$ trops show {id}")),
            "{name}: {id}"
        );
    }
}
