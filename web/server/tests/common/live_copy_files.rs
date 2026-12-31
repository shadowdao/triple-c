//! A copy with the files of a project, for `a_copy_with_files_from_first_to_last` and its twin
//! with the fake (`live_proxmox.rs`). What the project has is in `made_up_files.py`.

use super::*;

const MADE: &str = include_str!("made_up_files.py");
/// How large the files of the project are, in MiB.
pub const LARGE: u32 = 5_000;
/// The largest file needs more than one bundle also here.
pub const SMALL: u32 = 480;
/// What Claude knows is little: the other test is about that.
const KNOWN: u32 = 1;
/// The largest that a VM of a test may have, in GiB.
const DISK: u32 = 20;

/// All that is in the workspace, by path: what it is with its mode, whose it is, its checksum or
/// where it leads, and its time. Of Git's own folders only that they are there: `GIT` compares them.
type Files = BTreeMap<String, (String, String, String, i64)>;

const LIST_FILES: &str = r#"
import hashlib, json, os, pwd, stat
os.chdir("/workspace")
def tell(path):
    there = os.lstat(path)
    kinds = {stat.S_IFREG: "file", stat.S_IFDIR: "folder", stat.S_IFLNK: "link"}
    kind, sum = kinds.get(stat.S_IFMT(there.st_mode), "other"), ""
    if kind == "file":
        whole = hashlib.sha256()
        with open(path, "rb") as file:
            while piece := file.read(1 << 20):
                whole.update(piece)
        sum = whole.hexdigest()
    if kind == "link":
        sum = os.readlink(path)
    mode = "" if kind == "link" else f" {stat.S_IMODE(there.st_mode):o}"
    print(json.dumps([path, [kind + mode, pwd.getpwuid(there.st_uid).pw_name, sum, int(there.st_mtime)]]))
    if kind == "folder" and os.path.basename(path) != ".git":
        for name in sorted(os.listdir(path)):
            tell(f"{path}/{name}")
for top in sorted(os.listdir(".")):
    # What the service keeps of copies, which it looks after itself.
    if top != ".triple-c-moves":
        tell(top)
"#;

fn read_files(text: &str) -> Files {
    let one = |line| serde_json::from_str::<(String, _)>(line).unwrap();
    text.lines().map(one).collect()
}

/// What git says of a repository, in parts. What was not to come is left out of the changes.
/// It works with a copy of the index, which git would write anew, and so change what is compared.
const GIT: &str = r#"
export GIT_INDEX_FILE=$(mktemp) && cp .git/index "$GIT_INDEX_FILE"
echo "== status"; git status --porcelain
echo "== log"; git log --all --format='%H %P %an %ae %at %s'
echo "== refs"; git for-each-ref; git symbolic-ref HEAD; git stash list --format=%H
echo "== changes"; git diff -- . ':!.vscode' | sha256sum; git diff --cached | sha256sum; git ls-files -s | sha256sum
echo "== whole"; git fsck --full --strict 2>&1 | grep -v dangling || true
"#;

/// What is in the VM before: a folder and a file whose names the project has too, and a
/// repository of its own.
const OWN_FILES: &str = r#"
cd /workspace && mkdir -p shed own && echo 'from before' > shed/old.txt && echo theirs > notes.txt
cd own && echo mine > mine.txt && git init -q && git add -A &&
git -c user.name=Ann -c user.email=ann@example.com commit -q -m Mine && git fsck --full"#;

/// What of the project must not get there.
const STAYS: [&str; 6] = [
    "shop/.env",
    // Its only file stays, so there is nothing to make it for.
    "shop/.vscode",
    "shop/ignored",
    "shop/node_modules",
    "service.pem",
    "vault/.git",
];

/// The ticks of somebody who goes through the steps: all folders, and a yes to one file that can
/// run something. The other one, the keys and the history with a doubt get none.
fn ticks() -> Value {
    json!({
        "folders": ["film", "many", "shed", "shop", "vault"],
        "loose": ["list.txt", "notes.txt"],
        "more": [], "keys": [], "history": [], "runs": ["shop/.envrc"],
    })
}

