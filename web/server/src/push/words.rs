//! What a notification says. It passes through a push service, encrypted, and is
//! shown on screens that are locked: so it is that an agent needs somebody, or is
//! done, and at most which one. Never why, and nothing that an agent said.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::crypt::LONGEST;
use crate::reports::{Item, Kind};
use crate::systems::SystemId;

/// How many are named.
const MOST_NAMED: usize = 3;
/// How much of a name is said, in characters.
const MOST_OF_NAME: usize = 60;

/// A notification, before it is encrypted.
pub(super) struct Message {
    pub(super) text: Vec<u8>,
    /// What it replaces if it is still there: one with the same tag.
    pub(super) tag: String,
    pub(super) is_urgent: bool,
}

fn message(title: &str, body: &str, tag: &str, open: Value, is_urgent: bool) -> Message {
    let json = json!({ "title": title, "body": body, "tag": tag, "open": open });
    Message {
        text: json.to_string().into_bytes(),
        tag: tag.to_owned(),
        is_urgent,
    }
}

/// What a person can have sent to try it.
pub(super) fn test() -> Message {
    let body = "This is what it looks like when an agent needs you.";
    message(
        "Triple-C can reach you here",
        body,
        "test",
        Value::Null,
        true,
    )
}

/// How many there are of a kind, in words.
fn count(kind: Kind, count: usize, is_first: bool) -> Option<String> {
    let one = match (kind, count, is_first) {
        (_, 0, _) => return None,
        (Kind::NeedsYou, 1, true) => "An agent needs you".into(),
        (Kind::Failed, 1, true) => "An agent has failed".into(),
        (Kind::Done, 1, true) => "An agent is done".into(),
        (Kind::NeedsYou, n, _) => format!("{n} agents need you"),
        (Kind::Failed, n, true) => format!("{n} agents have failed"),
        (Kind::Done, n, true) => format!("{n} agents are done"),
        (Kind::Failed, 1, false) => "1 has failed".into(),
        (Kind::Done, 1, false) => "1 is done".into(),
        (Kind::Failed, n, false) => format!("{n} have failed"),
        (Kind::Done, n, false) => format!("{n} are done"),
    };
    Some(one)
}

fn cut(name: &str) -> String {
    match name.char_indices().nth(MOST_OF_NAME) {
        Some((at, _)) => format!("{}…", &name[..at]),
        None => name.to_owned(),
    }
}

