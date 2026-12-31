//! The files of a project, with real git and in folders that are made up. What is
//! found is sent to the real program in the end (`arrives`): it compares all of it
//! with what the app said, so that both have to see the same.

use std::collections::BTreeSet;
use std::process::Command;

use serde_json::{json, Value};

use super::super::folders::choose::{Choice, Chosen};
use super::super::folders::history::Open;
use super::super::folders::shown::{Folder, Repository, Shown};
use super::super::folders::{look, look_within, Folders};
use super::*;

pub(super) mod changing;
mod history;
mod hostile;
mod keys;
mod large;
mod left;
mod live;
mod order;
mod program;
mod random;
mod repositories;
mod rules;

const WHO: &[(&str, &str)] = &[
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_AUTHOR_NAME", "Gardener"),
    ("GIT_AUTHOR_EMAIL", "gardener@example.invalid"),
    ("GIT_COMMITTER_NAME", "Gardener"),
    ("GIT_COMMITTER_EMAIL", "gardener@example.invalid"),
    // Else a commit goes on in the background, and newer ones prune worktrees that are not whole
    // there, while a test makes one.
    ("GIT_CONFIG_COUNT", "1"),
    ("GIT_CONFIG_KEY_0", "maintenance.auto"),
    ("GIT_CONFIG_VALUE_0", "false"),
];

/// Real git in a folder, with nothing of whoever runs the tests.
pub(super) fn git(place: &Path, arguments: &[&str]) -> String {
    let done = Command::new("git")
        .args(arguments)
        .current_dir(place)
        .envs(WHO.iter().copied())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "git {arguments:?}: {said}");
    String::from_utf8_lossy(&done.stdout).into_owned()
}

impl World {
    /// A file below `/workspace`.
    pub(super) fn work(&self, path: &str, data: impl AsRef<[u8]>) -> PathBuf {
        put(&self.workspace, path, data)
    }

    pub(super) fn link(&self, path: &str, to: &str) {
        let path = self.workspace.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, path).unwrap();
    }

    pub(super) fn git(&self, place: &str, arguments: &[&str]) -> String {
        git(&self.workspace.join(place), arguments)
    }

    /// An empty repository.
    pub(super) fn init(&self, place: &str) {
        std::fs::create_dir_all(self.workspace.join(place)).unwrap();
        self.git(place, &["init", "-q", "-b", "main"]);
    }

    pub(super) fn commit(&self, place: &str, message: &str) {
        self.git(place, &["add", "-A"]);
        self.git(place, &["commit", "-q", "-m", message]);
    }

    /// One with a few commits, a branch, a stash and work that is not committed.
    pub(super) fn repository(&self, place: &str) {
        self.init(place);
        let at = |path: &str| format!("{place}/{path}");
        self.work(&at("a.txt"), "a\n");
        self.work(&at("gone.txt"), "gone\n");
        self.work(&at("dir/run.sh"), "#!/bin/sh\necho run\n");
        self.runs(&at("dir/run.sh"));
        self.work(&at(".gitignore"), "ignored\n*.log\n");
        self.link(&at("dir/up"), "../a.txt");
        self.commit(place, "first");
        self.git(place, &["branch", "side"]);
        self.work(&at("a.txt"), "stashed\n");
        self.git(place, &["stash", "-q"]);
        self.work(&at("a.txt"), "b\n");
        self.commit(place, "second");
        self.git(place, &["tag", "-a", "v1", "-m", "one"]);
        self.work(&at("a.txt"), "changed\n");
        std::fs::remove_file(self.workspace.join(at("gone.txt"))).unwrap();
        self.work(&at("new file.txt"), "new\n");
        self.work(&at("staged.txt"), "staged\n");
        self.git(place, &["add", "staged.txt"]);
        self.work(&at("ignored/deep/one"), "1");
        self.work(&at("ignored/two"), "22");
        self.work(&at("dir/some.log"), "log");
    }

    fn runs(&self, path: &str) {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.workspace.join(path), mode).unwrap();
    }

    pub(super) async fn folders(&self) -> Folders {
        look(&self.inside()).await.unwrap()
    }

    async fn chosen(&self, choice: &Choice) -> Chosen {
        ready(self.folders().await.choose(&self.inside(), choice).await)
    }

    /// Puts it into another workspace, as the real program does it there, and says
    /// what it says of each. None without a Python that is new enough.
    fn place(&self, chosen: &Chosen) -> Option<(tempfile::TempDir, Vec<Value>)> {
        self.place_with(chosen, |_, _| {})
    }

    /// `change` gets the path of each file and its content.
    fn place_with(
        &self,
        chosen: &Chosen,
        change: impl Fn(&str, &mut Vec<u8>),
    ) -> Option<(tempfile::TempDir, Vec<Value>)> {
        let root = tempfile::tempdir().unwrap();
        let mut sizes: BTreeMap<String, u64> = BTreeMap::new();
        let mut files = Vec::new();
        for (number, file) in chosen.files.iter().enumerate() {
            let mut data = std::fs::read(self.workspace.join(&file.path)).unwrap();
            if file.is_rewritten {
                data = super::super::folders::again::packed_refs(&data);
            }
            change(&file.path, &mut data);
            let from = put(root.path(), &format!("sent/{number}"), &data);
            if let Some((top, _)) = file.path.split_once('/') {
                *sizes.entry(top.to_string()).or_default() += data.len() as u64;
            }
            files.push(json!({
                "path": file.path, "from": from, "time": file.time, "run": file.run,
                "private": file.private,
            }));
        }
        let mut more = chosen.lines();
        for (name, amount) in &chosen.folders {
            let bytes = sizes.get(name).copied().unwrap_or_default();
            more.push(json!({
                "folder": name, "files": amount.files, "bytes": bytes, "links": amount.links,
            }));
        }
        let there = root.path().join("there");
        std::fs::create_dir(&there).unwrap();
        let said = kit(
            &["place", there.to_str().unwrap()],
            &json!({ "files": files, "more": more }),
        )?;
        let items = said["items"].as_array().unwrap().clone();
        Some((root, items))
    }

    /// The same, and nothing may differ. Says where it is.
    async fn arrives(&self, choice: &Choice) -> Option<tempfile::TempDir> {
        self.arrives_as(&self.chosen(choice).await, choice)
    }

    fn arrives_as(&self, chosen: &Chosen, choice: &Choice) -> Option<tempfile::TempDir> {
        let (root, items) = self.place(chosen)?;
        assert_eq!(items.len(), chosen.folders.len() + choice.loose.len());
        for item in &items {
            let is_good = item["status"] == "placed"
                && ["differs", "differs_more", "history", "to", "why"]
                    .iter()
                    .all(|key| item.get(key).is_none());
            assert!(is_good, "{item}");
        }
        Some(root)
    }
}

