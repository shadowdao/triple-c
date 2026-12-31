//! The copies of all projects: what the page is told and may ask for, the runs
//! that go on without it, and the passes in the keychain.
//!
//! What is there after a restart of the app is what lies on the disk (the plan
//! and a bundle) and in the keychain (address and pass). Nothing goes on by
//! itself then: the person may have started the app for something else.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::client::{self, Address, Client, Refusal, Room, Secret};
use super::copying::Copying;
use super::error::{MoveError, OverLimit};
use super::folders::choose::{Amount, Choice as FolderChoice};
use super::folders::later::Here;
use super::folders::offered::Offered;
use super::folders::shown::{self, Runs, Shown};
use super::folders::{self, Folders};
use super::inside::Inside;
use super::inventory::{self, Inventory, Known};
use super::plan::{self, Choice, OfProject, Plan};
use super::problem::{Problem, NO_FILES};
use super::rules;
use super::run::{Halt, Job, Lack, Notes, Outcome, Progress, Run, Source, Timing};
use super::store::{self, Folder, Hold};
use crate::storage::secure;

const SECRET: &str = "web-copy-pass";
/// How long somebody waits for "Cancel".
const PATIENCE: Duration = Duration::from_secs(20);
/// How long the removal of a project may wait for the service.
const LAST_WORD: Duration = Duration::from_secs(5);

/// Where the passes are.
pub enum Keep {
    Keychain,
    #[cfg(test)]
    Memory(Arc<Mutex<HashMap<String, String>>>),
    #[cfg(test)]
    Broken,
}

impl Keep {
    fn save(&self, project_id: &str, text: &str) -> Result<(), String> {
        match self {
            Keep::Keychain => secure::store_project_secret(project_id, SECRET, text),
            #[cfg(test)]
            Keep::Memory(all) => {
                let mut all = all.lock().unwrap();
                all.insert(project_id.to_string(), text.to_string());
                Ok(())
            }
            #[cfg(test)]
            Keep::Broken => Err("no keychain".to_string()),
        }
    }

    fn load(&self, project_id: &str) -> Result<Option<String>, String> {
        match self {
            Keep::Keychain => secure::get_project_secret(project_id, SECRET),
            #[cfg(test)]
            Keep::Memory(all) => Ok(all.lock().unwrap().get(project_id).cloned()),
            #[cfg(test)]
            Keep::Broken => Err("no keychain".to_string()),
        }
    }

    fn remove(&self, project_id: &str) {
        let removed = match self {
            Keep::Keychain => secure::delete_project_secret(project_id, SECRET),
            #[cfg(test)]
            Keep::Memory(all) => {
                all.lock().unwrap().remove(project_id);
                Ok(())
            }
            #[cfg(test)]
            Keep::Broken => Err("no keychain".to_string()),
        };
        if let Err(error) = removed {
            log::warn!("Copy to Triple-C Web: the pass stays in the keychain: {error}");
        }
    }
}

/// In the keychain, together: a pass must only ever go to the address it is from.
/// It has no `Debug`.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    address: String,
    pass: String,
    copy: String,
    system: String,
    account: String,
    project: String,
    /// None: somebody still has to press "Start".
    notes: Option<Notes>,
}

impl Kept {
    fn to(&self) -> Option<To> {
        Some(To {
            host: Address::parse(&self.address)?.host(),
            system: self.system.clone(),
            account: self.account.clone(),
        })
    }

    fn client(&self) -> Option<Client> {
        let address = Address::parse(&self.address)?;
        Client::new(address, Secret::pass(&self.pass)?).ok()
    }
}

/// Where it goes. `system` and `account` are what the service says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct To {
    pub host: String,
    pub system: String,
    pub account: String,
}

/// What the page is shown. Neither code nor pass, and no address but the host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum View {
    #[default]
    None,
    /// It is known where to, and nothing was sent yet.
    SignedIn {
        to: To,
        needed: u64,
        /// None if the system could not be asked: see `trouble`.
        free: Option<u64>,
        conversations: Option<u64>,
        has_memory: bool,
        trouble: Option<Problem>,
        /// Only with files of the project.
        #[serde(skip_serializing_if = "Option::is_none")]
        files: Option<Box<OfFiles>>,
    },
    Going {
        to: To,
        progress: Progress,
    },
    Stopped {
        /// None: the pass is gone, so nobody knows any more.
        to: Option<To>,
        problem: Problem,
        can_continue: bool,
        can_cancel: bool,
        /// The service has nothing of it any more, or cannot be told: it can only
        /// be put away here.
        can_forget: bool,
        /// Continue then needs the number of files that are missing.
        #[serde(skip_serializing_if = "Option::is_none")]
        missing: Option<Box<Lack>>,
    },
    Done {
        to: To,
        outcome: Box<Outcome>,
        /// The service was not heard to say so: the copy may have been taken
        /// back at that moment.
        is_unseen: bool,
    },
}

/// Whether files of the project can go there, and under which names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OfFiles {
    /// None if the system could not be asked. Nothing begins before it is known.
    pub is_possible: Option<bool>,
    /// On the disk with the projects of the system.
    pub needed: u64,
    pub free: Option<u64>,
    /// Folders and loose files that are there already.
    pub taken: Vec<Taken>,
    /// It could be copied without the files.
    pub has_more: bool,
}

/// Ours goes beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Taken {
    pub name: String,
    pub is_folder: bool,
    /// How ours will be called. None: no name is free, or it is a loose file, which stays out.
    pub to: Option<String>,
}

impl OfFiles {
    fn of(plan: &Plan) -> Option<OfFiles> {
        let needed = plan.project.as_ref()?.needed();
        Some(OfFiles {
            needed,
            has_more: plan.seen_files_at_home() > 0,
            ..OfFiles::default()
        })
    }
}

