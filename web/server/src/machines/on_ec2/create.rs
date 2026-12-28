//! Makes the instance of a new system, and ends it again if that fails.
//!
//! **One order makes one machine.** The whole launch is noted before AWS is asked for anything,
//! together with the token in it, and never changes: neither its subnet nor anything else. The
//! same bytes may be sent again for a while, since AWS knows them again by the job. What is
//! known of all sendings together is noted before each of them, see [`Ec2::run`]. A job that
//! AWS has refused for sure ends, and the next one may try another subnet.
//!
//! **No machine runs on unnoticed.** From the first sending until the instance is known or has
//! certainly not been made, the row of the machine has the job in `launch_job`. Going back looks
//! for whatever that job has made. If AWS shows nothing for long, the job ends all the same and
//! says that there may be one; the row keeps the job, so that deleting the system looks again,
//! and [`crate::reconcile`] shows what appears later.
//!
//! [`Ec2::run`]: crate::aws::ec2::Ec2::run

use std::time::Duration;

use anyhow::Context;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use zeroize::Zeroizing;

use super::delete::End;
use super::work::{not_shown, refused, Place, Seen, ANOTHER_ACCOUNT};
use super::OnEc2;
use crate::aws::ec2::{
    AccountId, Ec2Error, Instance, InstanceState, InstanceType, Launch, RootDevice, SoFar,
    SubnetId, UserData, MOST_USER_DATA,
};
use crate::jobs::{Job, Next, Running, StepError, To};
use crate::machines::create::{Left, ENROL, REMOVE, RESERVE, START, VERIFY};
use crate::machines::enrolment::{Enrolment, AGENT_ADDRESS};
use crate::machines::set_up::SET_UP;
use crate::machines::work::{failed, forget, internal, note, noted, shut_out, Tried};
use crate::machines::{self, Machine};
use crate::platforms::{self, aws};
use crate::systems::{self, SystemId};

const LAUNCH: &str = "launch";

// What is noted in the job.
/// The [`Order`].
const ORDER: &str = "order";
/// The user data, sealed. It goes once the machine has enrolled.
const USER_DATA: &str = "user_data";
/// When the launch was put together.
const ORDERED_AT: &str = "ordered_at";
/// The time of the first sending.
const SENT_AT: &str = "sent_at";
/// The [`SoFar`].
const SO_FAR: &str = "so_far";
/// Whether sending the launch again can never succeed.
const LOOK_ONLY: &str = "look_only";
/// Where AWS had no room, as a [`NoRoom`]. Later jobs read it.
const NO_ROOM: &str = "no_room";
/// When AWS was last asked about a machine that is waited for.
const WATCHED: &str = "watched_at";

/// What is sent, and to whom.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    launch: Launch,
    region: String,
    account: AccountId,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct NoRoom {
    subnet: SubnetId,
    instance_type: InstanceType,
}

/// Only this job's user data opens as it.
fn context(job: &Job) -> String {
    format!("job:{}:user_data", job.id.0)
}

