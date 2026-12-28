//! What is being read to people by voice services: the pieces of it, for some minutes, and
//! only in memory. The page asks for one after the other, by its number.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::memory::MOST_KEPT_READINGS;
use crate::systems::SystemId;
use crate::voice::ServiceVoice;

/// How long the pieces are there after one of them was asked for.
const KEEP: Duration = Duration::from_secs(10 * 60);
/// How often each can be asked for as sound: once more if the network failed.
const MOST_TIMES: u8 = 2;

/// Somebody can have one of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    /// Of a terminal on this system, or a sentence to try a voice with.
    Answer(Option<SystemId>),
    News,
}

struct Reading {
    id: Uuid,
    owner: Uuid,
    what: What,
    voice: ServiceVoice,
    /// Each with how often it was asked for.
    pieces: Vec<(Zeroizing<String>, u8)>,
    until: Instant,
}

/// Without `Debug`, which would show what is read.
#[derive(Default)]
pub struct Readings(Mutex<HashMap<(Uuid, bool), Reading>>);

impl Readings {
    /// Takes the place of what the person had of that kind. `None` if there is no room.
    pub fn add(
        &self,
        owner: Uuid,
        what: What,
        voice: ServiceVoice,
        pieces: &[String],
    ) -> Option<Uuid> {
        let mut all = self.lock();
        let key = (owner, matches!(what, What::News));
        if !all.contains_key(&key) && all.len() >= MOST_KEPT_READINGS {
            return None;
        }
        let id = Uuid::new_v4();
        let pieces = pieces.iter().map(|one| (Zeroizing::new(one.clone()), 0));
        let reading = Reading {
            id,
            owner,
            what,
            voice,
            pieces: pieces.collect(),
            until: Instant::now() + KEEP,
        };
        all.insert(key, reading);
        Some(id)
    }

    /// What it is, if `owner` has it.
    pub fn what(&self, owner: Uuid, id: Uuid) -> Option<What> {
        self.with(owner, id, |reading| Some(reading.what))
    }

    /// Who speaks it.
    pub fn service(&self, owner: Uuid, id: Uuid) -> Option<Uuid> {
        self.with(owner, id, |reading| Some(reading.voice.service))
    }

    /// The text of one piece, and whose voice is to speak it.
    pub fn piece(
        &self,
        owner: Uuid,
        id: Uuid,
        number: usize,
    ) -> Option<(ServiceVoice, Zeroizing<String>)> {
        self.with(owner, id, |reading| {
            let (text, times) = reading.pieces.get_mut(number)?;
            if *times >= MOST_TIMES {
                return None;
            }
            *times += 1;
            Some((reading.voice.clone(), text.clone()))
        })
    }

    /// All from `number` on, for a voice of the device.
    pub fn texts(&self, owner: Uuid, id: Uuid, number: usize) -> Option<Vec<Zeroizing<String>>> {
        self.with(owner, id, |reading| {
            let rest = reading.pieces.get(number..)?;
            Some(rest.iter().map(|(text, _)| text.clone()).collect())
        })
    }

    pub fn forget(&self, owner: Uuid, id: Uuid) {
        self.lock()
            .retain(|_, one| (one.owner, one.id) != (owner, id));
    }

    fn with<T>(
        &self,
        owner: Uuid,
        id: Uuid,
        what: impl FnOnce(&mut Reading) -> Option<T>,
    ) -> Option<T> {
        let mut all = self.lock();
        let reading = all.values_mut().find(|one| one.id == id)?;
        if reading.owner != owner {
            return None;
        }
        reading.until = Instant::now() + KEEP;
        what(reading)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<(Uuid, bool), Reading>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        all.retain(|_, one| one.until > now);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice() -> ServiceVoice {
        ServiceVoice {
            service: Uuid::new_v4(),
            voice: "anna".into(),
        }
    }

    fn pieces(all: &[&str]) -> Vec<String> {
        all.iter().map(|one| one.to_string()).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_reading_is_its_owners_until_there_is_another_or_ten_minutes_are_over() {
        let (all, ann, bob) = (Readings::default(), Uuid::new_v4(), Uuid::new_v4());
        let answer = What::Answer(None);
        let first = all.add(ann, answer, voice(), &pieces(&["one", "two", "three"]));
        let first = first.unwrap();
        let texts = |owner, id, number| {
            let texts = all.texts(owner, id, number)?;
            Some(texts.iter().map(|one| one.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(texts(ann, first, 1).unwrap(), ["two", "three"]);
        assert!(texts(bob, first, 0).is_none());
        assert!(all.piece(bob, first, 0).is_none());
        assert!(texts(ann, first, 4).is_none());
        // What is announced meanwhile does not end it.
        let news = all.add(ann, What::News, voice(), &pieces(&["news"]));
        assert!(all.what(ann, first).is_some());
        assert!(all.what(ann, news.unwrap()) == Some(What::News));
        let second = all.add(ann, answer, voice(), &pieces(&["four"])).unwrap();
        assert!(all.what(ann, first).is_none());
        tokio::time::advance(KEEP - Duration::from_secs(1)).await;
        // Whoever still listens has it for longer.
        assert!(all.piece(ann, second, 0).is_some());
        tokio::time::advance(KEEP - Duration::from_secs(1)).await;
        assert!(all.what(ann, second).is_some());
        tokio::time::advance(KEEP).await;
        assert!(all.what(ann, second).is_none());
    }

    #[tokio::test]
    async fn each_piece_can_be_had_twice() {
        let (all, ann) = (Readings::default(), Uuid::new_v4());
        let id = all.add(ann, What::News, voice(), &pieces(&["one", "two"]));
        let id = id.unwrap();
        assert!(all.piece(ann, id, 0).is_some());
        assert!(all.piece(ann, id, 0).is_some());
        assert!(all.piece(ann, id, 0).is_none());
        assert_eq!(&*all.piece(ann, id, 1).unwrap().1, "two");
        assert!(all.piece(ann, id, 2).is_none());
        // For a voice of the device it costs nothing.
        assert!(all.texts(ann, id, 0).is_some());
    }

    #[tokio::test]
    async fn there_is_room_for_so_many() {
        let all = Readings::default();
        let add = |owner| all.add(owner, What::News, voice(), &pieces(&["one"]));
        let people: Vec<Uuid> = (0..MOST_KEPT_READINGS).map(|_| Uuid::new_v4()).collect();
        assert!(people.iter().all(|one| add(*one).is_some()));
        assert!(add(Uuid::new_v4()).is_none());
        // Whoever has one can have another instead.
        assert!(add(people[0]).is_some());
    }
}
