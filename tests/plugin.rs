//! The plugin for Claude Code has a version, and trops says when the plugin and
//! the program do not fit together.

mod common;

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{Host, TROPS, assert_contains};
use semver::Version;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use tempfile::TempDir;
use trops::plugin::{OLDEST_PLUGIN, UPDATE_PLUGIN, UPDATE_TROPS};
use trops::record::Details;

/// Every version of the plugin, with a hash of its files. Claude Code gives a
/// change to the users only if the version is a new one.
///
/// Add a line for each change. Do not change the lines of earlier versions.
const VERSIONS: &[(&str, &str)] = &[
    ("0.1.0", "4044b975075ecbab7f994b4972082891464414e8"),
    ("0.1.1", "b5e575ede3fe1deeccd4423551f003a7a3db9c80"),
    ("0.2.0", "04e7c1ad8003280a73350f3c51cc96e7c5204fd9"),
    ("0.3.0", "9a19a1c6bda14357406a198c9884caac9e979bf6"),
    ("0.3.1", "8f3989a3a33fe108beb0c81b2cd6d12391b740d2"),
    ("0.4.0", "e98bfa2c09fc38c047b641dcf93dac446f247774"),
    ("0.4.1", "685e2be1ea85c2604b537fe19397c9d8389e5504"),
    ("0.4.2", "9b93c1dc02b2f06393563af9911ce5508fb05b23"),
];

