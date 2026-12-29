//! SSH keys: which are taken, what is kept of one, for which hosts it can be, and who may do
//! what with it.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::Utc;
use serde_json::{json, Map, Value};
use ssh_key::private::{EcdsaKeypair, KeypairData, RsaKeypair};
use ssh_key::public::EcdsaPublicKey;
use ssh_key::{Cipher, Kdf, PrivateKey};
use triple_c_web::error::ApiError;
use triple_c_web::injection::{for_terminal, Choice};
use triple_c_web::routes::router;
use triple_c_web::routes::ActivityLimit;
use triple_c_web::secrets::{SecretStore, SecretValue};
use triple_c_web::ssh_keys::{Given, NotRead, Reading, SshKey, MOST_HOSTS, MOST_ROUNDS};
use triple_c_web::terminals::Kind;
use uuid::Uuid;

mod common;

use common::sign_in::entries;
use common::ssh_keys::{
    armored, asked, bytes_of, ed25519, field, file, file_of, fingerprint_of, given, keygen,
    public_of, with_seed, COMMENT,
};
use common::terminals::Setup;
use common::{add_user, version, Client, Reply};

const HOST: &str = "git.example.com";

async fn read(given: Value) -> Result<SshKey, ApiError> {
    let given: Given = serde_json::from_value(given).unwrap();
    match given.read(&Reading::default(), Uuid::new_v4()).await {
        Ok(wanted) => wanted.whole(),
        Err(NotRead::Refused(error)) => Err(error),
        Err(NotRead::NoPlace(why)) => panic!("{why:?}"),
    }
}

/// Why it is refused.
async fn refused(given: Value) -> String {
    match read(given).await {
        Err(ApiError::Invalid(why)) => why,
        other => panic!("{other:?}"),
    }
}

async fn file_refused(private: &str) -> String {
    refused(given(private, &[HOST])).await
}

fn with_passphrase(private: &str, passphrase: &str) -> Value {
    json!({ "private_key": private, "passphrase": passphrase, "hosts": [HOST] })
}

fn meta(key: SshKey) -> Value {
    SecretValue::SshKey(Box::new(key)).meta()
}

#[tokio::test]
async fn each_type_is_read_as_ssh_keygen_reads_it() {
    for (arguments, kind, bits) in [
        (&["-t", "ed25519"][..], "ed25519", 256),
        (&["-t", "ecdsa", "-b", "256"], "ecdsa", 256),
        (&["-t", "ecdsa", "-b", "384"], "ecdsa", 384),
        (&["-t", "ecdsa", "-b", "521"], "ecdsa", 521),
        (&["-t", "rsa", "-b", "2048"], "rsa", 2048),
        (&["-t", "rsa", "-b", "3072"], "rsa", 3072),
    ] {
        let made = keygen(arguments, "");
        let key = read(given(&made.private, &[HOST])).await.unwrap();
        // The same key, and nothing of the comment.
        let file = key.file();
        assert_eq!(public_of(&file), made.public, "{arguments:?}");
        assert!(!String::from_utf8_lossy(&bytes_of(&file)).contains(COMMENT));
        let expected = json!({
            "type": kind, "bits": bits, "public_key": made.public,
            "fingerprint": fingerprint_of(&made.public),
            "hosts": [HOST], "host_keys": [], "made_here": false,
        });
        assert_eq!(meta(key), expected);
    }
}

#[tokio::test]
async fn a_key_that_is_made_here_is_one_for_ssh_keygen() {
    let make = json!({ "make": true, "hosts": [HOST] });
    let (one, other) = (read(make.clone()).await.unwrap(), read(make).await.unwrap());
    let file = one.file();
    let meta_of_one = meta(one);
    assert_eq!(meta_of_one["public_key"], public_of(&file));
    let line = meta_of_one["public_key"].as_str().unwrap();
    assert_eq!(meta_of_one["fingerprint"], fingerprint_of(line));
    assert_eq!(meta_of_one["type"], "ed25519");
    assert_eq!(meta_of_one["made_here"], true);
    assert_ne!(meta(other)["public_key"], meta_of_one["public_key"]);
}

#[tokio::test]
async fn a_passphrase_unlocks_it_and_is_not_needed_any_more() {
    for cipher in [
        "aes256-ctr",
        "aes128-cbc",
        "aes256-gcm@openssh.com",
        "chacha20-poly1305@openssh.com",
    ] {
        let arguments = ["-t", "ed25519", "-Z", cipher];
        let made = keygen(&arguments, "correct hörse");
        let key = read(with_passphrase(&made.private, "correct hörse")).await;
        let file = key.unwrap().file();
        // "public_of" gives no passphrase.
        assert_eq!(public_of(&file), made.public, "{cipher}");

        let locked = "this key has a passphrase: enter it too";
        assert_eq!(file_refused(&made.private).await, locked);
        assert_eq!(refused(with_passphrase(&made.private, "")).await, locked);
        for wrong in ["correct horse", "correct hörse "] {
            let why = refused(with_passphrase(&made.private, wrong)).await;
            let expected = "the passphrase does not fit, or the file is damaged";
            assert_eq!(why, expected, "{cipher}");
        }
    }
    // One that is given for nothing does no harm: browsers fill it in.
    let open = ed25519();
    assert!(read(with_passphrase(&open.private, "x")).await.is_ok());
    let old = keygen(&["-t", "ed25519", "-Z", "3des-cbc"], "correct");
    let why = refused(with_passphrase(&old.private, "correct")).await;
    assert!(why.contains("ssh-keygen -p -f COPY"), "{why}");
}

#[tokio::test]
async fn a_key_that_takes_too_long_to_unlock_is_refused_before_it_is_tried() {
    let key = with_seed(&[7; 32], "");
    let locked = |rounds: u32| {
        let salt = b"0123456789abcdef".to_vec();
        let kdf = Kdf::Bcrypt { salt, rounds };
        file(&key.encrypt_with(Cipher::Aes256Ctr, kdf, 7, "pass").unwrap())
    };
    let good = read(with_passphrase(&locked(MOST_ROUNDS), "pass")).await;
    assert!(good.is_ok());
    // A million would take hours. "encrypt_with" would, too, so they are written into a file.
    let few = locked(1);
    for rounds in [MOST_ROUNDS + 1, 1 << 20] {
        let mut bytes = bytes_of(&few);
        let salt = bytes
            .windows(16)
            .position(|part| part == b"0123456789abcdef");
        let after = salt.unwrap() + 16;
        bytes[after..after + 4].copy_from_slice(&rounds.to_be_bytes());
        let given = with_passphrase(&armored(&bytes), "pass");
        let why = tokio::time::timeout(Duration::from_secs(10), refused(given)).await;
        let why = why.unwrap();
        assert!(
            why.starts_with("unlocking this key takes too long"),
            "{why}"
        );
        assert!(why.contains("ssh-keygen -p -a 100 -f COPY"), "{why}");
    }
}

#[tokio::test]
async fn what_is_no_private_key_of_openssh_is_refused_with_the_way_out() {
    let made = ed25519();
    let public = "this is a public key: the private one is needed";
    let certificate = format!(
        "ssh-ed25519-cert-v01@openssh.com {}",
        made.public.split(' ').nth(1).unwrap()
    );
    let of_ssh2 = asked(&["-e", "-m", "RFC4716"], &made.public);
    let as_pem = asked(&["-e", "-m", "PKCS8"], &keygen(&["-t", "ecdsa"], "").public);
    let with_options = format!("from=\"192.0.2.1\" {} ann", made.public);
    for text in [&made.public, &certificate, &of_ssh2, &as_pem, &with_options] {
        let why = file_refused(text).await;
        assert!(why.starts_with(public), "{text}: {why}");
    }
    let old = "this key is in an older format";
    for arguments in [
        ["-m", "PEM", "-t", "rsa"],
        ["-m", "PEM", "-t", "ecdsa"],
        ["-m", "PKCS8", "-t", "ecdsa"],
    ] {
        for passphrase in ["", "correct"] {
            let file = keygen(&arguments, passphrase).private;
            assert!(!file.contains("OPENSSH"));
            let why = file_refused(&file).await;
            assert!(why.starts_with(old), "{arguments:?}: {why}");
            assert!(why.contains("ssh-keygen -p -f COPY"), "{why}");
        }
    }
    let putty = "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\nComment: x\n";
    assert!(file_refused(putty).await.contains("PuTTYgen"));
    for text in ["work", "PRIVATE KEY", "-----BEGIN", "{}", "--"] {
        let why = file_refused(text).await;
        assert!(
            why.starts_with("this is no private key of OpenSSH"),
            "{why}"
        );
    }
    for text in ["", " \r\n\t"] {
        assert_eq!(file_refused(text).await, "private_key must not be empty");
    }
}

