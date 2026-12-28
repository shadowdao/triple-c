//! The voice of this installation's own server: the container of `tts-container/`, which is
//! known from the environment as that for dictation is.
//!
//! It is used like a voice service that everybody has at first. But no text leaves the
//! installation for it and nobody is billed, so nobody is told and nothing is counted.

use std::collections::HashSet;

use anyhow::{Context, Result};
use reqwest::{header, Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::time::{timeout_at, Instant};
use url::Url;
use uuid::Uuid;
use whatlang::{Lang, Script};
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

/// The voice that reads an answer of these [`speech::plain_words`] to somebody whose voice is
/// `wanted`: that one, unless the answer is surely in another language. Then it is the first
/// that speaks it. `None` if none does.
pub(crate) fn voice_for(list: &List, wanted: &str, words: &[String]) -> Option<String> {
    let voices = &list.voices;
    let wanted = voices.iter().find(|one| one.id == wanted);
    let wanted = wanted.or(voices.first())?;
    let speaks = |voice: &Named, language: &str| {
        let own = voice.language.as_deref().unwrap_or_default();
        own.split('-').next() == Some(language)
    };
    let voice = match language_of(words) {
        Some(language) if !speaks(wanted, language) => {
            voices.iter().find(|one| speaks(one, language))?
        }
        _ => wanted,
    };
    Some(voice.id.clone())
}

/// The language of these words by its first letters in names such as `en-US`, if that is sure.
/// One that no voice of the container speaks is called `other`.
fn language_of(words: &[String]) -> Option<&'static str> {
    let found = whatlang::detect(&words.join(" "))?;
    let lang = found.lang();
    let language = match lang {
        Lang::Eng => "en",
        Lang::Spa => "es",
        Lang::Fra => "fr",
        Lang::Hin => "hi",
        Lang::Ita => "it",
        Lang::Por => "pt",
        _ => "other",
    };
    // Whoever speaks one that is written in Latin letters can say nothing in others.
    if found.script() != Script::Latin {
        return Some(language);
    }
    let of = |common: &str| {
        let common: HashSet<&str> = common.split(' ').collect();
        let found = words.iter().map(String::as_str);
        common.intersection(&found.collect()).count()
    };
    // A few words, or a row of names, look like any language.
    let own = of(common_words(lang)?);
    let is_sure = words.len() >= LEAST_WORDS && found.is_reliable();
    let is_english = lang != Lang::Eng && of(ENGLISH) >= own;
    (is_sure && own >= LEAST_COMMON && !is_english).then_some(language)
}

/// Of so few no language is sure, and of so few different ones that are common in it.
const LEAST_WORDS: usize = 8;
const LEAST_COMMON: usize = 2;
const ENGLISH: &str = "the and is are was were to of that it its this with for have has been not \
    from be which now all what when but they there then by at if so also only";