#[test]
fn a_change_of_the_plugin_has_a_new_version() {
    let version = manifest_version();
    let hash = hash(&version);
    let (last, last_hash) = *VERSIONS.last().unwrap();
    assert!(
        (&*version, &*hash) == (last, last_hash),
        "The plugin in integrations/claude-code has changed since version {last}. Without a new version, nobody gets the change.
1. Raise the version in integrations/claude-code/.claude-plugin/plugin.json and in hooks/record.sh, if this change has not done so yet. It is {version} now.
2. Add this line at the end of VERSIONS in tests/plugin.rs, with the new version:
    (\"{version}\", \"{hash}\"),
3. If trops does not work with an older plugin any more, also raise OLDEST_PLUGIN in src/plugin.rs."
    );
    let versions: Vec<Version> = VERSIONS.iter().map(|(text, _)| parse(text)).collect();
    assert!(versions.is_sorted_by(|a, b| a < b), "{versions:?}");
    assert!(parse(OLDEST_PLUGIN) <= parse(&version));
}

#[test]
fn the_script_knows_the_versions() {
    assert_eq!(script_value("TROPS_PLUGIN_VERSION"), manifest_version());
    let needs = parse(&script_value("TROPS_PLUGIN_NEEDS"));
    assert!(needs <= parse(env!("CARGO_PKG_VERSION")));

    // These did not compare anything, so the script has to know them.
    for number in 1..=7 {
        let version = format!("1.0.0-alpha.{number}");
        let script = format!("[ \"$1\" != --version ] || echo 'trops {version}'");
        let message = start_with(&script);
        if parse(&version) < needs {
            assert_contains(&message, "older than its plugin");
            assert_contains(&message, UPDATE_TROPS);
        } else {
            assert_eq!(message, "", "{version}");
        }
    }
    // It has no `trops hook` at all.
    assert_contains(&start_with("exit 2"), UPDATE_TROPS);
}

#[test]
fn the_readme_has_the_same_commands() {
    let readme = include_str!("../README.md");
    assert_contains(readme, "\n## Updating\n");
    assert_contains(readme, &UPDATE_PLUGIN.join("\n   "));
}

#[test]
fn a_plugin_that_fits_is_not_mentioned() {
    let host = Host::new();
    let mut hook = host.command("sh");
    let bin = Path::new(TROPS).parent().unwrap().display();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    hook.arg(plugin().join("hooks/record.sh")).arg("start");
    hook.env("PATH", path).env("CLAUDE_PLUGIN_ROOT", plugin());
    assert_eq!(call(hook, "SessionStart", json!({"source": "startup"})), "");
    assert!(host.dir().join("state/plugin.json").exists());
    assert_eq!(status(&host), "");
}

#[test]
fn an_old_plugin_is_mentioned_once_and_in_the_status() {
    let host = Host::new();
    // A plugin from before this only has the variable of Claude Code.
    let old = [("CLAUDE_PLUGIN_ROOT", "/plugin")];
    let start = |env: &[(&str, &str)], source: &str| {
        call(hook(&host, env), "SessionStart", json!({"source": source}))
    };

    for source in ["startup", "resume", "fork"] {
        let message = start(&old, source);
        for part in UPDATE_PLUGIN.iter().chain(&["without a version"]) {
            assert_contains(&message, part);
        }
    }
    assert_eq!(start(&old, "compact"), "");
    assert_eq!(start(&old, "clear"), "");
    assert_contains(&status(&host), UPDATE_PLUGIN[1]);

    // The work is recorded all the same, without another message.
    let bash = json!({"tool_name": "Bash", "tool_use_id": "1", "tool_input": {"command": "make"}});
    for event in ["PreToolUse", "PostToolUse"] {
        assert_eq!(call(hook(&host, &old), event, bash.clone()), "");
    }
    let logs = host.logs();
    let is_command = |details: &Details| matches!(details, Details::Command(_));
    assert!(logs[0].iter().any(|record| is_command(&record.details)));

    // The hooks that someone has set up without the plugin say nothing.
    assert_eq!(start(&[], "startup"), "");

    // After the update, the next start takes the warning away.
    let new = [old[0], ("TROPS_PLUGIN_VERSION", OLDEST_PLUGIN)];
    assert_eq!(start(&new, "startup"), "");
    assert_eq!(status(&host), "");
}

#[test]
fn a_trops_that_is_too_old_says_so() {
    let host = Host::new();
    let env = [
        ("TROPS_PLUGIN_VERSION", "99.0.0"),
        ("TROPS_PLUGIN_NEEDS", "99.0.0"),
    ];
    let start = json!({"source": "startup"});
    let message = call(hook(&host, &env), "SessionStart", start.clone());
    assert_contains(&message, UPDATE_TROPS);
    assert_contains(&message, "99.0.0 or later");
    assert_contains(&status(&host), UPDATE_TROPS);

    // Two problems are still one answer.
    let host = Host::new();
    fs::remove_file(host.dir().join("config.toml")).unwrap();
    let message = call(hook(&host, &env), "SessionStart", start);
    assert_contains(&message, UPDATE_TROPS);
    assert_contains(&message, "trops could not record this");
}

fn hook(host: &Host, env: &[(&str, &str)]) -> Command {
    let mut command = host.command(TROPS);
    command.args(["hook", "claude-code"]);
    command.envs(env.iter().copied());
    command
}

/// What the user sees.
fn call(mut hook: Command, event: &str, more: Value) -> String {
    let mut json = json!({"session_id": "d0677bb8", "cwd": "/", "hook_event_name": event});
    let more = more.as_object().unwrap().clone();
    json.as_object_mut().unwrap().extend(more);
    hook.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = hook.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(json.to_string().as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    message(&output.stdout)
}

fn message(stdout: &[u8]) -> String {
    if stdout.is_empty() {
        return String::new();
    }
    let json: Value = serde_json::from_slice(stdout).unwrap();
    json["systemMessage"].as_str().unwrap().to_owned()
}

fn status(host: &Host) -> String {
    let output = host.command(TROPS).arg("status").output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

/// What the script of the plugin says at the start, with another trops.
fn start_with(trops: &str) -> String {
    let bin = TempDir::new().unwrap();
    let path = bin.path().join("trops");
    fs::write(&path, format!("#!/bin/sh\n{trops}\n")).unwrap();
    fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
    let output = Command::new("/bin/sh")
        .arg(plugin().join("hooks/record.sh"))
        .arg("start")
        .env("PATH", bin.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    message(&output.stdout)
}

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("integrations/claude-code")
}

fn parse(version: &str) -> Version {
    Version::parse(version).unwrap()
}

fn manifest_version() -> String {
    let json = fs::read(plugin().join(".claude-plugin/plugin.json")).unwrap();
    let json: Value = serde_json::from_slice(&json).unwrap();
    json["version"].as_str().unwrap().to_owned()
}

fn script_value(name: &str) -> String {
    let script = fs::read_to_string(plugin().join("hooks/record.sh")).unwrap();
    let start = format!("export {name}=");
    let mut values = script.lines().filter_map(|line| line.strip_prefix(&start));
    values.next().unwrap().to_owned()
}

/// Of all files that Claude Code uses, so not of the README. The version itself
/// is left out, so that the hash is the same before and after it is raised.
fn hash(version: &str) -> String {
    let root = plugin();
    let places = ["\"version\": \"", "export TROPS_PLUGIN_VERSION="];
    let mut files = Vec::new();
    let mut directories = vec![root.clone()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap();
            if path.is_dir() {
                directories.push(path);
            } else if name != "README.md" && name != ".DS_Store" {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut hash = Sha1::new();
    for path in files {
        let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
        let mut text = fs::read_to_string(&path).unwrap();
        for place in places {
            text = text.replace(&format!("{place}{version}"), place);
        }
        hash.update(format!("{name}\n{}\n{text}", text.len()));
    }
    let bytes = hash.finalize();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
