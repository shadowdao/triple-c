//! The service's way to a real agent.

use std::path::PathBuf;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use tokio::net::{TcpListener, TcpStream};
use triple_c_agent::Config;
use triple_c_web::agent::{AgentClient, AgentToken, Attached, Output};
use triple_c_web::hub::{Hub, Registration};
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

#[path = "../../../server/tests/common/machine.rs"]
pub mod machine;

use machine::{agent, wire, AGENT_TOKEN, HANGS};

/// The agent on a port of its own, and the service's way to it: a stream of the
/// connection, which a connector joins to that port. The connection is there
/// until the registration is dropped.
pub async fn connect(agent_token: &str) -> (AgentClient, Registration) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Config {
        token: AGENT_TOKEN.into(),
        default_cwd: PathBuf::from("/"),
        // The image has a UTF-8 locale too. Without one tmux prints no tabs.
        base_env: vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("LANG".into(), "C.UTF-8".into()),
        ],
        ..Config::from_process(AGENT_TOKEN.into()).unwrap()
    };
    tokio::spawn(triple_c_agent::serve(listener, config));
    let connector = agent(move |mut stream| async move {
        let mut agent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
    });
    let caller = Caller {
        owner: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let hub = Hub::default();
    let token = AgentToken::new(agent_token).unwrap();
    let registration = hub.register(caller, wire(connector), token).unwrap();
    // Nothing here is updated first.
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    (hub.agent(caller.system).unwrap(), registration)
}

/// A page that has a terminal open, and all that it was sent since [`Page::forget`].
#[allow(dead_code)]
pub struct Page {
    attached: Attached,
    sent: Vec<u8>,
}

#[allow(dead_code)]
impl Page {
    pub fn new(attached: Attached) -> Page {
        let sent = Vec::new();
        Page { attached, sent }
    }

    pub fn drawn(&self) -> String {
        String::from_utf8_lossy(&self.sent).into_owned()
    }

    /// The addresses that programs have handed to it.
    pub fn asked(&self) -> Vec<String> {
        let drawn = self.drawn();
        let asked = drawn.split("\x1b]7777;open;").skip(1);
        let whole = asked.filter_map(|one| one.split_once(";end\x07"));
        let addresses = whole.map(|(address, _)| STANDARD.decode(address).unwrap());
        addresses
            .map(|one| String::from_utf8(one).unwrap())
            .collect()
    }

    pub fn forget(&mut self) {
        self.sent.clear();
    }

    /// `false` if the terminal has ended.
    async fn takes(&mut self) -> bool {
        let Ok(Output::Data(piece)) = self.attached.output.next().await else {
            return false;
        };
        self.sent.extend_from_slice(&piece);
        if !self.drawn().contains("\x1b]7777;") {
            // Or a terminal that prints without end would be read again and again.
            self.sent.drain(..self.sent.len().saturating_sub(1 << 16));
        }
        true
    }

    /// Reads until `is_there`, for what has to come. A machine may be busy with something
    /// else for many seconds, so how long nothing has come says nothing.
    pub async fn until(&mut self, what: &str, is_there: impl Fn(&Page) -> bool) {
        let reads = async {
            while !is_there(self) {
                assert!(self.takes().await, "the terminal has ended: {what}");
            }
        };
        if tokio::time::timeout(HANGS, reads).await.is_err() {
            panic!("it does not come: {what}. There is {:?}", self.drawn());
        }
    }

    pub async fn until_drawn(&mut self, text: &str) {
        self.until(text, |page| page.drawn().contains(text)).await;
    }

    /// Until so many addresses were handed over.
    pub async fn until_asked(&mut self, count: usize) {
        let what = format!("{count} addresses");
        self.until(&what, |page| page.asked().len() >= count).await;
    }

    /// Reads until nothing comes for `quiet`, for what must not come. Only of use after
    /// something that would have come later.
    pub async fn until_quiet(&mut self, quiet: Duration) {
        while let Ok(true) = tokio::time::timeout(quiet, self.takes()).await {}
    }
}
