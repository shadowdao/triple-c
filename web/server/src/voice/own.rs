//! The voice of this installation's own server: the container of `tts-container/`, which is
//! known from the environment as that for dictation is.
//!
//! It is used like a voice service that everybody has at first. But no text leaves the
//! installation for it and nobody is billed, so nobody is told and nothing is counted.

use anyhow::{Context, Result};
use reqwest::{header, Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::time::{timeout_at, Instant};
use url::Url;
use uuid::Uuid;
use whatlang::Lang;
use zeroize::Zeroizing;

use super::speak::{is_voice, List, Named, Trouble, SOUND};
use crate::containers::{whole, Container, NotWhole, Secret};

/// By which it is chosen, as the others are by the IDs of their rows. It has no row.
pub const ID: Uuid = Uuid::from_u128(1);
pub const NAME: &str = "This server\u{2019}s voice";
/// Whose voice speaks to whoever has chosen none.
pub const VOICE: &str = "am_fenrir";
/// What the requests to the container are, by its own number for them.
const API: u32 = 1;
/// More voices than it has.
const MOST_VOICES: usize = 100;

pub struct Own(Container);

/// What the container says of itself.
pub(crate) struct Health {
    pub model: Option<String>,
    /// It is of another version, so its requests are others.
    pub is_old: bool,
    pub secret: Secret,
    pub at_once: Option<u32>,
    pub threads: Option<u32>,
}

impl Own {
    /// Asked with `token`, if the container has a secret, and known by `ca`, if it has a
    /// certificate of an authority of one's own.
    pub fn new(url: &Url, token: Option<&Zeroizing<String>>, ca: Option<&str>) -> Result<Own> {
        let container = Container::new(url, token, ca);
        Ok(Own(container.context("cannot set up a voice")?))
    }

    pub(crate) fn address(&self) -> String {
        self.0.address()
    }

    pub(crate) async fn health(&self) -> Option<Health> {
        let health = self.0.health().await?;
        Some(Health {
            model: health.model().map(str::to_owned),
            is_old: health.api != Some(API),
            secret: self.0.secret(&health),
            at_once: health.at_once,
            threads: health.threads,
        })
    }

    pub(super) async fn sound(
        &self,
        voice: &str,
        text: &str,
        end: Instant,
    ) -> Result<reqwest::Response, Trouble> {
        /// Without `Debug`, which would show the text.
        #[derive(Serialize)]
        struct Asked<'a> {
            text: &'a str,
            voice: &'a str,
        }
        let body = serde_json::to_vec(&Asked { text, voice }).map_err(|_| Trouble::Broken)?;
        let request = self.0.request(Method::POST, "/speech");
        let request = request
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, SOUND);
        ask(request.body(body), end).await
    }

    pub(super) async fn list(&self, end: Instant) -> Result<List, Trouble> {
        #[derive(Deserialize)]
        struct Answer {
            voices: Vec<Voice>,
        }
        #[derive(Deserialize)]
        struct Voice {
            id: String,
            name: String,
            language: String,
        }
        let answer = ask(self.0.request(Method::GET, "/voices"), end).await?;
        let answer = timeout_at(end, whole(answer)).await;
        let answer = answer.map_err(|_| Trouble::TooSlow)?;
        let answer = answer.map_err(|why| match why {
            NotWhole::BrokeOff => Trouble::CutOff,
            NotWhole::TooLong => Trouble::Broken,
        })?;
        let answer: Answer = serde_json::from_slice(&answer).map_err(|_| Trouble::Broken)?;
        let voices = answer.voices.into_iter().take(MOST_VOICES);
        let voices = voices.filter(|one| is_voice(&one.id)).map(|one| Named {
            name: one.name,
            language: Some(one.language),
            id: one.id,
        });
        Ok(List {
            voices: voices.collect(),
            has_more: false,
        })
    }
}

async fn ask(request: reqwest::RequestBuilder, end: Instant) -> Result<reqwest::Response, Trouble> {
    let answer = timeout_at(end, request.send()).await;
    let answer = answer.map_err(|_| Trouble::TooSlow)?;
    let answer = answer.map_err(|error| match error.is_connect() {
        true => Trouble::NotReached,
        false => Trouble::CutOff,
    })?;
    Err(match answer.status() {
        StatusCode::OK => return Ok(answer),
        StatusCode::UNAUTHORIZED => Trouble::KeyRefused,
        StatusCode::SERVICE_UNAVAILABLE => Trouble::Busy,
        StatusCode::GATEWAY_TIMEOUT => Trouble::TooSlow,
        other => Trouble::Refused(other.as_u16()),
    })
}

