//! Names and paths of files as Linux has them: bytes, which need not be a text and can
//! have anything in them.
//!
//! In requests and answers they are **written**: as they are, but for `%`, what nobody sees,
//! what turns the text around it, and bytes that are no text, of which each becomes `%` and
//! two digits. So a written name names the same file again, and written parts of a path can
//! be joined with `/`. What is **shown** to people has marks in these places instead.

use std::fmt::{self, Write};

use serde::{Serialize, Serializer};

use crate::backends::is_unseen;
use crate::error::ApiError;

/// The longest that Linux takes, without the byte at its end.
pub const MOST_PATH: usize = 4095;
/// The same for a name.
pub const MOST_NAME: usize = 255;

/// What nobody sees, or what turns the text around it. Some languages and emojis need the
/// first three.
fn is_odd(c: char) -> bool {
    let is_needed = matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe0f}');
    c.is_control() || is_unseen(c) && !is_needed
}

/// At most so many characters of a text, with a mark for each odd one.
pub(super) fn marked(text: &str, most: usize) -> String {
    let mark = |c| if is_odd(c) { '\u{fffd}' } else { c };
    text.chars().take(most).map(mark).collect()
}

fn written(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    let escape = |text: &mut String, bytes: &[u8]| {
        for byte in bytes {
            let _ = write!(text, "%{byte:02X}");
        }
    };
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c == '%' || is_odd(c) {
                true => escape(&mut text, c.encode_utf8(&mut [0; 4]).as_bytes()),
                false => text.push(c),
            }
        }
        escape(&mut text, chunk.invalid());
    }
    text
}

/// `None` if a `%` has no two digits behind it.
fn read(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
        bytes.push(match byte {
            b'%' => (digit(rest.next())? * 16 + digit(rest.next())?) as u8,
            byte => byte,
        });
    }
    Some(bytes)
}

pub(super) fn to_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(super) fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let pairs = text.as_bytes().chunks(2);
    pairs
        .map(|pair| match pair {
            [high, low] => Some((digit(*high)? * 16 + digit(*low)?) as u8),
            _ => None,
        })
        .collect()
}

fn invalid<T>(message: &str) -> Result<T, ApiError> {
    Err(ApiError::Invalid(message.into()))
}

macro_rules! raw {
    ($name:ident) => {
        impl $name {
            /// As a request has it.
            pub fn parse(text: &str) -> Result<$name, ApiError> {
                match read(text) {
                    Some(bytes) => $name::checked(bytes),
                    None => invalid("a % must have two hexadecimal digits behind it"),
                }
            }

            /// For people.
            pub fn shown(&self) -> String {
                marked(&String::from_utf8_lossy(&self.0), usize::MAX)
            }

            /// For the program in the system.
            pub(super) fn hex(&self) -> String {
                to_hex(&self.0)
            }
        }

        /// It tells what somebody works on.
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(<hidden>)"))
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&written(&self.0))
            }
        }
    };
}

/// A path from the root on. Where it leads is for the system to say.
#[derive(Clone, PartialEq, Eq)]
pub struct RawPath(Vec<u8>);

/// The name of something in a folder.
#[derive(Clone, PartialEq, Eq)]
pub struct RawName(Vec<u8>);

raw!(RawPath);
raw!(RawName);

/// The longest path that a link can hold: it is a part of an address.
pub(super) const MOST_IN_LINK: usize = 1000;

