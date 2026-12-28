use super::*;

const SECRET: &str = "Something is left out that may be a secret.";

/// All that is spoken, as one text.
fn spoken(answer: &str) -> String {
    of(answer).join(" ")
}

#[test]
fn code_tables_and_addresses_are_named_and_not_read() {
    for (answer, expected) in [
        (
            "Look:\n```sh\nrm -r x\n```\nDone.",
            "Look: Here is code. Done.",
        ),
        (
            "One.\n```\na\n```\n\n~~~\nb\n~~~\nTwo.",
            "One. Here is code. Two.",
        ),
        ("One.\n\n    let x;\n\nTwo.", "One. Here is code. Two."),
        (
            "One.\n\n| a | b |\n|---|---|\n| c | d |\n\nTwo.",
            "One. Here is a table. Two.",
        ),
        ("One.\n\n---\n\nTwo.", "One. Two."),
        ("I ran `run_tests` twice.", "I ran run tests twice."),
        ("See `src/main.rs`.", "See src main rs."),
        ("I ran `cargo test --all`.", "I ran code."),
        ("Use `a`, or ``b ` c``.", "Use a, or code."),
        (
            "See https://example.com/a/b?c=d#e now.",
            "See a link to example.com now.",
        ),
        (
            "See [the guide](https://example.com/a) now.",
            "See the guide now.",
        ),
        (
            "It is in /home/claude/app/main.rs now.",
            "It is in main.rs now.",
        ),
        ("It is in ~/notes/ now.", "It is in notes now."),
        ("# Results\nAll is well", "Results. All is well."),
        ("- one\n- two\n1. three", "one. two. 1. three."),
        (
            "All **three** _tests_ are *green* 🎉 → done ✅",
            "All three tests are green done.",
        ),
        ("> Quoted.", "Quoted."),
        ("A line\nthat goes on.", "A line that goes on."),
        ("Read and/or write.", "Read and or write."),
        ("Ça va ? 今日は。हिन्दी में।", "Ça va ? 今日は。 हिन्दी में।"),
    ] {
        assert_eq!(spoken(answer), expected, "{answer}");
    }
    for only_code in ["```\nx\n```", "", "| a |\n|---|", "--- ***", "🎉"] {
        assert_eq!(of(only_code), [""; 0], "{only_code}");
    }
}

#[test]
fn code_with_a_digit_is_code() {
    for word in ["Winter2026", "hunter2pass9", "a1", "7", "x=y", "say \"it\""] {
        assert_eq!(spoken(&format!("Then `{word}` came.")), "Then code came.");
    }
    let long = "a".repeat(41);
    assert_eq!(spoken(&format!("Then `{long}` came.")), "Then code came.");
}

/// Made up, and in two parts, since a scanner looks at these files too.
fn of_vendors() -> Vec<String> {
    [
        ("ghp", "_abcdefghijklmnopqrstuvwxyzabcd"),
        ("gho", "_abcdefghijkl"),
        ("github", "_pat_abcdefghijklmnop"),
        ("glpat", "-abcdefghijklmnopqrst"),
        ("xoxb", "-abcdefghijkl"),
        ("sk", "-ant-abcdefghijklmnop"),
        ("sk", "-abcdefghijklmnopqrstuvwxyzabcdef"),
        ("AKIA", "ABCDEFGHIJKLMNOP"),
        ("ASIA", "ABCDEFGHIJKLMNOP"),
        ("ya29", ".abcdefghijklmnopqrstu"),
        ("AIza", "abcdefghijklmnopqrstuvwxyzabcdefghi"),
        ("npm", "_abcdefghijklmnopqrstuvwxyzabcdefghij"),
        ("dckr", "_pat_abcdefghijklmnopqrst"),
        ("eyJ", "hbGciOiJub25l.eyJzdWIiOiJhIn0.abcdef"),
        ("hvs", ".abcdefghijklmnopqrstu"),
    ]
    .map(|(begins, rest)| format!("{begins}{rest}"))
    .to_vec()
}