/// The paths, sorted: what can run something comes in the order in which it was found.
fn names(of: &Value) -> Vec<&str> {
    let all = of.as_array().unwrap().iter();
    let mut names: Vec<_> = all.map(|one| one["path"].as_str().unwrap()).collect();
    names.sort_unstable();
    names
}

impl Sender {
    pub fn with_files(program: PathBuf, megabytes: u32) -> Sender {
        let sender = Sender::new(program, KNOWN);
        let make = ["python3", "-", &megabytes.to_string()];
        sender.project.exec("claude", &make, MADE.as_bytes());
        sender
    }

    fn files(&self) -> Files {
        let list = ["python3", "-I", "-c", LIST_FILES];
        let list = self.project.exec("claude", &list, b"");
        read_files(&String::from_utf8(list).unwrap())
    }

    fn says(&self, script: &str) -> String {
        let said = self.project.exec("claude", &["bash", "-c", script], b"");
        String::from_utf8(said).unwrap()
    }
}

impl Live {
    pub async fn takes_a_large_disk(&mut self) {
        let root = "SELECT id FROM users WHERE is_admin ORDER BY created_at LIMIT 1";
        let root = sqlx::query_scalar(root).fetch_one(&self.setup.pool).await;
        let admin = self.setup.client(root.unwrap()).await;
        let size = json!({ "name": "Large", "cores": 2, "memory_mib": 4096, "data_gib": DISK });
        let path = format!("/api/platforms/{}/sizes", self.platform.id);
        self.size = add(&admin, &path, size).await;
    }
}