/// What the page asks before anybody signs in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Checked {
    pub folders: Vec<CheckedFolder>,
    pub files: u64,
    pub bytes: u64,
    /// Nobody said yes to these, and they can run something by themselves. As it is they stay,
    /// and are not in the numbers above.
    pub runs: Vec<Runs>,
    /// The project may need these there.
    pub here: Here,
    /// Repositories that come without their history only because nobody said yes to it.
    pub without_yes: Vec<shown::Thing>,
    pub over: Option<OverLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckedFolder {
    pub path: String,
    #[serde(flatten)]
    pub amount: Amount,
}

/// [`store::DONE`]: the pass is gone by then, and with it the address in the keychain.
#[derive(Clone, Serialize, Deserialize)]
struct Done {
    version: u32,
    to: To,
    address: String,
    outcome: Box<Outcome>,
    #[serde(default)]
    is_unseen: bool,
}

impl Done {
    /// As long as nobody has heard the service.
    fn of(to: &To, address: &str, outcome: Outcome) -> Done {
        Done {
            version: VERSION,
            to: to.clone(),
            address: address.to_string(),
            outcome: Box::new(outcome),
            is_unseen: true,
        }
    }
}

const VERSION: u32 = 1;
const ELSEWHERE: &str = "Another window of Triple-C is copying this project. It goes on there.";
/// How often somebody who has just let go is waited for.
const HOLD_TRIES: u32 = 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Doing {
    /// Nothing, or something that whoever comes next waits for.
    #[default]
    Other,
    /// Nothing is lost if somebody ends it.
    Looking,
    /// Also when only asking how much room there is.
    AskingRoom,
    SigningIn,
}

#[derive(Default)]
struct Entry {
    view: View,
    /// What `view` is about: another window may have ended that one, and begun another.
    copy: Option<String>,
    /// What came of it, while the service hears that it can end it.
    placed: Option<Done>,
    /// Only for "Open" at the end.
    address: Option<Address>,
    /// Ends what is being done. Signing in only with the project.
    stop: CancellationToken,
    doing: Doing,
    run: Option<JoinHandle<()>>,
    /// What was found in the project's folders, as long as the page asks about it.
    folders: Option<Box<Found>>,
    /// Raised when the page is gone or looks anew: whoever has taken `folders` out by then
    /// must not put it back.
    looks: u64,
    /// Commands for one project come one after another.
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// What was found in the folders, and what of it was shown.
struct Found {
    folders: Folders,
    offered: Offered,
}

impl Found {
    fn is_shown(&self, choice: &FolderChoice) -> Result<(), MoveError> {
        self.offered.unseen(choice).map_or(Ok(()), |path| {
            Err(MoveError::NotShown {
                name: shown::name(path),
            })
        })
    }
}

/// `Found` for as long as a command needs it, so that nobody else changes it meanwhile. It is
/// there again afterwards, also if the command was ended.
struct Borrowed<'a> {
    copies: &'a Copies,
    project_id: &'a str,
    looks: u64,
    found: Option<Box<Found>>,
}

impl Drop for Borrowed<'_> {
    fn drop(&mut self) {
        if let Some(found) = self.found.take() {
            self.copies.put_back(self.project_id, self.looks, found);
        }
    }
}

/// For what needs nothing of the project any more.
struct Nowhere;

impl Source for Nowhere {
    async fn inside(&self) -> Result<Inside, MoveError> {
        Err(MoveError::NotRunning)
    }
    fn known(&self) -> Known {
        Known::default()
    }
    fn name(&self) -> String {
        String::new()
    }
}

type Tell = Arc<dyn Fn(&str, &View) + Send + Sync>;

pub struct Copies {
    root: Option<PathBuf>,
    keep: Keep,
    timing: Timing,
    tell: Tell,
    entries: Mutex<HashMap<String, Entry>>,
}

fn look_again() -> String {
    "Look through the project's folders again.".to_string()
}

fn no_copy() -> String {
    MoveError::NoCopy.to_string()
}

impl Copies {
    pub fn new(tell: Tell) -> Arc<Copies> {
        Arc::new(Copies {
            root: store::root().ok(),
            keep: Keep::Keychain,
            timing: Timing::default(),
            tell,
            entries: Mutex::default(),
        })
    }

    #[cfg(test)]
    pub fn for_tests(root: PathBuf, keep: Keep, timing: Timing, tell: Tell) -> Arc<Copies> {
        Arc::new(Copies {
            root: Some(root),
            keep,
            timing,
            tell,
            entries: Mutex::default(),
        })
    }

    #[cfg(test)]
    pub fn kept_text(&self, project_id: &str) -> Option<String> {
        self.keep.load(project_id).unwrap()
    }

    #[cfg(test)]
    pub fn kept_for_tests(&self) -> Keep {
        match &self.keep {
            Keep::Memory(all) => Keep::Memory(all.clone()),
            _ => Keep::Broken,
        }
    }

    /// As when the app is closed.
    #[cfg(test)]
    pub async fn kill_for_tests(&self, project_id: &str) {
        self.end_run(project_id).await;
    }

