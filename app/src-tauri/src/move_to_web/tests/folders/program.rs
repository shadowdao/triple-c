//! The app and the program in the system have the same rules for names and links,
//! each in its own language. Here they are asked the same.

use std::collections::{HashMap, HashSet};

use super::super::super::folders::{links, names};
use super::*;

/// The same each time: a text that is found has to be found again.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % sides
    }

    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.throw(of.len())]
    }
}

fn may(kind: &str, text: &str) -> bool {
    let is_name = |part: &str| names::is_part(part) && !names::is_like_git(part);
    match kind {
        "place" => names::is_place(text),
        "link" => names::is_link(text),
        "target" => names::is_target(text),
        "address" => names::is_address(text),
        "rule" => names::is_rule(text),
        "ref" => names::is_ref(text),
        "loose" => is_name(text) && names::is_loose(text),
        "git" => names::in_git(text, false).is_some(),
        _ => names::in_git(text, true).is_some(),
    }
}

#[rustfmt::skip]
const PARTS: &[&str] = &[
    "a", "b c", " ", ".", "..", "...", "", "a.", ".a", "-a", "-", ".git", ".GIT", ".git ", ".git.", ".git. .", ".git:x", ".git::$DATA", ".gitx", "x.git",
    "git~1", "GIT~12", "git~", "git~1x", "git~1:x", "git~1 .", ".g\u{131}t", ".G\u{130}T", ".g\u{200d}it", "\u{feff}.git", "x\\.git", ".git\\x", "x\\git~1\\y",
    ".gitmodules", ".GitModules ", "gitmod~4", "gi7eba~1", "gi7eba~", "a\\.gitmodules", ".git\u{17f}", ".gitmodule\u{17f}", "\u{2028}", "a\nb", "a\tb", "\u{7f}",
    "\u{85}", "\u{200d}", "\u{ad}", "\u{e000}", "über", "日本", "🍐", "HEAD", "head", "Head", "commondir", "COMMONDIR", "objects", "refs", "lost+found",
    ".triple-c", ".Triple-C-x", ".triple-cx", "\u{212a}", "a.lock", "a.lockx", "a..b", "a@{b", "@", "a~b", "a^b", "a:b", "a?b", "a*b", "*", "a[b", "a\\b", "'", "\"",
    "refs/heads/x", "replace", "replace/x", "refs/replace/x", "refs/replacex/y", "refs/heads/a.", "+refs", "heads/*", "refs/*", "refs/heads/*/x",
];
#[rustfmt::skip]
const OF_GIT: &[&str] = &[
    "HEAD", "index", "sharedindex.", "logs/HEAD", "logs/", "logs", "refs/", "refs", "heads/x", "stash", "packed-refs", "shallow", "info/exclude", "info/", "config",
    "hooks/x", "objects/", "objects/pack/pack-", ".pack", ".idx", ".rev", "ab", "AB", "/", "lfs/objects/", "0123456789012345678901234567890123456789",
    "01234567890123456789012345678901234567", "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd", "replace/x", "ab/", "x", "\n",
];
#[rustfmt::skip]
const OF_ADDRESS: &[&str] = &[
    "https://git.example.com", "git@git.example.com:", "ssh://git@git.example.com", "https://", "http://", "git://", "ssh://", "file://", "ext::", "HTTPS://", "git", "gardener", "@", ":", "/", "//", "-", "-x", "git.example.com", "a", "[2001:db8::1]", "[]",
    "[", "]", "22", "123456", "0", ".", "..", "~", "%20", "%0a", "%0A", "%00", "?", "#", "'", "\\", "`", "<", " ", "\t", "\n", "ü", "_", "C:", "path/to", "x:y@", "",
];
#[rustfmt::skip]
const OF_RULE: &[&str] = &[
    "+", "refs/", "heads/", "remotes/", "origin/", "*", ":", "/", "a", "replace/", "replace", "tags/", "**", "a*", "x.lock", "-", " ", "", "refs/heads/*", "refs/remotes/origin/*",
];

