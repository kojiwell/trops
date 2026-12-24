//! Notes of a person.

mod common;

use common::{Host, SHELLS, TROPS, assert_contains};
use trops::record::Details;

#[test]
fn notes_are_part_of_the_session() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            "trops on\ntrops tag 'app#12'\ntrops note 'It was the name lookup.'\necho a\ntrops note 'login with password=hunter2\nand then stop'\ntrops log",
        );
        assert_contains(&run.out, "Noted in record ");
        assert_contains(&run.out, "A secret in it was masked.");
        assert_contains(&run.out, "(note) It was the name lookup.\n");
        assert_contains(
            &run.out,
            "(note) login with password=[masked] ↵ and then stop\n",
        );

        let log = host.logs().remove(0);
        let mut notes = log.iter().filter_map(|record| match &record.details {
            Details::Note(note) => Some((record, note)),
            _ => None,
        });
        let (record, note) = notes.next().unwrap();
        assert_eq!(note.text, "It was the name lookup.");
        assert_eq!(record.tags, ["app#12"]);
        let output = host
            .command(TROPS)
            .args(["show", &notes.next().unwrap().0.id.to_string()])
            .output()
            .unwrap();
        assert_contains(
            &String::from_utf8(output.stdout).unwrap(),
            "Note:      login with password=[masked]\n           and then stop\n",
        );
    }
}

#[test]
fn wrong_use_is_refused() {
    let host = Host::new();
    let run = host.shell("zsh", "trops on\ntrops note ''\ntrops note two words");
    assert_contains(&run.err, "the note is empty");
    assert_contains(&run.err, "unexpected argument 'words'");
    let output = host.command(TROPS).args(["note", "a"]).output().unwrap();
    assert_contains(
        &String::from_utf8_lossy(&output.stderr),
        "Run trops on first",
    );
}