#[test]
fn what_looks_like_a_secret_is_not_read() {
    let mut words = of_vendors();
    words.extend(
        [
            "abcdefg8",
            "1f3b9c2d",
            "9fceb02d0ae598e95dc970b74767f19372d61af8",
            "utf8mb4_bin",
            "12345678abc",
            "Sun$shine",
            "user:word@host",
            "ann@example.com",
            "admin:sunshine",
            "a?q=sunshine",
            "NAME=sunshine",
            "(1f3b9c2d)",
            "\"1f3b9c2d\"",
            "x/1f3b9c2d",
        ]
        .map(String::from),
    );
    for word in words {
        for answer in [
            format!("Then {word} came."),
            format!("Then came **{word}**"),
        ] {
            let said = spoken(&answer);
            let hidden = word.trim_matches(['(', ')', '"']);
            assert!(!said.contains(hidden), "{answer}: {said}");
            for part in hidden.split(|c: char| !c.is_alphanumeric()) {
                assert!(part.len() < 5 || !said.contains(part), "{answer}: {said}");
            }
            assert!(said.starts_with("Then "), "{answer}: {said}");
        }
        assert_eq!(
            spoken(&format!("Then `{word}` came.")),
            "Then code came.",
            "{word}"
        );
    }
    let begins = ["-----BEGIN", "PRIVATE KEY-----"].join(" OPENSSH ");
    let key = format!("Here:\n{begins}\nabcdefg\nhijklmn\n-----END OPENSSH PRIVATE KEY-----\nBye.");
    let said = spoken(&key);
    assert!(
        !said.contains("abcdefg") && !said.contains("hijklmn"),
        "{said}"
    );
    // Without its end all that follows may be of it.
    let said = spoken(&format!("One.\n\n{begins}\nabcdefg\n\nhijklmn"));
    assert_eq!(said, format!("One. {SECRET}"));

    for word in [
        "internationalization",
        "2026-12-26",
        "2026-12-26T10:15:00Z",
        "10:15",
        "v0.4.49",
        "1.2.3-rc.1",
        "120000ms",
        "1048576KiB",
        "run_tests_and_build",
        "Donaudampfschifffahrtsgesellschaft",
        "123456789",
        "don't",
        "std::fmt",
    ] {
        let said = spoken(&format!("Then {word} came."));
        assert_eq!(said, format!("Then {word} came."));
    }
}

#[test]
fn a_sentence_that_may_tell_a_secret_is_left_out_whole() {
    for sentence in [
        "The password is sunflower.",
        "I set the password to sunflower.",
        "The new passwords: sunflower and rose.",
        "password for the staging box is sunflower",
        "the admin login is admin / sunflower",
        "token: sunflower",
        "API_KEY=sunflower",
        "The apiKey was sunflower.",
        "Your access-key is sunflower.",
        "The credentials are admin and sunflower.",
        "Log in with the passphrase \u{201c}sunflower\u{201d}.",
        "Use the secret `sunflower`.",
        "The secret's sunflower.",
        "Das Passwort lautet Sunflower.",
        "Die Zugangsdaten sind admin und sunflower.",
        "Datenbankpasswort: sunflower",
        "Der Schlüssel ist sunflower.",
        "Der Schlu\u{308}ssel ist sunflower.",
        "Das Kennwort wurde auf sunflower gesetzt.",
        "PIN: sunflower",
        "The pins are sunflower.",
        "Le mot de passe est sunflower.",
        "La contraseña es sunflower.",
        "A senha é sunflower.",
        "La parola d'ordine è sunflower.",
        "Het wachtwoord is sunflower.",
        "Hasło to sunflower.",
        "Пароль sunflower.",
        "パスワードは sunflower です。",
        "密码是 sunflower。",
        "密碼是 sunflower。",
        // Each of these in two parts, of which the second has it.
        "What is the password? sunflower.",
        "I changed the password. It is sunflower.",
        "Ich habe das Passwort geändert. Es lautet sunflower.",
    ] {
        // What comes next goes with it.
        let said = spoken(&format!("One is done. {sentence}\n\nNext.\n\nTwo is done."));
        assert!(
            !said.to_lowercase().contains("sunflower"),
            "{sentence}: {said}"
        );
        assert!(said.starts_with("One is done."), "{sentence}: {said}");
        assert!(said.contains(SECRET), "{sentence}: {said}");
        assert!(said.ends_with("Two is done."), "{sentence}: {said}");
    }
}