#[tokio::test]
async fn types_that_are_not_supported_are_refused() {
    // Those of a DSA key, but small.
    let numbers = [7, 5, 3, 4].map(|number| field(&[number])).concat();
    let of_device = [field(&[9; 32]), field(b"ssh:")].concat();
    let handle = [&of_device[..], &[1], &field(b"handle"), &field(b"")].concat();
    let other = "keys of this type are not supported";
    let device = "this is the file of a security key";
    for (kind, public, private, begins) in [
        (
            "ssh-dss",
            &numbers,
            [&numbers[..], &field(&[2])].concat(),
            other,
        ),
        ("ssh-xmss@openssh.com", &numbers, numbers.clone(), DAMAGED),
        ("sk-ssh-ed25519@openssh.com", &of_device, handle, device),
    ] {
        let why = file_refused(&file_of(kind, public, &private)).await;
        assert!(why.starts_with(begins), "{kind}: {why}");
    }
    let short = keygen(&["-t", "rsa", "-b", "1024"], "");
    let why = file_refused(&short.private).await;
    assert_eq!(
        why,
        "this RSA key is too short: it needs at least 2048 bits"
    );
}

const DAMAGED: &str = "this private key cannot be read";

/// The page shows the public half as that of this key, and it is entered elsewhere.
#[tokio::test]
async fn halves_that_do_not_belong_together_are_refused() {
    let read_by_crate = |arguments: &[&str]| {
        let made = keygen(arguments, "");
        PrivateKey::from_openssh(made.private).unwrap()
    };
    let refuses = async |key: KeypairData| {
        let why = file_refused(&file(&PrivateKey::new(key, "").unwrap())).await;
        assert!(why.starts_with(DAMAGED), "{why}");
    };
    use EcdsaKeypair::{NistP256, NistP384, NistP521};
    for bits in ["256", "384", "521"] {
        let [one, other] = [(); 2].map(|()| {
            let key = read_by_crate(&["-t", "ecdsa", "-b", bits]);
            key.key_data().ecdsa().unwrap().clone()
        });
        let mixed = match (one, other) {
            (NistP256 { public, .. }, NistP256 { private, .. }) => NistP256 { public, private },
            (NistP384 { public, .. }, NistP384 { private, .. }) => NistP384 { public, private },
            (NistP521 { public, .. }, NistP521 { private, .. }) => NistP521 { public, private },
            _ => unreachable!(),
        };
        refuses(mixed.into()).await;
    }
    let [one, other] = [(); 2].map(|()| {
        let key = read_by_crate(&["-t", "rsa", "-b", "2048"]);
        key.key_data().rsa().unwrap().clone()
    });
    let (public, private) = (one.public().clone(), one.private());
    let mixed = RsaKeypair::new(public.clone(), other.private().clone()).unwrap();
    refuses(mixed.into()).await;
    let [d, iqmp, p, q] = [private.d(), private.iqmp(), private.p(), private.q()];
    let of_other = other.private();
    for (d, iqmp) in [(of_other.d(), iqmp), (d, of_other.iqmp())] {
        let numbers = [d, iqmp, p, q].map(|number| number.clone());
        let [d, iqmp, p, q] = numbers;
        let private = ssh_key::private::RsaPrivateKey::new(d, iqmp, p, q).unwrap();
        refuses(RsaKeypair::new(public.clone(), private).unwrap().into()).await;
    }
    // Of Ed25519 the file has the public half three times. This changes the last.
    let mut bytes = bytes_of(&file(&with_seed(&[7; 32], "")));
    let seed = bytes.windows(32).position(|part| part == [7; 32]).unwrap();
    bytes[seed + 40] ^= 1;
    assert!(file_refused(&armored(&bytes)).await.starts_with(DAMAGED));
}

/// `ssh-keygen` makes none like this, and says of one that it is damaged.
#[tokio::test]
async fn an_ecdsa_key_that_ssh_cannot_read_is_refused() {
    use EcdsaKeypair::{NistP256, NistP384, NistP521};
    for bits in ["256", "384", "521"] {
        let made = keygen(&["-t", "ecdsa", "-b", bits], "");
        let key = PrivateKey::from_openssh(&made.private).unwrap();
        let pair = key.key_data().ecdsa().unwrap();
        // 4, both halves of the point; or 2 or 3, and the first half.
        let point = pair.public_key_bytes();
        let half = 1 + point.len() / 2;
        let short = [&[2 + (point.last().unwrap() & 1)], &point[1..half]].concat();
        let short = EcdsaPublicKey::from_sec1_bytes(&short).unwrap();
        let short = match (pair.clone(), short) {
            (NistP256 { private, .. }, EcdsaPublicKey::NistP256(public)) => {
                NistP256 { public, private }
            }
            (NistP384 { private, .. }, EcdsaPublicKey::NistP384(public)) => {
                NistP384 { public, private }
            }
            (NistP521 { private, .. }, EcdsaPublicKey::NistP521(public)) => {
                NistP521 { public, private }
            }
            _ => unreachable!(),
        };
        let short = PrivateKey::new(short.into(), "").unwrap();
        let why = file_refused(&file(&short)).await;
        assert!(
            why.starts_with("this ECDSA key has its public half in a short form"),
            "{why}"
        );
        let whole = read(given(&made.private, &[HOST])).await.unwrap();
        assert_eq!(public_of(&whole.file()), made.public);
    }
}

#[tokio::test]
async fn a_file_that_is_damaged_anywhere_is_refused_and_never_a_failure() {
    let bytes = bytes_of(&file(&with_seed(&[7; 32], "")));
    for end in 0..bytes.len() {
        let why = file_refused(&armored(&bytes[..end])).await;
        assert!(why.starts_with(DAMAGED), "{end}: {why}");
    }
    let more = [&bytes[..], &[0]].concat();
    assert!(file_refused(&armored(&more)).await.starts_with(DAMAGED));
    for place in 0..bytes.len() {
        for change in [0x01, 0x80, 0xff] {
            let mut bytes = bytes.clone();
            bytes[place] ^= change;
            // Some bytes mean nothing, such as those of the checksum if both are the same.
            if let Err(error) = read(given(&armored(&bytes), &[HOST])).await {
                assert!(matches!(error, ApiError::Invalid(_)), "{place}: {error:?}");
            }
        }
    }
    let whole = ed25519().private;
    let without_end = whole.replace("-----END", "");
    let signs = whole.replacen("b3BlbnNza", "b3Bl*nNza", 1);
    let header = whole.replacen('\n', "\nProc-Type: 4,ENCRYPTED\n\n", 1);
    for text in [without_end, signs, header, format!("{whole}{whole}")] {
        assert!(file_refused(&text).await.starts_with(DAMAGED), "{text}");
    }
}

#[tokio::test]
async fn line_breaks_and_spaces_of_a_pasted_file_do_not_matter() {
    let made = ed25519();
    let in_one_line = {
        let lines: Vec<_> = made.private.lines().collect();
        let (first, last) = (lines[0], lines[lines.len() - 1]);
        format!("{first}{}{last}", lines[1..lines.len() - 1].concat())
    };
    for text in [
        made.private.replace('\n', "\r\n"),
        made.private.trim_end().to_owned(),
        format!("\n  {}  \n\n", made.private.replace('\n', "\n  ")),
        in_one_line,
    ] {
        let key = read(given(&text, &[HOST])).await.unwrap();
        assert_eq!(meta(key)["public_key"], made.public);
    }
}

#[tokio::test]
async fn what_is_too_long_is_refused() {
    let made = ed25519();
    let longest = format!(
        "{}{}",
        made.private,
        " ".repeat(16 * 1024 - made.private.len())
    );
    assert!(read(given(&longest, &[HOST])).await.is_ok());
    let why = file_refused(&format!("{longest} ")).await;
    assert_eq!(why, "private_key must be at most 16 KiB");
    let passphrase = "x".repeat(1025);
    let why = refused(with_passphrase(&made.private, &passphrase)).await;
    assert_eq!(why, "passphrase must be at most 1 KiB");
}

