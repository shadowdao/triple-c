//! Messages that are written in the box under a terminal of Claude.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::message::{MessageTiming, MOST_PICTURES, MOST_TEXT};
use uuid::Uuid;

mod common;

use common::calls::allow;
use common::terminals::Setup;
use common::{add_user, Client, Reply};

struct World {
    setup: Setup,
    ann: Client,
    terminal: Uuid,
}

const SHORT: MessageTiming = MessageTiming {
    answer: Duration::from_secs(5),
    over: Duration::from_secs(3),
};

impl World {
    async fn new() -> World {
        let mut setup = Setup::empty(|state| state.message_timing = SHORT).await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        let terminal = Uuid::new_v4();
        setup
            .fake
            .add_agent(terminal, "work", json!({ "status": "idle" }));
        let ann = setup.ann().await;
        World {
            setup,
            ann,
            terminal,
        }
    }

    fn path_of(&self, terminal: Uuid) -> String {
        format!("{}/{terminal}/message", self.setup.path())
    }

    async fn send(&self, body: Value) -> Reply {
        let path = self.path_of(self.terminal);
        self.ann.send(Method::POST, &path, Some(body)).await
    }

    async fn says(&self, text: &str) -> Reply {
        self.send(json!({ "text": text, "send": true })).await
    }

    /// The scripts that ran, by whether each was to send, and the message.
    fn scripts(&self) -> Vec<(bool, String)> {
        let tmux = self.setup.fake.tmux();
        let ran = tmux.commands.iter().zip(&tmux.environments);
        let ran = ran.filter(|((_, command), _)| command.iter().any(|word| word == "say"));
        ran.map(|((user, command), environment)| {
            assert_eq!(user, "claude");
            let [before @ .., script, name, id, how] = &command[..] else {
                panic!("{command:?}")
            };
            assert_eq!((name.as_str(), id), ("say", &self.terminal.to_string()));
            let text = environment
                .iter()
                .find_map(|pair| pair.strip_prefix("TRIPLE_C_TEXT="))
                .unwrap();
            // What is in the arguments, every program on the system can read.
            assert_eq!(script, include_str!("../src/message/say.sh"));
            let is_told = |word: &String| !text.is_empty() && word.contains(text);
            assert!(!before.iter().any(is_told));
            (how == "send", text.to_owned())
        })
        .collect()
    }
}