#[test]
fn both_take_the_same_paths_addresses_and_rules() {
    let mut dice = Dice(20_261_229);
    let mut asked: Vec<(&str, String)> = Vec::new();
    let kinds = [
        "place", "link", "target", "ref", "loose", "git", "worktree", "rule",
    ];
    for part in PARTS {
        asked.extend(kinds.map(|kind| (kind, part.to_string())));
        asked.extend(kinds.map(|kind| (kind, format!("a/{part}"))));
    }
    for (kinds, pieces, between, most) in [
        (
            &["place", "link", "target", "ref", "loose"][..],
            PARTS,
            "/",
            4,
        ),
        (&["place", "target", "ref"][..], PARTS, "", 3),
        (&["git", "worktree"][..], OF_GIT, "", 5),
        (&["address"][..], OF_ADDRESS, "", 7),
        (&["rule"][..], OF_RULE, "", 7),
    ] {
        for _ in 0..20_000 {
            let count = 1 + dice.throw(most);
            let parts: Vec<&str> = (0..count).map(|_| dice.one(pieces)).collect();
            asked.push((dice.one(kinds), parts.join(between)));
        }
    }
    // Lengths: in bytes of UTF-8, or in characters.
    for (kind, before, sizes) in [
        ("place", "a/", &[255, 256][..]),
        ("place", "", &[200, 201][..]),
        ("ref", "a/", &[198, 199, 200, 201][..]),
        ("address", "https://git.example.com/", &[976, 977][..]),
        ("rule", "refs/heads/", &[199, 200, 201][..]),
    ] {
        for size in sizes {
            asked.push((kind, format!("{before}{}", "x".repeat(*size))));
            asked.push((kind, format!("{before}{}x", "ü".repeat(size / 2))));
        }
    }
    for size in [985, 988, 989, 990, 991, 998, 999, 1_000, 1_001] {
        for kind in ["place", "target", "ref"] {
            let mut long = "x/".repeat(size / 2);
            long.truncate(size);
            asked.push((kind, format!("{}y", &long[1..])));
        }
    }
    let theirs = kit(&["names"], &json!(asked));
    let Some(theirs) = theirs else { return };
    let mut counts: HashMap<&str, [usize; 2]> = HashMap::new();
    for ((kind, text), theirs) in asked.iter().zip(theirs.as_array().unwrap()) {
        let ours = may(kind, text);
        assert_eq!(ours, theirs.as_bool().unwrap(), "{kind} {text:?}");
        counts.entry(kind).or_default()[usize::from(ours)] += 1;
    }
    // Both of them were asked often enough.
    let is_enough = |count: &[usize; 2]| count.iter().all(|count| *count >= 100);
    assert!(
        counts.len() == 9 && counts.values().all(is_enough),
        "{counts:?}"
    );
}

