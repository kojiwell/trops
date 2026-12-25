//! `trops status` says whether this shell is recording.

mod common;

use common::{Host, SHELLS, TROPS, assert_contains};

#[test]
fn on_off_and_inside() {
    for shell in SHELLS {
        let host = Host::new();
        host.setup(&["--workspace", "work"]);

        let run = host.shell(shell, "trops status");
        assert_contains(&run.out, "Recording: off in this shell. Run trops on");
        assert!(!run.out.contains("Session:"), "{}", run.out);

        let run = host.shell(
            shell,
            "trops on work\ntrops tag 'app#12' x\ntrops status\ntrops off",
        );
        let id = host.logs()[0][0].id.session.to_string();
        for part in [
            "Recording: on\n",
            &format!("Session:   {id}, since 20"),
            "Records:   2\n",
            "Tags:      app#12, x\n",
            "Workspace: work\n",
            &format!("Directory: {}\n", host.dir().display()),
        ] {
            assert_contains(&run.out, part);
        }

        let run = host.shell_with(shell, &[("TROPS_SESSION", &id)], "trops status");
        assert_contains(&run.out, "Recording: off in this shell.");
        assert_contains(&run.out, "of the shell that started this one");
    }
}

#[test]
fn tags_of_earlier_records_are_shown_apart() {
    let host = Host::new();
    let run = host.shell(
        "zsh",
        "trops on\ntrops tag 'app#12' x\necho a > f\ntrops tag x\ntrops status",
    );
    assert_contains(&run.out, "Tags:      x\nOld tags:  app#12\n");
}

#[test]
fn before_setup() {
    let host = Host::new();
    let output = host
        .command(TROPS)
        .arg("status")
        .env("TROPS_DIR", host.home.path().join("other"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_contains(&String::from_utf8_lossy(&output.stderr), "Run: trops setup");
}