impl RawPath {
    pub(super) fn fits_link(&self) -> bool {
        self.0.len() <= MOST_IN_LINK
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// A name for the file on somebody's computer: the last part, without what is odd and
    /// what Windows refuses.
    pub fn to_save_as(&self) -> String {
        let last = self
            .0
            .rsplit(|byte| *byte == b'/')
            .find(|part| !part.is_empty());
        let last = String::from_utf8_lossy(last.unwrap_or_default());
        let is_bad = |c| is_odd(c) || c == '\u{fffd}' || r#"<>:"/\|?*"#.contains(c);
        let clean: String = last
            .chars()
            .map(|c| if is_bad(c) { '_' } else { c })
            .collect();
        let clean = clean.trim_end_matches(['.', ' ']).trim_start_matches(' ');
        let stem = clean
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let is_device = matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL")
            || (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.chars().count() == 4
                && stem.ends_with(|c: char| c.is_ascii_digit() || "¹²³".contains(c));
        match (clean, is_device) {
            ("", _) => "download".into(),
            (clean, true) => format!("_{clean}"),
            (clean, false) => clean.into(),
        }
    }

    pub(super) fn checked(bytes: Vec<u8>) -> Result<RawPath, ApiError> {
        if !bytes.starts_with(b"/") || bytes.contains(&0) {
            return invalid(
                "a path must begin with / and have no character in it that is not allowed",
            );
        }
        if bytes.len() > MOST_PATH {
            return Err(ApiError::File(super::Problem::TooLong));
        }
        Ok(RawPath(bytes))
    }
}

impl RawName {
    pub(super) fn checked(bytes: Vec<u8>) -> Result<RawName, ApiError> {
        if bytes.is_empty() {
            return invalid("a name must not be empty");
        }
        if matches!(&bytes[..], b"." | b"..") {
            return invalid("a name cannot be only one or two dots");
        }
        if bytes.contains(&b'/') {
            return invalid("a name cannot have a slash (/) in it");
        }
        if bytes.contains(&0) {
            return invalid("this name has a character in it that is not allowed");
        }
        if bytes.len() > MOST_NAME {
            return Err(ApiError::File(super::Problem::TooLong));
        }
        Ok(RawName(bytes))
    }
}

/// A name that somebody gives. It comes as it is, and is one that people can read.
#[derive(Clone, PartialEq, Eq)]
pub struct NewName(RawName);

impl NewName {
    pub fn parse(name: &str) -> Result<NewName, ApiError> {
        if name.contains(is_odd) {
            return invalid(
                "this name has a character in it that nobody sees, and that is not allowed; type the name anew",
            );
        }
        if !name.contains(|c: char| !c.is_whitespace() && !is_unseen(c)) {
            return invalid("a new name must have something in it that can be seen");
        }
        RawName::checked(name.into()).map(NewName)
    }

    pub(super) fn hex(&self) -> String {
        self.0.hex()
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    /// By the program that packs a folder, for each character that there is, and by this.
    #[test]
    fn a_file_in_a_zip_has_the_same_name_as_one_alone() {
        let names = |c: char| {
            [
                format!("a{c}b"),
                format!("{c}x"),
                format!("com{c}.x"),
                format!("y{c}"),
            ]
        };
        let here = (1..=0x10ffff)
            .filter_map(char::from_u32)
            .filter(|c| *c != '/')
            .flat_map(names)
            .map(|name| RawPath(format!("/{name}").into_bytes()).to_save_as());
        let mut sum = Sha256::new();
        for name in here {
            sum.update(name + "\n");
        }
        let program = concat!(
            include_str!("triple-c-browse"),
            "\n",
            include_str!("triple-c-zip"),
            r#"
sum = hashlib.sha256()
for number in range(1, 0x110000):
    c = chr(number)
    if c != "/" and not 0xd800 <= number < 0xe000:
        for name in (f"a{c}b", f"{c}x", f"com{c}.x", f"y{c}"):
            sum.update((saved_as(name.encode()) + "\n").encode())
print(sum.hexdigest())"#
        );
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, program.as_bytes()).unwrap();
        // Under another name than its own it does nothing by itself.
        let start = "import sys; exec(open(sys.argv[1]).read(), {'__name__': 'names'})";
        let done = std::process::Command::new("python3")
            .args(["-I", "-c", start])
            .arg(file.path())
            .output()
            .unwrap();
        let there = String::from_utf8(done.stdout).unwrap();
        assert_eq!(there.trim(), to_hex(&sum.finalize()));
    }

    #[test]
    fn a_file_is_saved_under_a_name_that_every_system_takes() {
        for (path, name) in [
            ("/a/b.txt", "b.txt"),
            ("/a/b/", "b"),
            ("/", "download"),
            ("/a/.bashrc", ".bashrc"),
            ("/a/...", "download"),
            ("/a/ b. ", "b"),
            ("/a/a:b*c?d\"e<f>g|h\\i", "a_b_c_d_e_f_g_h_i"),
            ("/a/x%FFy%0Az", "x_y_z"),
            ("/a/x\u{202e}y", "x_y"),
            ("/a/nul", "_nul"),
            ("/a/Com1.tar.gz", "_Com1.tar.gz"),
            ("/a/lpt\u{b9}", "_lpt\u{b9}"),
            ("/a/com10", "com10"),
            ("/a/console", "console"),
            ("/a/\u{1f600}.png", "\u{1f600}.png"),
        ] {
            assert_eq!(
                RawPath::parse(path).ok().unwrap().to_save_as(),
                name,
                "{path}"
            );
        }
    }

    #[test]
    fn what_is_written_names_the_same_again() {
        for (bytes, is, shown) in [
            (&b"report.pdf"[..], "report.pdf", "report.pdf"),
            (b"100%.txt", "100%25.txt", "100%.txt"),
            (b"a\nb\x1b", "a%0Ab%1B", "a\u{fffd}b\u{fffd}"),
            ("a\u{202e}gpj".as_bytes(), "a%E2%80%AEgpj", "a\u{fffd}gpj"),
            (b"caf\xe9", "caf%E9", "caf\u{fffd}"),
            (b"\xff\xfe", "%FF%FE", "\u{fffd}\u{fffd}"),
            (
                "B\u{fc}ro \u{2764}\u{fe0f} <b>".as_bytes(),
                "B\u{fc}ro \u{2764}\u{fe0f} <b>",
                "B\u{fc}ro \u{2764}\u{fe0f} <b>",
            ),
        ] {
            let name = RawName::checked(bytes.into()).unwrap();
            assert_eq!(json(&name), is);
            assert_eq!(name.shown(), shown);
            assert!(RawName::parse(is).unwrap() == name, "{is}");
            assert_eq!(from_hex(&name.hex()).unwrap(), bytes);
        }
        // Each byte there can be.
        let all: Vec<u8> = (1..=255).filter(|byte| *byte != b'/').collect();
        let name = RawName::checked(all.clone()).unwrap();
        assert!(RawName::parse(&json(&name)).unwrap().0 == all);
    }

    fn json(value: &impl Serialize) -> String {
        serde_json::to_value(value)
            .unwrap()
            .as_str()
            .unwrap()
            .into()
    }

    fn is_too_long<T>(result: Result<T, ApiError>) -> bool {
        matches!(result, Err(ApiError::File(super::super::Problem::TooLong)))
    }

    fn is_invalid<T>(result: Result<T, ApiError>) -> bool {
        matches!(result, Err(ApiError::Invalid(_)))
    }

    #[test]
    fn a_path_begins_at_the_root() {
        for good in ["/", "/workspace", "/a/../b", "/%2e", "/a%0a", "//"] {
            assert!(RawPath::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "workspace",
            "./a",
            "%",
            "/%",
            "/%2",
            "/%zz",
            "/%+1",
            "/%00",
            "/a\0",
        ] {
            assert!(is_invalid(RawPath::parse(bad)), "{bad:?}");
        }
        let longest = format!("/{}", "x".repeat(MOST_PATH - 1));
        assert!(RawPath::parse(&longest).is_ok());
        assert!(is_too_long(RawPath::parse(&(longest + "x"))));
    }

    #[test]
    fn a_name_leads_nowhere() {
        for bad in ["", ".", "..", "a/b", "/", "a%2Fb", "%2e%2E", "a%00", "%"] {
            assert!(is_invalid(RawName::parse(bad)), "{bad:?}");
        }
        for good in ["...", "-rf", ".env", "a%0Ab", " "] {
            assert!(RawName::parse(good).is_ok(), "{good}");
        }
        assert!(RawName::parse(&"x".repeat(MOST_NAME)).is_ok());
        assert!(is_too_long(RawName::parse(&"x".repeat(MOST_NAME + 1))));
    }

    #[test]
    fn a_new_name_can_be_read_by_people() {
        for good in [
            "a",
            "100%25",
            "-rf",
            ".env",
            "B\u{fc}ro",
            "\u{2764}\u{fe0f} app",
            " a ",
        ] {
            // As it is, also with a %.
            assert_eq!(
                from_hex(&NewName::parse(good).unwrap().hex()).unwrap(),
                good.as_bytes()
            );
        }
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "/etc",
            " ",
            "\u{a0}",
            "\u{200d}",
            "a\nb",
            "a\0",
            "a\u{7f}",
            "a\u{85}",
            "a\u{202e}b",
            "a\u{2066}b",
            "a\u{200b}b",
            "a\u{ad}b",
            "a\u{feff}",
        ] {
            assert!(is_invalid(NewName::parse(bad)), "{bad:?}");
        }
        // As many bytes, and not as many characters.
        assert!(NewName::parse(&"\u{e9}".repeat(127)).is_ok());
        assert!(is_too_long(NewName::parse(&"\u{e9}".repeat(128))));
    }

    #[test]
    fn hexadecimal_digits_are_read_strictly() {
        assert_eq!(from_hex("00ff2F").unwrap(), [0, 255, 47]);
        for bad in ["0", "0g", "+1", "\u{e9}"] {
            assert_eq!(from_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn debugging_says_no_name() {
        let path = RawPath::parse("/s3cret").unwrap();
        let name = RawName::parse("s3cret").unwrap();
        assert!(!format!("{path:?}{name:?}").contains("s3cret"));
    }
}
