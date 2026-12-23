//! What is masked, and what must stay as it is.
//!
//! Tokens are put together here, so that this file does not contain anything
//! that looks like a real one.

use std::time::{Duration, Instant};

use trops::mask::mask;

/// Marks each secret with `«` and `»`, so that a case shows both the text and
/// the expected result.
#[track_caller]
fn check(marked: &str) {
    let mut expected = String::new();
    let mut count = 0;
    for (index, part) in marked.split(['«', '»']).enumerate() {
        if index % 2 == 0 {
            expected.push_str(part);
        } else {
            expected.push_str("[masked]");
            count += 1;
        }
    }
    let masked = mask(&marked.replace(['«', '»'], ""));

    assert_eq!(masked.text, expected);
    assert_eq!(masked.count, count, "{marked}");

    let again = mask(&masked.text);
    assert_eq!(again.text, expected, "masking twice changed the text");
    assert_eq!(again.count, 0, "masking twice counted again: {marked}");
}

#[test]
fn options() {
    check("some-tool --password «hunter2» status");
    check("some-tool --password=«hunter2» status");
    check("some-tool --password '«two words»' status");
    check(r#"some-tool --db-password "«a \" quote»" status"#);
    check(r"some-tool --password '«it'\''s»' status");
    check(r"some-tool --password «two\ words» status");
    check("some-tool --token «abc» --api-key «def» -password «ghi»");
    check("some-tool --password '«$ecret»'");
    check("some-tool --password '«$HOME»'");
}

#[test]
fn assignments() {
    check("DB_PASSWORD=«hunter2» make test");
    check("export API_TOKEN='«abc»' SECRET_KEY=«def»");
    check("DB_PASS=«a,b&c;d»");
    check("PASSWORD=«hunter2»; echo done");
    check("Server=host1;Password=«hunter2»;User=user1");
    check("mount -o username=user1,password=«hunter2»,uid=1000 //host1/share /mnt");
    check("https://host1/path?token=«abc»&page=2");
    check("password: «hunter2»\nuser: user1\n");
    check("{user: user1, password: «hunter2»}");
    check("config['password'] = '«hunter2»'");
    check("password2 = «hunter2»");
    check("password: «パスワード»");
    check("call(password=«a(b)c»)");
}

#[test]
fn json() {
    check(r#"{"user": "user1", "password": "«hunter2»", "accessToken":"«abc»"}"#);
    check(r#"curl -d "{\"password\":\"«hunter2»\",\"a\":1}" host1"#);
    check(r#"{"token":«12345»,"a":1}"#);
}

#[test]
fn headers_and_addresses() {
    check("curl -H 'Authorization: Bearer «abc.def»' https://host1/");
    check(r#"curl -H "Authorization: Basic «dXNlcjE6cHc=»" https://host1/"#);
    check("Authorization: «abc»\nAccept: */*");
    check("curl -H 'X-Api-Key: «abc»' -b x https://host1/");
    check("Set-Cookie: «session=abc; Path=/»");
    check("the header was: bearer «abc123def»");
    check("git clone https://user1:«p@ss»@host1/app.git");
    check("postgres://user1:«hunter2»@host1:5432/app");
}

#[test]
fn tools() {
    check("mysql -u user1 -p«hunter2» app");
    check("mysqldump -p'«hunter2»' app > dump.sql");
    check("sshpass -p «hunter2» ssh -p 22 user1@host1");
    check("docker login -u user1 -p «hunter2» host1");
    check("ldapsearch -x -D cn=user1 -w «hunter2»");
    check("redis-cli -h host1 -a «hunter2» ping");
    check("ipmitool -H host1 -U user1 -P «hunter2» power status");
    check("openssl rsa -in a.key -passin pass:«hunter2»");
    check("curl -s -u user1:«hunter2» https://host1/");
    check("curl --user 'user1:«hunter2»' https://host1/");
    check("machine host1 login user1 password «hunter2»");
    check("echo «hunter2» | sudo -S reboot");
    check("echo '«user1:hunter2»' | sudo chpasswd");
    check("echo \"«hunter2»\" | docker login -u user1 --password-stdin");
    check("mysql -e \"CREATE USER user1 IDENTIFIED BY '«hunter2»'\"");
}

#[test]
fn tokens_with_a_known_form() {
    let letters = "a1B2".repeat(10);
    let capitals = "A1B2".repeat(4);
    for token in [
        format!("ghp_{letters}"),
        format!("github_pat_{letters}"),
        format!("glpat-{letters}"),
        format!("xoxb-{letters}"),
        format!("npm_{}", &letters[..36]),
        format!("AKIA{capitals}"),
        format!("sk-{letters}"),
        format!("sk-proj-{letters}"),
        format!("sk-api03-{letters}"),
        format!("eyJ{letters}.{letters}.{letters}"),
        format!("$6$salt${letters}"),
    ] {
        check(&format!("found «{token}» in the text"));
    }
}

#[test]
fn private_keys() {
    let body = "MIIEabcd1234+/xy\n".repeat(3);
    for kind in ["", "RSA ", "OPENSSH ", "ENCRYPTED "] {
        let (begin, end) = (
            format!("-----BEGIN {kind}PRIVATE KEY-----"),
            format!("-----END {kind}PRIVATE KEY-----"),
        );
        check(&format!("before\n«{begin}\n{body}{end}»\nafter"));
        let one_line = body.replace('\n', "\\n");
        check(&format!(r#"{{"key": "«{begin}\n{one_line}{end}»"}}"#));
        // The end is missing.
        check(&format!("before\n«{begin}\n{body}MIIEab»"));
    }
}

#[test]
fn several_secrets_are_counted_one_by_one() {
    let masked = mask("a --password x; b --token y; c");
    assert_eq!(masked.count, 2);

    // Found by the name and by its form, but it is one secret.
    let token = format!("ghp_{}", "a1B2".repeat(9));
    check(&format!("API_TOKEN=«{token}»"));
}

#[test]
fn ordinary_text_stays_unchanged() {
    for text in [
        "",
        "ls -la /etc",
        "sudo vim /etc/passwd",
        "grep user1 /etc/passwd: No such file or directory",
        "cat ~/.ssh/id_ed25519.pub",
        "PWD=/home/user1 OLDPWD=/tmp",
        "passwd: password updated successfully",
        "passwd:     files systemd",
        "passwd: files",
        "pass: 12",
        "Password: ",
        "Password:\nLast login: today",
        "enter the password and the token",
        "max_tokens=100",
        "bypass=1 compass: north",
        "if token == other",
        "some-tool --password-file /run/pw --token-ttl 5m",
        "some-tool --password --user user1",
        "some-tool --password | tee log",
        "some-tool --no-password app",
        "some-tool --password \"$DB_PASSWORD\"",
        "some-tool --password ${DB_PASSWORD} status",
        "TOKEN=$(cat /run/token) make test",
        "some-tool --token <your token>",
        "password=\"\" secret=null token: none",
        "password: ********",
        "git clone ssh://git@host1:2222/user1/app.git",
        "curl http://host1:8080/a@b",
        "mysql -u user1 -p app",
        "mkdir -p a/b && ssh -p 22 host1",
        "cp -p a b; curl -u user1 https://host1/",
        "echo hello | grep passwd",
        "grep -r -- '-----BEGIN PRIVATE KEY-----' .",
        "-----BEGIN PUBLIC KEY-----\nMIIEabcd1234+/xy\n-----END PUBLIC KEY-----",
        "commit 2e19d8415d1c5f1f7a4b1a54fb8a0f3c9d1e2f3a",
        "sha256:3f28de05dafca9d0f2eab99c662116b0e37b89b1d96a08f8f430b9eeae958cd7",
        "2026-12-24T01:02:03Z user1@host1:~$ make",
        "risk-assessment-for-the-second-quarter task-list",
        "日本語のメモ: 名前の解決が原因",
    ] {
        check(text);
    }
}

/// Inner commands are still looked at.
#[test]
fn a_secret_inside_another_value_is_found() {
    check("TOKEN=$(some-tool --password «hunter2») make");
    check("url=https://host1/?token=«abc»");
}

/// The limit is generous, because it only has to catch a rule that gets much
/// slower as the text grows.
#[test]
fn large_output_is_masked_quickly() {
    let pieces = [
        "some ordinary output, line after line\n",
        "password: hunter2\n",
        "password=\"",
        "token=a,b&c;",
        "token=(((",
        "curl mysql login ",
        "abcdefgh",
        "-----BEGIN PRIVATE KEY-----\n",
        "echo 'a' ",
        "://a:b",
        "passwd: ",
        "passwd:",
        "pass:1",
    ];
    std::thread::scope(|scope| {
        for piece in pieces {
            scope.spawn(move || {
                let text = piece.repeat(256 * 1024 / piece.len());
                let start = Instant::now();
                mask(&text);
                let time = start.elapsed();
                println!("{time:?} {piece:?}");
                assert!(time < Duration::from_secs(10), "{time:?} for {piece:?}");
            });
        }
    });
}
