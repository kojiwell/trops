//! The first session in the README works as it is written there.

mod common;

use std::path::Path;

use common::{Host, SHELLS, TROPS, assert_contains};

#[test]
fn a_first_session() {
    let readme = include_str!("../README.md");
    let (_, section) = readme.split_once("## A first session").unwrap();
    let blocks: Vec<&str> = section.split("```sh\n").skip(1).take(2).collect();
    let block = |index: usize| blocks[index].split_once("```").unwrap().0;
    let bin = Path::new(TROPS).parent().unwrap().display();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());

    for shell in SHELLS {
        let host = Host::new();
        // The second block belongs before `trops off`, in the same session.
        let lines = block(0).replace("trops off\n", &format!("{}trops off\n", block(1)));
        let run = host.shell_with(shell, &[("PATH", &path)], &lines);

        for part in [
            "trops is on. Session: ",
            "Tags: app#12\n",
            "echo 'color = red' > settings",
            "/trops-try/settings (created, ",
            "/trops-try/settings (modified, ",
            "/trops-try/settings has not changed since ",
            "@@ -1 +1 @@\n-color = red\n+color = blue\n",
            "trops is off. Session: ",
        ] {
            assert_contains(&run.out, part);
        }
        assert!(!run.err.contains("trops: "), "{}", run.err);
    }
}