impl Copied<'_> {
    async fn files(&self) -> Files {
        read_files(&self.listed(LIST_FILES).await)
    }

    /// Free on the disk with the workspace, and on the one with the home folder, in bytes.
    async fn free(&self) -> [u64; 2] {
        let free = "df -B1 --output=avail /workspace | tail -1; df -B1 --output=avail ~ | tail -1";
        let said = self.inside(free).await;
        let mut each = said.lines().map(|line| line.trim().parse().unwrap());
        [each.next().unwrap(), each.next().unwrap()]
    }

    /// What the app has said last under this name.
    fn heard(&self, what: &str) -> Value {
        let mut said = self.said.iter().rev();
        let said = said.find_map(|said| said.get(what));
        said.unwrap_or_else(|| panic!("the app has not said {what}"))
            .clone()
    }

    pub async fn brings_files(&mut self, sender: &Sender, megabytes: u32) {
        most_memory();
        let start = Instant::now();
        let source = sender.files();
        let bytes = "du -sb /workspace | cut -f1";
        let bytes: u64 = sender.says(bytes).trim().parse().unwrap();
        self.took("the project was listed here", start);
        self.live.says(&format!(
            "the workspace of the project has {} things, {} MiB",
            source.len(),
            bytes >> 20
        ));
        self.inside(OWN_FILES).await;
        let own = "cd /workspace/own && ";
        let own_git = self.inside(&format!("{own}{GIT}")).await;
        // Whatever Git has there, and what is in no listing.
        let before = self.files().await;
        let free = self.free().await;
        self.live.says(&format!(
            "free there: {} MiB for the workspace, {} MiB for the home folder",
            free[0] >> 20,
            free[1] >> 20
        ));
        // All files, once more the largest while it is put together, and some to spare.
        let least = u64::from(megabytes) << 21;
        let has_room = free.iter().all(|free| *free > least);
        assert!(has_room, "a disk of the VM has too little room: {free:?}");

        let disturbed = [(3, Trouble::Service), (5, Trouble::Vm)];
        let start = Instant::now();
        let asked = json!({ "files": ticks() });
        let came = self
            .copy("the copy with files", asked.clone(), &disturbed)
            .await;
        let took = start.elapsed().as_secs_f64();
        println!(
            "{:.1} MiB a second, with all breaks",
            (bytes >> 20) as f64 / took
        );
        let service = most_memory();
        self.was_asked();
        self.is_told(&came["outcome"]);

        self.is_all_there("in the VM").await;
        self.files_are_there(&source, &before).await;
        self.git_is_the_same(sender).await;
        assert_eq!(self.inside(&format!("{own}{GIT}")).await, own_git);
        let mut expected = self.known();
        expected.extend([("folder".to_owned(), 5), ("file".to_owned(), 2)]);
        assert_eq!(self.shown().await, expected);

        self.is_taken_back().await;
        self.is_as_before(&before, "it was taken back").await;

        // Far enough that something is unpacked there.
        let some = bytes / 8 * 5;
        let asked = json!({ "files": ticks(), "cancel_after": some });
        let came = self.copy("the copy that is cancelled", asked, &[]).await;
        let sent = came["cancelled"].as_u64();
        let sent = sent.unwrap_or_else(|| panic!("it was over before it was cancelled"));
        self.live
            .says(&format!("cancelled after {} MiB", sent >> 20));
        assert_eq!(self.newest().await["state"], "cancelled");
        let is_left = "SELECT bool_or(left_over OR work IS NOT NULL) FROM moves";
        let is_over = async || {
            let left = sqlx::query_scalar::<_, bool>(is_left);
            !left.fetch_one(&self.live.setup.pool).await.unwrap()
        };
        self.live
            .until("nothing of it is left to clear", is_over)
            .await;
        let now = self.listing().await;
        assert!(now == self.before, "what Claude knows is not as before");
        self.is_as_before(&before, "it was cancelled").await;
        assert_eq!(self.inside(&format!("{own}{GIT}")).await, own_git);
        // The project itself is as it was, too.
        assert!(sender.files() == source, "the project has changed");

        println!("how long it took:");
        for (what, took) in &self.parts {
            println!("{:>8.1} s  {what}", took.as_secs_f64());
        }
        println!(
            "the service, in one program with this test, needed at most {service} MiB of memory"
        );
    }

    /// What the steps of the dialog have shown before anything was sent.
    fn was_asked(&self) {
        let found = self.heard("found");
        let folders = found["folders"].as_array().unwrap();
        let of = |path: &str| folders.iter().find(|one| one["path"] == path).unwrap();
        assert_eq!(names(&of("shop")["keys"]), ["shop/.env"]);
        assert_eq!(names(&of("shop")["lines"]).len(), 2);
        for (name, needs_yes) in [("shop", false), ("vault", true)] {
            let history = &of(name)["repositories"][0]["history"];
            assert_eq!(history["needs_yes"], needs_yes, "{name}: {history}");
        }
        let checked = self.heard("checked");
        assert_eq!(
            names(&checked["runs"]),
            ["shop/.envrc", "shop/.vscode/tasks.json"]
        );
        assert_eq!(names(&checked["without_yes"]), ["vault"]);
        let agreed = self.heard("agreed");
        assert_eq!(names(&agreed["runs"]), ["shop/.vscode/tasks.json"]);

        let signed = self.heard("signed_in");
        let files = &signed["files"];
        assert_eq!(files["is_possible"], true, "{signed}");
        assert_eq!(signed["trouble"], Value::Null, "{signed}");
        assert!(files["needed"].as_u64() < files["free"].as_u64());
        let taken = json!([
            { "name": "notes.txt", "is_folder": false, "to": null },
            { "name": "shed", "is_folder": true, "to": "shed-desktop" },
        ]);
        let mut said = files["taken"].as_array().unwrap().clone();
        said.sort_by_key(|one| one["name"].as_str().map(str::to_owned));
        assert_eq!(json!(said), taken);
    }

    /// The last page of the dialog.
    fn is_told(&self, outcome: &Value) {
        for none in ["failed", "stayed"] {
            assert_eq!(outcome[none], json!([]), "{none}");
        }
        let folders = outcome["folders"].as_array().unwrap().iter();
        let folders: BTreeMap<_, _> = folders
            .map(|one| (one["name"].as_str().unwrap(), one))
            .collect();
        let status = |name: &str| folders[name]["status"].as_str().unwrap();
        for name in ["film", "many", "shed", "shop", "vault", "list.txt"] {
            assert_eq!(status(name), "placed", "{}", folders[name]);
            assert_eq!(folders[name]["differs"], json!([]), "{name}");
        }
        assert_eq!(status("notes.txt"), "kept");
        assert_eq!(folders["shed"]["to"], "shed-desktop");
        let here = &outcome["here"];
        let of = |what: &str| here[what]["names"].clone();
        assert_eq!(here["files"]["count"], 4, "{here}");
        let files = of("files").to_string();
        for name in [
            "shop/.env\"",
            "shop/.vscode/tasks.json",
            "shop/ignored",
            "service.pem",
        ] {
            assert!(files.contains(name), "{name} is not named: {here}");
        }
        assert_eq!(of("again"), json!(["shop/node_modules"]), "{here}");
        assert_eq!(of("missed"), json!(["shop/.vscode/tasks.json"]), "{here}");
        assert_eq!(of("history"), json!(["vault"]), "{here}");
    }

    /// Every file of the project that was to come, with its content, its rights and its time;
    /// what had to stay is not there, and nothing that was there has changed.
    async fn files_are_there(&mut self, source: &Files, before: &Files) {
        let start = Instant::now();
        let mut now = self.files().await;
        for (path, there) in before {
            let same = now.remove(path);
            // A folder has another time once something is beside what was in it, and none is.
            assert_eq!(same.as_ref(), Some(there), "{path}");
        }
        let is_below = |path: &str, top: &str| {
            let rest = path.strip_prefix(top);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let (mut count, mut wrong) = (0, Vec::new());
        for (path, (kind, _, sum, time)) in source {
            if STAYS.iter().any(|top| is_below(path, top)) || path == "notes.txt" {
                assert!(!now.contains_key(path), "{path} is there");
                continue;
            }
            let place = match path.strip_prefix("shed") {
                Some(rest) => format!("shed-desktop{rest}"),
                None => path.clone(),
            };
            let there = now.remove(&place);
            let is_right = there.as_ref().is_some_and(|there| {
                let is_same = (&there.1[..], &there.2) == ("claude", sum) && there.0 == *kind;
                // Only files keep theirs.
                is_same && (!kind.starts_with("file") || there.3 == *time)
            });
            match is_right {
                true => count += 1,
                false => wrong.push((place, there, (kind, sum, time))),
            }
        }
        let first = &wrong[..wrong.len().min(5)];
        assert!(
            first.is_empty(),
            "{} are not as they should be: {first:#?}",
            wrong.len()
        );
        let more: Vec<_> = now.keys().take(5).collect();
        assert!(more.is_empty(), "nobody has sent these: {more:?}");
        self.took(
            &format!("{count} things of the project are the same"),
            start,
        );
    }

    async fn git_is_the_same(&mut self, sender: &Sender) {
        let start = Instant::now();
        let ask = format!("cd /workspace/shop && {GIT}");
        let (here, there) = (sender.says(&ask), self.inside(&ask).await);
        assert!(here.contains("?? .env\n") && here.contains("refs/heads/side"));
        assert!(here.contains("M  src/part2.txt\n") && here.contains(" M src/part1.txt\n"));
        // What stayed here: Git does not know the one, and misses the other.
        let expected = here.replace("?? .env\n", "");
        let expected = expected.replacen("== status\n", "== status\n D .vscode/tasks.json\n", 1);
        assert_eq!(there, expected);
        assert!(there.ends_with("== whole\n"), "git finds a fault: {there}");
        self.took("git says the same", start);
    }

    async fn is_as_before(&mut self, before: &Files, when: &str) {
        let now = self.files().await;
        let differs = |(path, there): &(&String, &_)| before.get(*path) != Some(*there);
        let new: Vec<_> = now.iter().filter(differs).take(5).collect();
        assert!(new.is_empty(), "after {when} it is not as before: {new:#?}");
        assert_eq!(now.len(), before.len(), "something of before is gone");
        // What the service still keeps is small.
        let left = "du -sm /workspace/.triple-c-moves ~/.claude/.triple-c-moves 2>/dev/null \
                    | awk '{ all += $1 } END { print all + 0 }'";
        let left: u64 = self.inside(left).await.trim().parse().unwrap();
        assert!(left <= 40, "after {when}, {left} MiB of the copy are left");
        self.live.says(&format!(
            "the workspace is as it was, after {when}; {left} MiB are kept of copies"
        ));
    }
}