#[tokio::test]
async fn it_is_said_which_key_is_wanted() {
    let made = ed25519();
    let both = json!({ "private_key": made.private, "make": true, "hosts": [HOST] });
    let why = refused(both).await;
    assert_eq!(why, "give a private_key or let one be made, not both");
    let why = refused(json!({ "hosts": [HOST] })).await;
    assert!(why.starts_with("an SSH key needs its private_key"), "{why}");
}

#[tokio::test]
async fn hosts_have_only_signs_that_mean_nothing_in_a_configuration() {
    let make = |hosts: &[&str]| json!({ "make": true, "hosts": hosts });
    let label = "a".repeat(63);
    for good in [
        HOST,
        "box",
        "my_box",
        "GitHub.com",
        "192.0.2.7",
        "2001:db8::1",
        "::ffff:192.0.2.7",
        "*.example.com",
        &label,
    ] {
        let key = read(make(&[good])).await.unwrap();
        assert_eq!(key.hosts().names(), [good]);
    }
    let too_long = ["a"; 128].join(".");
    let long_label = "a".repeat(64);
    for bad in [
        "",
        " ",
        "*",
        "?",
        "*.",
        "*.*.example.com",
        "git.*.com",
        "*example.com",
        "!git.example.com",
        "-oProxyCommand=x",
        "-v",
        "a-.example.com",
        ".example.com",
        "git.example.com.",
        "git.example.com:22",
        "ann@git.example.com",
        "[2001:db8::1]",
        "fe80::1%eth0",
        "%h",
        "$HOME",
        "~",
        "a b",
        "a\tb",
        "a,b",
        "a\"b",
        "a'b",
        "a\\b",
        "a#b",
        "a=b",
        "a/b",
        "a|b",
        "git.example.com ",
        "git.example.com\n",
        "git.example.com\nProxyCommand x",
        "git.example.com\r",
        "git.example.com\u{b}",
        "git.example.com\u{2028}x",
        "git.example.com\0",
        "gít.example.com",
        &too_long,
        &long_label,
    ] {
        let why = refused(make(&[HOST, bad])).await;
        assert!(
            why.starts_with("number 2 of the hosts is none"),
            "{bad:?}: {why}"
        );
    }
    let names: Vec<String> = (0..=MOST_HOSTS).map(|n| format!("h{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(read(make(&names[1..])).await.is_ok());
    for wrong in [&names[..], &[]] {
        let why = refused(make(wrong)).await;
        assert_eq!(why, "an SSH key needs at least one host and can have 20");
    }
    // One that is there twice counts once. Capitals make another: "ssh" compares them.
    let key = read(make(&[HOST, "box", HOST, "Box"])).await.unwrap();
    assert_eq!(key.hosts().names(), [HOST, "box", "Box"]);
}

#[tokio::test]
async fn host_keys_are_written_anew_and_name_only_hosts_of_the_key() {
    let hosts = [
        "Git.example.com",
        "192.0.2.7",
        "2001:db8::1",
        "*.lan.example.com",
    ];
    let with = |lines: &str| json!({ "make": true, "hosts": hosts, "host_keys": lines });
    let [one, other] = [(); 2].map(|()| ed25519().public);
    let rsa = keygen(&["-t", "rsa", "-b", "2048"], "").public;
    let text = format!(
        "# git.example.com:22 SSH-2.0-OpenSSH\r\n\r\n  git.EXAMPLE.com,192.0.2.7\t{one}  root@git \
         and more\r\n[git.example.com]:2222,[2001:db8::1]:22 {other}\n\
         a.lan.example.com,*.b.lan.example.com,2001:db8::1 {rsa}\n\
         git.example.com,192.0.2.7 {one}\n"
    );
    let key = read(with(&text)).await.unwrap();
    let expected = [
        format!("git.example.com,192.0.2.7 {one}"),
        format!("[git.example.com]:2222,[2001:db8::1]:22 {other}"),
        format!("a.lan.example.com,*.b.lan.example.com,2001:db8::1 {rsa}"),
    ];
    assert_eq!(key.hosts().keys(), expected);
    // Each line is one that "ssh-keygen" finds.
    let lines = key.hosts().keys().join("\n");
    for name in [
        "git.example.com",
        "[git.example.com]:2222",
        "x.b.lan.example.com",
    ] {
        let found = asked(&["-F", name], &lines);
        assert!(found.contains(&format!("Host {name} found")), "{found}");
    }

    let line_of = |kind: &str, fields: &[u8]| {
        let blob = [&field(kind.as_bytes())[..], fields].concat();
        format!("{kind} {}", STANDARD.encode(blob))
    };
    let dsa = line_of("ssh-dss", &[7, 5, 3, 4].map(|n| field(&[n])).concat());
    let of_device = [field(&[9; 32]), field(b"ssh:")].concat();
    let of_device = line_of("sk-ssh-ed25519@openssh.com", &of_device);
    let no_host = "names something that is no host of this key";
    let no_line = "is none as in a known_hosts file";
    let no_key = "has no public key of a host";
    let type_and_key = one.split_once(' ').unwrap();
    for (line, why) in [
        (format!("github.com {one}"), no_host),
        (format!("git.example.com,github.com {one}"), no_host),
        (format!("* {one}"), no_host),
        (format!("*.example.com {one}"), no_host),
        (format!("lan.example.com {one}"), no_host),
        (format!("evil-lan.example.com {one}"), no_host),
        (format!("!git.example.com {one}"), no_host),
        (format!("git.example.com, {one}"), no_host),
        (format!("[git.example.com]:0 {one}"), no_host),
        (format!("[git.example.com]:+1 {one}"), no_host),
        (format!("[git.example.com]:22x {one}"), no_host),
        (format!("[git.example.com] {one}"), no_host),
        (format!("git.example.com:22 {one}"), no_host),
        (format!("!a.lan.example.com {one}"), no_host),
        (format!("*.*.lan.example.com {one}"), no_host),
        (format!("git.example.com {dsa}"), no_key),
        (format!("git.example.com {of_device}"), no_key),
        (format!("|1|c2FsdA==|aGFzaA== {one}"), "has hidden names"),
        (
            format!("@cert-authority git.example.com {one}"),
            "begins with @",
        ),
        (format!("@revoked git.example.com {one}"), "begins with @"),
        ("git.example.com".into(), no_line),
        (format!("git.example.com {}", type_and_key.1), no_line),
        (
            format!("git.example.com ssh-rsa {}", type_and_key.1),
            no_key,
        ),
        ("git.example.com ssh-ed25519 AAAA".into(), no_key),
        ("git.example.com ProxyCommand x".into(), no_key),
        (format!("{one}\u{2028}x"), no_host),
    ] {
        let said = refused(with(&format!("# one\n{line}"))).await;
        let expected = format!("line 2 of the host keys {why}");
        assert!(said.starts_with(&expected), "{line:?}: {said}");
    }
    // At most 4 KiB, of what is left of them, and 16 KiB before.
    let many = |count: usize| -> String {
        let line = |port| format!("[git.example.com]:{} {rsa}\n", 1000 + port);
        (0..count).map(line).collect()
    };
    let fits = 4096 / (rsa.len() + "[git.example.com]:1000 \n".len());
    let key = read(with(&many(fits))).await.unwrap();
    assert_eq!(key.hosts().keys().len(), fits);
    for text in [many(fits + 1), "#\n".repeat(8193)] {
        let said = refused(with(&text)).await;
        assert_eq!(said, "the host keys must be at most 4 KiB");
    }
}

/// Whoever manages a shared key could else say by which keys these are known.
#[tokio::test]
async fn nobody_says_the_keys_of_hosts_that_everybody_knows() {
    let hosts = [
        "GitHub.com",
        "*.com",
        "*.org",
        "*.bitbucket.org",
        "gitlab.com",
        "ssh.github.com",
        "altssh.gitlab.com",
        "*.hub.com",
    ];
    let key = ed25519().public;
    let with = |names: &str| {
        let line = format!("{names} {key}");
        json!({ "make": true, "hosts": hosts, "host_keys": line })
    };
    for names in [
        "github.com",
        "GITHUB.com",
        "[github.com]:443",
        "gitlab.com",
        "bitbucket.org",
        "ssh.bitbucket.org",
        "*.bitbucket.org",
        "*.com",
        "[*.com]:443",
        "*.org",
        // Where they are reached on port 443.
        "ssh.github.com",
        "[SSH.github.com]:443",
        "[altssh.gitlab.com]:443",
        "altssh.bitbucket.org",
        "*.github.com",
        "[*.gitlab.com]:443",
        "a.bitbucket.org",
        "*.b.github.com",
        "xgithub.com,ssh.github.com",
    ] {
        let why = refused(with(names)).await;
        let expected = "line 1 of the host keys is for github.com, gitlab.com or bitbucket.org";
        assert!(why.starts_with(expected), "{names}: {why}");
    }
    for names in [
        "*.example.com",
        "xgithub.com",
        "github.com.example.com",
        "*.hub.com",
    ] {
        read(with(names)).await.unwrap();
    }
}

/// The place is given back once the key is read, also if nobody waits for it any more.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_has_a_key_read_has_the_place_until_it_is_done() {
    let room = Arc::new(Reading::with_wait(Duration::from_millis(1)));
    let ann = Uuid::new_v4();
    let key = with_seed(&[7; 32], "");
    let (salt, rounds) = (vec![1; 16], MOST_ROUNDS);
    let locked = key.encrypt_with(Cipher::Aes256Ctr, Kdf::Bcrypt { salt, rounds }, 7, "pass");
    let given = with_passphrase(&file(&locked.unwrap()), "pass");
    let given: Given = serde_json::from_value(given).unwrap();
    let reads = tokio::spawn({
        let room = room.clone();
        async move { given.read(&room, ann).await.is_ok() }
    });
    // It takes far longer than these few looks.
    let mut looks = 0;
    while looks < 5 && !reads.is_finished() {
        looks += u32::from(room.place(ann).await.is_err());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(looks, 5);
    assert!(reads.await.unwrap());
    assert!(room.place(ann).await.is_ok());
}

#[tokio::test]
async fn one_person_has_one_key_read_at_a_time_and_all_together_two() {
    let room = Reading::default();
    let key = with_seed(&[7; 32], "");
    let locked = {
        let salt = vec![1; 16];
        let kdf = Kdf::Bcrypt { salt, rounds: 60 };
        file(&key.encrypt_with(Cipher::Aes256Ctr, kdf, 7, "pass").unwrap())
    };
    // More than there is room for are not refused, as long as it goes on.
    let read = |whose: Uuid| {
        let given = serde_json::from_value::<Given>(with_passphrase(&locked, "pass")).unwrap();
        given.read(&room, whose)
    };
    let ann = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let read = tokio::join!(read(ann), read(ann), read(bob), read(Uuid::new_v4()));
    assert!(read.0.is_ok() && read.1.is_ok() && read.2.is_ok() && read.3.is_ok());
}

struct World {
    setup: Setup,
    ann: Client,
    root: Client,
    lea: Client,
    team: Value,
}

impl World {
    async fn new() -> World {
        let setup = Setup::new().await;
        let pool = &setup.pool;
        let root = add_user(pool, "root", true, &[]).await;
        let lea = add_user(pool, "lea", false, &["leads"]).await;
        let (root, lea) = (setup.client(root).await, setup.client(lea).await);
        sqlx::query("UPDATE users SET groups = '{dev}' WHERE id = $1")
            .bind(setup.ann)
            .execute(pool)
            .await
            .unwrap();
        let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" });
        let team = root.send(Method::POST, "/api/teams", Some(team)).await;
        World {
            ann: setup.ann().await,
            team: team.json()["id"].clone(),
            setup,
            root,
            lea,
        }
    }

    fn own(name: &str, ssh_key: Value) -> Value {
        json!({ "scope": "user", "name": name, "ssh_key": ssh_key })
    }

    fn of_team(&self, name: &str, ssh_key: Value) -> Value {
        json!({ "scope": "team", "team_id": self.team, "name": name, "ssh_key": ssh_key })
    }

    async fn post(&self, by: &Client, body: Value) -> Reply {
        by.send(Method::POST, "/api/secrets", Some(body)).await
    }

    async fn add(&self, by: &Client, body: Value) -> Value {
        let reply = self.post(by, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        reply.json()
    }

    async fn put(&self, by: &Client, secret: &Value, body: Value) -> Reply {
        let path = format!("/api/secrets/{}", secret["id"].as_str().unwrap());
        by.send(Method::PUT, &path, Some(body)).await
    }

    async fn listed(&self, by: &Client, secret: &Value) -> Value {
        let list = by.get("/api/secrets").await.json();
        let mut found = list.as_array().unwrap().iter();
        let found = found.find(|item| item["id"] == secret["id"]);
        found.unwrap().clone()
    }

    async fn stored(&self, secret: &Value) -> SshKey {
        let id = serde_json::from_value(secret["id"].clone()).unwrap();
        match self.setup.state.secrets.get(id).await.unwrap() {
            SecretValue::SshKey(key) => *key,
            other => panic!("{other:?}"),
        }
    }

    fn of_system(&self) -> String {
        format!("/api/systems/{}/secrets", self.setup.system.0)
    }

    /// Having looked at those that were not chosen before.
    async fn choose(&self, secrets: &[Value]) -> Reply {
        let there = self.ann.get(&self.of_system()).await.json();
        let there = there["secrets"].as_array().unwrap();
        let mut seen = Map::new();
        for secret in secrets {
            let is_it = |one: &&Value| one["id"] == secret["id"] && one["chosen"] == true;
            if !there.iter().any(|one| is_it(&one)) {
                let version = self.listed(&self.ann, secret).await["version"].clone();
                seen.insert(secret["id"].as_str().unwrap().into(), version);
            }
        }
        self.choose_seen(secrets, seen.into()).await
    }

    async fn choose_seen(&self, secrets: &[Value], seen: Value) -> Reply {
        let ids: Vec<_> = secrets.iter().map(|secret| &secret["id"]).collect();
        let version = version(&self.ann, &self.of_system()).await;
        let body = json!({ "secret_ids": ids, "seen": seen, "version": version });
        let path = self.of_system();
        self.ann.send(Method::PUT, &path, Some(body)).await
    }
}

fn made(hosts: &[&str]) -> Value {
    json!({ "make": true, "hosts": hosts })
}

fn error(reply: &Reply) -> String {
    reply.json()["error"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_kept_and_read_back_and_its_public_half_is_shown() {
    let world = World::new().await;
    let host_key = ed25519().public;
    let file = keygen(&["-t", "ed25519", "-a", "1"], "correct");
    let mut ssh_key = with_passphrase(&file.private, "correct");
    ssh_key["host_keys"] = format!("{HOST} {host_key} root@git").into();
    let added = world.add(&world.ann, World::own("work", ssh_key)).await;
    let meta = json!({
        "type": "ed25519", "bits": 256, "public_key": file.public,
        "fingerprint": fingerprint_of(&file.public), "hosts": [HOST],
        "host_keys": [format!("{HOST} {host_key}")], "made_here": false,
    });
    assert_eq!((&added["kind"], &added["meta"]), (&json!("ssh_key"), &meta));
    let listed = world.listed(&world.ann, &added).await;
    assert_eq!(listed["meta"], meta);
    assert_eq!(listed.get("value"), None);
    let stored = world.stored(&added).await;
    assert_eq!(public_of(&stored.file()), file.public);
    assert_eq!(stored.hosts().keys(), [format!("{HOST} {host_key}")]);

    // Nobody else knows of it.
    let list = world.root.get("/api/secrets").await.json();
    assert_eq!(list, json!([]));
    world.setup.finish().await;
}

/// It has not been checked there, and could be locked.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_never_a_value_of_a_request() {
    let world = World::new().await;
    let sealed = json!({ "ssh_key": {
        "key": "x", "hosts": ["a\nb"], "host_keys": [], "made_here": true,
    } });
    let of_request = json!({ "ssh_key": made(&[HOST]) });
    for value in [sealed, of_request] {
        let body = json!({ "scope": "user", "name": "a", "value": value });
        let reply = world.post(&world.ann, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    }
    let env = json!({ "env": { "variable": "A", "value": "b" } });
    let both = json!({ "scope": "user", "name": "a", "value": env, "ssh_key": made(&[HOST]) });
    let neither = json!({ "scope": "user", "name": "a" });
    for body in [both, neither] {
        let reply = world.post(&world.ann, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(error(&reply), "a secret has either a value or an ssh_key");
    }
    let mut visible = World::own("a", made(&[HOST]));
    visible["visible"] = true.into();
    let reply = world.post(&world.ann, visible).await;
    assert_eq!(error(&reply), "only the value of a variable can be visible");
    // Neither of the two becomes the other.
    let key = world
        .add(&world.ann, World::own("key", made(&[HOST])))
        .await;
    let variable = json!({ "scope": "user", "name": "env", "value": env });
    let variable = world.add(&world.ann, variable).await;
    for (secret, body) in [
        (&key, json!({ "name": "key", "value": env })),
        (
            &variable,
            json!({ "name": "env", "ssh_key": made(&[HOST]) }),
        ),
    ] {
        let reply = world.put(&world.ann, secret, body).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert_eq!(error(&reply), "a secret's kind cannot change");
    }
    let both = json!({ "name": "env", "value": env, "ssh_key": made(&[HOST]) });
    for secret in [&key, &variable] {
        let reply = world.put(&world.ann, secret, both.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(error(&reply), "a secret has either a value or an ssh_key");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hosts_change_without_the_key_and_the_key_without_its_hosts() {
    let world = World::new().await;
    let host_key = ed25519().public;
    let mut ssh_key = made(&[HOST, "box"]);
    ssh_key["host_keys"] = format!("{HOST} {host_key}").into();
    let secret = world.add(&world.ann, World::own("work", ssh_key)).await;
    let file = world.stored(&secret).await.file();
    let change = async |ssh_key: Value| {
        let body = json!({ "name": "work", "ssh_key": ssh_key });
        world.put(&world.ann, &secret, body).await
    };
    let now = async || {
        let listed = world.listed(&world.ann, &secret).await;
        let stored = world.stored(&secret).await;
        // What is shown is what is sealed.
        let is_same = *stored.file() == *file;
        assert_eq!(meta(stored), listed["meta"]);
        (listed["meta"].clone(), listed["version"].clone(), is_same)
    };

    let reply = change(json!({ "hosts": [HOST, "other"] })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let (meta, version, is_same) = now().await;
    assert!(is_same);
    assert_eq!(meta["hosts"], json!([HOST, "other"]));
    assert_eq!(meta["host_keys"], json!([format!("{HOST} {host_key}")]));
    assert_eq!((&meta["made_here"], version), (&json!(true), json!("2")));
    // The same again is no change.
    let same = change(json!({ "hosts": [HOST, "other"] })).await;
    assert_eq!(same.status, StatusCode::NO_CONTENT);
    assert_eq!(now().await.1, "2");
    // A host whose key is there cannot go alone.
    let reply = change(json!({ "hosts": ["other"] })).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(error(&reply).starts_with("line 1 of the host keys names something"));
    let reply = change(json!({ "hosts": ["other"], "host_keys": "" })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let (meta, _, is_same) = now().await;
    assert!(is_same);
    assert_eq!(
        (&meta["hosts"], &meta["host_keys"]),
        (&json!(["other"]), &json!([]))
    );

    let new = ed25519();
    let reply = change(json!({ "private_key": new.private })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let (meta, version, is_same) = now().await;
    assert!(!is_same);
    assert_eq!(meta["public_key"], new.public);
    assert_eq!((&meta["hosts"], version), (&json!(["other"]), json!("4")));
    assert_eq!(meta["made_here"], false);
    // The name alone, and an older state.
    let body = json!({ "name": "home", "version": "4" });
    let reply = world.put(&world.ann, &secret, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let body = json!({ "name": "home", "version": "4", "ssh_key": made(&[HOST]) });
    let reply = world.put(&world.ann, &secret, body).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let public = world.listed(&world.ann, &secret).await["meta"]["public_key"].clone();
    assert_eq!(public, new.public);

    // One that cannot be opened any more can be replaced as a whole.
    sqlx::query("UPDATE secrets SET sealed = '\\x01'")
        .execute(&world.setup.pool)
        .await
        .unwrap();
    for part in [json!({ "hosts": [HOST] }), json!({ "make": true })] {
        let reply = change(part).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(error(&reply).starts_with("the key that is there cannot be read"));
    }
    let whole = json!({ "make": true, "hosts": [HOST], "host_keys": "" });
    assert_eq!(change(whole).await.status, StatusCode::NO_CONTENT);
    assert_eq!(now().await.0["hosts"], json!([HOST]));
    world.setup.finish().await;
}

/// As for variables: nothing is written for it on its own.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_shared_as_variables_are() {
    let world = World::new().await;
    // A manager adds one, and a member uses it and cannot change it.
    let of_team = world
        .add(&world.lea, world.of_team("deploy", made(&[HOST])))
        .await;
    let seen = world.listed(&world.ann, &of_team).await;
    assert_eq!(
        (&seen["can_use"], &seen["can_manage"]),
        (&json!(true), &json!(false))
    );
    let seen = world.listed(&world.lea, &of_team).await;
    assert_eq!(
        (&seen["can_use"], &seen["can_manage"]),
        (&json!(false), &json!(true))
    );
    let change = json!({ "name": "deploy", "ssh_key": { "hosts": ["other"] } });
    let reply = world.put(&world.ann, &of_team, change.clone()).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let reply = world
        .post(&world.ann, world.of_team("mine", made(&[HOST])))
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let global = |name: &str| json!({ "scope": "global", "name": name, "ssh_key": made(&[HOST]) });
    let reply = world.post(&world.lea, global("all")).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let of_all = world.add(&world.root, global("all")).await;
    assert_eq!(
        world.choose(&[of_team.clone(), of_all]).await.status,
        StatusCode::NO_CONTENT
    );

    // What a required one is for is an admin's decision, and the key is the manager's.
    let require = json!({ "name": "deploy", "required": true });
    let reply = world.put(&world.root, &of_team, require).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let line = format!("{HOST} {}", ed25519().public);
    let host_keys = json!({ "name": "deploy", "ssh_key": { "host_keys": line } });
    for change in [change.clone(), host_keys] {
        let reply = world.put(&world.lea, &of_team, change).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
    }
    let new = json!({ "name": "deploy", "ssh_key": { "make": true } });
    assert_eq!(
        world.put(&world.lea, &of_team, new).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        world.put(&world.root, &of_team, change).await.status,
        StatusCode::NO_CONTENT
    );

    // Who has left the team does not see it any more.
    let leave = "UPDATE users SET groups = '{}' WHERE id = $1";
    let leave = sqlx::query(leave).bind(world.setup.ann);
    leave.execute(&world.setup.pool).await.unwrap();
    let list = world.ann.get("/api/secrets").await;
    assert!(!list.text().contains("deploy"), "{}", list.text());
    let root = sqlx::query_scalar("SELECT id FROM users WHERE is_admin");
    let root = root.fetch_one(&world.setup.pool).await.unwrap();
    // An API token adds shared ones as it does variables.
    let (router, pool) = (&world.setup.router, &world.setup.pool);
    let program = Client::program(router, pool, root, &[("secrets", true)]);
    let (_, program) = program.await;
    let reply = world.post(&program, global("by a program")).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    let reply = world.post(&program, World::own("own", made(&[HOST]))).await;
    assert_ne!(reply.status, StatusCode::CREATED);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_key_for_more_servers_has_to_be_chosen_again() {
    let world = World::new().await;
    let line = |host: &str| format!("{host} {}", ed25519().public);
    let (first, second) = (line(HOST), line(HOST));
    let mut ssh_key = made(&[HOST, "*.lan"]);
    ssh_key["host_keys"] = first.clone().into();
    let deploy = world.of_team("deploy", ssh_key);
    let deploy = world.add(&world.lea, deploy).await;
    let own = world
        .add(&world.ann, World::own("own", made(&[HOST])))
        .await;
    let both = [deploy.clone(), own.clone()];
    assert_eq!(world.choose(&both).await.status, StatusCode::NO_CONTENT);
    let changed = async |by: &Client, secret: &Value, hosts: &[&str], keys: &str| {
        let ssh_key = json!({ "hosts": hosts, "host_keys": keys });
        let body = json!({ "name": secret["name"], "ssh_key": ssh_key });
        let reply = world.put(by, secret, body).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    let of_system = async |secret: &Value| {
        let shown = world.ann.get(&world.of_system()).await.json();
        let shown = shown["secrets"].as_array().unwrap().iter();
        let mut shown = shown.filter(|item| item["id"] == secret["id"]);
        shown.next().unwrap().clone()
    };
    let is_given = async || {
        let id: Uuid = serde_json::from_value(deploy["id"].clone()).unwrap();
        let (state, system) = (&world.setup.state, world.setup.system);
        let (ann, now) = (world.setup.ann, Utc::now());
        let choice = Choice::OfSystem;
        let given = for_terminal(state, ann, system, Kind::Bash, choice, None, now);
        let given = given.await.unwrap();
        let is_withheld = given.withheld.iter().any(|one| one.secret == id);
        // Her own is always there.
        assert_eq!(given.ssh_keys.len(), 2 - usize::from(is_withheld));
        !is_withheld
    };
    let servers = |hosts: &[&str], keys: &[&str]| json!({ "hosts": hosts, "host_keys": keys });
    let then = servers(&[HOST, "*.lan"], &[&first]);
    let shown = of_system(&deploy).await;
    assert_eq!(
        (&shown["servers"], &shown["chosen_for"]),
        (&then, &Value::Null)
    );
    assert_eq!(
        world.listed(&world.ann, &deploy).await["chosen_for"],
        json!([])
    );

    // Less is no question, nor is the same, or another key or name.
    changed(&world.lea, &deploy, &["a.lan"], "").await;
    assert!(is_given().await);
    changed(&world.lea, &deploy, &[HOST, "*.lan"], &first).await;
    assert!(is_given().await);
    let new = json!({ "name": "deploy", "ssh_key": { "make": true } });
    world.put(&world.lea, &deploy, new).await;
    assert!(is_given().await);

    for (hosts, keys) in [
        (&[HOST, "*.lan", "*.net"][..], &first),
        (&[HOST], &second),
        (&[HOST], &format!("{first}\n{second}")),
    ] {
        changed(&world.lea, &deploy, hosts, keys).await;
        assert!(!is_given().await, "{hosts:?} {keys}");
        let keys: Vec<_> = keys.lines().collect();
        let shown = of_system(&deploy).await;
        assert_eq!(
            shown["withheld"],
            "its servers were changed by whoever manages it: look at them and choose it again"
        );
        assert_eq!(shown["servers"], servers(hosts, &keys));
        assert_eq!(shown["chosen_for"], then);
        let listed = world.listed(&world.ann, &deploy).await;
        assert_eq!(listed["meta"]["hosts"], json!(hosts));
        let mut of_list = then.clone();
        of_list["systems"] = json!([world.setup.system.0]);
        assert_eq!(listed["chosen_for"], json!([of_list]));
        // Nor does whoever manages it learn who has chosen it.
        assert_eq!(
            world.listed(&world.lea, &deploy).await["chosen_for"],
            json!([])
        );
    }

    // Each sees only what they have chosen themselves.
    let of_lea = "WITH made AS (INSERT INTO systems (id, owner_id, name)
                      SELECT gen_random_uuid(), id, 'hers' FROM users
                      WHERE email = 'lea@example.com' RETURNING id)
                  INSERT INTO system_secrets SELECT id, $1, '{\"hosts\": [\"x\"]}' FROM made";
    let id: Uuid = serde_json::from_value(deploy["id"].clone()).unwrap();
    let of_lea = sqlx::query(of_lea).bind(id);
    let made = of_lea.execute(&world.setup.pool).await.unwrap();
    assert_eq!(made.rows_affected(), 1);
    for (who, hosts) in [
        (&world.ann, json!([HOST, "*.lan"])),
        (&world.lea, json!(["x"])),
    ] {
        let listed = world.listed(who, &deploy).await;
        assert_eq!(listed["chosen_for"].as_array().unwrap().len(), 1);
        assert_eq!(listed["chosen_for"][0]["hosts"], hosts);
    }

    // Whoever changes something else has not looked at it.
    assert_eq!(world.choose(&both).await.status, StatusCode::NO_CONTENT);
    assert!(!is_given().await);
    let seen = async |seen: Value| world.choose_seen(&both, seen).await;
    let id = deploy["id"].as_str().unwrap();
    let looked_at = of_system(&deploy).await["version"].clone();
    // It was changed once more after they looked.
    changed(&world.lea, &deploy, &[HOST, "*.net"], &second).await;
    let reply = seen(json!({ id: looked_at })).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(!is_given().await);
    let reply = seen(json!({ Uuid::new_v4().to_string(): "1" })).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    let looked_at = of_system(&deploy).await["version"].clone();
    let reply = seen(json!({ id: looked_at })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert!(is_given().await);
    assert_eq!(of_system(&deploy).await["chosen_for"], Value::Null);
    // To leave it out and choose it is to choose it for the first time.
    changed(&world.lea, &deploy, &[HOST, "*.org"], "").await;
    assert!(!is_given().await);
    assert_eq!(world.choose(&[]).await.status, StatusCode::NO_CONTENT);
    let reply = seen(json!({})).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    let there = world.ann.get(&world.of_system()).await.json();
    assert_eq!(there["secrets"], json!([]));
    assert_eq!(world.choose(&both).await.status, StatusCode::NO_CONTENT);
    assert!(is_given().await);

    // For one's own there is no question.
    changed(&world.ann, &own, &["*.org"], "").await;
    let shown = of_system(&own).await;
    assert_eq!(shown["withheld"], Value::Null);
    assert_eq!(
        world.listed(&world.ann, &own).await["chosen_for"],
        json!([])
    );

    // Nor for one that an admin requires, who alone can change it then. The log has both.
    let require = json!({ "name": "deploy", "required": true });
    let reply = world.put(&world.root, &deploy, require).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    changed(&world.root, &deploy, &["*.info"], "").await;
    assert!(is_given().await);
    let last = entries(&world.setup.pool).await.pop().unwrap();
    assert_eq!(last.detail["old"]["meta"]["hosts"], json!([HOST, "*.org"]));
    assert_eq!(last.detail["new"]["meta"]["hosts"], json!(["*.info"]));
    // It was chosen for others, once nobody requires it.
    let free = json!({ "name": "deploy", "required": false });
    world.put(&world.root, &deploy, free).await;
    assert!(!is_given().await);
    // And if nobody knows for which.
    changed(&world.root, &deploy, &[HOST], "").await;
    assert!(is_given().await);
    let forget = sqlx::query("UPDATE system_secrets SET chosen_for = NULL");
    forget.execute(&world.setup.pool).await.unwrap();
    assert!(!is_given().await);
    assert_eq!(of_system(&deploy).await["chosen_for"], servers(&[], &[]));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_chooses_a_shared_key_has_looked_at_its_servers() {
    let world = World::new().await;
    let of_team = world.of_team("deploy", made(&[HOST]));
    let of_team = world.add(&world.lea, of_team).await;
    let own = world
        .add(&world.ann, World::own("work", made(&[HOST])))
        .await;
    let both = [of_team.clone(), own.clone()];
    let id = of_team["id"].as_str().unwrap();
    let why = "\"deploy\" is an SSH key that others manage, and it was not said that you have \
               looked at its servers: open the page again, look at them and choose it there";

    let reply = world.choose_seen(&both, json!({})).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(error(&reply), why);
    let changed = json!({ "name": "deploy", "ssh_key": { "hosts": [HOST, "box"] } });
    world.put(&world.lea, &of_team, changed).await;
    let old = json!({ id: of_team["version"] });
    let reply = world.choose_seen(&both, old).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let now = world.listed(&world.ann, &of_team).await["version"].clone();
    let reply = world.choose_seen(&both, json!({ id: now })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // It is chosen now, so it can stay without another look, and one's own never needs one.
    for keys in [&both[..1], &both] {
        let reply = world.choose_seen(keys, json!({})).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    // The same for a new system, which comes before all that it needs besides.
    let path = "/api/systems";
    let create = async |seen: Value| {
        let size = sqlx::query_scalar::<_, Uuid>("SELECT id FROM sizes LIMIT 1");
        let size = size.fetch_optional(&world.setup.pool).await.unwrap();
        let body = json!({
            "name": "new", "size_id": size.unwrap_or_default(), "secret_ids": [id], "seen": seen,
        });
        world.ann.send(Method::POST, path, Some(body)).await
    };
    let reply = create(json!({})).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(error(&reply), why);
    let now = world.listed(&world.ann, &of_team).await["version"].clone();
    assert_ne!(error(&create(json!({ id: now })).await), why);

    // Who requires it has looked, and nobody has a choice.
    let require = json!({ "name": "deploy", "required": true });
    world.put(&world.root, &of_team, require).await;
    for keys in [&[][..], &both] {
        let reply = world.choose_seen(keys, json!({})).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entry_has_the_fingerprint_and_the_hosts_of_a_shared_key() {
    let world = World::new().await;
    let host_key = ed25519().public;
    let mut ssh_key = made(&[HOST]);
    ssh_key["host_keys"] = format!("{HOST} {host_key}").into();
    let shared = world
        .add(&world.lea, world.of_team("deploy", ssh_key))
        .await;
    let change = json!({ "name": "deploy", "ssh_key": { "hosts": [HOST, "box"] } });
    world.put(&world.lea, &shared, change).await;
    let own = world
        .add(&world.ann, World::own("work", made(&[HOST])))
        .await;
    let mut said: Vec<_> = entries(&world.setup.pool).await;
    said.retain(|entry| entry.action.ends_with("_secret"));
    let fingerprint = &shared["meta"]["fingerprint"];
    let of = |hosts: Value| {
        json!({
            "scope": "team", "team_id": world.team, "kind": "ssh_key", "name": "deploy",
            "required": false, "visible": false,
            "meta": {
                "type": "ed25519", "bits": 256, "fingerprint": fingerprint, "hosts": hosts,
                "host_keys": [format!("{HOST} {}", fingerprint_of(&host_key))],
                "made_here": true,
            },
        })
    };
    let details: Vec<_> = said.iter().map(|entry| entry.detail.clone()).collect();
    let changed = json!({
        "old": of(json!([HOST])), "new": of(json!([HOST, "box"])), "value_changed": false,
    });
    // Of one's own only the kind, as for all secrets: admins read this.
    let expected = [of(json!([HOST])), changed, json!({ "kind": "ssh_key" })];
    assert_eq!(details, expected);
    assert!(own["meta"]["fingerprint"].as_str().is_some());
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_has_at_most_twenty() {
    let world = World::new().await;
    // More are added than may be changed in a minute.
    let mut state = world.setup.state.clone();
    state.activity_limit = Arc::new(ActivityLimit::with_changes(1000));
    let ann = Client::signed_in(&router(state), &world.setup.pool, world.setup.ann).await;
    let add = async |number: usize, on_all: bool| {
        let mut body = World::own(&format!("key {number:02}"), made(&[HOST]));
        body["on_all_systems"] = on_all.into();
        world.post(&ann, body).await
    };
    let mut keys = Vec::new();
    for number in 0..21 {
        keys.push(add(number, false).await.json());
    }
    let reply = world.choose(&keys).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(error(&reply), "a system can have at most 20 SSH keys");
    let reply = world.choose(&keys[..20]).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    // One more that nobody asks about comes last.
    let required = json!({
        "scope": "global", "name": "a", "ssh_key": made(&[HOST]), "required": true,
    });
    let required = world.add(&world.root, required).await;
    let listed = world.ann.get(&world.of_system()).await.json();
    let listed = listed["secrets"].as_array().unwrap();
    assert_eq!(listed.len(), 21);
    for secret in listed {
        let expected = match secret["id"] == required["id"] {
            true => json!("a system gets at most 20 SSH keys, and others come first"),
            false => Value::Null,
        };
        assert_eq!(secret["withheld"], expected);
    }
    world.setup.terminal().await;
    assert_eq!(world.setup.fake.tmux().ssh_keys.len(), 20);

    assert_eq!(world.choose(&[]).await.status, StatusCode::NO_CONTENT);
    for number in 30..50 {
        assert_eq!(add(number, true).await.status, StatusCode::CREATED);
    }
    let reply = add(50, true).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(error(&reply), "at most 20 SSH keys can be on all systems");
    world.setup.finish().await;
}

/// Unlocking takes a while. Whoever may not save it hears that, and not what is wrong with the
/// key.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_read_only_for_whoever_may_save_it() {
    let world = World::new().await;
    let wrong = with_passphrase(&keygen(&["-t", "ed25519"], "right").private, "wrong");
    let of_team = world.of_team("deploy", made(&[HOST]));
    let of_team = world.add(&world.lea, of_team).await;
    let own = world
        .add(&world.lea, World::own("own", made(&[HOST])))
        .await;
    let env = json!({ "env": { "variable": "A", "value": "b" } });
    let variable = json!({ "scope": "user", "name": "env", "value": env });
    let variable = world.add(&world.ann, variable).await;
    let global = json!({ "scope": "global", "name": "a", "ssh_key": wrong });
    let mut required = world.of_team("a", wrong.clone());
    required["required"] = true.into();
    for _ in 0..7 {
        for body in [&world.of_team("a", wrong.clone()), &global] {
            let reply = world.post(&world.ann, body.clone()).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
        }
        let reply = world.post(&world.lea, required.clone()).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
        for (secret, status) in [
            (&of_team, StatusCode::FORBIDDEN),
            (&own, StatusCode::NOT_FOUND),
            (&variable, StatusCode::CONFLICT),
        ] {
            let change = json!({ "name": "a", "ssh_key": wrong });
            let reply = world.put(&world.ann, secret, change).await;
            assert_eq!(reply.status, status, "{}", reply.text());
        }
    }
    // None of these counts as one that was read.
    let reply = world.post(&world.ann, World::own("a", wrong)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    assert!(error(&reply).starts_with("the passphrase does not fit"));
    world.setup.finish().await;
}

/// It is said whose fault it is: only one of the two is one's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_waits_for_the_place_of_its_user() {
    let world = World::new().await;
    let mut state = world.setup.state.clone();
    state.ssh_keys = Arc::new(Reading::with_wait(Duration::from_millis(100)));
    let room = state.ssh_keys.clone();
    let ann = Client::signed_in(&router(state), &world.setup.pool, world.setup.ann).await;
    let own = World::own("a", given(&ed25519().private, &[HOST]));
    let place = room.place(world.setup.ann).await.ok().unwrap();
    let reply = world.post(&ann, own.clone()).await;
    assert_eq!(
        reply.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        reply.text()
    );
    assert!(error(&reply).starts_with("another SSH key of yours is being read"));
    // One that is made here takes none.
    let make = World::own("b", made(&[HOST]));
    assert_eq!(world.post(&ann, make).await.status, StatusCode::CREATED);
    drop(place);
    let first = room.place(Uuid::new_v4()).await.ok().unwrap();
    let second = room.place(Uuid::new_v4()).await.ok().unwrap();
    let reply = world.post(&ann, own.clone()).await;
    assert_eq!(
        reply.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        reply.text()
    );
    assert!(!error(&reply).contains("yours"), "{}", reply.text());
    drop((first, second));
    assert_eq!(world.post(&ann, own).await.status, StatusCode::CREATED);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_are_read_twenty_times_a_minute() {
    let world = World::new().await;
    let made = keygen(&["-t", "ed25519", "-a", "1"], "correct");
    for _ in 0..20 {
        let wrong = World::own("a", with_passphrase(&made.private, "wrong"));
        let reply = world.post(&world.ann, wrong).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    let right = World::own("a", with_passphrase(&made.private, "correct"));
    let reply = world.post(&world.ann, right.clone()).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    // Others can, and she can have one made.
    let mut of_all = right;
    of_all["scope"] = "global".into();
    world.add(&world.root, of_all.clone()).await;
    // An API token counts as somebody of its own.
    let root = sqlx::query_scalar("SELECT id FROM users WHERE is_admin");
    let root = root.fetch_one(&world.setup.pool).await.unwrap();
    let (router, pool) = (&world.setup.router, &world.setup.pool);
    let program = Client::program(router, pool, root, &[("secrets", true)]);
    let (_, program) = program.await;
    let mut wrong = of_all;
    wrong["ssh_key"]["passphrase"] = "wrong".into();
    for expected in [
        vec![StatusCode::BAD_REQUEST; 20],
        vec![StatusCode::TOO_MANY_REQUESTS],
    ] {
        for status in expected {
            assert_eq!(world.post(&program, wrong.clone()).await.status, status);
        }
    }
    world
        .add(&world.ann, World::own("a", self::made(&[HOST])))
        .await;
    world.setup.finish().await;
}

/// What the shell there makes of them is tested in `web/e2e`.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_has_the_keys_before_it_starts_and_withdrawn_ones_go() {
    let world = World::new().await;
    let file = ed25519();
    let one = World::own("My work", given(&file.private, &["Git.example.com"]));
    let one = world.add(&world.ann, one).await;
    let two = world
        .add(&world.lea, world.of_team("deploy", made(&["box"])))
        .await;
    assert_eq!(
        world.choose(&[one.clone(), two.clone()]).await.status,
        StatusCode::NO_CONTENT
    );
    let terminal = world.setup.terminal().await;
    let name =
        |secret: &Value, called: &str| format!("{called}-{}", &secret["id"].as_str().unwrap()[..8]);
    let (of_one, of_two) = (name(&one, "my-work"), name(&two, "deploy"));
    {
        let tmux = world.setup.fake.tmux();
        let names: Vec<_> = tmux.ssh_keys.keys().cloned().collect();
        assert_eq!(names, [of_two.clone(), of_one.clone()]);
        assert_eq!(public_of(&tmux.ssh_keys[&of_one]), file.public);
        let (config, known) = tmux.ssh.clone().unwrap();
        assert!(
            config.contains("originalhost git.example.com exec"),
            "{config}"
        );
        assert!(
            config.contains(&format!("/dev/shm/triple-c-keys/{of_two}\n")),
            "{config}"
        );
        assert!(known.starts_with("github.com ssh-ed25519 "), "{known}");
        // They are in what writes them alone, and no secret is with root.
        assert_eq!(
            tmux.sessions[&terminal.to_string()].env,
            ["TERM=xterm-256color"]
        );
        let mut order = Vec::new();
        for ((user, command), env) in tmux.commands.iter().zip(&tmux.environments) {
            let (command, env) = (command.join(" "), env.join(" "));
            assert!(!command.contains("PRIVATE KEY"), "{command}");
            if env.contains("PRIVATE KEY") {
                assert_eq!(user, "claude");
                order.push("keys");
            } else if env.contains("TRIPLE_C_SSH_CONFIG") {
                assert_eq!(user, "root");
                order.push("ssh");
            } else if command.contains("new-session") {
                order.push("terminal");
            }
        }
        assert_eq!(order, ["keys", "ssh", "terminal"]);
    }

    assert_eq!(world.choose(&[two]).await.status, StatusCode::NO_CONTENT);
    world.setup.terminal().await;
    assert_eq!(
        world.setup.fake.tmux().ssh_keys.keys().collect::<Vec<_>>(),
        [&of_two]
    );
    let left = world.setup.fake.tmux().ssh.clone().unwrap();
    assert!(!left.0.contains("Git.example.com"));
    // Who left the team loses its key.
    let leave = "UPDATE users SET groups = '{}'";
    sqlx::query(leave).execute(&world.setup.pool).await.unwrap();
    for _ in 0..2 {
        world.setup.terminal().await;
        let tmux = world.setup.fake.tmux();
        assert!(tmux.ssh_keys.is_empty() && tmux.ssh.is_none());
    }
    // Root was asked only as long as there was something.
    let of_root = |(_, command): &&(String, Vec<String>)| command.contains(&"triple-c-ssh".into());
    let asked = world
        .setup
        .fake
        .tmux()
        .commands
        .iter()
        .filter(of_root)
        .count();
    assert_eq!(asked, 3);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_old_keys_say_of_hosts_does_not_hold_without_a_word() {
    let world = World::new().await;
    let key = world
        .add(&world.ann, World::own("work", made(&[HOST])))
        .await;
    assert_eq!(world.choose(&[key]).await.status, StatusCode::NO_CONTENT);
    let open = async || {
        let body = json!({ "kind": "bash", "name": "work" });
        world
            .ann
            .send(Method::POST, &world.setup.path(), Some(body))
            .await
    };
    let why = |code: Option<i64>, of_ssh: Option<i64>, is_not_root: bool| {
        let mut tmux = world.setup.fake.tmux();
        (tmux.ssh_keys_exit, tmux.ssh_exit) = (code, of_ssh);
        tmux.is_not_root = is_not_root;
    };
    assert_eq!(open().await.json()["ssh_key_problem"], Value::Null);
    // What was said of hosts before stays in force, but of no key that is not wanted.
    for (code, of_ssh, is_not_root) in [
        (None, Some(4), false),
        (None, Some(127), false),
        (None, None, true),
        (Some(6), Some(4), false),
    ] {
        why(code, of_ssh, is_not_root);
        let reply = open().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let problem = reply.json()["ssh_key_problem"].as_str().unwrap().to_owned();
        assert!(problem.contains("from before still hold"), "{problem}");
    }
    let other = world
        .add(&world.ann, World::own("other", made(&[HOST])))
        .await;
    for keys in [&[other][..], &[]] {
        assert_eq!(world.choose(keys).await.status, StatusCode::NO_CONTENT);
        for (of_ssh, is_not_root) in [(Some(4), false), (Some(127), false), (None, true)] {
            why(None, of_ssh, is_not_root);
            let reply = open().await;
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
            // A restart does not help: it is on the disk.
            let why = error(&reply);
            assert!(why.contains("repair or rebuild the system"), "{why}");
            assert!(!why.contains("restart"), "{why}");
        }
        // It is enough if "ssh" does not read it any more.
        let before = world.setup.fake.tmux().ssh.clone();
        why(None, Some(3), false);
        let reply = open().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        assert_eq!(world.setup.fake.tmux().ssh, None);
        let problem = reply.json()["ssh_key_problem"].clone();
        assert_eq!(problem.is_null(), keys.is_empty(), "{problem}");
        world.setup.fake.tmux().ssh = before;
    }
    why(None, None, false);
    assert_eq!(open().await.json()["ssh_key_problem"], Value::Null);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_old_keys_that_stay_keep_a_terminal_from_starting() {
    let world = World::new().await;
    let key = world
        .add(&world.ann, World::own("work", made(&[HOST])))
        .await;
    assert_eq!(world.choose(&[key]).await.status, StatusCode::NO_CONTENT);
    let open = async || {
        let body = json!({ "kind": "bash", "name": "work" });
        world
            .ann
            .send(Method::POST, &world.setup.path(), Some(body))
            .await
    };
    let why = |code: Option<i64>, of_ssh: Option<i64>, is_not_root: bool| {
        let mut tmux = world.setup.fake.tmux();
        (tmux.ssh_keys_exit, tmux.ssh_exit) = (code, of_ssh);
        tmux.is_not_root = is_not_root;
    };
    for (code, of_ssh, is_not_root, says) in [
        (Some(6), None, false, "another account"),
        (None, Some(3), false, "/etc/ssh on the system"),
        (None, Some(5), false, "no ssh"),
        (None, Some(7), false, "does not include"),
        (None, None, true, "act as root"),
        // The first of two.
        (Some(6), Some(7), false, "another account"),
    ] {
        why(code, of_ssh, is_not_root);
        let reply = open().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let problem = reply.json()["ssh_key_problem"].as_str().unwrap().to_owned();
        assert!(problem.contains(says), "{problem}");
        assert!(!problem.contains("it is broken"), "{problem}");
    }
    why(None, None, false);
    assert_eq!(open().await.json()["ssh_key_problem"], Value::Null);
    assert!(world.setup.fake.tmux().ssh.is_some());
    let mut many = Vec::new();
    for key in 0..12 {
        let label = "a".repeat(60);
        let host = |n| format!("h{key}-{n}.{label}.{label}.{label}.{label}");
        let hosts: Vec<_> = (0..MOST_HOSTS).map(host).collect();
        let hosts: Vec<_> = hosts.iter().map(String::as_str).collect();
        let key = World::own(&format!("key {key}"), made(&hosts));
        many.push(world.add(&world.ann, key).await);
    }
    assert_eq!(world.choose(&many).await.status, StatusCode::NO_CONTENT);
    let problem = open().await.json()["ssh_key_problem"].clone();
    assert!(
        problem.as_str().unwrap().contains("too many hosts"),
        "{problem}"
    );
    // What there was is for other keys.
    assert_eq!(world.setup.fake.tmux().ssh, None);
    let sessions = world.setup.fake.tmux().sessions.len();
    world.setup.fake.tmux().broken = Some("ssh keys");
    for secrets in [None, Some(&[][..])] {
        if let Some(secrets) = secrets {
            assert_eq!(world.choose(secrets).await.status, StatusCode::NO_CONTENT);
        }
        let reply = open().await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(error(&reply).contains("old SSH keys"), "{}", reply.text());
    }
    assert_eq!(world.setup.fake.tmux().sessions.len(), sessions);
    world.setup.finish().await;
}