impl OnEc2<'_> {
    pub(super) async fn create(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            RESERVE => self.order(job).await,
            LAUNCH => self.launch(job).await,
            START => self.comes_up(job).await,
            ENROL => self.enrol(job).await,
            VERIFY => self.verify(job).await,
            SET_UP => self.0.set_up(job, To::Done).await,
            REMOVE => self.remove(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    /// Notes all that will be sent, with a new token. AWS is asked for nothing yet but whether
    /// it is the right account.
    async fn order(&self, job: &mut Running) -> Tried {
        let machine = self.0.machine(job.system).await?;
        let place = self.place(&machine).await?;
        if !self.sees_its_own(job, &place).await? {
            return Err(failed(job, ANOTHER_ACCOUNT.into()).await);
        }
        let launch = self.launch_for(job, &machine, &place).await?;

        // It is in memory only here, and nowhere else but in the machine.
        let mut tx = self.0.begin().await?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let is_let_in = systems::is_let_in(&mut *tx, job.system, None).await;
        if !is_let_in.map_err(internal)? {
            return Err(shut_out());
        }
        let token = systems::new_enrolment(&mut tx, job.system).await;
        let token = token.map_err(internal)?;
        let file = Enrolment {
            version: 1,
            system: job.system.0,
            token: token.expose(),
            connector: json!({
                "url": platforms::connect_url(self.state(), &place.platform),
                "ca": null,
                "agent": AGENT_ADDRESS,
            }),
            workspace: json!({ "image": machine.image }),
            // Nobody has used the disk that comes with it.
            data: json!({ "new": true }),
        };
        let data = file.user_data(MOST_USER_DATA).map_err(internal)?;
        let sealed = self.state().sealer.seal(&context(job), data.as_bytes());
        // Together with the token, and before anything is sent.
        sqlx::query("UPDATE machines SET launch_job = $2 WHERE system_id = $1")
            .bind(job.system)
            .bind(launch.job)
            .execute(&mut *tx)
            .await
            .context("cannot save what a machine is launched as")
            .map_err(internal)?;
        let order = Order {
            launch,
            region: place.platform.place.region.as_str().into(),
            account: place.account,
        };
        note(job, ORDER, &order);
        note(job, ORDERED_AT, &Utc::now());
        note(job, USER_DATA, &STANDARD.encode(sealed));
        Ok(Next {
            tx: Some(tx),
            ..To::Step(LAUNCH).into()
        })
    }

    async fn launch_for(
        &self,
        job: &mut Running,
        machine: &Machine,
        place: &Place,
    ) -> Result<Launch, StepError> {
        let fail = |text: &str| Err(StepError::Fail(text.into()));
        // The size may be older than these limits, or the image other than it was checked.
        let instance_type = machine.instance_type.clone();
        let known = instance_type.filter(|one| aws::type_of(one.as_str()).is_some());
        let Some(instance_type) = known else {
            return fail("the system's size has a type of machine that this service does not make");
        };
        let data_gib = u32::try_from(machine.data_gib).unwrap_or(0);
        if !(1..=aws::MOST_DATA_GIB as u32).contains(&data_gib) {
            return fail("the system's size has a disk that this service does not make");
        }
        let image = match place.ec2.image(&place.platform.place.image_id).await {
            Ok(Some(image)) => image,
            Ok(None) => return fail("the platform's image is not there: ask an administrator"),
            Err(error) => return Err(refused(job, error).await),
        };
        let Some(root_device) = RootDevice::parse(&image.root_device) else {
            return fail("the platform's image is not one for systems: ask an administrator");
        };
        let subnets = &place.platform.place.subnets;
        let subnet = self.subnet(subnets, &instance_type).await?;
        Ok(aws::launch(
            (self.state().installation, &place.platform),
            (job.id.0, job.system),
            (instance_type, data_gib),
            subnet,
            root_device,
        ))
    }

    /// The first one where AWS had room for this type in the last hour, as far as anybody
    /// knows, or else the one where it had none the longest time ago.
    async fn subnet(
        &self,
        subnets: &[SubnetId],
        instance_type: &InstanceType,
    ) -> Result<SubnetId, StepError> {
        let full: Vec<sqlx::types::Json<NoRoom>> = sqlx::query_scalar(
            "SELECT data -> 'no_room' FROM jobs
             WHERE kind = 'create' AND finished_at > now() - interval '1 hour'
                 AND jsonb_typeof(data -> 'no_room') = 'object'
             ORDER BY finished_at DESC",
        )
        .fetch_all(&self.state().pool)
        .await
        .context("cannot look up where there was no room")
        .map_err(internal)?;
        let since = |subnet: &SubnetId| {
            full.iter()
                .position(|one| one.subnet == *subnet && one.instance_type == *instance_type)
                .unwrap_or(usize::MAX)
        };
        // Of several the first: `max_by_key` alone would give the last.
        let best = subnets.iter().rev().max_by_key(|subnet| since(subnet));
        best.cloned()
            .ok_or_else(|| StepError::Fail("the platform has no subnet".into()))
    }

    async fn launch(&self, job: &mut Running) -> Tried {
        let machine = self.0.machine(job.system).await?;
        if machine.instance.is_some() {
            return Ok(To::Step(START).into());
        }
        let place = self.place(&machine).await?;
        let order: Option<Order> = noted(job, ORDER);
        let order = order.ok_or_else(|| StepError::Fail("nobody knows what was ordered".into()))?;
        // AWS would make a second machine of the same launch elsewhere.
        if order.region != place.platform.place.region.as_str() || order.account != place.account {
            return Err(StepError::Fail(
                "the platform is not the one any more that the machine was ordered on".into(),
            ));
        }
        let ordered_at: Option<DateTime<Utc>> = noted(job, ORDERED_AT);
        let sent_at: Option<DateTime<Utc>> = noted(job, SENT_AT);
        let so_far = noted(job, SO_FAR).unwrap_or(SoFar::NothingMade);
        let timing = self.state().machine_timing;
        let is_older = |at: Option<DateTime<Utc>>, than: Duration| {
            at.is_some_and(|at| (Utc::now() - at).to_std().unwrap_or_default() >= than)
        };
        let is_too_old = is_older(ordered_at, timing.order);
        let is_late = is_too_old || is_older(sent_at, timing.resend);
        if so_far == SoFar::MaybeMade && (is_late || noted(job, LOOK_ONLY) == Some(true)) {
            return self.find_made(job, &place).await;
        }
        // The service was down, or the database is from a backup. The machine could not enrol
        // any more, and would cost money for nothing.
        if is_too_old {
            // It was sent all the same if the backup is from right before that.
            match place.ec2.instances_of_job(job.id.0).await {
                Ok(none) if none.is_empty() => {}
                Ok(_) => return self.find_made(job, &place).await,
                Err(error) => return Err(refused(job, error).await),
            }
            return Err(StepError::Fail(
                "too much time went by before AWS was asked for the machine".into(),
            ));
        }
        let data = self.user_data(job)?;
        let is_let_in = systems::is_let_in(&self.state().pool, job.system, None).await;
        if !is_let_in.map_err(internal)? {
            return Err(shut_out());
        }
        if sent_at.is_none() {
            note(job, SENT_AT, &Utc::now());
        }
        note(job, SO_FAR, &SoFar::MaybeMade);
        // Saves both, or the call is not made.
        job.act_now().await?;
        match place.ec2.run(&order.launch, &data, so_far).await {
            Ok(made) => {
                job.answered();
                self.save_made(job.system, &made).await
            }
            Err(no) => {
                if no.error.is_answer() {
                    job.answered();
                }
                note(job, SO_FAR, &no.so_far);
                if no.so_far == SoFar::NothingMade {
                    // So AWS has nothing to forget yet: see `MachineTiming::resend`.
                    forget(job, SENT_AT);
                }
                // Fails, and changes nothing, if somebody else has the job by now.
                job.save().await?;
                Err(self.not_made(job, &order.launch, no.so_far, no.error).await)
            }
        }
    }

    fn user_data(&self, job: &Job) -> Result<UserData, StepError> {
        let sealed: Option<String> = noted(job, USER_DATA);
        let open = || {
            let sealed = STANDARD.decode(sealed.context("there is no user data")?)?;
            let opened = self.state().sealer.open(&context(job), &sealed);
            let opened = opened.context("cannot open the user data of a job")?;
            let text = std::str::from_utf8(&opened).context("the user data is no text")?;
            UserData::new(Zeroizing::new(text.into())).context("the user data is too long")
        };
        open().map_err(internal)
    }

    /// What becomes of a launch that gave no instance.
    async fn not_made(
        &self,
        job: &mut Running,
        launch: &Launch,
        so_far: SoFar,
        error: Ec2Error,
    ) -> StepError {
        let no_room = match &error {
            Ec2Error::Refused(code) if code == "InsufficientFreeAddressesInSubnet" => Some(
                "the platform's subnet at AWS has no address left, and another size does not help: \
                 delete this system and create it again a little later, or ask an administrator, \
                 who can add a subnet to the platform",
            ),
            // The zone does not have this type at all.
            Ec2Error::Refused(code) if code == "Unsupported" => Some(NO_MACHINE_LEFT),
            Ec2Error::NoCapacity => Some(NO_MACHINE_LEFT),
            _ => None,
        };
        if let (SoFar::NothingMade, Some(why)) = (so_far, no_room) {
            return match had_no_room(job, launch).await {
                Ok(()) => StepError::Fail(why.into()),
                Err(error) => error,
            };
        }
        match (so_far, error) {
            (_, Ec2Error::EndedSince) => StepError::Fail(error_text(None)),
            (_, Ec2Error::OtherRequest) => {
                note(job, LOOK_ONLY, &true);
                if let Err(error) = job.save().await {
                    return error;
                }
                not_shown()
            }
            // An earlier sending may have made one: the same again tells.
            (SoFar::MaybeMade, error) => StepError::Retry(error.to_string()),
            (SoFar::NothingMade, error @ (Ec2Error::Quota | Ec2Error::NotOnThisPlan)) => {
                StepError::Fail(format!("{error}: ask an administrator"))
            }
            (SoFar::NothingMade, error) => refused(job, error).await,
        }
    }

    /// Looks for what the launch has made, when it cannot be sent again.
    async fn find_made(&self, job: &mut Running, place: &Place) -> Tried {
        let found = match place.ec2.instances_of_job(job.id.0).await {
            Ok(found) => found,
            Err(error) => return Err(refused(job, error).await),
        };
        match found.as_slice() {
            // The step's limit ends this. Going back then goes on looking.
            [] => Err(not_shown()),
            [made] => self.save_made(job.system, made).await,
            // It cannot come to this. If it does, going back ends each of them.
            _ => {
                tracing::error!("job {}: AWS shows several machines of it", job.id.0);
                Err(StepError::Fail(
                    "AWS shows more than one machine for this system".into(),
                ))
            }
        }
    }

    async fn save_made(&self, system: SystemId, made: &Instance) -> Tried {
        let mut tx = self.0.begin().await?;
        sqlx::query("UPDATE machines SET instance_id = $2 WHERE system_id = $1")
            .bind(system)
            .bind(made.id.as_str())
            .execute(&mut *tx)
            .await
            .context("cannot save an instance")
            .map_err(internal)?;
        Ok(Next {
            tx: Some(tx),
            ..To::Step(START).into()
        })
    }

    /// Waits until AWS says that it runs, and shows that it is ours.
    async fn comes_up(&self, job: &mut Running) -> Tried {
        let machine = self.0.machine(job.system).await?;
        let Some(instance) = &machine.instance else {
            return Err(StepError::Fail("the system has no machine".into()));
        };
        let place = self.place(&machine).await?;
        match self.look(job, &machine, &place, instance).await? {
            Seen::Ours(owned) => match owned.instance().state {
                InstanceState::Running => Ok(To::Step(ENROL).into()),
                InstanceState::Pending | InstanceState::Unknown => self.0.again(),
                _ => Err(ended(job, owned.instance()).await),
            },
            Seen::Unsure(Some(InstanceState::Terminated)) => Err(StepError::Fail(error_text(None))),
            // The step's limit ends this.
            Seen::Unsure(_) => self.0.again(),
            Seen::Foreign(what) => {
                Err(failed(job, format!("the machine was left alone: {what}")).await)
            }
        }
    }

    async fn enrol(&self, job: &mut Running) -> Tried {
        // The token is in the user data already, and no other can get there.
        let deliver = async |_: &mut Running| Ok(());
        match self.0.enrolled(job, None, deliver).await? {
            Some(_) => {
                forget(job, USER_DATA);
                Ok(To::Step(VERIFY).into())
            }
            None => {
                self.watch(job).await?;
                self.0.again()
            }
        }
    }

    /// Fails if AWS says that the machine does not run any more, so that nobody waits for it in
    /// vain. Without an answer nothing follows.
    async fn watch(&self, job: &mut Running) -> Result<(), StepError> {
        let last: Option<DateTime<Utc>> = noted(job, WATCHED);
        let age = last.map(|at| (Utc::now() - at).to_std().unwrap_or_default());
        if age.is_some_and(|age| age < self.state().machine_timing.watch) {
            return Ok(());
        }
        note(job, WATCHED, &Utc::now());
        let machine = self.0.machine(job.system).await?;
        let Some(instance) = &machine.instance else {
            return Ok(());
        };
        let place = self.place(&machine).await?;
        match place
            .ec2
            .prove(&self.expected(&machine, &place, instance))
            .await
        {
            Ok(owned) if owned.instance().state.is_off() => Err(ended(job, owned.instance()).await),
            _ => Ok(()),
        }
    }

    /// As for a Proxmox: the machine may have enrolled once more, and its newest credential is
    /// the one that counts.
    async fn verify(&self, job: &mut Running) -> Tried {
        let enrolled = systems::enrolled(&self.state().pool, job.system, None).await;
        let Some((credential, _)) = enrolled.map_err(internal)? else {
            return Err(shut_out());
        };
        let agent = self.state().hub.agent_with(credential).ok();
        if !self.0.is_up(job, agent.as_ref()).await? {
            self.watch(job).await?;
            return self.0.again();
        }
        let tx = self.0.begin().await?;
        self.0.verified(job, tx, credential).await
    }

    // Going back.

    /// Ends whatever the job has made.
    async fn remove(&self, job: &mut Running) -> Tried {
        let machine = machines::find(&self.state().pool, job.system).await;
        let Some(machine) = machine.map_err(internal)? else {
            if noted::<SoFar>(job, SO_FAR) == Some(SoFar::MaybeMade) {
                tracing::error!(
                    "job {}: the machine of system {} is not in the database any more, so what AWS \
                     has made for it was left alone: look at it there",
                    job.id.0,
                    job.system.0
                );
            }
            return Ok(To::Done.into());
        };
        if machine.data_ready {
            // It cannot come to this. If it does, the data counts for more.
            tracing::error!("job {}: a machine in use is not removed", job.id.0);
            return Ok(To::Done.into());
        }
        forget(job, USER_DATA);
        let is_none = noted(job, SO_FAR).unwrap_or(SoFar::NothingMade) == SoFar::NothingMade;
        if machine.instance.is_none() && is_none {
            return self.0.removed(job, Left::Nothing).await;
        }
        match self.end(job, &machine).await? {
            End::Over => self.0.removed(job, Left::Nothing).await,
            End::NotYet => self.0.again(),
            // It stays in the row, so that it counts, and is ended with the system.
            End::NeverSeen | End::NotProven => {
                let is_made = machine.instance.is_some();
                tracing::error!(
                    "platform {:?}: AWS {} a machine for system {}, and does not show it. It costs \
                     money until it is ended, with the system or by hand",
                    machine.platform_name,
                    if is_made { "has made" } else { "may have made" },
                    job.system.0
                );
                self.0.removed(job, Left::Unseen { is_made }).await
            }
            End::LeftAlone(what) => {
                tracing::error!(
                    "platform {:?}: the machine of system {} was left alone: {what}. Look at it \
                     at AWS: it may cost money",
                    machine.platform_name,
                    job.system.0
                );
                self.0.removed(job, Left::Vm { is_off: false }).await
            }
        }
    }
}

const NO_MACHINE_LEFT: &str =
    "AWS has no machine of this size left there at the moment: delete this system and create it \
     again, in another size or a little later";

/// The next order takes another subnet, for a while.
async fn had_no_room(job: &mut Running, launch: &Launch) -> Result<(), StepError> {
    let no_room = NoRoom {
        subnet: launch.subnet.clone(),
        instance_type: launch.instance_type.clone(),
    };
    note(job, NO_ROOM, &no_room);
    job.save().await
}

/// Of one that AWS has ended by itself. Sometimes it notices only then that there is no room.
async fn ended(job: &mut Running, instance: &Instance) -> StepError {
    let reason = instance.reason.as_deref();
    if reason == Some("Server.InsufficientInstanceCapacity") {
        if let Some(order) = noted::<Order>(job, ORDER) {
            if let Err(error) = had_no_room(job, &order.launch).await {
                return error;
            }
        }
    }
    StepError::Fail(error_text(reason))
}

/// What the owner is told of a machine that has ended by itself, with AWS's word for it.
fn error_text(reason: Option<&str>) -> String {
    let is_word = |word: &&str| {
        word.len() <= 60 && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
    };
    match reason.filter(is_word) {
        Some(reason) => format!("AWS did not keep the new machine running ({reason})"),
        None => "AWS did not keep the new machine running".into(),
    }
}
