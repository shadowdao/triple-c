//! The Triple-C multi-user web service.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::Router;
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

pub mod activity;
pub mod agent;
pub mod auth;
pub mod aws;
pub mod backends;
pub mod bedrock;
pub mod calls;
pub mod client_address;
pub mod config;
mod containers;
pub mod conversations;
pub mod crypto;
pub mod db;
pub mod dictation;
pub mod editor;
pub mod error;
pub mod files;
pub mod finishing;
pub mod git_access;
pub mod groups;
pub mod hosts;
pub mod hub;
pub mod injection;
pub mod jobs;
pub mod limits;
pub mod log;
pub mod machines;
pub mod memory;
pub mod message;
pub mod moves;
pub mod notes;
pub mod pages;
pub mod pictures;
pub mod platforms;
pub mod ports;
pub mod preferences;
pub mod proxmox;
pub mod push;
pub mod readings;
pub mod reconcile;
pub mod reports;
pub mod routes;
pub mod secrets;
pub mod serve;
pub mod settings;
pub mod snapshots;
pub mod speech;
pub mod ssh_keys;
pub mod systems;
pub mod teams;
pub mod terminals;
pub mod updates;
pub mod users;
pub mod voice;
pub mod wake;

/// How long a request's body may take to arrive.
const BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// What every handler can reach.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<config::Config>,
    pub provider: Arc<auth::oidc::Provider>,
    pub secrets: secrets::DbSecretStore,
    /// Seals what is stored, for all but [`secrets`].
    pub sealer: Arc<crypto::Sealer>,
    /// Marks this installation's guests; see [`platforms::installation`]. Nil,
    /// which marks nobody's, until it is read.
    pub installation: Uuid,
    pub sign_in_limit: Arc<routes::SignInLimit>,
    /// Sign-in callbacks refused since [`routes::report_turned_away`] last
    /// looked.
    pub turned_away: Arc<AtomicU64>,
    /// For machines, apart from `sign_in_limit`, so that neither they nor
    /// people can use up what the other needs.
    pub connect_limit: Arc<routes::ConnectLimit>,
    pub activity_limit: Arc<routes::ActivityLimit>,
    /// For wrong API tokens.
    pub token_limit: Arc<routes::TokenLimit>,
    /// For the credentials of agents at `/mcp`.
    pub agent_limit: Arc<routes::AgentLimit>,
    /// For the codes and passes of the desktop app.
    pub move_limit: Arc<routes::MoveLimit>,
    /// For what agents ask at `/mcp`.
    pub notes_limit: Arc<routes::NotesLimit>,
    /// The room for that.
    pub notes_room: Arc<notes::Room>,
    /// Who was let in at ports of systems.
    pub ports: Arc<ports::Admissions>,
    /// When they were used last.
    pub ports_used: Arc<ports::used::Used>,
    /// Where their programs listen.
    pub programs: Arc<ports::programs::Programs>,
    /// Connections refused since [`routes::report_refused_connections`] last
    /// looked.
    pub refused_connections: Arc<AtomicU64>,
    /// [`BODY_TIMEOUT`], except in tests.
    pub body_timeout: Duration,
    /// The room for request bodies.
    pub bodies: Arc<memory::Bodies>,
    /// The room for terminals that are given many secrets.
    pub large: Arc<memory::Large>,
    /// The room for SSH keys that are being read.
    pub ssh_keys: Arc<ssh_keys::Reading>,
    /// The room for sign-ins that are being finished.
    pub finishing: Arc<memory::Finishing>,
    /// The room for what the apps of moves ask of systems.
    pub move_room: Arc<memory::Moves>,
    pub hub: hub::Hub,
    pub terminals: Arc<terminals::Places>,
    /// The defaults, except in tests.
    pub connect_timing: routes::ConnectTiming,
    /// The defaults, except in tests.
    pub terminal_timing: routes::TerminalTiming,
    /// The terminals that get a message now.
    pub speaking: Arc<message::Speaking>,
    /// The defaults, except in tests.
    pub message_timing: message::MessageTiming,
    /// The defaults, except in tests.
    pub machine_timing: machines::MachineTiming,
    /// The defaults, except in tests.
    pub report_timing: reports::ReportTiming,
    /// The defaults, except in tests.
    pub update_timing: updates::UpdateTiming,
    /// The defaults, except in tests.
    pub move_timing: moves::MoveTiming,
    /// The defaults, except in tests.
    pub file_timing: files::FileTiming,
    /// The downloads that are running.
    pub downloads: Arc<files::Downloads>,
    /// The pieces of uploads that are on their way.
    pub uploads: Arc<files::Uploads>,
    /// The voice calls that there are.
    pub calls: Arc<calls::Calls>,
    /// The defaults, except in tests.
    pub call_timing: calls::CallTiming,
    /// Whether copies can bring the files of a project: see [`config::Config::copies_files`].
    pub copies_files: bool,
    /// When systems were asked about their updates in vain.
    pub looks: Arc<updates::look::Looks>,
    /// Who worked when a system was to be updated.
    pub at_work: Arc<updates::in_use::AtWork>,
    /// Told with `notify_one` once a transaction that added a job is committed.
    pub wake_jobs: Arc<Notify>,
    /// Told with `notify_one` when the platforms should be looked at now and not
    /// only within a minute.
    pub wake_reconcile: Arc<Notify>,
    /// The same for the systems of blocked users, once one is blocked.
    pub wake_stops: Arc<Notify>,
    /// The same for what rebuilds have left, once one has ended.
    pub wake_leftovers: Arc<Notify>,
    /// The same for the doors of systems, once something has changed for them: see
    /// [`updates::door`].
    pub wake_doors: Arc<Notify>,
    /// The same for what moves have to do in systems.
    pub wake_moves: Arc<Notify>,
    /// What [`reconcile`] saw last.
    pub seen: Arc<reconcile::Results>,
    /// How the agents in the terminals are doing. Never in the database.
    pub reports: Arc<reports::Reports>,
    /// Asks AWS for temporary credentials.
    pub sts: Arc<aws::Sts>,
    /// Where EC2 is instead of at AWS. Only for tests.
    pub ec2_elsewhere: Option<aws::Elsewhere>,
    /// Those that terminals got last.
    pub sessions: Arc<bedrock::Sessions>,
    /// For terminals that ask for them.
    pub aws_limit: Arc<routes::AwsLimit>,
    /// Tells people of it on their devices.
    pub push: Arc<push::Push>,
    /// The speech container, if there is one.
    pub dictation: Option<Arc<dictation::Dictation>>,
    /// The room for answers that are made into what is read aloud.
    pub readings: Arc<memory::Readings>,
    /// What voice services are reading to people.
    pub kept_readings: Arc<readings::Readings>,
    /// The way to them.
    pub voices: Arc<voice::speak::Clients>,
    /// Cancelled when the service stops. Every WebSocket must then close with
    /// 1001.
    pub stopping: CancellationToken,
    /// Has a token of every WebSocket until it is closed, and what is still to be done
    /// for agents that ask for notes, and in the database for ports.
    pub sockets: TaskTracker,
}