#[test]
fn both_follow_links_to_the_same_places_and_see_the_same_that_can_run() {
    #[rustfmt::skip]
    const NAMES: &[&str] = &[
        "a", "b", "c", ".claude", ".vscode", "settings.json", "tasks.json", ".mcp.json", ".envrc", "HEAD", "objects", "refs", "commondir", ".git",
        ".claude/skills", ".claude/agents", ".claude/commands", "skills", "packed-refs",
        "mise.toml", ".mise.toml", "x.code-workspace",
    ];
    let mut dice = Dice(7);
    let mut in_claude = 0;
    let mut asked = Vec::new();
    let mut ours = Vec::new();
    for _ in 0..12_000 {
        let mut paths: Vec<String> = Vec::new();
        for _ in 0..dice.throw(9) {
            let depth = 1 + dice.throw(3);
            let parts: Vec<&str> = (0..depth).map(|_| dice.one(NAMES)).collect();
            let path = format!("shop/{}", parts.join("/"));
            let is_free = paths.iter().all(|one: &String| {
                one != &path
                    && !one.starts_with(&format!("{path}/"))
                    && !path.starts_with(&format!("{one}/"))
            });
            if is_free {
                paths.push(path);
            }
        }
        let (mut links, mut files) = (BTreeMap::new(), HashSet::new());
        for path in paths {
            if dice.throw(2) == 0 || path.contains("/.git") {
                files.insert(path);
                continue;
            }
            let up = ["", "", "../", "../../", "./"][dice.throw(5)];
            let parts: Vec<&str> = (0..1 + dice.throw(3)).map(|_| dice.one(NAMES)).collect();
            let end = ["", "", "/", "/..", "/."][dice.throw(5)];
            links.insert(path, format!("{up}{}{end}", parts.join("/")));
        }
        let mut folders: HashSet<String> = HashSet::from(["shop".to_string()]);
        for path in files.iter().chain(links.keys()) {
            let mut at = path.as_str();
            while let Some((above, _)) = at.rsplit_once('/') {
                folders.insert(above.to_string());
                at = above;
            }
        }
        asked.push(json!({ "links": links, "files": files, "folders": folders }));
        ours.push(links::follow(&links, &files, &folders).ok().map(|leads| {
            let runs = links::runs(&files, &folders, &leads);
            let words: BTreeSet<_> = runs
                .iter()
                .map(|(word, _)| json!(word).to_string())
                .collect();
            let words: Vec<Value> = words.iter().map(|word| word.parse().unwrap()).collect();
            let claude: Vec<Value> = links::in_claude(&files, &folders, &leads)
                .iter()
                .map(|one| {
                    let word = json!(one.word);
                    let kind = word.as_str().unwrap().strip_prefix("claude-").unwrap();
                    json!([kind, one.path, one.real])
                })
                .collect();
            in_claude += usize::from(!claude.is_empty());
            let mut claude: Vec<String> = claude.iter().map(Value::to_string).collect();
            claude.sort_unstable();
            json!({ "leads": leads, "runs": words, "in_claude": claude })
        }));
    }
    let Some(theirs) = kit(&["links"], &json!(asked)) else {
        return;
    };
    let (mut out, mut running) = (0, 0);
    for ((asked, ours), theirs) in asked.iter().zip(ours).zip(theirs.as_array().unwrap()) {
        let ours = ours.unwrap_or(Value::Null);
        let mut theirs = theirs.clone();
        if let Some(all) = theirs.get_mut("in_claude") {
            let texts = all.as_array().unwrap().iter().map(Value::to_string);
            let mut texts: Vec<String> = texts.collect();
            texts.sort_unstable();
            *all = json!(texts);
        }
        assert_eq!(ours, theirs, "{asked}");
        out += usize::from(ours.is_null());
        running += usize::from(ours["runs"].as_array().is_some_and(|runs| !runs.is_empty()));
    }
    let is_enough = out > 300 && running > 300 && in_claude > 100;
    assert!(is_enough, "{out} {running} {in_claude}");
}

/// The kernel follows 40 links, and what comes after those counts too.
#[test]
fn both_give_up_after_as_many_links() {
    let mut asked = Vec::new();
    for count in [38, 39, 40, 41, 60] {
        for end in ["a.txt", "../out"] {
            let mut links: BTreeMap<String, String> = (1..count)
                .map(|number| (format!("shop/{number}"), format!("{}", number + 1)))
                .collect();
            links.insert(format!("shop/{count}"), end.to_string());
            asked.push(links);
        }
    }
    let files = HashSet::from(["shop/a.txt".to_string()]);
    let folders = HashSet::from(["shop".to_string()]);
    let given: Vec<Value> = asked
        .iter()
        .map(|links| json!({ "links": links, "files": files, "folders": folders }))
        .collect();
    let Some(theirs) = kit(&["links"], &json!(given)) else {
        return;
    };
    for (links, theirs) in asked.iter().zip(theirs.as_array().unwrap()) {
        let ours = links::follow(links, &files, &folders).ok();
        let theirs = theirs.get("leads").cloned().unwrap_or_default();
        assert_eq!(json!(ours), theirs, "{}", links.len());
    }
}
