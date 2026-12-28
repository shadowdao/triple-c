//! Finishing a real sign-in: OpenBao's `bao login -method=oidc`, with OpenBao as
//! the provider too, and finding the listener of `claude auth login`, also by the page
//! that it asks for, without an account. Through the service's code and the real agent.
//!
//! It runs in a container of the workspace image with a `bao` in it, that is
//! thrown away afterwards, and refuses to where `TCW_DISPOSABLE` is not set:
//!
//! ```sh
//! binary=$(cargo test --locked --no-run --test sign_in --message-format json \
//!     | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
//! docker create --name tcw-sign-in --network none --memory 2g --user claude \
//!     --entrypoint timeout -e TCW_DISPOSABLE=1 \
//!     ghcr.io/shadowdao/triple-c-sandbox:latest 300 /tmp/sign_in --ignored --nocapture
//! docker cp "$binary" tcw-sign-in:/tmp/sign_in
//! docker cp BAO tcw-sign-in:/usr/local/bin/bao
//! docker start --attach tcw-sign-in; docker rm -f tcw-sign-in
//! ```

use std::time::Duration;

use triple_c_web::agent::{AgentClient, ExecSpec};
use triple_c_web::finishing::{self, Address, Problem};
use triple_c_web::injection::Injected;
use triple_c_web::terminals::{self, Kind, TerminalId};
use uuid::Uuid;

mod common;

use common::machine::AGENT_TOKEN;
use common::{connect, pages};

/// Everything in it is made up, and gone with the container.
const PROVIDER: &str = r#"
set -euo pipefail
export BAO_ADDR=http://127.0.0.1:8200 BAO_TOKEN=fake-root HOME=/tmp
bao server -dev -dev-root-token-id=fake-root -dev-no-store-token > /tmp/bao.log 2>&1 &
until bao status > /dev/null 2>&1; do sleep 0.2; done
bao policy write asker - <<'P'
path "identity/oidc/provider/default/authorize" { capabilities = ["read", "update"] }
P
bao auth enable userpass
bao write auth/userpass/users/ann password=fake-password token_policies=asker
bao write identity/entity name=ann
entity=$(bao read -field=id identity/entity/name/ann)
accessor=$(bao auth list -format=json | jq -r '."userpass/".accessor')
bao write identity/entity-alias name=ann canonical_id="$entity" mount_accessor="$accessor"
callback=http://localhost:8250/oidc/callback
bao write identity/oidc/client/cli redirect_uris=$callback assignments=allow_all
bao write identity/oidc/provider/default issuer=$BAO_ADDR allowed_client_ids='*'
bao auth enable oidc
bao write auth/oidc/config default_role=dev \
    oidc_discovery_url=$BAO_ADDR/v1/identity/oidc/provider/default \
    oidc_client_id="$(bao read -field=client_id identity/oidc/client/cli)" \
    oidc_client_secret="$(bao read -field=client_secret identity/oidc/client/cli)"
bao write auth/oidc/role/dev allowed_redirect_uris=$callback user_claim=sub token_policies=default
"#;

/// Begins `bao login`, as a user does in a terminal.
const LOGIN: &str = r#"
export BAO_ADDR=http://127.0.0.1:8200 HOME=/tmp
rm -f /tmp/ended
(timeout 120 bao login -method=oidc -no-store skip_browser=true > /tmp/login 2>&1; echo $? > /tmp/ended) > /dev/null 2>&1 &
until grep -q 'authorize?' /tmp/login 2> /dev/null; do sleep 0.2; done
"#;

/// Signs in at the provider as the user's browser does, and says where that is
/// sent then.
const APPROVE: &str = r#"
set -euo pipefail
export BAO_ADDR=http://127.0.0.1:8200 HOME=/tmp
token=$(bao login -method=userpass -no-store -token-only username=ann password=fake-password)
query=$(grep -o 'authorize?[^ ]*' /tmp/login | head -1 | cut -d'?' -f2-)
answer=$(curl -sS -H "X-Vault-Token: $token" \
    "$BAO_ADDR/v1/identity/oidc/provider/default/authorize?$query")
jq -rj '"http://localhost:8250/oidc/callback?code=\(.code)&state=\(.state)"' <<< "$answer"
"#;

async fn says(client: &AgentClient, script: &str) -> String {
    let spec = ExecSpec {
        cmd: ["bash", "-c", script].map(String::from).to_vec(),
        user: "claude".into(),
        working_dir: Some("/tmp".into()),
        env: Vec::new(),
    };
    let done = tokio::time::timeout(Duration::from_secs(60), client.exec(&spec, 1 << 20));
    let done = done.await.unwrap().unwrap();
    let said = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.exit_code, 0, "{script}\n{said}");
    said
}

