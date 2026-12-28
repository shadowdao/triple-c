//! Amazon Polly in the AWS of `aws.rs`, as its API Reference says it is (`SynthesizeSpeech`,
//! `DescribeVoices`). It takes only what those pages have, only from whoever AWS has given
//! credentials to, and only what those allow.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{request::Parts, Method, Response};
use serde_json::{json, Value};
use triple_c_web::voice::speak::{Clients, Elsewhere, SpeakTiming};

use super::aws::{allows, Aws};
use super::elevenlabs::silence;

/// The regions of these tests.
pub const REGIONS: [&str; 3] = ["us-west-2", "eu-central-1", "us-gov-west-1"];
/// The one role that may be taken on.
pub const ROLE: &str = "arn:aws:iam::123456789012:role/fake-voices";

/// What it was asked to speak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub host: String,
    pub signed_by: String,
    pub engine: String,
    pub voice: String,
    pub text: String,
}

pub struct Polly {
    pub said: Vec<Said>,
    pub lists: usize,
    /// What was not as it should be.
    pub wrong: Vec<String>,
    pub voices: Value,
    /// How it says no to whatever it is asked next, with the status: `None` if it does not.
    pub refuses: Option<(u16, &'static str)>,
    /// Whether the role itself lacks the rights.
    pub has_no_rights: bool,
}

impl Default for Polly {
    fn default() -> Polly {
        let voice = |id: &str, name: &str, language: &str, engines: &[&str]| {
            json!({ "Gender": "Female", "Id": id, "LanguageCode": language,
                    "LanguageName": "any", "Name": name, "SupportedEngines": engines })
        };
        let mut own = voice("vc-9a8fa85dd3", "Mine", "en-US", &["generative"]);
        (own["Origin"], own["Status"]) = ("custom".into(), "active".into());
        let mut failed = own.clone();
        (failed["Id"], failed["Status"]) = ("vc-0000000000".into(), "failed".into());
        let voices = json!({ "Voices": [
            voice("Vicki", "Vicki", "de-DE", &["neural", "standard", "generative"]),
            voice("Lea", "L\u{e9}a", "fr-FR", &["neural", "standard"]),
            voice("Hans", "Hans", "de-DE", &["standard"]),
            voice("Tiffany", "Tiffany", "en-US", &["generative"]),
            voice("../../v1/lexicons", "Not one", "en-US", &["neural", "generative"]),
            own, failed,
        ] });
        Polly {
            said: Vec::new(),
            lists: 0,
            wrong: Vec::new(),
            voices,
            refuses: None,
            has_no_rights: false,
        }
    }
}

fn no(status: u16, reason: &str, quoted: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        // As it comes from AWS at times.
        .header("x-amzn-errortype", format!("{reason}:http://192.0.2.1/"))
        .body(json!({ "message": quoted }).to_string().into())
        .unwrap()
}

impl Aws {
    pub async fn with_polly() -> Aws {
        Aws::start_as(&REGIONS, &["sts", "polly"]).await
    }

    /// Voice services that ask this one, and `other` for what is not at AWS.
    pub fn voices(&self, timing: SpeakTiming, other: Option<Elsewhere>) -> Arc<Clients> {
        let mut elsewhere = other.unwrap_or_default();
        let here = |host: &String| (host.clone(), ([127, 0, 0, 1], self.port).into());
        elsewhere.hosts.extend(self.hosts.iter().map(here));
        elsewhere.authorities.push(self.ca.clone());
        let sts = self.sts_on_ecs(Duration::from_secs(20)).into();
        Arc::new(Clients::new(timing, sts, Some(elsewhere)).unwrap())
    }

    /// What it was asked to speak, all of which has to be as it should.
    pub fn said(&self) -> Vec<Said> {
        let polly = self.polly.lock().unwrap();
        assert!(polly.wrong.is_empty(), "{:?}", polly.wrong);
        polly.said.clone()
    }

    pub fn lists(&self) -> usize {
        self.polly.lock().unwrap().lists
    }

    pub fn refuses(&self, how: Option<(u16, &'static str)>) {
        self.polly.lock().unwrap().refuses = how;
    }

    pub(super) async fn speaks(
        &self,
        parts: &Parts,
        body: &str,
    ) -> std::io::Result<Response<Body>> {
        let of = |name: &str| parts.headers.get(name).map(|value| value.to_str().unwrap());
        let mut polly = self.polly.lock().unwrap();
        let (method, path) = (&parts.method, parts.uri.path());
        let action = match (method, path) {
            (&Method::GET, "/v1/voices") => "polly:DescribeVoices",
            (&Method::POST, "/v1/speech") => "polly:SynthesizeSpeech",
            _ => {
                polly.wrong.push(format!("{method} {}", parts.uri));
                return Ok(no(404, "UnknownOperationException", ""));
            }
        };
        if action == "polly:DescribeVoices" {
            polly.lists += 1;
        }
        let (signed_by, policy) = match self.signer("polly", parts, body) {
            Ok(signer) => signer,
            Err(reason) => {
                if reason == "InvalidSignatureException" {
                    polly.wrong.push(reason.into());
                }
                return Ok(no(403, reason, body));
            }
        };
        let policy = policy.expect("it was signed with something that lasts");
        if polly.has_no_rights || !allows(&policy, action, "*", None) {
            return Ok(no(403, "AccessDeniedException", body));
        }
        if let Some((status, reason)) = polly.refuses {
            return Ok(no(status, reason, body));
        }
        if action == "polly:DescribeVoices" {
            let list = polly.voices.to_string();
            let answer = Response::builder().header("content-type", "application/json");
            return Ok(answer.body(list.into()).unwrap());
        }
        let asked: Value = serde_json::from_str(body).unwrap();
        let fields: Vec<&String> = asked.as_object().unwrap().keys().collect();
        let known = ["Engine", "OutputFormat", "Text", "TextType", "VoiceId"];
        if fields != known
            || (&asked["OutputFormat"], &asked["TextType"]) != (&json!("mp3"), &json!("text"))
            || of("content-type") != Some("application/json")
        {
            polly.wrong.push(asked.to_string());
            return Ok(no(400, "ValidationException", body));
        }
        let of_asked = |name: &str| asked[name].as_str().unwrap().to_owned();
        polly.said.push(Said {
            host: of("host").unwrap().into(),
            signed_by,
            engine: of_asked("Engine"),
            voice: of_asked("VoiceId"),
            text: of_asked("Text"),
        });
        let voices = polly.voices["Voices"].as_array().unwrap();
        let voice = voices.iter().find(|one| one["Id"] == asked["VoiceId"]);
        let engines = voice.map(|voice| voice["SupportedEngines"].as_array().unwrap());
        Ok(match engines {
            None => no(400, "ValidationException", body),
            Some(engines) if !engines.contains(&asked["Engine"]) => {
                no(400, "EngineNotSupportedException", body)
            }
            Some(_) => Response::builder()
                .header("content-type", "audio/mpeg")
                .header("x-amzn-requestcharacters", of_asked("Text").chars().count())
                .body(silence().into())
                .unwrap(),
        })
    }
}