fn said(reply: &Reply) -> Value {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()["said"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_goes_in_the_environment_and_a_command_is_only_put_in() {
    let world = World::new().await;
    for (text, is_sent, expected) in [
        ("Look at the tests\r\n", true, "Look at the tests"),
        ("a\u{1b}[201~b", true, "a[201~b"),
        (" /clear", false, " /clear"),
        ("!rm -r x", false, "!rm -r x"),
        ("exit", false, "exit"),
        ("exit now", true, "exit now"),
    ] {
        let word = if is_sent { "sent" } else { "put" };
        assert_eq!(said(&world.says(text).await), word, "{text}");
        let last = world.scripts().pop().unwrap();
        assert_eq!(last, (is_sent, expected.to_owned()));
    }
    let only_put = json!({ "text": "hello", "send": false });
    assert_eq!(said(&world.send(only_put).await), "put");
    world.setup.finish().await;
}

/// Its own route presses Enter for the one command, and nobody can give it another one.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_button_of_a_call_has_enter_pressed_for_a_command() {
    let world = World::new().await;
    let path = world.path_of(world.terminal).replace("/message", "/call");
    let call = |body: Option<Value>| world.ann.send(Method::POST, &path, body);
    allow(&world.setup, false).await;
    let reply = call(None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(world.setup.fake.tmux().commands.len(), 0);
    allow(&world.setup, true).await;

    for word in ["sent", "busy", "cannot", "put", "left", "draft", "asks"] {
        world.setup.fake.tmux().message = Some((format!("{word}\n"), 0));
        assert_eq!(said(&call(None).await), word);
    }
    world.setup.fake.tmux().message = None;
    // What somebody sends along is not even read: the script has the command.
    let written = json!({ "text": "/clear", "send": true });
    for body in [None, Some(written)] {
        assert_eq!(said(&call(body).await), "sent");
        let tmux = world.setup.fake.tmux();
        let (_, command) = tmux.commands.last().unwrap();
        assert_eq!(command.last().unwrap(), "call");
        let environment = tmux.environments.last().unwrap();
        let mut given = command.iter().chain(environment);
        assert!(!given.any(|one| one.contains("/clear") || one.contains("TRIPLE_C_TEXT=")));
    }
    // The same words as a message are only put in, as each command.
    assert_eq!(said(&world.says("/voice call").await), "put");

    let shell = Uuid::new_v4();
    world.setup.fake.add(shell);
    let path = world.path_of(shell).replace("/message", "/call");
    let reply = world.ann.send(Method::POST, &path, None).await;
    assert_eq!(said(&reply), "elsewhere");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_message_is_refused() {
    let world = World::new().await;
    let long = "x".repeat(MOST_TEXT + 1);
    for body in [
        json!({ "text": "", "send": true }),
        json!({ "text": " \n\u{3}", "send": true }),
        json!({ "text": long, "send": true }),
        json!({ "text": "a" }),
        json!({ "send": true }),
        json!({ "text": "a", "send": true, "keys": "Enter" }),
    ] {
        let reply = world.send(body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(!reply.text().contains("xxx"));
    }
    assert_eq!(world.scripts(), []);
    // The longest, each character of which JSON makes six of.
    let longest = format!("{}x", "\u{1}".repeat(1000) + &"\u{7f}".repeat(1000));
    assert_eq!(said(&world.says(&longest).await), "sent");
    assert_eq!(said(&world.says(&"x".repeat(MOST_TEXT)).await), "sent");
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_word_of_the_script_is_passed_on_and_another_is_not_known() {
    let world = World::new().await;
    for word in [
        "sent",
        "put",
        "left",
        "draft",
        "asks",
        "elsewhere",
        "gone",
        "unknown",
        "no-picture",
    ] {
        world.setup.fake.tmux().message = Some((format!("{word}\n"), 0));
        assert_eq!(said(&world.says("hello").await), word);
    }
    for (text, code) in [
        ("", 0),
        ("sent\nleft\n", 0),
        ("SENT\n", 0),
        ("sent\n", 1),
        ("", 124),
        ("", 137),
    ] {
        world.setup.fake.tmux().message = Some((text.into(), code));
        let reply = world.says("hello").await;
        assert_eq!(reply.status, StatusCode::GATEWAY_TIMEOUT, "{text:?} {code}");
    }
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_gets_one_message_at_a_time_also_if_the_browser_leaves() {
    let world = World::new().await;
    let other = Uuid::new_v4();
    world
        .setup
        .fake
        .add_agent(other, "other", json!({ "status": "idle" }));
    // It asks which kind it is, and that answer is held up.
    let (asked, go_on) = world.setup.fake.hold();
    {
        let mut first = std::pin::pin!(world.says("first"));
        tokio::select! {
            _ = &mut first => panic!("it was answered"),
            asked = asked => asked.unwrap(),
        }
        // The browser is gone.
    }
    let second = world.says("second").await;
    assert_eq!(second.status, StatusCode::CONFLICT, "{}", second.text());
    let body = json!({ "text": "hello", "send": true });
    let path = world.path_of(other);
    let reply = world.ann.send(Method::POST, &path, Some(body)).await;
    assert_eq!(said(&reply), "sent");

    go_on.send(()).unwrap();
    // The first one still gets there, and then the next may.
    let until = Instant::now() + common::machine::HANGS;
    loop {
        let reply = world.says("third").await;
        if reply.status == StatusCode::OK {
            break;
        }
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut texts: Vec<String> = Vec::new();
    for (_, command) in world.setup.fake.tmux().commands.iter() {
        if command.iter().any(|word| word == "say") {
            texts.push(command[command.len() - 2].clone());
        }
    }
    let of = world.terminal.to_string();
    assert_eq!(texts, [other.to_string(), of.clone(), of]);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn not_known_is_said_only_once_enter_cannot_come() {
    let world = World::new().await;
    world.setup.fake.tmux().lost = Some("say");
    let began = Instant::now();
    let (first, second) = tokio::join!(world.says("first"), async {
        tokio::time::sleep(SHORT.over / 3).await;
        world.says("second").await
    });
    assert_eq!(
        first.status,
        StatusCode::GATEWAY_TIMEOUT,
        "{}",
        first.text()
    );
    assert!(began.elapsed() >= SHORT.over);
    assert_eq!(second.status, StatusCode::CONFLICT);
    // The script has 27 seconds, and is waited for longer.
    let real = MessageTiming::default();
    assert!(real.over > Duration::from_secs(27) && real.answer > Duration::from_secs(27));
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_terminal_of_claude_gets_one() {
    let world = World::new().await;
    let shell = Uuid::new_v4();
    world.setup.fake.add(shell);
    let body = json!({ "text": "hello", "send": true });
    for (terminal, word) in [(shell, "elsewhere"), (Uuid::new_v4(), "gone")] {
        let path = world.path_of(terminal);
        let reply = world
            .ann
            .send(Method::POST, &path, Some(body.clone()))
            .await;
        assert_eq!(said(&reply), word);
    }
    // For everybody else there is no such system.
    let admin = add_user(&world.setup.pool, "root", true, &[]).await;
    let admin = world.setup.client(admin).await;
    let path = world.path_of(world.terminal);
    let reply = admin.send(Method::POST, &path, Some(body.clone())).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let nobody = Client::anonymous(&world.setup.router);
    let reply = nobody.send(Method::POST, &path, Some(body.clone())).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.scripts(), []);

    // One that is not connected was asked nothing.
    let away = common::enrol::add_system(&world.setup.pool, world.setup.ann, "away").await;
    let path = format!("/api/systems/{}/terminals/{shell}/message", away.0);
    let reply = world.ann.send(Method::POST, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    world.setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_go_as_paths_of_this_terminal() {
    let world = World::new().await;
    let names = [Uuid::new_v4(), Uuid::new_v4()].map(|id| format!("{id}.png"));
    let paths = names
        .each_ref()
        .map(|name| format!("/tmp/triple-c-pictures/{}/{name}", world.terminal));
    // Behind a picture nothing is a command. The blank keeps Enter from completing one.
    for (text, expected) in [
        ("what is this", "what is this"),
        ("", ""),
        ("/clear", "/clear "),
        ("exit", "exit "),
    ] {
        let body = json!({ "text": text, "pictures": names, "send": true });
        assert_eq!(said(&world.send(body).await), "sent", "{text}");
        assert_eq!(world.scripts().pop().unwrap(), (true, expected.into()));
        let tmux = world.setup.fake.tmux();
        let environment = tmux.environments.last().unwrap();
        let expected = format!("TRIPLE_C_PICTURES={}", paths.join("\n"));
        assert!(environment.contains(&expected), "{environment:?}");
    }
    let before = world.scripts().len();
    let one = names[0].as_str();
    for pictures in [
        json!([""]),
        json!(["../x.png"]),
        json!([format!("{one}/")]),
        json!([format!("{one}\n")]),
        json!([one.to_uppercase()]),
        json!([one.replace("png", "svg")]),
        json!([format!("/tmp/{one}")]),
        json!(one),
        json!(vec![one; MOST_PICTURES + 1]),
    ] {
        let body = json!({ "text": "hello", "pictures": pictures, "send": true });
        let reply = world.send(body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{pictures}");
    }
    assert_eq!(world.scripts().len(), before);
    world.setup.finish().await;
}