#[test]
fn signs_of_markdown_hide_nothing() {
    for answer in [
        "**pass**word: sunflower",
        "pass*word* is sunflower",
        "pass\\word is sunflower",
        "pass<b>word</b> is sunflower",
        "<password>sunflower</password>",
        "pass`word` is sunflower",
        "`token`: sunflower",
        "_Passwort_ lautet **sunflower**",
        "~~Password~~ is sunflower",
        "p\u{200b}assword: sunflower",
        "ｐａｓｓｗｏｒｄ: sunflower",
        "[password](https://example.com): sunflower",
        "- password: sunflower",
        "1. password: sunflower",
        "> password: sunflower",
        "## Password\nsunflower",
        "## Password\n\nsunflower",
        "Password\n---\nsunflower",
        "**Your new password:**\n\nsunflower",
        "The password\nis sunflower",
        "The password is:\nsunflower",
        "Credentials:\n- admin\n- sunflower",
        "Credentials:\n\n- admin\n- a. b. sunflower\n\n- sunflower",
    ] {
        let said = spoken(answer);
        assert!(!said.contains("sunflower"), "{answer}: {said}");
        assert_eq!(of(&format!("Hello.\n\n{answer}")).len(), 1);
    }
}

#[test]
fn an_address_says_only_its_host() {
    for (address, expected) in [
        ("https://example.com", "a link to example.com"),
        ("https://example.com:8443/x", "a link to example.com"),
        ("https://ann:sunflower@example.com/x", "a link"),
        ("https://sunflower@example.com", "a link"),
        ("https://example.com/x?q=sunflower", "a link to example.com"),
        ("https://example.com#sunflower", "a link to example.com"),
        ("https://example.com\\@sunflower", "a link"),
        ("https://1f3b9c2d.example.com/", "a link"),
        ("www.example.com/sunflower", "a link to www.example.com"),
        ("postgres://ann:sunflower@db:5432/x", "a link"),
        ("<https://example.com/sunflower>", "a link to example.com"),
    ] {
        assert_eq!(
            spoken(&format!("See {address} now.")),
            format!("See {expected} now.")
        );
    }
    let said = spoken("See ann:sunflower@example.com now.");
    assert!(
        !said.contains("sunflower") && !said.contains("example"),
        "{said}"
    );
}

/// So that nobody sees too late that it leaves out everything.
#[test]
fn ordinary_sentences_are_read() {
    for sentence in [
        "I pinned the version.",
        "The keyboard works.",
        "Alle Tests sind grün.",
        "The build takes 3.14 minutes, e.g. on a slow machine.",
        "Is that what you want?",
        "The spinning wheel is gone, and the monkey is back.",
        "Five files changed: two were added.",
        "He said \u{201c}yes\u{201d}.",
    ] {
        assert_eq!(spoken(sentence), sentence);
    }
}