    fn root(&self) -> Result<&PathBuf, MoveError> {
        self.root.as_ref().ok_or(MoveError::Disk {
            kind: "no data folder".to_string(),
        })
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn with<T>(&self, project_id: &str, change: impl FnOnce(&mut Entry) -> T) -> T {
        change(self.entries().entry(project_id.to_string()).or_default())
    }

    fn show(&self, project_id: &str, view: View) -> View {
        self.with(project_id, |entry| entry.view = view.clone());
        (self.tell)(project_id, &view);
        view
    }

    /// Ends what is only asked or looked through, and waits until it is our turn.
    /// Not a sign-in: the code would be used, and nobody would have the pass.
    async fn turn(
        &self,
        project_id: &str,
    ) -> (tokio::sync::OwnedMutexGuard<()>, CancellationToken) {
        let turn = self.with(project_id, |entry| {
            if matches!(entry.doing, Doing::Looking | Doing::AskingRoom) {
                entry.stop.cancel();
            }
            entry.turn.clone()
        });
        let guard = turn.lock_owned().await;
        let stop = CancellationToken::new();
        self.with(project_id, |entry| {
            (entry.stop, entry.doing) = (stop.clone(), Doing::Other);
        });
        (guard, stop)
    }

    /// Nothing waits for a command that takes long.
    pub fn view(&self, project_id: &str) -> View {
        let there = self.with(project_id, |entry| entry.view.clone());
        match there {
            View::None => self.found(project_id),
            there => there,
        }
    }

    fn folder(&self, project_id: &str) -> Result<Folder, MoveError> {
        Folder::of(self.root()?, project_id)
    }

    fn on_disk(&self, project_id: &str) -> Option<Copying> {
        Copying::open(self.root().ok()?, project_id).ok().flatten()
    }

    /// Only this window works on the copy as long as it has the answer. If it is
    /// another one's, or another copy than was shown here: what is there now.
    async fn hold(&self, project_id: &str) -> Result<Result<Hold, View>, String> {
        let folder = self.folder(project_id)?;
        let mut tries = 0;
        let hold = loop {
            if let Some(hold) = folder.hold()? {
                break hold;
            }
            tries += 1;
            if tries >= HOLD_TRIES {
                return Ok(Err(self.look_anew(project_id)));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let there = self.on_disk(project_id);
        let there = there.as_ref().map(|copying| copying.move_id());
        if self.with(project_id, |entry| entry.copy.as_deref() == there) {
            return Ok(Ok(hold));
        }
        drop(hold);
        Ok(Err(self.look_anew(project_id)))
    }

    fn look_anew(&self, project_id: &str) -> View {
        self.with(project_id, |entry| {
            (entry.view, entry.copy) = (View::None, None);
        });
        let view = self.found(project_id);
        (self.tell)(project_id, &view);
        view
    }

    /// What an earlier run of the app has left, or another window does. The
    /// keychain is only asked if there is something, since some of them ask the
    /// person each time.
    fn found(&self, project_id: &str) -> View {
        let Ok(folder) = self.folder(project_id) else {
            return View::None;
        };
        let is_held = folder.is_held();
        let open = self.on_disk(project_id);
        if is_held {
            // Asked again the next time.
            return match open {
                None => View::None,
                Some(_) => View::Stopped {
                    to: None,
                    problem: Problem::new("elsewhere", ELSEWHERE),
                    can_continue: false,
                    can_cancel: false,
                    can_forget: false,
                    missing: None,
                },
            };
        }
        if let Some(done) = folder
            .load::<Done>(store::DONE)
            .ok()
            .flatten()
            .filter(|done| done.version == VERSION)
        {
            // The program died before it had put the rest away. The service may not
            // know that all is well, and ends the copy by itself then.
            if open.is_some() {
                self.keep.remove(project_id);
                let _ = folder.clear_but(&[store::DONE]);
            }
            let view = View::Done {
                to: done.to,
                outcome: done.outcome,
                is_unseen: done.is_unseen,
            };
            return self.with(project_id, |entry| {
                if entry.view == View::None {
                    entry.view = view;
                    entry.copy = None;
                    entry.address = Address::parse(&done.address);
                }
                entry.view.clone()
            });
        }
        let Some(copying) = open else {
            return View::None;
        };
        self.with(project_id, |entry| {
            if entry.view == View::None {
                entry.copy = Some(copying.move_id().to_string());
            }
        });
        let stopped = |to, code: &str, text: &str, can_continue| View::Stopped {
            to,
            problem: Problem::new(code, text),
            can_continue,
            can_cancel: can_continue,
            can_forget: !can_continue,
            missing: None,
        };
        let view = match self.kept(project_id) {
            Err(_) => {
                // Asked again the next time: it may have been locked.
                return stopped(
                    None,
                    "keychain",
                    "A copy of this project is not finished, but the keychain of this computer, which has the sign-in for it, does \
                     not open. Unlock it, then close and open this again.",
                    false,
                );
            }
            Ok(kept) if kept.as_ref().is_none_or(|kept| kept.copy != copying.move_id()) => stopped(
                None,
                "no-pass",
                "A copy of this project is not finished, but the sign-in for it is gone from the keychain of this computer. Cancel \
                 it on the page of the system, too, and begin again with a new code.",
                false,
            ),
            Ok(None) => return View::None,
            Ok(Some(kept)) => match (kept.to(), kept.notes) {
                (Some(to), None) => View::SignedIn {
                    to,
                    needed: copying.plan().needed(),
                    free: None,
                    conversations: None,
                    has_memory: true,
                    trouble: None,
                    files: OfFiles::of(copying.plan()).map(Box::new),
                },
                (to, _) => stopped(
                    to,
                    "app-ended",
                    "A copy of this project is not finished. Triple-C was closed meanwhile, or it has stopped in another window.",
                    true,
                ),
            },
        };
        self.with(project_id, |entry| {
            // Unless a command was faster.
            if entry.view == View::None {
                entry.view = view;
            }
            entry.view.clone()
        })
    }

    fn kept(&self, project_id: &str) -> Result<Option<Kept>, String> {
        let text = self.keep.load(project_id)?;
        // One that nobody can read is none.
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub async fn look(&self, project_id: &str, source: impl Source) -> Result<Inventory, String> {
        self.looking(project_id, async {
            let inside = source.inside().await?;
            inventory::look(&inside, &source.known()).await
        })
        .await
    }

    /// The same for the folders of the project. It is kept: whatever is chosen is chosen of
    /// just that.
    pub async fn look_files(&self, project_id: &str, source: impl Source) -> Result<Shown, String> {
        let number = self.with(project_id, |entry| {
            entry.folders = None;
            entry.looks += 1;
            entry.looks
        });
        let look = async {
            let inside = source.inside().await?;
            folders::look(&inside).await
        };
        let found = self.looking(project_id, look).await?;
        let shown = found.shown();
        let found = Found {
            offered: Offered::of(&shown),
            folders: found,
        };
        self.put_back(project_id, number, Box::new(found));
        Ok(shown)
    }

    /// How much these ticks are, and what needs a yes.
    pub async fn check_files(
        &self,
        project_id: &str,
        source: impl Source,
        choice: &FolderChoice,
    ) -> Result<Checked, String> {
        // Taken when it is our turn: an earlier question, which this one ends, has it until then.
        let checked = self.looking(project_id, async {
            let Some(mut taken) = self.taken(project_id) else {
                return Ok(None);
            };
            let found = taken.found.as_mut().ok_or(MoveError::Unexpected)?;
            found.is_shown(choice)?;
            let inside = source.inside().await?;
            let chosen = found.folders.choose(&inside, choice).await;
            Ok(Some(chosen.map(|chosen| {
                found
                    .offered
                    .ask(choice, chosen.open_runs.iter().map(|(_, path)| path));
                let is_chosen = |name: &str| choice.folders.contains(name);
                let (comes, _) = found.folders.with_history(is_chosen, choice);
                let runs = found.folders.asked(chosen.open_runs.iter(), &comes);
                (found.folders.here(&chosen, choice), runs, chosen)
            })))
        });
        let (here, runs, chosen) = match checked.await?.ok_or_else(look_again)? {
            Ok(all) => all,
            Err(MoveError::OverLimit(over)) => {
                return Ok(Checked {
                    over: Some(over),
                    ..Checked::default()
                })
            }
            // Nothing is ticked yet, or not any more.
            Err(MoveError::NothingChosen) => return Ok(Checked::default()),
            Err(error) => return Err(error.into()),
        };
        Ok(Checked {
            files: chosen.files.len() as u64,
            bytes: chosen.files.iter().map(|file| file.size).sum(),
            folders: chosen
                .folders
                .into_iter()
                .map(|(path, amount)| CheckedFolder { path, amount })
                .collect(),
            without_yes: chosen.without_yes.into_iter().map(shown::thing).collect(),
            runs,
            here,
            over: None,
        })
    }

    fn taken<'a>(&'a self, project_id: &'a str) -> Option<Borrowed<'a>> {
        let (found, looks) = self.with(project_id, |entry| (entry.folders.take(), entry.looks));
        Some(Borrowed {
            copies: self,
            project_id,
            looks,
            found: Some(found?),
        })
    }

    fn put_back(&self, project_id: &str, number: u64, folders: Box<Found>) {
        self.with(project_id, |entry| {
            if entry.looks == number {
                entry.folders = Some(folders);
            }
        });
    }

    async fn looking<T>(
        &self,
        project_id: &str,
        look: impl Future<Output = Result<T, MoveError>>,
    ) -> Result<T, String> {
        let under_way = || "A copy of this project is under way already.".to_string();
        // The dialog was closed meanwhile, and opened again. That ends nothing.
        let is_free = || {
            let doing = self.with(project_id, |entry| entry.doing);
            matches!(doing, Doing::Other | Doing::Looking)
                && matches!(self.view(project_id), View::None)
        };
        if !is_free() {
            return Err(under_way());
        }
        let (_turn, stop) = self.turn(project_id).await;
        if !is_free() {
            return Err(under_way());
        }
        self.with(project_id, |entry| entry.doing = Doing::Looking);
        let _claim = super::claim(project_id)?;
        let found = stop.run_until_cancelled(look).await;
        found
            .unwrap_or(Err(MoveError::Interrupted))
            .map_err(String::from)
    }

    /// The page is gone: whoever only looks need not go on.
    pub fn stop_looking(&self, project_id: &str) {
        self.with(project_id, |entry| {
            if entry.doing == Doing::Looking {
                entry.stop.cancel();
            }
            entry.folders = None;
            entry.looks += 1;
        });
    }

    /// Decides what goes, and then uses the code: it must not be used up for
    /// something that cannot be copied at all.
    pub async fn sign_in(
        &self,
        project_id: &str,
        source: impl Source,
        line: &str,
        choice: &Choice,
        files: Option<&FolderChoice>,
    ) -> Result<View, String> {
        let (address, code) = client::read_line(line).map_err(|bad| Problem::from(bad).text)?;
        let (_turn, stop) = self.turn(project_id).await;
        // With a wrong code nobody should have to look through everything again: it is put back.
        let mut taken = match files {
            Some(_) => Some(self.taken(project_id).ok_or_else(look_again)?),
            None => None,
        };
        let of_project = taken.as_mut().and_then(|taken| taken.found.as_deref_mut());
        let of_project = of_project.zip(files);
        self.with(project_id, |entry| entry.doing = Doing::SigningIn);
        let signed = self
            .signed_in(
                project_id,
                source,
                address,
                code,
                (choice, of_project),
                &stop,
            )
            .await;
        self.with(project_id, |entry| {
            entry.doing = Doing::Other;
            if signed.is_ok() {
                entry.folders = None;
            }
        });
        if let Some(taken) = taken.as_mut().filter(|_| signed.is_ok()) {
            taken.found = None;
        }
        drop(taken);
        let (client, to, plan) = signed?;
        // Now the page may go on, whatever the system says.
        self.with(project_id, |entry| entry.doing = Doing::AskingRoom);
        let asked = stop.run_until_cancelled(self.asked(project_id, &client, to, &plan));
        Ok(asked.await.unwrap_or_else(|| self.view(project_id)))
    }

    async fn signed_in(
        &self,
        project_id: &str,
        source: impl Source,
        address: Address,
        code: Secret,
        (choice, files): (&Choice, Option<(&mut Found, &FolderChoice)>),
        stop: &CancellationToken,
    ) -> Result<(Client, To, Plan), String> {
        let stopped = || "This was stopped.".to_string();
        let claim = super::claim(project_id)?;
        let is_free = matches!(self.view(project_id), View::None | View::Done { .. });
        let hold = match self.hold(project_id).await? {
            Ok(hold) if is_free => hold,
            _ => return Err("An earlier copy of this project is not finished.".to_string()),
        };
        let choose = async {
            let inside = source.inside().await?;
            let Some((found, files)) = files else {
                return plan::choose(&inside, &source.known(), choice, None).await;
            };
            found.is_shown(files)?;
            let folders = &mut found.folders;
            let chosen = folders.choose(&inside, files).await?;
            // All that there was can run something.
            if chosen.is_empty() {
                return Err(MoveError::NothingChosen);
            }
            let project = OfProject {
                folders,
                chosen: &chosen,
                choice: files,
            };
            plan::choose(&inside, &source.known(), choice, Some(project)).await
        };
        let plan = stop
            .run_until_cancelled(choose)
            .await
            .ok_or_else(stopped)??;
        let root = self.root()?;
        // Without a keychain the copy could not go on after a restart.
        let no_keychain = |_| {
            "The keychain of this computer does not take the sign-in for the copy, so nothing was begun. Unlock it, then try again."
                .to_string()
        };
        self.keep.save(project_id, "-").map_err(no_keychain)?;

        // For itself: whatever becomes of this, the answer has the pass, without
        // which nobody can cancel what the service has begun.
        let mut signing = tokio::spawn(Client::sign_in(address.clone(), code));
        let signed = tokio::select! {
            signed = &mut signing => signed.unwrap_or(Err(Refusal::Broke)),
            () = stop.cancelled() => {
                self.keep.remove(project_id);
                tokio::spawn(async move {
                    if let Ok(Ok((client, _))) = signing.await {
                        let _ = client.cancel().await;
                    }
                });
                return Err(stopped());
            }
        };
        let (client, about) = match signed {
            Ok(signed) => signed,
            Err(refusal) => {
                self.keep.remove(project_id);
                log::warn!("Copy to Triple-C Web: no sign-in: {refusal}");
                return Err(Problem::signing_in(&refusal).text);
            }
        };
        log::info!("Copy to Triple-C Web: signed in");
        let kept = Kept {
            address: address.as_str().to_string(),
            pass: client.pass().expose().to_string(),
            copy: about.id,
            system: about.system.name,
            account: about.account,
            project: project_name(&source.name()),
            notes: None,
        };
        let begun = Copying::begin(root, project_id, &kept.copy, plan.clone())
            .map_err(String::from)
            .and_then(|_| self.save(project_id, &kept));
        if let Err(error) = begun {
            let _ = tokio::time::timeout(LAST_WORD, client.cancel()).await;
            self.put_away(project_id);
            return Err(error);
        }
        self.with(project_id, |entry| {
            (entry.address, entry.copy) = (Some(address), Some(kept.copy.clone()));
        });
        let to = kept.to().ok_or_else(no_copy)?;
        // Shown before the system is asked, which can take long.
        let view = View::SignedIn {
            to: to.clone(),
            needed: plan.needed(),
            free: None,
            conversations: None,
            has_memory: true,
            trouble: None,
            files: OfFiles::of(&plan).map(Box::new),
        };
        self.show(project_id, view);
        drop((hold, claim));
        Ok((client, to, plan))
    }

    /// How much room there is, once more: somebody may have started the system.
    pub async fn ask_room(&self, project_id: &str) -> Result<View, String> {
        let (_turn, stop) = self.turn(project_id).await;
        if let Err(there) = self.hold(project_id).await? {
            return Ok(there);
        }
        let View::SignedIn { to, .. } = self.view(project_id) else {
            return Ok(self.view(project_id));
        };
        let open = self.on_disk(project_id).ok_or_else(no_copy)?;
        let kept = self.kept(project_id)?.ok_or_else(no_copy)?;
        let client = kept.client().ok_or_else(no_copy)?;
        self.with(project_id, |entry| entry.doing = Doing::AskingRoom);
        let asked = stop.run_until_cancelled(self.asked(project_id, &client, to, open.plan()));
        Ok(asked.await.unwrap_or_else(|| self.view(project_id)))
    }

    /// What the system says of the files: whether they can come, and what is there already.
    async fn asked_of_files(
        client: &Client,
        plan: &Plan,
        room: &Room,
    ) -> Result<Option<Box<OfFiles>>, Refusal> {
        let (Some(files), Some(project)) = (OfFiles::of(plan), &plan.project) else {
            return Ok(None);
        };
        let mut files = OfFiles {
            is_possible: Some(room.formats.contains(&rules::FORMAT_OF_FILES)),
            free: room.workspace_free,
            ..files
        };
        if files.is_possible != Some(true) {
            return Ok(Some(Box::new(files)));
        }
        for names in names_to_ask(project.names()) {
            let places = match client.look(&names).await {
                Ok(places) => places,
                // Switched off just now.
                Err(refusal) if refusal.code() == Some("other_format") => {
                    files.is_possible = Some(false);
                    break;
                }
                Err(refusal) => return Err(refusal),
            };
            let taken = names
                .iter()
                .zip(places)
                .filter(|(_, place)| *place != Some(0));
            files.taken.extend(taken.map(|(name, place)| {
                let is_folder = project.choice.folders.contains(*name);
                Taken {
                    name: shown::name(name),
                    is_folder,
                    to: place.filter(|_| is_folder).map(|place| beside(name, place)),
                }
            }));
        }
        Ok(Some(Box::new(files)))
    }

    async fn asked(&self, project_id: &str, client: &Client, to: To, plan: &Plan) -> View {
        let needed = plan.needed();
        let room = match client.room().await {
            Ok(room) => Self::asked_of_files(client, plan, &room)
                .await
                .map(|files| (room, files)),
            Err(refusal) => Err(refusal),
        };
        let view = match room {
            Err(Refusal::NotLetIn) => View::Stopped {
                to: Some(to),
                problem: Problem::lasting(&Refusal::NotLetIn),
                can_continue: false,
                can_cancel: false,
                can_forget: true, missing: None },
            Ok((room, _)) if !room.formats.contains(&rules::FORMAT) => View::Stopped {
                to: Some(to),
                problem: Problem::new(
                    "other_format",
                    "The app sends copies in a form that this service does not know. Update Triple-C, or ask an administrator to \
                     update the service.",
                ),
                can_continue: false,
                can_cancel: true,
                can_forget: false, missing: None },
            Ok((room, files)) => View::SignedIn {
                files,
                to,
                needed,
                free: room.free,
                conversations: room.conversations,
                has_memory: room.memory,
                trouble: None,
            },
            // It can be started all the same, and waits then.
            Err(refusal) => View::SignedIn {
                to,
                needed,
                free: None,
                conversations: None,
                has_memory: true,
                trouble: Some(Problem::waiting(&refusal)),
                files: OfFiles::of(plan).map(Box::new),
            },
        };
        self.show(project_id, view)
    }

    fn save(&self, project_id: &str, kept: &Kept) -> Result<(), String> {
        let text = serde_json::to_string(kept).map_err(|_| no_copy())?;
        let text = zeroize::Zeroizing::new(text);
        self.keep.save(project_id, &text).map_err(|error| {
            log::warn!("Copy to Triple-C Web: {error}");
            "The keychain of this computer does not take the sign-in for the copy.".to_string()
        })
    }

    pub async fn start(
        self: &Arc<Self>,
        project_id: &str,
        source: impl Source,
        notes: Notes,
    ) -> Result<View, String> {
        let _turn = self.turn(project_id).await;
        let View::SignedIn { files, .. } = self.view(project_id) else {
            return Err(no_copy());
        };
        // Somebody has to have seen first what would go beside something else.
        match files.map(|files| files.is_possible) {
            Some(Some(false)) => return Err(Problem::no_files().text),
            Some(None) => {
                return Err(
                    "The system has to say first whether it can take files. Ask it again."
                        .to_string(),
                )
            }
            _ => {}
        }
        let hold = match self.hold(project_id).await? {
            Ok(hold) => hold,
            Err(there) => return Ok(there),
        };
        let mut kept = self.kept(project_id)?.ok_or_else(no_copy)?;
        kept.notes = Some(notes);
        self.save(project_id, &kept)?;
        self.run(project_id, source, kept, hold, None).await
    }

    /// The service cannot take files yet, and somebody wants the rest all the same. Then it is
    /// a copy as any before.
    pub async fn without_files(
        self: &Arc<Self>,
        project_id: &str,
        source: impl Source,
    ) -> Result<View, String> {
        let (_turn, stop) = self.turn(project_id).await;
        let before = self.view(project_id);
        let is_asked = match &before {
            View::SignedIn { files: Some(_), .. } => true,
            View::Stopped { problem, .. } if problem.code == NO_FILES => false,
            _ => return Err(no_copy()),
        };
        self.end_run(project_id).await;
        let hold = match self.hold(project_id).await? {
            Ok(hold) => hold,
            Err(there) => return Ok(there),
        };
        let kept = self.kept(project_id)?.ok_or_else(no_copy)?;
        let mut open = self.on_disk(project_id).ok_or_else(no_copy)?;
        open.leave_files()?;
        if !is_asked {
            return self.run(project_id, source, kept, hold, None).await;
        }
        drop(hold);
        let client = kept.client().ok_or_else(no_copy)?;
        let to = kept.to().ok_or_else(no_copy)?;
        self.with(project_id, |entry| entry.doing = Doing::AskingRoom);
        let asked = stop.run_until_cancelled(self.asked(project_id, &client, to, open.plan()));
        match asked.await {
            Some(view) => Ok(view),
            // The page must not show files that do not come any more.
            None => Ok(self.look_anew(project_id)),
        }
    }

    /// After it has stopped, or after a restart of the app. `without`: somebody
    /// was shown that so many files are missing, and wants the rest.
    pub async fn resume(
        self: &Arc<Self>,
        project_id: &str,
        source: impl Source,
        without: Option<u64>,
    ) -> Result<View, String> {
        let _turn = self.turn(project_id).await;
        match self.view(project_id) {
            View::Stopped {
                can_continue: true, ..
            } => {}
            there @ View::Going { .. } => return Ok(there),
            _ => return Err(no_copy()),
        }
        self.end_run(project_id).await;
        let hold = match self.hold(project_id).await? {
            Ok(hold) => hold,
            Err(there) => return Ok(there),
        };
        let kept = self.kept(project_id)?.ok_or_else(no_copy)?;
        self.run(project_id, source, kept, hold, without).await
    }

    async fn run(
        self: &Arc<Self>,
        project_id: &str,
        source: impl Source,
        kept: Kept,
        hold: Hold,
        without: Option<u64>,
    ) -> Result<View, String> {
        let claim = super::claim(project_id)?;
        let root = self.root()?.clone();
        let copying = Copying::open(&root, project_id)?
            .filter(|copying| copying.move_id() == kept.copy)
            .ok_or_else(no_copy)?;
        let client = Arc::new(kept.client().ok_or_else(no_copy)?);
        let to = kept.to().ok_or_else(no_copy)?;
        self.with(project_id, |entry| {
            entry.address = Address::parse(&kept.address)
        });

        let (all, id, there) = (self.clone(), project_id.to_string(), to.clone());
        let tell = Arc::new(move |progress: Progress| {
            let view = View::Going {
                to: there.clone(),
                progress,
            };
            all.show(&id, view);
        });
        let (all, id) = (self.clone(), project_id.to_string());
        let (there, address) = (to.clone(), kept.address.clone());
        let placed = Arc::new(move |outcome: Option<&Outcome>| {
            let done = outcome.map(|outcome| Done::of(&there, &address, outcome.clone()));
            all.placed(&id, done);
        });
        self.with(project_id, |entry| entry.placed = None);
        let mut run = Run::new(Job {
            client,
            source,
            root,
            project_id: project_id.to_string(),
            move_id: kept.copy.clone(),
            project: kept.project.clone(),
            notes: kept.notes.unwrap_or(Notes::Beside),
            without,
            timing: self.timing,
            tell,
            placed,
        });
        let view = self.show(
            project_id,
            View::Going {
                to: to.clone(),
                progress: run.progress(&copying),
            },
        );
        let (all, id, address) = (self.clone(), project_id.to_string(), kept.address);
        let task = tokio::spawn(async move {
            let _held = (hold, claim);
            let ended = run.go(copying).await;
            all.ended(&id, to, address, ended);
        });
        self.with(project_id, |entry| entry.run = Some(task));
        Ok(view)
    }

    fn ended(&self, project_id: &str, to: To, address: String, ended: Result<Outcome, Halt>) {
        let stopped = |problem: Problem, can_continue, can_cancel, can_forget| {
            log::warn!("Copy to Triple-C Web: stopped: {}", problem.code);
            View::Stopped {
                to: Some(to.clone()),
                problem,
                can_continue,
                can_cancel,
                can_forget,
                missing: None,
            }
        };
        let view = match ended {
            Ok(outcome) => {
                self.complete(project_id, Done::of(&to, &address, outcome), true);
                return;
            }
            Err(Halt::Unseen(outcome)) => {
                self.complete(project_id, Done::of(&to, &address, *outcome), false);
                return;
            }
            Err(Halt::Stop(problem)) => stopped(problem, true, true, false),
            Err(Halt::Placing(problem)) => stopped(problem, true, false, true),
            Err(Halt::Missing(lack)) => {
                let mut view = stopped(Problem::missing(&lack), true, true, false);
                if let View::Stopped { missing, .. } = &mut view {
                    *missing = Some(lack);
                }
                view
            }
            Err(Halt::Stuck(problem)) => stopped(problem, false, true, false),
            Err(Halt::Over(problem)) => {
                // Nothing of it is good for anything now, conversations least of all.
                self.put_away(project_id);
                stopped(problem, false, false, true)
            }
        };
        self.show(project_id, view);
    }

    /// Written down before the service is told: whatever happens in between,
    /// closing the app or Cancel, it is still known then.
    fn placed(&self, project_id: &str, done: Option<Done>) {
        let noted = self.folder(project_id).and_then(|folder| match &done {
            Some(done) => folder.save(store::DONE, done),
            None => folder.remove(store::DONE),
        });
        if let Err(error) = noted {
            log::warn!("Copy to Triple-C Web: what came of it is not noted: {error}");
        }
        self.with(project_id, |entry| entry.placed = done);
    }

    /// All is there, and nothing of it is needed here any more.
    fn complete(&self, project_id: &str, done: Done, is_heard: bool) -> View {
        let done = Done {
            is_unseen: !is_heard,
            ..done
        };
        log::info!("Copy to Triple-C Web: done");
        // First this: after a crash in between, it is still known.
        let put_away = self.folder(project_id).and_then(|folder| {
            folder.save(store::DONE, &done)?;
            folder.clear_but(&[store::DONE])
        });
        if let Err(error) = put_away {
            // Then it is only shown until the app is closed.
            log::warn!("Copy to Triple-C Web: what came of it is not kept: {error}");
            let _ = self.folder(project_id).and_then(|folder| folder.clear());
        }
        self.keep.remove(project_id);
        self.with(project_id, |entry| {
            (entry.copy, entry.placed) = (None, None);
        });
        let view = View::Done {
            to: done.to,
            outcome: done.outcome,
            is_unseen: done.is_unseen,
        };
        self.show(project_id, view)
    }

    /// The run, and all it holds, is gone afterwards.
    async fn end_run(&self, project_id: &str) {
        let run = self.with(project_id, |entry| entry.run.take());
        if let Some(run) = run {
            run.abort();
            let _ = run.await;
        }
    }

    fn put_away(&self, project_id: &str) {
        self.keep.remove(project_id);
        self.with(project_id, |entry| {
            (entry.copy, entry.placed) = (None, None);
        });
        let cleared = self.folder(project_id).and_then(|folder| folder.clear());
        if let Err(error) = cleared {
            log::warn!("Copy to Triple-C Web: its files stay for now: {error}");
        }
    }

    /// Everywhere: the service has the system remove what came. If all of it is
    /// in its place by then, it is done.
    pub async fn cancel(self: &Arc<Self>, project_id: &str) -> Result<View, String> {
        let (_turn, stop) = self.turn(project_id).await;
        let before = self.view(project_id);
        let to = match &before {
            View::None => return Ok(before),
            View::Done { .. } => return self.seen(project_id).await,
            View::SignedIn { to, .. } | View::Going { to, .. } => Some(to.clone()),
            View::Stopped { to, .. } => to.clone(),
        };
        let kept = self.kept(project_id)?;
        self.end_run(project_id).await;
        // It may have come to its end just before.
        if let View::Done { .. } = self.view(project_id) {
            return Ok(self.view(project_id));
        }
        let hold = match self.hold(project_id).await? {
            Ok(hold) => hold,
            Err(there) => return Ok(there),
        };
        let kept = kept.ok_or_else(no_copy)?;
        let client = kept.client().ok_or_else(no_copy)?;
        // The service was just hearing that it can end it, and nobody knows
        // whether it has: a pass that has ended says nothing about Cancel here.
        if let Some(done) = self.with(project_id, |entry| entry.placed.take()) {
            let told = tokio::time::timeout(PATIENCE, client.finish()).await;
            match told.unwrap_or(Err(Refusal::Slow)) {
                Err(refusal) if refusal.code() == Some("not_placed") => {
                    self.placed(project_id, None);
                }
                // As in `run::finish`: nobody here can know.
                heard => return Ok(self.complete(project_id, done, heard.is_ok())),
            }
        }
        let cancelled = tokio::time::timeout(PATIENCE, client.cancel()).await;
        let refusal = match cancelled.unwrap_or(Err(Refusal::Slow)) {
            Ok(()) | Err(Refusal::NotLetIn) => {
                self.put_away(project_id);
                return Ok(self.show(project_id, View::None));
            }
            Err(refusal) => refusal,
        };
        log::warn!("Copy to Triple-C Web: not cancelled: {refusal}");
        if matches!(refusal.code(), Some("placing" | "placed")) {
            if let Some(view) = self.seen_through(project_id, &kept, hold, &stop).await {
                return Ok(view);
            }
            // Perhaps for ever, so there has to be a way out.
            return Ok(self.show(
                project_id,
                View::Stopped {
                    to,
                    problem: Problem::too_late(),
                    can_continue: true,
                    can_cancel: false,
                    can_forget: true,
                    missing: None,
                },
            ));
        }
        let problem = Problem::new(
            "not-cancelled",
            "The service could not be told to cancel. Try again, or put the copy away here and cancel it on the page of the \
             system.",
        );
        let view = View::Stopped {
            to,
            problem,
            can_continue: kept.notes.is_some(),
            can_cancel: true,
            can_forget: true,
            missing: None,
        };
        Ok(self.show(project_id, view))
    }

    /// Too late for Cancel: if everything is in its place, it only has to be
    /// asked what came of it. None: it is not, or nobody knows.
    async fn seen_through(
        self: &Arc<Self>,
        project_id: &str,
        kept: &Kept,
        hold: Hold,
        stop: &CancellationToken,
    ) -> Option<View> {
        let shown = tokio::time::timeout(PATIENCE, kept.client()?.show()).await;
        shown.ok()?.ok()?.placed?;
        let run = self.run(project_id, Nowhere, kept.clone(), hold, None);
        run.await.ok()?;
        let end = async {
            while let View::Going { .. } = self.view(project_id) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        // After that the page sees for itself how it goes on.
        let _ = tokio::time::timeout(PATIENCE, stop.run_until_cancelled(end)).await;
        Some(self.view(project_id))
    }

    /// Only here: at the end, or when the service cannot be told.
    pub async fn forget(&self, project_id: &str) -> Result<View, String> {
        let _turn = self.turn(project_id).await;
        match self.view(project_id) {
            View::Done { .. } => return self.seen(project_id).await,
            View::Stopped {
                can_forget: true, ..
            } => {}
            _ => return Err(no_copy()),
        }
        self.end_run(project_id).await;
        let _hold = match self.hold(project_id).await? {
            Ok(hold) => hold,
            Err(there) => return Ok(there),
        };
        self.put_away(project_id);
        Ok(self.show(project_id, View::None))
    }

    /// Somebody has read what came of it, and closed it.
    async fn seen(&self, project_id: &str) -> Result<View, String> {
        self.end_run(project_id).await;
        let _hold = match self.hold(project_id).await? {
            Ok(hold) => hold,
            Err(there) => return Ok(there),
        };
        self.folder(project_id)?.clear()?;
        Ok(self.show(project_id, View::None))
    }

    /// The project goes, so nothing of its copy may stay here. The service is
    /// told if it can be reached; if not, the copy there ends by itself.
    pub async fn remove(&self, project_id: &str) {
        self.with(project_id, |entry| entry.stop.cancel());
        let _turn = self.turn(project_id).await;
        self.end_run(project_id).await;
        let is_open = matches!(
            self.view(project_id),
            View::SignedIn { .. } | View::Going { .. } | View::Stopped { .. }
        );
        if is_open {
            let client = self.kept(project_id).ok().flatten();
            if let Some(client) = client.and_then(|kept| kept.client()) {
                let _ = tokio::time::timeout(LAST_WORD, client.cancel()).await;
            }
            self.put_away(project_id);
        }
        self.entries().remove(project_id);
    }

    /// The address that was pasted, without the code.
    pub fn address(&self, project_id: &str) -> Option<String> {
        self.with(project_id, |entry| {
            entry
                .address
                .as_ref()
                .map(|address| address.as_str().to_string())
        })
    }
}

/// The service takes so many names at once, and so many characters as JSON.
pub(super) fn names_to_ask<'a>(names: impl Iterator<Item = &'a String>) -> Vec<Vec<&'a str>> {
    const MOST: usize = 200;
    const MOST_TEXT: usize = 4_096;
    let mut all: Vec<Vec<&str>> = Vec::new();
    let mut length = 0;
    for name in names {
        // With its comma and, at the end, a bracket.
        let more = serde_json::Value::from(name.as_str())
            .to_string()
            .chars()
            .count()
            + 1;
        match all.last_mut() {
            Some(last) if last.len() < MOST && length + more < MOST_TEXT => last.push(name),
            _ => {
                all.push(vec![name]);
                length = 0;
            }
        }
        length += more;
    }
    all
}

/// The name of ours if so many are there: "If the name is taken" in the format.
fn beside(name: &str, place: u32) -> String {
    shown::name(&match place {
        0 | 1 => format!("{name}-desktop"),
        _ => format!("{name}-desktop-{place}"),
    })
}

/// As the service takes it.
fn project_name(name: &str) -> String {
    let name = rules::shown(name, 100);
    match name.is_empty() {
        true => "project".to_string(),
        false => name,
    }
}