impl AppState {
    pub fn new(pool: PgPool, config: config::Config) -> Result<AppState> {
        let sealer = Arc::new(crypto::Sealer::new(&config.master_key));
        let push = Arc::new(push::Push::new(config.push_hosts.clone())?);
        let ca = config.voice_ca.as_deref();
        let dictation = config.dictation_url.as_ref();
        let dictation = dictation.map(|url| {
            let token = config.dictation_token.as_ref();
            dictation::Dictation::new(url, token, ca, Default::default())
        });
        let dictation = dictation.transpose()?.map(Arc::new);
        let sts = Arc::new(aws::Sts::new(config.ecs_path.clone(), None)?);
        let own = config.speech_url.as_ref();
        let own = own.map(|url| voice::own::Own::new(url, config.speech_token.as_ref(), ca));
        let voices = voice::speak::Clients::new(Default::default(), sts.clone(), None)?;
        let voices = voices.with_own(own.transpose()?);
        Ok(AppState {
            secrets: secrets::DbSecretStore::new(pool.clone(), sealer.clone()),
            sealer,
            installation: Uuid::nil(),
            pool,
            provider: Arc::new(auth::oidc::Provider::new(&config.oidc)?),
            copies_files: config.copies_files,
            config: Arc::new(config),
            sign_in_limit: Arc::default(),
            turned_away: Arc::default(),
            connect_limit: Arc::default(),
            activity_limit: Arc::default(),
            token_limit: Arc::default(),
            agent_limit: Arc::default(),
            move_limit: Arc::default(),
            notes_limit: Arc::default(),
            notes_room: Arc::default(),
            ports: Arc::default(),
            ports_used: Arc::default(),
            programs: Arc::default(),
            refused_connections: Arc::default(),
            body_timeout: BODY_TIMEOUT,
            bodies: Arc::default(),
            large: Arc::default(),
            ssh_keys: Arc::default(),
            finishing: Arc::default(),
            move_room: Arc::default(),
            hub: hub::Hub::default(),
            terminals: Arc::default(),
            connect_timing: routes::ConnectTiming::default(),
            terminal_timing: routes::TerminalTiming::default(),
            speaking: Arc::default(),
            message_timing: message::MessageTiming::default(),
            machine_timing: machines::MachineTiming::default(),
            report_timing: reports::ReportTiming::default(),
            update_timing: updates::UpdateTiming::default(),
            move_timing: moves::MoveTiming::default(),
            file_timing: files::FileTiming::default(),
            downloads: Arc::default(),
            uploads: Arc::default(),
            calls: Arc::default(),
            call_timing: calls::CallTiming::default(),
            looks: Arc::default(),
            at_work: Arc::default(),
            wake_jobs: Arc::default(),
            wake_reconcile: Arc::default(),
            wake_stops: Arc::default(),
            wake_leftovers: Arc::default(),
            wake_doors: Arc::default(),
            wake_moves: Arc::default(),
            seen: Arc::default(),
            reports: Arc::default(),
            sts,
            ec2_elsewhere: None,
            sessions: Arc::default(),
            aws_limit: Arc::default(),
            push,
            dictation,
            readings: Arc::default(),
            kept_readings: Arc::default(),
            voices: Arc::new(voices),
            stopping: CancellationToken::new(),
            sockets: TaskTracker::new(),
        })
    }

    /// Tells every WebSocket that the service stops, and waits until each has
    /// told its client, or for a little longer than that may take. So does what an
    /// agent asked for, whether its client waits for it or not.
    pub async fn close_sockets(&self) {
        self.stopping.cancel();
        self.sockets.close();
        let limit = self.connect_timing.goodbye + Duration::from_secs(1);
        let _ = tokio::time::timeout(limit, self.sockets.wait()).await;
    }

    /// [`AppState::close_sockets`], and beside it waits for [`jobs::work`],
    /// which must have been given `stopping`. It takes no longer than either.
    pub async fn close(&self, jobs: JoinHandle<()>) {
        let _ = tokio::join!(self.close_sockets(), jobs);
    }
}

/// The application: the routes of [`routes::table`], for whoever calls the service by
/// its name. See [`hosts`] for the rest.
pub fn app(state: AppState) -> Router {
    hosts::router(state.clone(), routes::router(state))
}
