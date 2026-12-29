//! That nothing of a private key stays in the memory of the service once it is done with it. In
//! a process of its own, which never has the numbers that it looks for in the clear.

use std::io::Read;
use std::os::unix::fs::FileExt;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use ssh_key::PrivateKey;
use triple_c_web::ssh_keys::{Given, Reading, SshKey};
use uuid::Uuid;
use zeroize::Zeroize;

mod common;

use common::ssh_keys::{given, keygen, public_of};

const PASSPHRASE: &str = "marker-passphrase-5c0e";
const ASKED: &str = "TCW_TEST_KEY_IN_MEMORY";
const HIDE: u8 = 0x5a;

fn hidden(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|byte| byte ^ HIDE).collect()
}

/// How often the bytes are in what this process can write to.
fn count(hidden: &[u8]) -> usize {
    let is_there = |part: &[u8]| part.iter().zip(hidden).all(|(a, b)| a ^ HIDE == *b);
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let memory = std::fs::File::open("/proc/self/mem").unwrap();
    let mut page = vec![0; 4096 + hidden.len() - 1];
    // Not where it reads to, which has a copy of what it has just seen.
    let own = page.as_ptr() as u64;
    let own = own.saturating_sub(4096)..own + page.len() as u64 + 4096;
    let mut found = 0;
    for line in maps.lines().filter(|line| line.contains(" rw")) {
        let (from, to) = line.split(' ').next().unwrap().split_once('-').unwrap();
        let [from, to] = [from, to].map(|at| u64::from_str_radix(at, 16).unwrap());
        for at in (from..to).step_by(4096).filter(|at| !own.contains(at)) {
            page.fill(0);
            // With the begin of the next, if there is one.
            let _ = memory.read_at(&mut page, at);
            found += page
                .windows(hidden.len())
                .filter(|part| is_there(part))
                .count();
        }
    }
    page.zeroize();
    found
}

/// What the process says that this test starts: how often it has the key while it is held, and
/// afterwards.
async fn look() -> Value {
    let mut asked = String::new();
    std::io::stdin().read_to_string(&mut asked).unwrap();
    let mut asked: Value = serde_json::from_str(&asked).unwrap();
    let hidden: Vec<Vec<u8>> = serde_json::from_value(asked["hidden"].take()).unwrap();
    let count = || hidden.iter().map(|one| count(one)).collect::<Vec<_>>();
    let given: Given = serde_json::from_value(asked["given"].take()).unwrap();
    let wanted = given.read(&Reading::default(), Uuid::nil()).await;
    let key: SshKey = wanted.ok().unwrap().whole().unwrap();
    let held = count();
    let public = public_of(&key.file());
    drop(key);
    json!({ "held": held, "after": count(), "public": public })
}

#[tokio::test]
async fn nothing_of_a_key_stays_in_memory() {
    if std::env::var_os(ASKED).is_some() {
        println!("\n{ASKED}{}", look().await);
        return;
    }
    for arguments in [
        &["-t", "ed25519", "-a", "2"][..],
        &["-t", "ecdsa", "-b", "256", "-a", "2"],
        &["-t", "ecdsa", "-b", "521", "-a", "2"],
        &["-t", "rsa", "-b", "2048", "-a", "2"],
    ] {
        let made = keygen(arguments, PASSPHRASE);
        let key = PrivateKey::from_openssh(&made.private).unwrap();
        let key = key.decrypt(PASSPHRASE).unwrap();
        let data = key.key_data();
        let secret = match (data.ed25519(), data.ecdsa(), data.rsa()) {
            (Some(key), ..) => key.private.to_bytes().to_vec(),
            (_, Some(key), _) => key.private_key_bytes().to_vec(),
            (.., Some(key)) => key.private().p().as_bytes().to_vec(),
            _ => unreachable!(),
        };
        let end = &secret[secret.len() - 24..];
        let mut asked = given(&made.private, &["box"]);
        asked["passphrase"] = PASSPHRASE.into();
        let asked = json!({ "given": asked, "hidden": [hidden(end)] });
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "nothing_of_a_key_stays_in_memory", "--nocapture"])
            .env(ASKED, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), &asked).unwrap();
        let said = child.wait_with_output().unwrap();
        assert!(said.status.success(), "{said:?}");
        let said = String::from_utf8(said.stdout).unwrap();
        let said = said.lines().find_map(|line| line.strip_prefix(ASKED));
        let said: Value = serde_json::from_str(said.unwrap()).unwrap();
        assert_eq!(said["public"], made.public);
        // While it is held it is there once, so it would be found.
        assert_eq!(said["held"], json!([1]), "{arguments:?}");
        assert_eq!(said["after"], json!([0]), "{arguments:?}");
    }
}