#[test]
fn pieces_end_with_a_sentence() {
    // Each is another one, or two in a row could be said once.
    let sentences: Vec<String> = (0..200)
        .map(|n| format!("Sentence {n} has e.g. 3.14 of z. B. nothing, and ends."))
        .collect();
    let pieces = of(&sentences.join(" "));
    assert!(pieces.len() > 5);
    assert_eq!(pieces.join(" "), sentences.join(" "));
    for piece in &pieces {
        assert!(piece.chars().count() <= PIECE);
        assert!(
            piece.starts_with("Sentence") && piece.ends_with("ends."),
            "{piece}"
        );
    }
    let japanese = "これは長い文です。".repeat(300);
    let pieces = of(&japanese);
    assert_eq!(pieces.concat().replace(' ', ""), japanese);
    assert!(pieces
        .iter()
        .all(|piece| piece.chars().count() <= PIECE && piece.ends_with('。')));
    // One sentence without an end, with blanks and without any.
    for long in ["word ".repeat(1000), "a".repeat(5000)] {
        let pieces = of(&long);
        assert!(pieces.iter().all(|piece| piece.chars().count() <= PIECE));
        let said = pieces.concat().replace([' ', '.'], "");
        assert_eq!(said, long.replace(' ', ""));
    }
}

#[test]
fn an_unclosed_block_of_code_stays_code() {
    assert_eq!(spoken("One.\n```\nsunflower\n\nTwo."), "One. Here is code.");
    let said = spoken("One `sunflower is it. Two.\nThree.\n\nFour.");
    assert_eq!(said, "One code. Four.");
}

/// No text makes it panic, or takes much longer than its length says.
#[test]
fn any_text_ends() {
    let signs: Vec<char> = "`|*#[]( )<>_~\\\n\n-:=/.@a1é。".chars().collect();
    let mut number: u64 = 7;
    let mut next = || {
        number = number
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        signs[(number >> 33) as usize % signs.len()]
    };
    let began = std::time::Instant::now();
    for _ in 0..100 {
        let text: String = (0..15_000).map(|_| next()).collect();
        assert!(of(&text).iter().all(|piece| piece.chars().count() <= PIECE));
    }
    for sign in &signs {
        of(&sign.to_string().repeat(15_000));
        of(&format!("{sign}a").repeat(7_500));
    }
    assert!(began.elapsed().as_secs() < 40, "{:?}", began.elapsed());
}

#[test]
fn each_state_has_its_sentence() {
    let say = |state, reason| announcement(Some("Tests"), "dev box", state, reason);
    for (state, reason, expected) in [
        (State::Done, None, "Tests, on dev box: done."),
        (
            State::NeedsYou,
            Some("asks for permission"),
            "Tests, on dev box: Claude asks for permission.",
        ),
        (
            State::NeedsYou,
            None,
            "Tests, on dev box: Claude needs you.",
        ),
        (
            State::Failed,
            Some("usage limit reached"),
            "Tests, on dev box: failed.",
        ),
    ] {
        assert_eq!(say(state, reason).as_deref(), Some(expected));
    }
    for state in [
        State::Working,
        State::Starting,
        State::Ready,
        State::Ended,
        State::Unknown,
    ] {
        assert_eq!(say(state, None), None);
    }
    let long = format!("\u{1b}\u{200b}{}", "ä".repeat(80));
    let said = announcement(Some(&long), " \n ", State::Done, None).unwrap();
    assert_eq!(said, format!("{}, on a system: done.", "ä".repeat(60)));
    let said = announcement(None, "box", State::Done, None).unwrap();
    assert_eq!(said, "A terminal, on box: done.");
}

#[test]
fn more_than_three_are_one_sentence() {
    assert_eq!(summary(5), "5 terminals need you, or are done.");
}

