//! Files that are changed by commands in a real shell.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;

use common::{Host, SHELLS, TROPS, assert_contains};
use trops::git::Repo;
use trops::record::{Change, Details, FileChange, FileState, Skipped};

/// All changes, and the line of the command that each belongs to.
fn changes(host: &Host) -> Vec<(String, FileChange)> {
    let mut found = Vec::new();
    for log in host.logs() {
        for record in &log {
            let Details::File(file) = &record.details else {
                continue;
            };
            let command = log.iter().find(|other| Some(&other.id) == file.of.as_ref());
            let Some(Details::Command(command)) = command.map(|command| &command.details) else {
                panic!("the change belongs to no command");
            };
            found.push((command.command.clone(), file.clone()));
        }
    }
    found
}

fn content(host: &Host, state: Option<&FileState>) -> Option<String> {
    let blob = state?.blob.as_ref()?;
    let content = Repo::new(host.dir().join("repo")).content(blob).unwrap();
    Some(String::from_utf8(content).unwrap())
}

/// Each change in short: command, file name, before and after.
fn short(host: &Host) -> Vec<String> {
    changes(host)
        .iter()
        .map(|(line, file)| {
            let side = |state: &Option<FileState>| match (state, content(host, state.as_ref())) {
                (None, _) => "nothing".to_owned(),
                (Some(state), None) => state.mode.clone(),
                (Some(_), Some(text)) => format!("{text:?}"),
            };
            let name = Path::new(&file.path).file_name().unwrap().to_str().unwrap();
            let (before, after) = (side(&file.before), side(&file.after));
            format!("{line} | {name}: {before} -> {after}")
        })
        .collect()
}

#[test]
fn changes_are_recorded_with_both_versions() {
    for shell in SHELLS {
        let host = Host::new();
        fs::write(host.home.path().join("f"), "one\n").unwrap();
        fs::write(host.home.path().join("g"), "g\n").unwrap();

        let run = host.shell(
            shell,
            "trops on
sed -i.bak s/one/two/ f
printf new >made
cat f g made
touch f
rm f.bak
mv g h
mkdir sub && cp h made sub
false",
        );

        assert_eq!(run.err.matches("trops:").count(), 0, "{}", run.err);
        assert_eq!(
            short(&host),
            [
                r#"sed -i.bak s/one/two/ f | f: "one\n" -> "two\n""#,
                r#"printf new >made | made: nothing -> "new""#,
                r#"rm f.bak | f.bak: "one\n" -> nothing"#,
                r#"mv g h | g: "g\n" -> nothing"#,
                r#"mv g h | h: nothing -> "g\n""#,
                r#"mkdir sub && cp h made sub | h: nothing -> "g\n""#,
                r#"mkdir sub && cp h made sub | made: nothing -> "new""#,
            ],
            "{shell}"
        );
        let status = Repo::new(host.dir().join("repo")).run(["status", "--porcelain"]);
        assert_eq!(status.unwrap(), b"");
        // Copies that were made before a command do not stay.
        assert!(
            fs::read_dir(host.dir().join("state/before"))
                .unwrap()
                .all(|entry| fs::read_dir(entry.unwrap().path()).unwrap().count() <= 1)
        );
    }
}

/// The files are not changed by the line that is recorded, so they must not
/// show up in its diff.
#[test]
fn changes_from_outside_are_not_shown() {
    let host = Host::new();
    let file = host.home.path().join("f");
    fs::write(&file, "a").unwrap();
    // This line is kept out of the history, so trops does not see it.
    host.shell(
        "zsh",
        "setopt hist_ignore_space\ntrops on\necho b >f\n echo outside >f\necho c >>f",
    );
    assert_eq!(
        short(&host),
        [
            r#"echo b >f | f: "a" -> "b\n""#,
            r#"echo c >>f | f: "outside\n" -> "outside\nc\n""#,
        ]
    );
}

#[test]
fn a_new_mode_alone_is_recorded() {
    let host = Host::new();
    fs::write(host.home.path().join("f"), "same").unwrap();
    host.shell("zsh", "trops on\nchmod 600 f\nchmod 600 f");

    let changes = changes(&host);
    assert_eq!(changes.len(), 1);
    let (before, after) = (&changes[0].1.before, &changes[0].1.after);
    let (before, after) = (before.as_ref().unwrap(), after.as_ref().unwrap());
    assert_eq!(changes[0].1.change, Change::Modified);
    assert_eq!((&*before.mode, &*after.mode), ("0644", "0600"));
    assert_eq!(before.blob, after.blob);
    assert_eq!(content(&host, Some(before)).unwrap(), "same");
}