/// What is said of `items`. `systems` are the names of those that are still this
/// user's, and `named` those that may be named.
///
/// One that is new comes alone. Several take the place of the several before them,
/// so they are all that wait, also those that were told already.
pub(super) fn of(
    items: &[Item],
    systems: &HashMap<SystemId, String>,
    named: &HashSet<SystemId>,
) -> Option<Message> {
    let mut items: Vec<&Item> = items
        .iter()
        .filter(|item| systems.contains_key(&item.system))
        .collect();
    if items.iter().filter(|item| item.is_new).count() < 2 {
        items.retain(|item| item.is_new);
    }
    let mut title: Vec<String> = Vec::new();
    for kind in [Kind::NeedsYou, Kind::Failed, Kind::Done] {
        let of_kind = items.iter().filter(|item| item.kind == kind).count();
        title.extend(count(kind, of_kind, title.is_empty()));
    }
    let with_names = items.iter().filter(|item| named.contains(&item.system));
    let mut names: Vec<String> = with_names
        .take(MOST_NAMED)
        .map(|item| {
            let system = cut(&systems[&item.system]);
            match &item.name {
                Some(name) => format!("\"{}\" on {system}", cut(name)),
                None => format!("A terminal on {system}"),
            }
        })
        .collect();
    let others = items.len() - names.len();
    if others > 0 && !names.is_empty() {
        names.push(format!("and {others} more"));
    }
    let (tag, open) = match items[..] {
        [] => return None,
        [one] => (
            one.terminal.0.to_string(),
            json!({ "system": one.system.0, "terminal": one.terminal.0 }),
        ),
        _ => ("several".into(), Value::Null),
    };
    let is_urgent = items.iter().any(|item| item.kind == Kind::NeedsYou);
    let said = message(&title.join(", "), &names.join("\n"), &tag, open, is_urgent);
    debug_assert!(said.text.len() <= LONGEST);
    Some(said)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::terminals::TerminalId;

    fn item(kind: Kind, n: u128, name: Option<&str>) -> Item {
        Item {
            kind,
            system: SystemId(Uuid::from_u128(1 + n / 10)),
            terminal: TerminalId(Uuid::from_u128(n)),
            name: name.map(Into::into),
            is_new: true,
        }
    }

    fn old(kind: Kind, n: u128, name: Option<&str>) -> Item {
        Item {
            is_new: false,
            ..item(kind, n, name)
        }
    }

    fn said(items: &[Item], named: &[u128]) -> Option<Value> {
        let id = |n: u128| SystemId(Uuid::from_u128(n));
        let systems = HashMap::from([(id(1), "notebook".into()), (id(2), "box".into())]);
        let named = named.iter().map(|n| id(*n)).collect();
        let said = of(items, &systems, &named)?;
        Some(serde_json::from_slice(&said.text).unwrap())
    }

    #[test]
    fn one_is_said_with_its_name_and_opens_its_terminal() {
        for (kind, title) in [
            (Kind::NeedsYou, "An agent needs you"),
            (Kind::Failed, "An agent has failed"),
            (Kind::Done, "An agent is done"),
        ] {
            let said = said(&[item(kind, 1, Some("review"))], &[1]).unwrap();
            let (system, terminal) = (Uuid::from_u128(1), Uuid::from_u128(1));
            assert_eq!(
                said,
                json!({ "title": title, "body": "\"review\" on notebook", "tag": terminal,
                        "open": { "system": system, "terminal": terminal } })
            );
        }
    }

    #[test]
    fn several_are_counted_and_open_the_overview() {
        let names = ["a", "b", "c", "d"];
        let need: Vec<Item> = (1..)
            .zip(names)
            .map(|(n, name)| item(Kind::NeedsYou, n, Some(name)))
            .collect();
        let all = said(&need, &[1]).unwrap();
        assert_eq!(all["title"], "4 agents need you");
        let body = "\"a\" on notebook\n\"b\" on notebook\n\"c\" on notebook\nand 1 more";
        assert_eq!(all["body"], body);
        assert_eq!(
            (&all["tag"], &all["open"]),
            (&json!("several"), &Value::Null)
        );
        let mixed = [
            item(Kind::NeedsYou, 1, None),
            item(Kind::Failed, 2, Some("b")),
            item(Kind::Done, 3, Some("c")),
            item(Kind::Done, 4, Some("d")),
        ];
        let title = "An agent needs you, 1 has failed, 2 are done";
        assert_eq!(said(&mixed, &[1]).unwrap()["title"], title);
        assert_eq!(
            said(&mixed[1..], &[1]).unwrap()["title"],
            "An agent has failed, 2 are done"
        );
    }

    /// "Several" takes the place of the one before it.
    #[test]
    fn several_are_all_that_wait_and_one_is_said_alone() {
        let mut all = vec![
            item(Kind::NeedsYou, 1, Some("a")),
            old(Kind::NeedsYou, 2, Some("b")),
            old(Kind::Done, 3, Some("c")),
        ];
        let one = said(&all, &[1]).unwrap();
        assert_eq!(one["title"], "An agent needs you");
        assert_eq!(one["body"], "\"a\" on notebook");
        assert_eq!(one["tag"], json!(Uuid::from_u128(1)));
        all.insert(1, item(Kind::NeedsYou, 4, Some("d")));
        let more = said(&all, &[1]).unwrap();
        assert_eq!(more["title"], "3 agents need you, 1 is done");
        let body = "\"a\" on notebook\n\"d\" on notebook\n\"b\" on notebook\nand 1 more";
        assert_eq!(more["body"], body);
        assert_eq!(said(&all[2..], &[1]), None);
    }

    #[test]
    fn names_are_left_out_where_that_is_wanted() {
        let two = [
            item(Kind::NeedsYou, 1, Some("SECRET")),
            item(Kind::NeedsYou, 11, Some("b")),
        ];
        let some = said(&two, &[2]).unwrap();
        assert_eq!(some["body"], "\"b\" on box\nand 1 more");
        let none = said(&two, &[]).unwrap();
        assert_eq!(
            (&none["title"], &none["body"]),
            (&json!("2 agents need you"), &json!(""))
        );
        assert!(!format!("{some}{none}").contains("SECRET"));
    }

    #[test]
    fn what_is_on_a_system_that_is_not_theirs_any_more_is_not_said() {
        assert_eq!(
            said(&[item(Kind::NeedsYou, 25, Some("x"))], &[1, 2, 3]),
            None
        );
        let two = [
            item(Kind::NeedsYou, 25, Some("x")),
            item(Kind::Done, 1, Some("y")),
        ];
        assert_eq!(said(&two, &[1, 2, 3]).unwrap()["title"], "An agent is done");
    }

    #[test]
    fn the_longest_names_fit() {
        let long = "\u{1f600}\"".repeat(200);
        let id = |n: u128| SystemId(Uuid::from_u128(n));
        let systems = HashMap::from([(id(1), long.clone())]);
        let items: Vec<Item> = (0..9)
            .map(|n| item(Kind::NeedsYou, n, Some(&long)))
            .collect();
        let said = of(&items, &systems, &HashSet::from([id(1)])).unwrap();
        assert!(said.text.len() <= LONGEST, "{}", said.text.len());
    }
}