#[test]
fn a_pass_a_code_and_what_is_said_in_the_next_paragraph_are_not_read() {
    for (answer, hidden) in [
        ("I made it: the pass is correcthorse", "correcthorse"),
        ("Set DB_PASS to letmein.", "letmein"),
        ("Set `dbPass` to letmein.", "letmein"),
        ("user/pass are ann and letmein.", "letmein"),
        ("Pass: letmein", "letmein"),
        ("Der Pass lautet sommerregen.", "sommerregen"),
        ("The pw is letmein.", "letmein"),
        ("My creds are ann and letmein.", "letmein"),
        ("Your one-time code is 482 913.", "913"),
        ("The code is 482-913.", "913"),
        ("Der Einmalcode lautet 482 913.", "913"),
        ("Dein Bestätigungscode: 4829", "4829"),
        ("Die TAN ist 482 913.", "913"),
        ("Your recovery codes are apple, pear.", "pear"),
        ("Here is your code:\n\n482 913", "913"),
        ("Das Passwort ist jetzt\n\nsommerregen", "sommerregen"),
        (
            "The new password for the database is now\n\nsommerregen",
            "sommerregen",
        ),
        ("The pass is\n\nsommerregen", "sommerregen"),
        (
            "Das Passwort für die Datenbank lautet wie folgt\n\nsommerregen",
            "sommerregen",
        ),
        (
            "Ich habe folgendes Kennwort gesetzt\n\nsommerregen",
            "sommerregen",
        ),
        (
            "Nachstehend das Passwort der Datenbank\n\nsommerregen",
            "sommerregen",
        ),
        ("Die Geheimzahl ist sommerregen.", "sommerregen"),
    ] {
        let said = spoken(answer);
        assert!(!said.contains(hidden), "{answer}: {said}");
        assert!(said.contains(SECRET), "{answer}: {said}");
    }
}

/// Whatever a sentence that names one looks like, it is left out, and so is the one after it:
/// that is where the secret is, and nothing tells it from others.
#[test]
fn with_what_names_a_secret_goes_the_sentence_after_it() {
    for answer in [
        "Username admin, password letmein.",
        "I set a new password, letmein, for the database.",
        "I set a new password (letmein) for the database.",
        "I made a password for you - letmein - and saved it.",
        "I changed the root password. The new one is letmein.",
        "I changed the root password for the database! Letmein.",
        "Here is your token\n\nletmein",
        "I made you a new token for the server\n\nletmein, and it is good for a day",
        "I made a new token for the server.\n---\n\nletmein",
        "I made a new token for the server.\n\n\u{1f389}\n\nletmein",
        "I changed the credentials of the server\n- admin\n- letmein",
        "I changed the credentials of the server.\n\n- admin\n\n- one. two. letmein",
        "- I made a new token for the server\n- letmein",
        "- I made a new token for the server\n\nletmein",
        "## Passwords\n\n- admin has letmein",
        "- Token:\n- of the server\n- letmein",
        "My password. One more word. And then letmein.",
        "The password for the server follows. One more word. And then letmein.",
        "The password for the server is as below. One more word. And then letmein.",
        "The password for the server is now\n\nThis one. One more word. And then letmein.",
        "Ich habe das Passwort ge\u{e4}ndert. Neu ist letmein.",
    ] {
        let said = spoken(&format!("One is done.\n\n{answer}"));
        assert!(!said.to_lowercase().contains("letmein"), "{answer}: {said}");
        assert!(
            said.starts_with(&format!("One is done. {SECRET}")),
            "{answer}: {said}"
        );
    }
}

/// So much, and no more: it would leave out most of what there is.
#[test]
fn what_comes_after_that_is_read() {
    for (answer, expected) in [
        (
            "I renamed the token parser. It is quick. All is well.",
            "All is well.",
        ),
        (
            "I renamed the token parser.\n\nIt is quick. All is well.",
            "All is well.",
        ),
        (
            "- I renamed the token parser\n- It is quick\n- All is well",
            "All is well.",
        ),
        // One of a few words announces the whole paragraph, and one of more does not.
        (
            "Password. It is quick. So it is.\n\nAll is well.",
            "All is well.",
        ),
        (
            "The new one of the five login pages. It is quick. All is well.",
            "All is well.",
        ),
        ("My other login. It is quick. All is well.", "All is well."),
        (
            "My new login. It is quick. So it is.\n\nAll is well.",
            "All is well.",
        ),
        // Code is what was to come.
        (
            "Here is your token:\n```\nx\n```\nAll is well.",
            "Here is code. All is well.",
        ),
        (
            "A list with the token:\n- one\n- two\n\nAll is well.",
            "All is well.",
        ),
    ] {
        assert_eq!(spoken(answer), format!("{SECRET} {expected}"), "{answer}");
    }
}

