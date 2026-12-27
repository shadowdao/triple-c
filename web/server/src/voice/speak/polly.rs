//! Amazon Polly as a voice service. It is asked with temporary credentials of AWS, which are
//! made as those for terminals on Bedrock are, can do nothing but this, and never leave this
//! service.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::http::StatusCode;
use chrono::{TimeDelta, Utc};
use reqwest::Response;
use serde::{Deserialize, Serialize};
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

use super::{clean, is_voice, Clients, List, Named, Trouble, MOST_VOICES};
use crate::aws::polly::{self, Asked};
use crate::aws::{For, Refusal, Session, Sts};
use crate::memory::Each;
use crate::voice::services::{OnAws, Open};

/// Credentials that end sooner than this are not used any more: longer than any piece takes.
const SPARE: TimeDelta = TimeDelta::minutes(5);

/// What voice services on AWS are asked with: one session for each, for an hour at most.
pub(super) struct Access {
    sts: Arc<Sts>,
    /// By service, with the version that it was made for.
    kept: Mutex<HashMap<Uuid, (i32, Arc<Session>)>>,
    /// So that several at once ask AWS once.
    turns: Each<Uuid>,
}

impl Access {
    pub(super) fn new(sts: Arc<Sts>) -> Access {
        Access {
            sts,
            kept: Mutex::default(),
            turns: Each::new(1),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, (i32, Arc<Session>)>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Those of a service that was changed or deleted.
    pub(super) fn forget(&self, service: Uuid) {
        self.lock().remove(&service);
    }

    /// AWS does not take this one any more.
    fn withdraw(&self, service: Uuid, session: &Session) {
        let mut kept = self.lock();
        if kept
            .get(&service)
            .is_some_and(|(_, one)| one.id == session.id)
        {
            kept.remove(&service);
        }
    }

    async fn get(&self, open: &Open, on: &OnAws) -> Result<Arc<Session>, Refusal> {
        let (id, version) = (open.service.id, open.service.version);
        // It is never closed.
        let _turn = self.turns.of(id).acquire_owned().await;
        let kept = self.lock().get(&id).cloned();
        let is_good = |(of, session): &(i32, Arc<Session>)| {
            *of == version && session.ends - Utc::now() > SPARE
        };
        if let Some((_, session)) = kept.filter(is_good) {
            return Ok(session);
        }
        let (way, policy) = (on.signs.way(), polly::speech_policy());
        let session = self.sts.issue(&on.region, way, &policy, For::voices(id));
        let session = Arc::new(session.await?);
        // AWS writes the ID into its logs too, so this says from where something came.
        tracing::info!(
            "voice service {id} has credentials {} of AWS until {}",
            session.id,
            session.ends
        );
        self.lock().insert(id, (version, session.clone()));
        Ok(session)
    }
}

/// What a refusal of Polly means.
fn trouble_of(status: StatusCode, reason: &str) -> Trouble {
    match reason {
        // It comes with status 400.
        "ThrottlingException" | "Throttling" | "TooManyRequestsException" => Trouble::Busy,
        _ if status == StatusCode::TOO_MANY_REQUESTS => Trouble::Busy,
        // The rights are missing, whatever was asked.
        "AccessDeniedException" | "AccessDenied" => Trouble::NoRights,
        _ if is_unknown(reason) => Trouble::KeyRefused,
        // Such as a voice that has only the other engine, or one that is gone.
        "EngineNotSupportedException" | "ResourceNotFoundException" => Trouble::NotAllowed,
        _ => Trouble::Refused(status.as_u16()),
    }
}

/// Whether AWS does not know what a request was signed with: that has ended, or was withdrawn.
fn is_unknown(reason: &str) -> bool {
    [
        "ExpiredTokenException",
        "ExpiredToken",
        "UnrecognizedClientException",
        "InvalidClientTokenId",
    ]
    .contains(&reason)
}

impl Clients {
    /// Its answer, if that is what was asked for.
    async fn ask_polly(
        &self,
        open: &Open,
        on: &OnAws,
        asked: Asked<'_>,
        end: Instant,
    ) -> Result<Response, Trouble> {
        let mut is_again = false;
        loop {
            // Until then Polly was asked nothing.
            let session = timeout_at(end, self.access.get(open, on)).await;
            let session = session.map_err(|_| Trouble::NotReached)?;
            let session = session.map_err(|why| match why {
                Refusal::Unreachable => Trouble::NotReached,
                why => Trouble::NoAccess(why),
            })?;
            let request = polly::request(&self.client, &on.region, &session, &asked);
            let answer = self.send(request.ok_or(Trouble::Broken)?, end).await?;
            if answer.status() == StatusCode::OK {
                return Ok(answer);
            }
            let reason = polly::reason(answer.headers());
            if !is_unknown(reason) || is_again {
                return Err(trouble_of(answer.status(), reason));
            }
            self.access.withdraw(open.service.id, &session);
            is_again = true;
        }
    }

    pub(super) async fn sound_of_polly(
        &self,
        open: &Open,
        on: &OnAws,
        voice: &str,
        text: &str,
        end: Instant,
    ) -> Result<Response, Trouble> {
        /// Without `Debug`, which would show the text.
        #[derive(Serialize)]
        #[serde(rename_all = "PascalCase")]
        struct Speech<'a> {
            engine: &'a str,
            output_format: &'a str,
            text: &'a str,
            text_type: &'a str,
            voice_id: &'a str,
        }

        let speech = Speech {
            engine: &open.service.model,
            output_format: "mp3",
            text,
            // Nothing in it is a mark for how to say it.
            text_type: "text",
            voice_id: voice,
        };
        let body = serde_json::to_vec(&speech).map_err(|_| Trouble::Broken)?;
        self.ask_polly(open, on, Asked::Speech(&body), end).await
    }

    /// Those that the chosen engine has. It is asked for all, since a request with a query
    /// would need another signature.
    pub(super) async fn list_of_polly(&self, open: &Open, on: &OnAws) -> Result<List, Trouble> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Answer {
            voices: Vec<Voice>,
            next_token: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Voice {
            id: String,
            name: Option<String>,
            language_code: Option<String>,
            #[serde(default)]
            supported_engines: Vec<String>,
            /// Only those that the account has made have one.
            status: Option<String>,
        }

        let end = Instant::now() + self.timing.first;
        let answer = self.ask_polly(open, on, Asked::Voices, end).await?;
        let answer: Answer = super::read(answer, end).await?;
        let engine = &open.service.model;
        let mut voices: Vec<Named> = answer
            .voices
            .into_iter()
            .filter(|voice| is_voice(&voice.id) && voice.supported_engines.contains(engine))
            .filter(|voice| {
                voice
                    .status
                    .as_ref()
                    .is_none_or(|status| status == "active")
            })
            .take(2 * MOST_VOICES)
            .map(|voice| Named {
                name: clean(&voice.name.unwrap_or_default()).unwrap_or(voice.id.clone()),
                language: clean(&voice.language_code.unwrap_or_default()),
                id: voice.id,
            })
            .collect();
        voices.sort_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
        Ok(List {
            voices,
            has_more: answer.next_token.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    #[test]
    fn credentials_of_a_service_that_was_changed_or_deleted_do_not_stay_in_memory() {
        let sts = Sts::new(None, None).unwrap();
        let clients = Clients::new(Default::default(), sts.into(), None).unwrap();
        let session = || {
            Arc::new(Session {
                id: "ASIAEXAMPLE".into(),
                secret: Zeroizing::new("not-a-secret".into()),
                token: Zeroizing::new("not-a-token".into()),
                ends: Utc::now() + TimeDelta::hours(1),
            })
        };
        let [gone, other] = [Uuid::new_v4(), Uuid::new_v4()];
        let of_gone = session();
        clients.access.lock().insert(gone, (1, of_gone.clone()));
        clients.access.lock().insert(other, (1, session()));
        clients.forget(gone);
        let kept: Vec<Uuid> = clients.access.lock().keys().copied().collect();
        assert_eq!(kept, [other]);
        assert_eq!(Arc::strong_count(&of_gone), 1);
    }
}