#[test]
fn some_files_are_recorded_without_content() {
    let host = Host::new();
    let home = host.home.path();
    fs::write(home.join(".env"), "PASSWORD=hunter2").unwrap();
    fs::write(home.join("large"), "x".repeat(1_000_001)).unwrap();
    fs::write(home.join("limit"), "x".repeat(1_000_000)).unwrap();

    host.shell(
        "zsh",
        "trops on\necho hunter3 >>.env\necho y >>large\ntruncate -s 3 large 2>/dev/null || printf xxx >large\nprintf '' >limit",
    );

    let skipped: Vec<_> = changes(&host)
        .iter()
        .map(|(_, file)| {
            let has_blob = |state: &Option<FileState>| state.as_ref().unwrap().blob.is_some();
            (
                file.skipped.clone(),
                has_blob(&file.before),
                has_blob(&file.after),
            )
        })
        .collect();
    assert_eq!(
        skipped,
        [
            (Some(Skipped::Secret), false, false),
            (Some(Skipped::TooLarge), false, false),
            (Some(Skipped::TooLarge), false, true),
            (None, true, true),
        ]
    );
    let found = host
        .command("grep")
        .args(["-r", "hunter"])
        .arg(host.dir().join("repo"))
        .arg(host.dir().join("state"))
        .output()
        .unwrap();
    assert!(found.stdout.is_empty());
}

/// Runs the two hooks of a shell around `change`.
fn with_hooks(host: &Host, session: &str, line: &str, exit: &str, change: impl FnOnce()) {
    let cwd = host.home.path().to_str().unwrap();
    let run = |args: &[&str]| {
        let mut child = host
            .command(TROPS)
            .args([args[0], "--session", session, "--cwd", cwd])
            .args(&args[1..])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), line.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    run(&["before-shell"]);
    change();
    run(&["record-shell", "--exit", exit, "--ms", "1"]);
}