/// Each number of the filter, on both of its sides.
#[test]
fn where_the_filter_begins_and_ends() {
    let is_read = |answer: &str| !spoken(answer).contains("left out");
    for (hidden, read) in [
        ("The code is 4829.", "The code is 482."),
        ("The code is 4829130001.", "The code is 48291300012."),
        ("Then sk-abcdefgh came.", "Then sk-abcdefg came."),
        ("Then abcdefg8 came.", "Then abcdef8 came."),
        ("Then v1.2.345678 came.", "Then v1.2.34567 came."),
        (
            "Then 2026-12-26T10:15:00.1234567890Z came.",
            "Then 2026-12-26T10:15:00.123456789Z came.",
        ),
    ] {
        assert!(!is_read(hidden), "{hidden}");
        assert!(is_read(read), "{read}");
    }
    // Which sentence announces more than the next one: a short one that says little else.
    for (name, hides_all) in [
        ("My one and new web login.", true),
        ("My one and only new web login.", false),
        ("My main login.", true),
        ("My other login.", false),
    ] {
        let said = spoken(&format!("{name} It is quick. All is well."));
        assert_eq!(!said.contains("All is well."), hides_all, "{name}: {said}");
    }
}

/// Such as "Log in as admin with letmein", which has no word for a secret.
#[test]
fn how_somebody_signs_in_is_left_out_and_with_what_is_read() {
    for hidden in [
        "Log in as admin with letmein.",
        "You can log in as admin with letmein now.",
        "I logged in as the admin user using letmein.",
        "Sign in as `ann`, with letmein.",
        "Log in as admin with \u{201c}letmein\u{201d}.",
        "Log in as admin with:",
        "Melde dich als admin mit letmein an.",
        "The codeword is heron.",
        "Das Codewort lautet Reiher.",
    ] {
        assert!(
            spoken(hidden).starts_with(SECRET),
            "{hidden}: {}",
            spoken(hidden)
        );
    }
    for read in [
        "Log in as admin with the browser.",
        "I logged in as ann with a second browser, and it works.",
        "Sign in as admin with Google.",
        "People log in with GitHub.",
        "They log in as before, and then the page they had comes back with its terminals.",
        "Log in as admin.",
        "Log in every morning before you start, as usual with coffee.",
        "It writes a log in as few lines as it can.",
        "I see it as a log, in line with what we have.",
        "Es meldet sich als fertig, und mit dem Rest geht es weiter.",
        "A Unicode-word has no end here.",
    ] {
        assert!(!spoken(read).contains("left out"), "{read}");
    }
}

/// What Claude says most often of all has "pass" and "code" in it.
#[test]
fn tests_pass_and_code_is_changed() {
    for answer in [
        "All tests pass now.",
        "All 1555 tests pass with the fix.",
        "The checks pass as before.",
        "Both pass, and they still pass with one thread.",
        "It has to pass before the merge.",
        "Pass the name as before.",
        "The exit code is 101.",
        "I changed the code as you said, in 12 files.",
        "The code is now in two files.",
    ] {
        assert_eq!(spoken(answer), answer);
    }
}