fn ready(answer: Result<Chosen, MoveError>) -> Chosen {
    let chosen = answer.unwrap();
    assert!(
        chosen.open_runs.is_empty(),
        "asks for {:?}",
        chosen.open_runs
    );
    chosen
}

pub(super) fn strings(all: &[&str]) -> BTreeSet<String> {
    all.iter().map(|one| one.to_string()).collect()
}

/// These folders, and nothing more ticked.
pub(super) fn only(folders: &[&str]) -> Choice {
    Choice {
        folders: strings(folders),
        ..Choice::default()
    }
}

/// The same with a yes to these histories. That of [`World::repository`] always needs one:
/// `gone.txt` is not there any more, so nobody could look into it.
pub(super) fn agreed(folders: &[&str], history: &[&str]) -> Choice {
    Choice {
        history: strings(history),
        ..only(folders)
    }
}

fn files_of(chosen: &Chosen) -> Vec<&str> {
    let all = chosen.files.iter().map(|file| file.path.as_str());
    let mut all: Vec<&str> = all.filter(|path| !path.contains("/.git/")).collect();
    all.sort_unstable();
    all
}

fn folder<'a>(shown: &'a Shown, name: &str) -> &'a Folder {
    let mut all = shown.folders.iter();
    all.find(|one| one.path == name)
        .unwrap_or_else(|| panic!("{name}: {shown:?}"))
}

fn repository<'a>(shown: &'a Shown, place: &str) -> &'a Repository {
    let mut all = shown.folders.iter().flat_map(|one| &one.repositories);
    all.find(|one| one.thing.path == place)
        .unwrap_or_else(|| panic!("{place}: {shown:?}"))
}

/// Asks the program in the system. None without a Python that is new enough; CI has one.
pub(super) fn kit(arguments: &[&str], given: &Value) -> Option<Value> {
    use std::io::Write;
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let is_new = "import sys; sys.exit(sys.version_info < (3, 9))";
    let is_there = Command::new("python3").args(["-I", "-c", is_new]).status();
    if !is_there.is_ok_and(|status| status.success()) {
        return None;
    }
    let mut child = Command::new("python3")
        .args(["-I", "-B"])
        .arg(here.join("src/move_to_web/tests/kit_2.py"))
        .arg(here.join("../../web/server/src/moves"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let given = given.to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(given.as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success());
    Some(serde_json::from_slice(&done.stdout).unwrap())
}