fn assert_disposable() {
    let is_set = std::env::var_os("TCW_DISPOSABLE").is_some();
    assert!(is_set, "run this only where nothing is worth keeping");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of the workspace image, see the top of the file"]
async fn bao_login_is_finished() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    says(&client, PROVIDER).await;
    assert!(!finishing::listeners(&client)
        .await
        .unwrap()
        .contains_key(&8250));

    says(&client, LOGIN).await;
    let found = finishing::listeners(&client).await.unwrap();
    assert!(found.contains_key(&8250), "{found:?}");
    let address = Address::parse(&says(&client, APPROVE).await).unwrap();
    let answer = finishing::finish(&client, &address, &found).await.unwrap();
    println!("bao answered {}:\n{}", answer.status, answer.text);
    assert_eq!(answer.status, 200);
    let said = says(
        &client,
        "until test -s /tmp/ended; do sleep 0.1; done; cat /tmp/ended /tmp/login",
    )
    .await;
    assert!(said.starts_with("0\n"), "{said}");
    assert!(
        said.contains("Success! You are now authenticated."),
        "{said}"
    );
    // Its listener has gone with it.
    let done = finishing::finish(&client, &address, &found).await;
    assert_eq!(done, Err(Problem::Unreached));

    // A code that the provider does not know: the program says so, and with 200.
    says(&client, LOGIN).await;
    let state = says(
        &client,
        "grep -o 'state=[^& ]*' /tmp/login | head -1 | tr -d '\\n'",
    )
    .await;
    let wrong = format!("http://localhost:8250/oidc/callback?code=wrong&{state}");
    let wrong = Address::parse(&wrong).unwrap();
    let found = finishing::listeners(&client).await.unwrap();
    let answer = finishing::finish(&client, &wrong, &found).await.unwrap();
    println!("bao answered {}:\n{}", answer.status, answer.text);
    assert!(answer.text.contains("OpenBao login failed."));
    assert!(answer.text.contains("invalid_grant"));
    let ended = says(
        &client,
        "until test -s /tmp/ended; do sleep 0.1; done; cat /tmp/ended",
    )
    .await;
    assert_ne!(ended, "0\n");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of the workspace image, see the top of the file"]
async fn the_listener_of_claude_is_found_and_answers() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    let before = finishing::listeners(&client).await.unwrap();
    // In a terminal, as it wants one.
    says(
        &client,
        "tmux -L sign-in new-session -d -x 200 -y 50 'HOME=/tmp BROWSER=true claude auth login'",
    )
    .await;
    let mut port = None;
    for _ in 0..100 {
        let now = finishing::listeners(&client).await.unwrap();
        port = now
            .into_iter()
            .find(|(port, _)| !before.contains_key(port) && !(8200..=8250).contains(port));
        if port.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let screen = says(&client, "tmux -L sign-in capture-pane -p").await;
    let (port, reach) = port.unwrap_or_else(|| panic!("nothing listens:\n{screen}"));
    println!("claude listens on {port}, {reach:?}");
    let address = format!("http://localhost:{port}/callback?code=fake&state=fake");
    let address = Address::parse(&address).unwrap();
    let found = [(port, reach)].into();
    let answer = finishing::finish(&client, &address, &found).await.unwrap();
    println!("claude answered {}: {}", answer.status, answer.text);
    assert_eq!(answer.status, 400);
    assert!(!answer.text.is_empty());
    says(&client, "tmux -L sign-in kill-server").await;
}

/// From the program's wish to its listener: the page is asked to open the address
/// that `claude` prints nowhere, and what the provider would send back arrives. The
/// code is made up, so nobody is signed in.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a container of the workspace image, see the top of the file"]
async fn claude_asks_the_page_for_an_address_that_ends_on_the_system() {
    assert_disposable();
    let (client, _live) = connect(AGENT_TOKEN).await;
    // As the service puts it there. The agent is no root here, and the image lets its
    // user be one.
    let put = r#"sudo env TRIPLE_C_OPEN="$OPEN" /bin/sh -c "$PUT" triple-c-pages && head -c 60 "$(command -v xdg-open)""#;
    let spec = ExecSpec {
        cmd: ["bash", "-c", put].map(String::from).to_vec(),
        user: "claude".into(),
        working_dir: None,
        env: vec![
            format!(
                "OPEN={}",
                include_str!("../../server/src/pages/open.sh").trim_end()
            ),
            format!("PUT={}", include_str!("../../server/src/pages/put.sh")),
        ],
    };
    let done = client.exec(&spec, 1 << 20).await.unwrap();
    let head = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(head.contains("triple-c-open: stands in"), "{head}");

    let id = TerminalId(Uuid::new_v4());
    let mut given = Injected::default();
    // As the image has it. The agent of these tests passes on little.
    let browser = "BROWSER=/usr/local/bin/triple-c-open";
    given.env.push(browser.to_owned().into());
    given.env.push("HOME=/tmp".to_owned().into());
    let created = terminals::create(&client, id, Kind::Bash, "work", &given).await;
    created.unwrap();
    let tmux = format!("tmux -L triple-c-{}", id.0);
    let attach = ExecSpec {
        cmd: ["bash", "-c", &format!("exec {tmux} attach-session")]
            .map(String::from)
            .to_vec(),
        user: "claude".into(),
        working_dir: None,
        env: vec!["TERM=xterm-256color".into()],
    };
    let mut page = client.attach(&attach, 200, 50).await.unwrap();
    says(
        &client,
        &format!("{tmux} send-keys 'claude auth login' Enter"),
    )
    .await;
    let (asked, shown) = pages(&mut page, 1, Duration::from_secs(20)).await;
    let shown = String::from_utf8_lossy(&shown).into_owned();
    let [asked] = &asked[..] else {
        panic!("it asked for {asked:?}:\n{shown}");
    };
    // Its own state and challenge are nobody's business, also here.
    println!("claude asks for {}", asked.split('?').next().unwrap());
    assert!(asked.starts_with("https://"));
    let end = asked
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("redirect_uri="))
        .unwrap();
    let port = end
        .strip_prefix("http%3A%2F%2Flocalhost%3A")
        .and_then(|rest| rest.strip_suffix("%2Fcallback"))
        .unwrap_or_else(|| panic!("it ends at {end}"));

    let address = format!("http://localhost:{port}/callback?code=fake&state=fake");
    let address = Address::parse(&address).unwrap();
    let found = finishing::listeners(&client).await.unwrap();
    let answer = finishing::finish(&client, &address, &found).await.unwrap();
    println!("claude answered {}: {}", answer.status, answer.text);
    assert_eq!(answer.status, 400);
    assert!(!answer.text.is_empty());
    terminals::end(&client, id).await.unwrap();
}
