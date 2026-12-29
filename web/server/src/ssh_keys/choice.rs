//! For which servers somebody has chosen a shared key.
//!
//! Whoever manages it can change its hosts and their keys, and `ssh` believes both on the systems
//! of all who chose it. So each choice remembers what it was made for, and holds only for that.
//! For a key of one's own, and one that an admin requires, there is no such question.

use serde_json::{json, Value};

/// The part of a key's metadata that a choice remembers.
pub fn servers(meta: &Value) -> Value {
    json!({ "hosts": meta["hosts"], "host_keys": meta["host_keys"] })
}

/// Whether a key with the metadata `now` is for a host, or takes a host key, that was not in
/// `then`, which is of [`servers`]. Less than there was is no such change.
pub fn is_wider(now: &Value, then: &Value) -> bool {
    let is_new_host = |name: &str| !texts(then, "hosts").any(|old| covers(old, name));
    let is_new_key = |(name, key): (&str, &str)| {
        !pairs(then).any(|(old, same)| same == key && covers(old, name))
    };
    texts(now, "hosts").any(is_new_host) || pairs(now).any(is_new_key)
}

fn texts<'a>(of: &'a Value, field: &str) -> impl Iterator<Item = &'a str> {
    of[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// Each name of the lines with host keys, and the key.
fn pairs(of: &Value) -> impl Iterator<Item = (&str, &str)> {
    let lines = texts(of, "host_keys").filter_map(|line| line.split_once(' '));
    lines.flat_map(|(names, key)| names.split(',').map(move |name| (name, key)))
}

/// Whether all that `name` stands for, which can be a pattern too, is in `pattern`.
pub(super) fn covers(pattern: &str, name: &str) -> bool {
    let [pattern, name] = [pattern, name].map(str::to_ascii_lowercase);
    let below = pattern.strip_prefix('*');
    name == pattern || below.is_some_and(|end| name.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_more_than_there_was_is_wider() {
        let of = |hosts: &[&str], keys: &[&str]| json!({ "hosts": hosts, "host_keys": keys });
        let then = of(
            &["Box", "*.lan"],
            &["box,*.lan ssh-ed25519 A", "[box]:22 ssh-ed25519 B"],
        );
        for (now, is) in [
            (then.clone(), false),
            (of(&["*.lan", "box"], &[]), false),
            (of(&["a.lan", "*.b.lan"], &["a.lan ssh-ed25519 A"]), false),
            (of(&["box"], &["box ssh-ed25519 A"]), false),
            (of(&["box", "lan"], &[]), true),
            (of(&["box", "*.la"], &[]), true),
            (of(&["*.box"], &[]), true),
            (of(&["box"], &["box ssh-ed25519 B"]), true),
            (of(&["box"], &["[box]:23 ssh-ed25519 B"]), true),
            (of(&["box"], &["box ssh-ed25519 C"]), true),
            (of(&["box"], &["box ssh-ed25519 A", "box ssh-rsa A"]), true),
        ] {
            assert_eq!(is_wider(&now, &then), is, "{now}");
        }
        // Nobody knows what it was chosen for.
        assert!(is_wider(&of(&["box"], &[]), &Value::Null));
    }
}