/// The words of a language that nearly every answer in it has, as far as they are not in
/// what is written about programs in English too. `None` for one that is not known here: whoever
/// writes in it hears the voice that was chosen, or takes one of the device.
fn common_words(lang: Lang) -> Option<&'static str> {
    Some(match lang {
        Lang::Eng => ENGLISH,
        Lang::Spa => {
            "el la los las que una con para del por se ha he est\u{e1} est\u{e1}n y como pero \
             m\u{e1}s su al lo esta este ahora todas todos ya cuando"
        }
        Lang::Fra => {
            "le la les des une est que pour dans avec sur et du il elle ce cette ces sont pas qui \
             \u{e9}t\u{e9} au aux j'ai c'est je vous mais plus tous toutes"
        }
        Lang::Ita => {
            "il la che di \u{e8} per con una della del dei sono ho gli le ha un nel nella questo \
             ora tutti tutte ma pi\u{f9} al anche"
        }
        Lang::Por => {
            "o os que uma com para n\u{e3}o da das dos foi em \u{e9} est\u{e1} um na agora \
             todos todas e mais mas ao quando"
        }
        Lang::Deu => {
            "der das und ist nicht ich mit den ein eine auf f\u{fc}r von dem werden wird sich \
             auch es sind habe jetzt alle zu wenn nur"
        }
        Lang::Nld => "de het een en van dat niet met voor op zijn ik te wordt nu alle ook",
        Lang::Swe => "och att det som \u{e4}r en f\u{f6}r med p\u{e5} inte av har jag till nu alla",
        Lang::Dan | Lang::Nob => "og at det som er en med p\u{e5} ikke af av har jeg til nu alle",
        Lang::Pol => "nie si\u{119} jest \u{17c}e na z w i dla ale jak s\u{105} oraz teraz",
        Lang::Ces | Lang::Slk => {
            "je se \u{17e}e na pro ale jsem jsou nen\u{ed} s\u{fa} nie som v teraz te\u{10f}"
        }
        Lang::Tur => "ve bir bu i\u{e7}in ile de olarak \u{e7}ok de\u{11f}il t\u{fc}m daha",
        Lang::Ron => "\u{219}i nu este cu care pentru la din sunt c\u{103} o acum toate mai",
        Lang::Cat => "els les amb per que \u{e9}s una del i han ara tots totes m\u{e9}s",
        Lang::Hun => "az \u{e9}s hogy nem egy van meg most minden csak",
        Lang::Fin => "ja ei ett\u{e4} se oli ovat mutta kun nyt kaikki",
        Lang::Ind => "yang dan di ini untuk dengan tidak dari pada sudah semua",
        Lang::Vie => {
            "v\u{e0} l\u{e0} c\u{1ee7}a c\u{f3} kh\u{f4}ng \u{111}\u{1b0}\u{1ee3}c \
             c\u{e1}c cho m\u{1ed9}t n\u{e0}y"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech;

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

    fn reads(wanted: &str, answer: &str) -> Option<String> {
        voice_for(&list(), wanted, &speech::plain_words(answer))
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
            "Fixed.\n\n- `src/config.rs`: reads `TCW_SPEECH_URL`\n- `src/lib.rs`: passes it on\n\
             - `README.md`: says so",
            "Installed: nginx, postgresql, redis, certbot, fail2ban, ufw.",
            // By their letters these are surely French or German.
            "Reviewed (incomplete badge plus removable bad connections, partition regions, format \
             chars, store modify, docs).",
            "Label \"f\u{fc}r die \u{fc}brigen benutzer nicht verf\u{fc}gbar\".",
            "The title is now \"tous les fichiers sont d\u{e9}j\u{e0} pass\u{e9}s avec le \
             nouveau serveur\", and that was it.",
            "Removed: lodash, minimist, axios, semver, braces, tokio, serde, clippy, diesel.",
            "The capital of Italy is Rome, la citt\u{e0} eterna.",
            "Translated: \"Buenos d\u{ed}as, \u{bf}c\u{f3}mo puedo ayudarle hoy con su pedido?\" \
             That is the line I put in the Spanish locale file.",
            "I added the strings to `de.json`:\n\n- \"Einstellungen\"\n- \"Speichern\"\n\
             - \"Abbrechen\"\n- \"Passwort vergessen\"\n- \"Willkommen zur\u{fc}ck\"\n\n\
             The build passes.",
            "Meeting with M\u{fc}ller, Schmidt, Garc\u{ed}a and Lef\u{e8}vre is on Tuesday at 10.",
        ] {
            assert_eq!(reads(VOICE, text).as_deref(), Some(VOICE), "{text}");
        }
    }

    /// Lists of files as Claude writes them, made of the commits of this repository.
    #[test]
    fn a_list_of_files_in_english_is_read_in_english() {
        let lists = include_str!("own/lists.txt").split("\n====\n");
        let all = lists.clone().count();
        let is_wrong = |list: &&str| reads(VOICE, list).as_deref() != Some(VOICE);
        let wrong: Vec<&str> = lists.filter(is_wrong).collect();
        assert_eq!(all, 623);
        assert_eq!(wrong, [""; 0]);
    }

    /// With code and names between the words, and a list.
    #[test]
    fn an_answer_in_another_language_is_known_among_names() {
        for (text, voice) in [
            (
                "He corregido el error en `config.rs` y he a\u{f1}adido una prueba nueva para \
                 las l\u{ed}neas que est\u{e1}n vac\u{ed}as.",
                Some("ef_dora"),
            ),
            (
                "Ich habe `parse_config` in `load_config` umbenannt und den Build, die Tests und \
                 das Deployment aktualisiert. Es wird jetzt nicht mehr auf `main.rs` gewartet.",
                None,
            ),
            (
                "Hecho.\n\n- `src/config.rs`: lee la direcci\u{f3}n del servidor\n\
                 - `src/lib.rs`: la pasa a los dem\u{e1}s\n- `README.md`: lo explica con un ejemplo",
                Some("ef_dora"),
            ),
            // In letters that none of the voices knows.
            (
                "\u{413}\u{43e}\u{442}\u{43e}\u{432}\u{43e}. \u{412}\u{441}\u{435} \
                 \u{442}\u{435}\u{441}\u{442}\u{44b} \u{43f}\u{440}\u{43e}\u{448}\u{43b}\u{438}.",
                None,
            ),
        ] {
            assert_eq!(reads(VOICE, text).as_deref(), voice, "{text}");
        }
    }
}