fn session(host: &Host) -> String {
    let output = host.command(TROPS).args(["on", "--print-session"]).output();
    String::from_utf8(output.unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn an_editor_goes_on_after_ctrl_z() {
    let host = Host::new();
    let id = session(&host);
    let file = host.home.path().join("f");
    let stopped = if cfg!(target_os = "linux") {
        "148"
    } else {
        "146"
    };

    with_hooks(&host, &id, "vim f", stopped, || {});
    fs::write(&file, "outside").unwrap();
    with_hooks(&host, &id, "fg", "0", || {
        fs::write(&file, "edited").unwrap()
    });

    assert_eq!(short(&host), [r#"fg | f: "outside" -> "edited""#]);
}

/// Stands in for `sudo`: root is a user who can make the files readable. If the
/// trops directory is on NFS, root usually cannot read it.
fn fake_sudo(host: &Host, works: bool, knows_trops_dir: bool) -> String {
    let trops_dir = host.dir().display().to_string();
    let bin = host.home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let closed = host.home.path().join("closed");
    let script = if works {
        format!(
            "#!/bin/sh\n[ \"$1\" = -n ] && shift 2\nchmod 700 {0}; chmod 600 {0}/*\n{1}\"$@\"; code=$?\n{2}chmod 000 {0}/* {0}; exit $code\n",
            closed.display(),
            if knows_trops_dir {
                String::new()
            } else {
                format!("chmod 000 {trops_dir}\n")
            },
            if knows_trops_dir {
                String::new()
            } else {
                format!("chmod 700 {trops_dir}\n")
            },
        )
    } else {
        "#!/bin/sh\nexit 1\n".to_owned()
    };
    fs::write(bin.join("sudo"), script).unwrap();
    fs::set_permissions(bin.join("sudo"), fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

#[test]
fn files_of_root_are_read_through_sudo() {
    let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
    for (works, knows_trops_dir) in [(true, true), (true, false), (false, true)] {
        let host = Host::new();
        let closed = host.home.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::write(closed.join("f"), "old").unwrap();
        fs::write(host.home.path().join("open"), "old").unwrap();
        set(&closed.join("f"), 0o000).unwrap();
        set(&closed, 0o000).unwrap();
        set(&host.home.path().join("open"), 0o000).unwrap();
        let path = fake_sudo(&host, works, knows_trops_dir);

        let run = host.shell_with(
            "zsh",
            &[("PATH", &path)],
            "trops on
sudo sh -c 'printf new > \"$0\"' $PWD/closed/f
chmod 200 open; echo x >open; chmod 000 open",
        );
        set(&closed, 0o700).unwrap();

        assert_eq!(run.err.matches("trops:").count(), 0, "{}", run.err);
        let changes = changes(&host);
        let open = changes.last().unwrap();
        // Without `sudo` on the line, trops does not use it either.
        assert_eq!(open.1.skipped, Some(Skipped::Unreadable));
        if works {
            assert_eq!(changes.len(), 2);
            let file = &changes[0].1;
            assert_eq!(content(&host, file.before.as_ref()).unwrap(), "old");
            assert_eq!(content(&host, file.after.as_ref()).unwrap(), "new");
        } else {
            assert_eq!(changes.len(), 1);
        }
    }
}

#[test]
fn root_leaves_out_the_same_files() {
    let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
    for knows_trops_dir in [true, false] {
        let host = Host::new();
        let config = host.dir().join("config.toml");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, text.replace("\nadd = []", "\nadd = [\"*.mine\"]")).unwrap();
        let closed = host.home.path().join("closed");
        fs::create_dir(&closed).unwrap();
        let names = ["f", "id.key", "x.mine"];
        for name in names {
            fs::write(closed.join(name), "old").unwrap();
            set(&closed.join(name), 0o000).unwrap();
        }
        set(&closed, 0o000).unwrap();
        let path = fake_sudo(&host, true, knows_trops_dir);
        let line = "sudo sh -c 'for f; do printf \"$0\" >$f; done' TEXT closed/f closed/id.key closed/x.mine";
        let run = host.shell_with(
            "zsh",
            &[("PATH", &path)],
            &format!(
                "trops on\n{}\ntrops no-content add $PWD\n{}",
                line.replace("TEXT", "newer"),
                line.replace("TEXT", "newest"),
            ),
        );
        set(&closed, 0o700).unwrap();

        let changes = changes(&host);
        let skipped: Vec<_> = changes
            .iter()
            .map(|(_, file)| file.skipped.clone())
            .collect();
        let secret = Some(Skipped::Secret);
        let expected = [
            None,
            secret.clone(),
            secret.clone(),
            Some(Skipped::NoContent),
            secret.clone(),
            secret,
        ];
        assert_eq!(skipped, expected, "{}", run.err);
        for (_, file) in &changes {
            let has_content = file.after.as_ref().unwrap().blob.is_some();
            assert_eq!(has_content, file.skipped.is_none());
        }
    }
}

/// Uses the real `sudo` where it needs no password, as on the machines that
/// run the automated checks.
#[test]
fn files_of_root_are_read_through_the_real_sudo() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped, because it is not run by the automated checks");
        return;
    }
    let host = Host::new();
    let run = host.shell(
        "zsh",
        "sudo sh -c 'umask 077; mkdir closed; echo old >closed/f; echo old >g'
trops on
sudo sed -i.bak s/old/new/ closed/f g
sudo cp g h
trops off
sudo rm -r closed g g.bak h",
    );
    let short = short(&host).join("\n");
    assert_contains(&short, r#"f: "old\n" -> "new\n""#);
    assert_contains(&short, r#"g: "old\n" -> "new\n""#);
    assert_contains(&short, r#"h: nothing -> "new\n""#);
    assert!(changes(&host).iter().all(|(_, file)| {
        file.after.as_ref().unwrap().owner == "root" && !run.err.contains("trops:")
    }));
}

#[test]
fn many_files_at_once() {
    let host = Host::new();
    for index in 0..300 {
        fs::write(host.home.path().join(format!("f{index}")), "a").unwrap();
    }
    let run = host.shell("zsh", "trops on\nchmod 600 f*\nrm f*");
    assert_eq!(changes(&host).len(), 600, "{}", run.err);
    let log = Repo::new(host.dir().join("repo")).run(["log", "--format=%H"]);
    // The setup, the files before the first command, and their removal.
    assert_eq!(String::from_utf8(log.unwrap()).unwrap().lines().count(), 3);
}
