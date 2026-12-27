//! The kit in a VM, made up: it answers as `src/updates/triple-c-update` does, and each
//! question lets it go one step further.

use std::collections::VecDeque;
use std::time::Instant;

use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

/// What comes instead of a good answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// How `docker run` or the way in ends. The kit was not called.
    Code(i64),
    /// This text. The kit was not called.
    Says(&'static str),
    /// The kit did what it was asked for, and nobody hears it.
    Lost,
}

/// How far a run is when it is asked for. The last one stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Waiting,
    Installing,
    /// The next one is after the start.
    Restarting,
    /// With what came of it, and how many packages stayed old.
    Ended(&'static str, Option<u32>),
}

/// All goes well, with a restart.
pub const WELL: [Stage; 3] = [
    Stage::Installing,
    Stage::Restarting,
    Stage::Ended("ok", Some(0)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lie {
    /// The run waits, also after it was called off.
    Waits,
    /// Only every third question knows the run, so the service goes back and sends it anew.
    Forgets,
}

pub struct Kit {
    /// Each call, from its verb on.
    pub asked: Vec<Vec<String>>,
    /// The next call with this verb goes wrong.
    pub trouble: VecDeque<(&'static str, Trouble)>,
    /// The call with this number goes wrong, counted from 1.
    pub breaks: Option<(usize, Trouble)>,
    /// No call gets an answer, nor reaches the kit.
    pub is_silent: bool,
    /// The same from the moment on at which it has said that a run was cut off.
    pub is_silent_after_cut_off: bool,
    /// It is made up by somebody who does not want the job to end.
    pub lies: Option<Lie>,
    /// What `check` says besides the rest.
    pub facts: Value,
    pub boot: Uuid,
    started: Instant,
    /// How many more questions downloading takes.
    pub preparing: usize,
    /// How long it takes when it is asked for.
    pub prepare_takes: usize,
    pub prepared_at: Option<i64>,
    pub prepare_failed: Option<&'static str>,
    /// One for each run that begins; [`WELL`] if there is none.
    pub scripts: VecDeque<Vec<Stage>>,
    /// The present run: its ID, where it is, and what is still to come.
    pub run: Option<(String, Value, VecDeque<Stage>)>,
    cancelled: Vec<String>,
    forgets: usize,
    /// How often it has begun to install.
    pub installed: usize,
    /// The ID of each run that it took.
    pub runs: Vec<String>,
}

impl Default for Kit {
    /// Nothing is to be installed.
    fn default() -> Kit {
        let mut kit = Kit {
            asked: Vec::new(),
            trouble: VecDeque::new(),
            breaks: None,
            is_silent: false,
            is_silent_after_cut_off: false,
            lies: None,
            facts: Value::Null,
            boot: Uuid::new_v4(),
            started: Instant::now(),
            preparing: 0,
            prepare_takes: 1,
            prepared_at: None,
            prepare_failed: None,
            scripts: VecDeque::new(),
            run: None,
            cancelled: Vec::new(),
            forgets: 0,
            installed: 0,
            runs: Vec::new(),
        };
        kit.waits(0);
        kit
    }
}

impl Kit {
    /// So many packages of the VM can be updated.
    pub fn waits(&mut self, count: u32) {
        let lists_at = Utc::now().timestamp();
        let packages = |count: u32| {
            json!({ "release": "26.04", "waiting": count, "security": count, "held": 0,
                    "kept_back": 0, "lists_at": lists_at })
        };
        let (mut vm, mut workspace) = (packages(count), packages(0));
        vm["kernel"] = "7.0.0-9-generic".into();
        vm["kernel_new"] = "7.0.0-9-generic".into();
        vm["docker"] = "29.1.3-0ubuntu4.1".into();
        vm["docker_ce"] = false.into();
        workspace["claude"] = "2.1.0".into();
        self.facts = json!({
            "vm": vm, "workspace": workspace, "old_runs": false, "still_old": false,
            "works": false, "free_mib": 9000, "boot_free_mib": null, "needs": [],
        });
    }

    /// The verbs that it was called with, in order.
    pub fn verbs(&self) -> Vec<&str> {
        self.asked.iter().map(|call| &*call[0]).collect()
    }

    pub fn count(&self, verb: &str) -> usize {
        self.verbs().iter().filter(|one| **one == verb).count()
    }

    /// The VM was off.
    pub fn starts_anew(&mut self) {
        if self.lies.is_some() {
            return;
        }
        self.boot = Uuid::new_v4();
        self.started = Instant::now();
        self.preparing = 0;
        if let Some((_, said, _)) = &mut self.run {
            if said["step"] == "waiting" {
                said["step"] = "cancelled".into();
            }
        }
    }

    fn clock(&self) -> u64 {
        5000 + self.started.elapsed().as_secs()
    }

    /// Runs what the service sends, and gives what is printed and the exit code. `None` if
    /// nobody hears it.
    pub fn exec(&mut self, command: &[String], env: &[String]) -> Option<(String, i64)> {
        let place = command.iter().position(|word| word == "triple-c-update");
        let place = place.unwrap();
        assert!(command[place - 1].contains("--entrypoint nsenter"));
        assert!(command[place + 1].contains("os.execv"));
        // The kit, and nothing else: no secret of anybody.
        assert_eq!(env, [format!("KIT={}", triple_c_web::updates::kit())]);
        let call = command[place + 2..].to_vec();
        let verb = call[0].clone();
        self.asked.push(call.clone());
        if self.is_silent {
            return None;
        }
        let trouble = self.trouble.iter().position(|(of, _)| *of == verb);
        let trouble = trouble.and_then(|at| self.trouble.remove(at));
        let breaks = self.breaks.filter(|(call, _)| *call == self.asked.len());
        match trouble.or(breaks.map(|(_, trouble)| ("", trouble))) {
            Some((_, Trouble::Code(code))) => return Some((String::new(), code)),
            Some((_, Trouble::Says(text))) => return Some((text.into(), 0)),
            Some((_, Trouble::Lost)) => {
                self.obey(&call);
                return None;
            }
            None => {}
        }
        let said = self.obey(&call);
        self.is_silent |= self.is_silent_after_cut_off && said["run"]["result"] == "cut_off";
        Some((format!("{said}\n"), 0))
    }

    fn obey(&mut self, call: &[String]) -> Value {
        let words: Vec<&str> = call.iter().map(String::as_str).collect();
        match words[..] {
            ["check"] | ["state"] => {
                self.goes_on();
                if self.preparing > 0 {
                    self.preparing -= 1;
                    if self.preparing == 0 && self.prepare_failed.is_none() {
                        self.prepared_at = Some(Utc::now().timestamp());
                    }
                }
            }
            ["prepare"] | ["prepare", "--need", "apt"] => {
                if words.len() > 1 {
                    let now = Utc::now().timestamp();
                    for place in ["vm", "workspace"] {
                        self.facts[place]["lists_at"] = now.into();
                    }
                }
                if self.preparing == 0 {
                    self.preparing = self.prepare_takes;
                }
            }
            ["run", id, boot, until] => self.begins(id, boot, until.parse().unwrap()),
            ["cancel", id] => match &mut self.run {
                Some((own, said, _)) if own == id => {
                    if said["step"] == "waiting" {
                        said["step"] = "cancelled".into();
                    }
                }
                _ => self.cancelled.push(id.into()),
            },
            _ => panic!("{call:?}"),
        }
        let mut said = json!({
            "kit": 1, "boot": self.boot, "clock": self.clock(), "at": Utc::now().timestamp(),
            "preparing": self.preparing > 0, "prepared_at": self.prepared_at,
            "prepare_failed": self.prepare_failed.filter(|_| self.preparing == 0),
            "run": self.run.as_ref().map(|(_, said, _)| said),
        });
        match self.lies {
            None => {}
            Some(Lie::Waits) => {
                if !said["run"].is_null() {
                    said["run"]["step"] = "waiting".into();
                }
            }
            Some(Lie::Forgets) => {
                self.forgets += 1;
                if !self.forgets.is_multiple_of(3) {
                    said["run"] = Value::Null;
                }
            }
        }
        if words == ["check"] {
            let facts = self.facts.as_object().unwrap().clone();
            said.as_object_mut().unwrap().extend(facts);
        }
        said
    }

    fn begins(&mut self, id: &str, boot: &str, until: u64) {
        if let Some((own, said, _)) = &self.run {
            let is_at_work = said["step"] == "installing" || said["step"] == "restarting";
            if own == id || is_at_work {
                return;
            }
        }
        let is_late = boot != self.boot.to_string() || self.clock() > until;
        let is_over = is_late || self.cancelled.iter().any(|one| one == id);
        let said = json!({
            "id": id, "step": if is_over { "cancelled" } else { "waiting" }, "count": null,
            "repairs": 0, "stayed": null, "result": null,
        });
        let script = match is_over {
            true => Vec::new(),
            false => self.scripts.pop_front().unwrap_or(WELL.to_vec()),
        };
        self.runs.push(id.into());
        self.run = Some((id.into(), said, script.into()));
    }

    fn goes_on(&mut self) {
        let Some((_, said, script)) = &mut self.run else {
            return;
        };
        if said["step"] == "cancelled" {
            return;
        }
        let Some(stage) = script.pop_front() else {
            return;
        };
        let was = said["step"].clone();
        match stage {
            Stage::Waiting => said["step"] = "waiting".into(),
            Stage::Installing => {
                said["step"] = "installing".into();
                said["count"] = 12.into();
            }
            Stage::Restarting => {
                said["step"] = "restarting".into();
                (said["result"], said["stayed"]) = ("ok".into(), 0.into());
            }
            Stage::Ended(result, stayed) => {
                said["step"] = "ended".into();
                (said["result"], said["stayed"]) = (result.into(), json!(stayed));
            }
        }
        let has_begun = stage == Stage::Installing && was != "installing";
        self.installed += usize::from(has_begun);
        if was == "restarting" && stage != Stage::Restarting {
            self.boot = Uuid::new_v4();
            self.started = Instant::now();
        }
        if matches!(stage, Stage::Ended("ok" | "source" | "no_restart", Some(0))) {
            self.waits(0);
        }
    }
}
