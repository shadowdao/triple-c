//! VS Code in the browser for each system: code-server, which this service puts there.
//!
//! It listens on 127.0.0.1 of the system, and only its owner gets to it, at an address that is
//! made as those of other [`crate::ports`] are.

/// Where it listens. Below those that Linux gives to connections that go out, which could else
/// be there first.
pub const EDITOR_PORT: u16 = 27901;