/// The voice that reads `texts` to somebody whose voice is `wanted`: that one, unless they are
/// surely in another language. Then it is the first that speaks it. `None` if none does.
pub(crate) fn voice_for(list: &List, wanted: &str, texts: &[String]) -> Option<String> {
    let voices = &list.voices;
    let wanted = voices.iter().find(|one| one.id == wanted);
    let wanted = wanted.or(voices.first())?;
    let speaks = |voice: &Named, language: &str| {
        let own = voice.language.as_deref().unwrap_or_default();
        own.split('-').next() == Some(language)
    };
    let voice = match language_of(texts) {
        Some(language) if !speaks(wanted, language) => {
            voices.iter().find(|one| speaks(one, language))?
        }
        _ => wanted,
    };
    Some(voice.id.clone())
}

/// The language of a text by its first letters in names such as `en-US`, if that is sure. One
/// that no voice of the container speaks is called `other`.
fn language_of(texts: &[String]) -> Option<&'static str> {
    // Those that are ours are in English, whatever the others are.
    let texts = texts.join(" ");
    let found = whatlang::detect(&texts)?;
    let is_sure = found.is_reliable();
    is_sure.then(|| match found.lang() {
        Lang::Eng => "en",
        Lang::Spa => "es",
        Lang::Fra => "fr",
        Lang::Hin => "hi",
        Lang::Ita => "it",
        Lang::Por => "pt",
        _ => "other",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> List {
        let voices = [
            ("am_adam", "en-US"),
            (VOICE, "en-US"),
            ("bf_emma", "en-GB"),
            ("ef_dora", "es-ES"),
        ];
        let named = |(id, language): (&str, &str)| Named {
            id: id.into(),
            name: id.into(),
            language: Some(language.into()),
        };
        List {
            voices: voices.map(named).into(),
            has_more: false,
        }
    }

    fn reads(wanted: &str, text: &str) -> Option<String> {
        voice_for(&list(), wanted, &[text.to_owned()])
    }

    const SPANISH: &str = "He corregido el error que hac\u{ed}a fallar la prueba. Ahora el \
        servidor espera hasta que la respuesta est\u{e1} completa, y todas las pruebas pasan.";
    const GERMAN: &str = "Ich habe den Fehler behoben, wegen dem der Test fehlschlug. Der Server \
        wartet jetzt, bis die Antwort vollst\u{e4}ndig ist, und alle Tests laufen durch.";

    #[test]
    fn a_text_in_another_language_gets_a_voice_that_speaks_it() {
        assert_eq!(reads(VOICE, SPANISH).unwrap(), "ef_dora");
        assert_eq!(reads(VOICE, GERMAN), None);
        assert_eq!(reads("ef_dora", SPANISH).unwrap(), "ef_dora");
        let english = "I have fixed the error that made the test fail. The server waits now until \
            the answer is complete, and all of the tests pass.";
        assert_eq!(reads("bf_emma", english).unwrap(), "bf_emma");
        assert_eq!(reads("ef_dora", english).unwrap(), "am_adam");
        // One that is gone.
        assert_eq!(reads("am_gone", english).unwrap(), "am_adam");
    }

    /// What Claude writes in English has names, code and few words, and must not go to the
    /// device because it looks like something else.
    #[test]
    fn in_doubt_the_voice_stays() {
        for text in [
            "Done.",
            "OK",
            "404",
            "Tests pass.",
            "Fixed in main.rs.",
            "Merged feat/web-voice into main.",
            "cargo test, clippy and fmt are clean.",
            "Renamed parse_config to load_config in config.rs, lib.rs and main.rs.",
            "Pushed to origin. CI: green. Next: deploy.",
            "npm run build, npm run lint, npm test: all green.",
            "PR 128 is open. Lint OK, unit OK, e2e OK.",
            "Added tokio, serde, axum, sqlx and tower. Removed hyper, actix and diesel.",
            "Here is code. Here is a table.",
            "The host is example.com, port 8080, user admin, database postgres.",
            "I updated nginx.conf, docker-compose.yml, Dockerfile and .env.example.",
        ] {
            assert_eq!(reads(VOICE, text).as_deref(), Some(VOICE), "{text}");
        }
    }
}
