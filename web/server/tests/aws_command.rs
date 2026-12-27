//! The command that gets a terminal's credentials, in the real `sh` with the real `curl`: against
//! whatever the service or something before it may answer.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Response};
use axum::Router;
use futures_util::future::join_all;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::process::Command;
use triple_c_web::bedrock::COMMAND;

const GOOD: &str = r#"{"AccessKeyId":"ASIAFAKE","SecretAccessKey":"fake","Token":"a","SessionToken":"a","Expiration":"2026-12-26T13:00:00Z"}"#;
const NONE: &str = "NOACCESSNOACCESS";
const PROOF: &str = "tcwb_marker-it's $(false) \"fake\"";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Answer {
    Good,
    Status(u16),
    /// Half of it, and then nothing more until the command gives up.
    Stalls,
    /// Half of it, and the connection ends.
    Cut,
    /// Half of it, as if that were all.
    Half,
    Twice,
    Page,
    Empty,
}

fn answer(answer: Answer) -> Response<Body> {
    let begins = |then: Option<std::io::Error>| {
        let begins = futures_util::stream::iter([Ok(GOOD[..60].to_owned())]);
        let rest = futures_util::stream::once(async move {
            match then {
                Some(error) => Err(error),
                None => std::future::pending().await,
            }
        });
        Body::from_stream(futures_util::StreamExt::chain(begins, rest))
    };
    let status = |status: u16, body: &str| {
        let answer = Response::builder().status(status);
        answer.body(body.to_owned().into()).unwrap()
    };
    match answer {
        Answer::Good => status(200, GOOD),
        Answer::Status(code) => status(code, "{\"error\":\"no\"}"),
        Answer::Stalls => Response::new(begins(None)),
        Answer::Cut => Response::new(begins(Some(std::io::Error::other("cut")))),
        Answer::Half => status(200, &GOOD[..60]),
        Answer::Twice => status(200, &GOOD.repeat(2)),
        Answer::Page => status(200, "<html>Sign in</html>"),
        Answer::Empty => status(200, ""),
    }
}

/// What the command prints and how often it asked, if it gets these answers, and the last of
/// them again and again.
async fn run(answers: &[Answer]) -> (Value, usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/aws-credentials", listener.local_addr().unwrap());
    let left: Arc<Mutex<(VecDeque<Answer>, usize)>> = Arc::default();
    left.lock().unwrap().0.extend(answers);
    let these = left.clone();
    let service = Router::new().fallback(move |headers: HeaderMap| {
        let these = these.clone();
        async move {
            assert_eq!(headers[header::AUTHORIZATION], PROOF);
            let mut left = these.lock().unwrap();
            left.1 += 1;
            let next = match left.0.len() {
                1 => left.0[0],
                _ => left.0.pop_front().unwrap(),
            };
            answer(next)
        }
    });
    let serves = tokio::spawn(async move { axum::serve(listener, service).await });
    let said = printed(&url, &format!("{answers:?}")).await;
    serves.abort();
    let asked = left.lock().unwrap().1;
    (said, asked)
}

/// It has to be one whole object, and to end well: see [`COMMAND`].
async fn printed(url: &str, what: &str) -> Value {
    printed_with(url, what, |_| {}).await
}

async fn printed_with(url: &str, what: &str, more: impl Fn(&mut Command)) -> Value {
    // It would wait longer for each try.
    assert_eq!(COMMAND.matches("--max-time 20").count(), 1);
    let command = COMMAND.replace("--max-time 20", "--max-time 3");
    let mut sh = Command::new("sh");
    sh.args(["-c", &command]).env_clear();
    sh.env("PATH", std::env::var("PATH").unwrap());
    // Nothing that is set there leads it elsewhere.
    sh.env("AWS_CONTAINER_CREDENTIALS_FULL_URI", url);
    sh.env("AWS_CONTAINER_AUTHORIZATION_TOKEN", PROOF);
    more(&mut sh);
    let done = tokio::time::timeout(Duration::from_secs(45), sh.output());
    let done = done.await.expect("it takes too long").unwrap();
    let text = String::from_utf8(done.stdout).unwrap();
    assert!(done.status.success(), "{what}: {}", done.status);
    let said = serde_json::from_str(&text);
    said.unwrap_or_else(|error| panic!("{what}: {error}: {text}"))
}

/// Or Claude Code would use the person's own key, if it finds one.
#[tokio::test(flavor = "multi_thread")]
async fn it_always_prints_one_whole_answer() {
    use Answer::*;

    let good: Value = serde_json::from_str(GOOD).unwrap();
    let cases: [(&[Answer], bool, usize); 15] = [
        (&[Good], true, 1),
        // What the first try has got is not in front of what the next one gets.
        (&[Stalls, Good], true, 2),
        (&[Cut, Good], true, 2),
        (&[Half, Good], true, 2),
        (&[Twice, Good], true, 2),
        (&[Status(503), Status(502), Good], true, 3),
        (&[Status(429), Good], true, 2),
        (&[Stalls], false, 2),
        (&[Cut], false, 5),
        (&[Half], false, 5),
        (&[Page], false, 5),
        (&[Empty], false, 5),
        (&[Status(503)], false, 5),
        // It is not asked again if it says no.
        (&[Status(401)], false, 1),
        (&[Status(403)], false, 1),
    ];
    let all = cases.map(|(answers, is_good, most)| {
        let good = &good;
        async move {
            let (said, asked) = run(answers).await;
            match is_good {
                true => assert_eq!(&said, good, "{answers:?}"),
                false => assert_eq!(said["AccessKeyId"], NONE, "{answers:?}"),
            }
            // `curl` may ask once more by itself if a connection ends without an answer.
            assert!((1..=most + 1).contains(&asked), "{answers:?}: {asked}");
        }
    });
    let nobody = [
        "http://127.0.0.1:1/x",
        "http://nowhere.invalid/x",
        "",
        "x y",
    ];
    let nobody = nobody.map(|url| async move {
        let said = printed(url, url).await;
        assert_eq!(said["AccessKeyId"], NONE, "{url}");
    });
    tokio::join!(join_all(all), join_all(nobody));
}

/// Everybody on the system can read arguments, and a person's `~/.curlrc` is for their own work.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_reads_the_proof_and_no_file_changes_what_is_asked() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/aws-credentials", listener.local_addr().unwrap());
    let service = Router::new().fallback(|headers: HeaderMap| async move {
        let is_ours = headers
            .get(header::AUTHORIZATION)
            .is_some_and(|it| it == PROOF);
        let is_changed = headers.contains_key("x-of-the-person");
        answer(match is_ours && !is_changed {
            true => Answer::Good,
            false => Answer::Status(401),
        })
    });
    let serves = tokio::spawn(async move { axum::serve(listener, service).await });
    let home = tempfile::tempdir().unwrap();
    let at = |name: &str| home.path().join(name);
    std::fs::write(at(".curlrc"), "header = \"x-of-the-person: 1\"\n").unwrap();
    // Notes the arguments, and is `curl`.
    let path = std::env::var("PATH").unwrap();
    let noted = at("noted");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nPATH='{path}' exec curl \"$@\"\n",
        noted.display()
    );
    std::fs::write(at("curl"), script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(at("curl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let said = printed_with(&url, "with ~/.curlrc", |sh| {
        sh.env("HOME", home.path());
        sh.env("PATH", format!("{}:{path}", home.path().display()));
    });
    assert_eq!(said.await["AccessKeyId"], "ASIAFAKE");
    let noted = std::fs::read_to_string(noted).unwrap();
    assert!(noted.contains(&url) && !noted.contains("marker"), "{noted}");
    serves.abort();
}
