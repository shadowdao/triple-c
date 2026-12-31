//! Each disk lists a folder in an order of its own, and nothing that the app says may depend on it.

use super::super::super::folders::tree::LIST;
use super::random::sh;
use super::*;

/// One thing of the list with all that is in it. The records go through as they are.
struct Thing {
    records: Vec<u8>,
    inside: Vec<Thing>,
}

impl Thing {
    fn is_in_order(&mut self, order: &mut impl FnMut(&mut Vec<Thing>)) {
        order(&mut self.inside);
        for one in &mut self.inside {
            one.is_in_order(order);
        }
    }

    fn write(&self, into: &mut Vec<u8>) {
        into.extend(&self.records);
        for one in &self.inside {
            one.write(into);
        }
    }
}

/// The list as `find` gives it here, and its last record.
fn list(world: &World) -> (Thing, Vec<u8>) {
    let done = Command::new("sh")
        .args(["-c", LIST, "sh"])
        .args([&world.home, &world.workspace])
        .output()
        .unwrap();
    let mut data = Vec::new();
    let mut zipped = flate2::read::GzDecoder::new(&done.stdout[..]);
    std::io::Read::read_to_end(&mut zipped, &mut data).unwrap();
    let mut records: Vec<&[u8]> = data.split_inclusive(|byte| *byte == 0).collect();
    let end = records.pop().unwrap().to_vec();
    assert!(end.starts_with(b"end\t"));
    let root = Thing {
        records: Vec::new(),
        inside: Vec::new(),
    };
    // With how deep each is.
    let mut open = vec![(0, root)];
    let close = |open: &mut Vec<(usize, Thing)>, depth: usize| {
        while open.last().unwrap().0 >= depth {
            let (_, done) = open.pop().unwrap();
            open.last_mut().unwrap().1.inside.push(done);
        }
    };
    for two in records.chunks(2) {
        let path = two[0].splitn(7, |byte| *byte == b'\t').last().unwrap();
        let depth = 1 + path.iter().filter(|byte| **byte == b'/').count();
        close(&mut open, depth);
        let thing = Thing {
            records: two.concat(),
            inside: Vec::new(),
        };
        open.push((depth, thing));
    }
    close(&mut open, 1);
    (open.pop().unwrap().1, end)
}

/// Repositories in each other and beside each other, and of everything that is named more than
/// is named one by one.
fn full_world() -> World {
    let world = World::new();
    world.repository("shop");
    world.repository("shop/-first");
    world.repository("shop/zz/inner");
    world.repository("lib");
    sh(
        &world,
        "cd shop; git -c protocol.file.allow=always submodule --quiet add ../lib sub; git commit -qm sub
         cd sub; git init -q -b main in; cd in; echo x >x; git add .; git commit -qm x; cd ../..
         git worktree add -q ../a-fix; git worktree add -q ../z-fix; git branch more
         for n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25; do
           mkdir -p many/$n/node_modules many/$n/log store/$n.git; echo x >many/$n/node_modules/x; echo x >many/$n/log/y.log
           ln -s /outside many/$n/out; ln -s $PWD/a.txt many/$n/turned; mkfifo many/$n/pipe
           echo x >many/$n/id_rsa; echo x >many/$n/secrets.py; echo '#!/bin/sh' >many/$n/run; chmod +x many/$n/run
           git init -q --bare store/$n.git; mkdir -p many/$n/.claude/skills/s; echo y >many/$n/.claude/skills/s/SKILL.md
           mkdir many/$n/empty many/$n/closed; echo x >many/$n/closed/x; chmod 0 many/$n/closed; git tag \"with,comma$n\"
         done
         echo x >$(printf 'b\\377'); echo yy >$(printf 'b\\376'); echo z >$(printf 'b\\357\\277\\275')
         cd ..; echo x >one.txt; echo x >two.txt; mkdir empty; mkfifo pipe",
    );
    world
}

#[tokio::test]
async fn whatever_the_order_of_a_disk_the_same_is_said() {
    let world = full_world();
    let (mut things, end) = list(&world);
    let mut said: Vec<(String, Vec<String>)> = Vec::new();
    for order in ["as it is", "by name", "reversed", "1", "2", "3", "4"] {
        let mut seed: u64 = order.parse().unwrap_or(0);
        things.is_in_order(&mut |all| match order {
            "as it is" => {}
            "by name" => all.sort_by(|one, other| one.records.cmp(&other.records)),
            "reversed" => {
                all.sort_by(|one, other| other.records.cmp(&one.records));
            }
            _ => {
                for at in (1..all.len()).rev() {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    all.swap(at, (seed >> 33) as usize % (at + 1));
                }
            }
        });
        let mut data = Vec::new();
        things.write(&mut data);
        data.extend(&end);
        let path = put(&world.home, "list", &data);
        world.instead(
            "-ignore_readdir_race",
            &format!("gzip -1 <'{}'", path.display()),
        );

        let mut folders = world.folders().await;
        let shown = folders.shown();
        let tops = shown.folders.iter().map(|one| one.path.clone());
        let mut choice = Choice {
            folders: tops.collect(),
            loose: strings(&["one.txt", "two.txt"]),
            runs: shown
                .runs
                .iter()
                .map(|one| one.thing.path.clone())
                .collect(),
            ..Choice::default()
        };
        for folder in &shown.folders {
            let places = folder.repositories.iter().map(|one| one.thing.path.clone());
            choice.history.extend(places);
        }
        let chosen = ready(folders.choose(&world.inside(), &choice).await);
        let places: Vec<&str> = folder(&shown, "shop")
            .repositories
            .iter()
            .map(|one| one.thing.path.as_str())
            .collect();
        assert_eq!(places[0], "shop");
        let at = |path| places.iter().position(|place| *place == path).unwrap();
        assert!(at("shop/sub") < at("shop/sub/in"), "{places:?}");
        // The outer one is also asked first: all have one time together.
        let asked = folders.repositories.iter();
        let asked: Vec<String> = asked.map(|one| folders.tree.path(one.place)).collect();
        let at = |path| asked.iter().position(|place| place == path).unwrap();
        assert!(at("shop") < at("shop/-first"), "{asked:?}");
        let mut parts = vec![format!("{:#?}", folders.repositories)];
        parts.push(format!("{:#?}", folders.told(&chosen, &choice)));
        parts.push(serde_json::to_string_pretty(&shown).unwrap());
        parts.push(format!("{chosen:#?}"));
        if let Some((first, before)) = said.first() {
            for (now, before) in parts.iter().zip(before) {
                let line = now
                    .lines()
                    .zip(before.lines())
                    .find(|(one, two)| one != two);
                assert!(now == before, "{order}, not as {first}: {line:?}");
            }
        }
        said.push((order.to_string(), parts));
    }
    sh(&world, "chmod 755 shop/many/*/closed");
}
