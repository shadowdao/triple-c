use super::*;

fn text(value: &str) -> Vec<u8> {
    record(TEXT, value.as_bytes()).to_vec()
}

/// All that comes out of what is printed in pieces of this size.
fn read(printed: &[u8], size: usize) -> Result<Vec<String>, NoRecord> {
    let mut records = Records::new(Rate::Full);
    let mut found = Vec::new();
    for part in printed.chunks(size) {
        let mut part = Bytes::copy_from_slice(part);
        while let Some(one) = records.next(&mut part)? {
            found.push(match one {
                Record::Sound(piece) => {
                    assert_eq!(piece.len(), PIECE);
                    format!("sound {}", piece[0])
                }
                Record::Said(said) => said.to_json(),
            });
        }
        assert!(part.is_empty());
    }
    Ok(found)
}

#[test]
fn records_are_put_together_wherever_they_are_cut() {
    let printed = [
        text(r#"{"type":"ready","claude":"2.1.300"}"#),
        record(SOUND, &[1; PIECE]).to_vec(),
        record(SOUND, &[2; PIECE]).to_vec(),
        text(r#"{"type":"users","claude":2,"others":0,"terminals":["10000000-0000-4000-8000-000000000001"]}"#),
        // Of the program of a version before this one.
        text(r#"{"type":"users","claude":2,"others":0}"#),
        text(r#"{"type":"echo","at":12.5}"#),
        text(r#"{"type":"problem","word":"sound"}"#),
    ]
    .concat();
    for size in [1, 2, 3, 700, PIECE + HEAD, printed.len()] {
        let found = read(&printed, size).ok().unwrap();
        assert_eq!(
            found,
            [
                r#"{"type":"ready","claude":"2.1.300"}"#,
                "sound 1",
                "sound 2",
                r#"{"type":"users","claude":2,"others":0,"terminals":["10000000-0000-4000-8000-000000000001"]}"#,
                r#"{"type":"users","claude":2,"others":0,"terminals":[]}"#,
                r#"{"type":"echo","at":12.5}"#,
                r#"{"type":"problem","word":"sound"}"#,
            ],
            "{size}"
        );
    }
}

#[test]
fn what_is_no_record_ends_it() {
    for printed in [
        record(SOUND, &[0; PIECE - 2]).to_vec(),
        record(SOUND, &[0; PIECE + 2]).to_vec(),
        record(SOUND, &[]).to_vec(),
        record(0, b"x").to_vec(),
        record(3, b"x").to_vec(),
        // Said by the head alone: nothing waits for the rest of it.
        record(TEXT, &[b' '; MOST_TEXT + 1])[..HEAD].to_vec(),
        b"Traceback (most recent call last)".to_vec(),
    ] {
        assert!(read(&printed, 7).is_err(), "{:?}", &printed[..HEAD]);
    }
    let most = record(TEXT, &[b' '; MOST_TEXT]);
    assert_eq!(read(&most, 100).ok(), Some(vec![]));
}

/// A page shows it, so nothing else gets there.
#[test]
fn only_what_is_known_is_told_on() {
    for unknown in [
        "",
        "[]",
        "{",
        r#"{"type":"hello"}"#,
        r#"{"type":"problem","word":"<b>"}"#,
        r#"{"type":"users","claude":-1,"others":0}"#,
        r#"{"type":"users","claude":1,"others":0,"terminals":["<b>"]}"#,
        r#"{"type":"echo","at":"now"}"#,
    ] {
        assert_eq!(read(&text(unknown), 100).ok(), Some(vec![]), "{unknown}");
    }
    for version in ["<b>", "", "2.1.300 ", "123456789012345678901"] {
        let printed = format!(r#"{{"type":"ready","claude":"{version}","more":"x"}}"#);
        let nameless = r#"{"type":"ready","claude":null}"#.to_owned();
        assert_eq!(read(&text(&printed), 100).ok(), Some(vec![nameless]));
    }
}

#[test]
fn only_a_whole_piece_is_sound() {
    for (rate, head) in [
        (Rate::Full, [SOUND, 0x07, 0x80]),
        (Rate::Half, [SOUND, 0x03, 0xc0]),
    ] {
        let piece = rate.piece();
        let whole = sound(&vec![7; piece], rate).unwrap();
        assert_eq!(whole[..HEAD], head);
        assert_eq!(whole.len(), HEAD + piece);
        for size in [0, piece / 2, piece - 1, piece + 1, 2 * piece] {
            assert!(sound(&vec![7; size], rate).is_none(), "{size}");
        }
        // Nor may the program print another one.
        for (size, is_good) in [(piece, true), (PIECE + PIECE / 2 - piece, false)] {
            let printed = record(SOUND, &vec![7; size]);
            let next = Records::new(rate).next(&mut printed.clone());
            assert_eq!(matches!(next, Ok(Some(Record::Sound(_)))), is_good);
        }
    }
}

/// What a way holds, in the order in which it would go.
async fn rest(way: &Way) -> Vec<(char, u8)> {
    let mut found = Vec::new();
    let nothing = Duration::ZERO;
    while let Ok(next) = tokio::time::timeout(nothing, way.next()).await {
        found.push(match next {
            Next::Sound(one) => ('s', one[0]),
            Next::Text(one) => ('t', one[0]),
        });
    }
    found
}

#[tokio::test]
async fn sound_that_waits_too_long_is_dropped_and_words_go_first() {
    let way = Way::default();
    for number in 0..20 {
        way.put_sound(vec![number].into());
    }
    way.put_text(vec![1].into());
    let mut expected = vec![('t', 1)];
    expected.extend((15..20).map(|number| ('s', number)));
    assert_eq!(rest(&way).await, expected);

    for number in 0..40 {
        way.put_text(vec![number].into());
    }
    let last: Vec<_> = (24..40).map(|number| ('t', number)).collect();
    assert_eq!(rest(&way).await, last);
}

#[tokio::test]
async fn a_way_wakes_whoever_waits_at_it() {
    let way = Arc::new(Way::default());
    let waits = way.clone();
    let waiting = tokio::spawn(async move { matches!(waits.next().await, Next::Sound(_)) });
    tokio::task::yield_now().await;
    way.put_sound(Bytes::new());
    let done = tokio::time::timeout(Duration::from_secs(10), waiting).await;
    assert!(done.unwrap().unwrap());
}

#[test]
fn a_page_that_comes_back_takes_nothing_from_a_later_call() {
    let calls = Arc::new(Calls::default());
    let (ann, bob) = (Uuid::new_v4(), Uuid::new_v4());
    let on = SystemId(Uuid::new_v4());
    let ago = |call: Uuid, seconds| calls.press(call, Duration::from_secs(seconds));
    // The service has begun since they were pressed, and the later one is back first.
    let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
    let of_new = calls.begin(ann, on, ago(new, 3600)).unwrap();
    assert!(calls.begin(ann, on, ago(old, 7200)).is_err());
    assert!(!of_new.is_over.is_cancelled());
    // Whichever comes first, the later one has it.
    let of_bob = calls.begin(bob, on, ago(old, 7200)).unwrap();
    let later = calls.begin(bob, on, ago(new, 3600)).unwrap();
    assert!(of_bob.is_over.is_cancelled() && !later.is_over.is_cancelled());
    // The same one may, also if its page counts a little differently now.
    let again = calls.begin(ann, on, ago(new, 3601)).unwrap();
    assert!(of_new.is_over.is_cancelled());
    // Nor once the later one is over: that is what the person wanted last.
    drop((again, of_new));
    assert!(calls.begin(ann, on, ago(old, 7200)).is_err());
    // One that was overtaken on its way is not the later one.
    let slow = calls.press(old, Duration::ZERO);
    std::thread::sleep(Duration::from_millis(20));
    // And a press always takes over.
    let quick = calls.begin(ann, on, calls.press(Uuid::new_v4(), Duration::ZERO));
    assert!(quick.is_ok());
    assert!(calls.begin(ann, on, slow).is_err());
    // No number is too large.
    let long = calls.press(old, Duration::from_millis(u64::MAX));
    assert!(calls.begin(ann, on, long).is_err());
}

#[tokio::test]
async fn the_last_call_of_a_person_wins() {
    let calls = Arc::new(Calls::default());
    let (ann, bob) = (Uuid::new_v4(), Uuid::new_v4());
    let (one, other) = (SystemId(Uuid::new_v4()), SystemId(Uuid::new_v4()));
    let press = || calls.press(Uuid::new_v4(), Duration::ZERO);
    let first = calls.begin(ann, one, press()).unwrap();
    let of_bob = calls.begin(bob, one, press()).unwrap();
    let first_place = first.place(Duration::ZERO).await.ok().unwrap();
    let second = calls.begin(ann, other, press()).unwrap();
    assert!(first.is_over.is_cancelled());
    assert!(!of_bob.is_over.is_cancelled() && !second.is_over.is_cancelled());
    assert!(calls.is_on(one) && calls.is_on(other));

    // It has to have ended first.
    let too_soon = second.place(Duration::ZERO).await;
    assert!(matches!(too_soon, Err(NoPlace::OfUser)));
    drop((first_place, first));
    assert!(second.place(Duration::ZERO).await.is_ok());
    // The end of the first one was not that of the second.
    assert!(calls.is_on(other));
    drop(second);
    assert!(!calls.is_on(other) && calls.is_on(one));
    drop(of_bob);
    assert!(!calls.is_on(one));
}
