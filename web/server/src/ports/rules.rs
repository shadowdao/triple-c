//! What may pass between a browser and a program, as plain functions.

/// The longest path that is kept on the way in.
const LONGEST: usize = 2048;
/// What is below it at the address of a port is the service's own.
const RESERVED: &str = ".triple-c";

/// Whether `path` leads to a place at the same address that belongs to the program,
/// whatever a browser makes of it: they read `\` as `/`, and drop tabs and line ends.
pub fn is_safe_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= LONGEST
        && path
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'\\')
        && !is_reserved(path)
}

/// Whether `path` is below `/.triple-c/`, in any way that somebody could read it: with
/// `%2e`, with more than one `/`, or by way of `..`.
pub fn is_reserved(path: &str) -> bool {
    let end = path.find(['?', '#']).unwrap_or(path.len());
    let decoded = decoded(&path.as_bytes()[..end]);
    let mut places: Vec<&[u8]> = Vec::new();
    decoded
        .split(|byte| matches!(byte, b'/' | b'\\'))
        .any(|place| {
            match place {
                b"" | b"." => {}
                b".." => drop(places.pop()),
                _ => places.push(place),
            }
            let first = places.first();
            first.is_some_and(|first| first.eq_ignore_ascii_case(RESERVED.as_bytes()))
        })
}

/// With each `%xx` as the byte it stands for.
fn decoded(path: &[u8]) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path;
    while let Some((first, after)) = rest.split_first() {
        let pair = match after {
            [high, low, ..] if *first == b'%' => digit(*high).zip(digit(*low)),
            _ => None,
        };
        match pair {
            Some((high, low)) => {
                bytes.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_the_services_is_so_in_every_spelling() {
        for path in [
            "/.triple-c",
            "/.triple-c/",
            "/.triple-c/enter",
            "/.triple-c?a",
            "/.TRIPLE-C/enter",
            "/%2etriple-c/enter",
            "/%2Etriple%2dc/enter",
            "/.triple-c%2fenter",
            "//.triple-c/enter",
            "/./.triple-c/enter",
            "/%2e/.triple-c/enter",
            "/a/../.triple-c/enter",
            "/a/%2e%2e/.triple-c/enter",
            "/../.triple-c/enter",
            "/.triple-c/../a",
            "/\\.triple-c/enter",
            "/%5c.triple-c",
        ] {
            assert!(is_reserved(path), "{path}");
            assert!(!is_safe_path(path), "{path}");
        }
        for path in [
            "/",
            "/a/.triple-c/enter",
            "/.triple-cx/enter",
            "/triple-c",
            "/a?b=/.triple-c/",
            "/a?/../.triple-c/",
            "/%252etriple-c/",
            "/%",
            "/%2",
            "/%zz",
        ] {
            assert!(!is_reserved(path), "{path}");
            assert!(is_safe_path(path), "{path}");
        }
    }

    #[test]
    fn a_safe_path_leads_to_no_other_host() {
        let long = format!("/{}", "a".repeat(LONGEST - 1));
        assert!(is_safe_path(&long));
        assert!(is_safe_path("/a//b?c=http://x&d=%5c"));
        for path in [
            "",
            "a",
            "https://evil.example",
            "//evil.example",
            "/\\evil.example/",
            "/\t/evil.example/",
            "/\n/evil.example/",
            "/a b",
            "/\u{e4}",
            &format!("{long}a"),
        ] {
            assert!(!is_safe_path(path), "{path:?}");
        }
    }
}
