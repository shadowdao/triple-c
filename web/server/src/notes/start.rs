//! What the `claude` of a new terminal is given to reach the shared memory.

use chrono::Utc;

use crate::agent::AgentClient;
use crate::auth::terminal;
use crate::error::ApiError;
use crate::injection::{pair, Injected};
use crate::machines;
use crate::platforms;
use crate::settings::SharedMemory;
use crate::systems::System;
use crate::terminals::{self, TerminalId};
use crate::AppState;

/// Holds the credential. No secret can have such a name.
pub(crate) const VARIABLE: &str = "TRIPLE_C_MEMORY_TOKEN";
/// While this is there Claude Code does not start with a server that it is told of.
const MANAGED: &str = "/etc/claude-code/managed-mcp.json";

const OWN_SERVERS: &str = "the system says in /etc/claude-code/managed-mcp.json which servers \
                           Claude Code may use, and it does not start with another";
const NOT_CLEAR: &str =
    "the system does not say whether /etc/claude-code/managed-mcp.json is there";
const OWN_AUTHORITY: &str = "the system reaches this service with a certificate of a private \
                             authority, which Claude Code does not know";

/// Gives `given` what is needed, right before `terminal` starts, or says why it goes
/// without. If it does not start after this, its credential has to be withdrawn.
pub(crate) async fn give(
    state: &AppState,
    agent: &AgentClient,
    system: &System,
    terminal: TerminalId,
    given: &mut Injected,
) -> Result<Option<&'static str>, ApiError> {
    if given.settings.shared_memory == SharedMemory::Off {
        return Ok(None);
    }
    let platform = match machines::find(&state.pool, system.id).await? {
        Some(machine) => Some(platforms::find(&state.pool, machine.platform).await?),
        None => None,
    };
    if platform
        .as_ref()
        .is_some_and(|one| one.connect_ca.is_some())
    {
        return Ok(Some(OWN_AUTHORITY));
    }
    let command = ["test", "-e", MANAGED].map(String::from).to_vec();
    match terminals::run(agent, command, &[]).await?.exit_code {
        1 => {}
        0 => return Ok(Some(OWN_SERVERS)),
        _ => return Ok(Some(NOT_CLEAR)),
    }
    let (owner, now) = (system.owner_id, Utc::now());
    let credential = terminal::create(&state.pool, owner, system.id, terminal, None, now).await?;
    given.env.push(pair(VARIABLE, credential.expose()));
    given.settings.start.memory = Some(platforms::memory_url(state, platform.as_ref()));
    Ok(None)
}