/// Joined they are what was there. None is long, and none is much longer than the one before,
/// or whoever listens would wait for it.
#[test]
fn for_our_own_voice_the_pieces_are_short_and_the_first_is_shortest() {
    let lengths = |pieces: &[String]| -> Vec<usize> {
        pieces.iter().map(|one| one.chars().count()).collect()
    };
    let sentence = "This is one of the sentences that Claude writes about a test. ";
    let long = of(&sentence.repeat(40));
    assert!(long.iter().any(|piece| piece.chars().count() > 800));
    let short = shorter(&long);
    assert_eq!(short.join(" "), long.join(" "));
    assert!(short.iter().all(|piece| piece.ends_with('.')), "{short:?}");
    let lengths_of_it = lengths(&short);
    assert_eq!(lengths_of_it[0], 61);
    assert!(lengths_of_it.iter().all(|one| *one <= 250));
    for two in lengths_of_it.windows(2) {
        assert!(two[1] <= (two[0] * 3 / 2).max(61), "{lengths_of_it:?}");
    }
    // Shorter sentences are taken together more and more.
    let list = lengths(&shorter(&of(&"All of it is well. ".repeat(80))));
    assert_eq!(list[..6], [56, 75, 94, 132, 189, 246], "{list:?}");

    let shorter = |text: &str| shorter(&[text.to_owned()]);
    // Short sentences are said together.
    assert_eq!(
        shorter("Done. It works. All good."),
        ["Done. It works. All good."]
    );
    // A long one is cut after a comma, but not after its first word.
    assert_eq!(
        shorter(
            "So, I have changed the parser, which reads empty lines now, and the test for it, \
             which no longer waits for 1,000 seconds."
        ),
        [
            "So, I have changed the parser, which reads empty lines now,",
            "and the test for it, which no longer waits for 1,000 seconds."
        ]
    );
    // Without one near it stays whole, as long as it is not too long.
    let whole = "word ".repeat(40) + "end, and then some more.";
    assert_eq!(lengths(&shorter(&whole)), [204, 19]);
    assert_eq!(lengths(&shorter(&"word ".repeat(80))), [249, 149]);
    assert_eq!(lengths(&shorter(&"\u{6f22}".repeat(300))), [250, 50]);
    assert!(super::shorter(&[]).is_empty());
}

/// Numbers are long to say, and a piece that is takes as long to make.
#[test]
fn pieces_with_numbers_are_shorter() {
    let report =
        "The migration ran through, and the numbers look right. I compared both databases \
        before and after, and nothing is missing.\n\n\
        - orders: 1,204,331 rows before and 1,204,331 after, copied in 412.6 seconds\n\
        - events: 12,771,906 rows before and 12,771,906 after, copied in 1,848.9 seconds\n\n\
        The slowest request took 1,348.9 ms before and takes 212.4 ms now, the median went from \
        112.4 ms to 38.7 ms, and the share of errors from 0.42% to 0.03%. The backup from \
        2026-12-27 03:15 is 48,231 MB large and was checked at 04:47. I would keep it until \
        2027-01-31 and then delete it.";
    let answer = of(report);
    let short = shorter(&answer);
    assert_eq!(short.join(" "), answer.join(" "));
    // As measured: a digit is as long as seven letters.
    let length = |piece: &String| {
        let digits = piece.chars().filter(char::is_ascii_digit).count();
        piece.chars().count() + 6 * digits
    };
    let lengths: Vec<usize> = short.iter().map(length).collect();
    assert!(
        lengths.iter().all(|one| *one <= 250),
        "{lengths:?} {short:?}"
    );
    let digits = shorter(&["1".repeat(300)]);
    assert_eq!(digits.concat(), "1".repeat(300));
    assert!(
        digits.iter().all(|piece| length(piece) <= 250),
        "{digits:?}"
    );
}

#[test]
fn plain_words_are_those_of_a_language() {
    let answer = "## Done\n\nI have moved the `session` of `parse_config` to src/config.rs, as Anna said. All 214 \
        tests pass in CI: see https://example.com/x and myFunction.\n\n```\nlet x = 1;\n```\n\n\
        | a | b |\n|---|---|\n| le | la |\n\n- `README.md`: says so";
    let expected = "done i have moved the of to as said all tests pass in see and says so";
    assert_eq!(plain_words(answer).join(" "), expected);
}
