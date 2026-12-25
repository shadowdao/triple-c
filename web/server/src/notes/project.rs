//! What a note is about, as a label that is the same on every system. It is never a
//! permission: anybody can name any.

use super::text;

const MAX: usize = 200;
/// Before the name of a folder that has no remote.
pub const FOLDER: &str = "folder:";

/// The label for what an agent names: a git remote, the label of one, or a folder. Of
/// a remote only host and path are left, in lower case; so nothing else of it, such as
/// a password, gets any further. An error does not quote it.
pub fn label(given: &str) -> Result<String, String> {
    let given = given.trim();
    let label = match given.strip_prefix(FOLDER) {
        Some(name) => folder(name),
        None if is_path(given) => folder(given),
        None => remote(given),
    };
    let label = label.ok_or(
        "The project is not in a form that is known. Give the address that `git remote get-url \
         origin` prints, or the folder's name after `folder:`.",
    )?;
    text::check("project", &label, false)?;
    if label.chars().count() > MAX {
        return Err(format!(
            "The project is too long: it can have {MAX} characters."
        ));
    }
    Ok(label)
}

/// Whether it is somewhere on the system, or only a name.
fn is_path(given: &str) -> bool {
    let drive = given.as_bytes();
    given.starts_with(['/', '.', '~', '\\'])
        || given.starts_with("file:")
        || matches!(drive, [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
        || !given.contains(['/', ':', '@'])
}

/// By the last part of its path alone: the rest can say who somebody is.
fn folder(given: &str) -> Option<String> {
    let path = given.trim_end_matches(['/', '\\']);
    let name = path.rsplit(['/', '\\']).next()?.trim();
    let is_name = !name.is_empty() && !name.chars().all(|c| matches!(c, '.' | '~'));
    is_name.then(|| format!("{FOLDER}{}", name.to_lowercase()))
}

fn remote(given: &str) -> Option<String> {
    let (has_scheme, rest) = match given.split_once("://") {
        Some((_, rest)) => (true, rest),
        None => (false, given),
    };
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = match has_scheme {
        true => {
            let (authority, path) = rest.split_once('/')?;
            (without_port(without_user(authority))?, path)
        }
        // `git@host:path`, or a label.
        false => {
            let first = rest.split('/').next()?;
            let rest = &rest[first.len() - without_user(first).len()..];
            rest.split_once([':', '/'])?
        }
    };
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let path = parts.join("/");
    let path = path.strip_suffix(".git").unwrap_or(&path);
    // An `@` or a `:` here is what is left of a password that had a `/` in it, of which
    // the wrong part would be cut off.
    let is_clear = !host.is_empty()
        && !path.is_empty()
        && !path.contains(['@', ':', '\\'])
        && !host.contains(['@', ':', '\\'])
        && !given.contains(char::is_whitespace)
        && !parts.contains(&"..");
    // Nor may anything be cut off that had one.
    let after_authority = given
        .split(['?', '#'])
        .skip(1)
        .any(|part| part.contains('@'));
    (is_clear && !after_authority).then(|| format!("{host}/{path}").to_lowercase())
}

fn without_user(authority: &str) -> &str {
    match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    }
}

/// `None` if what follows the host is no port.
fn without_port(authority: &str) -> Option<&str> {
    match authority.split_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => Some(host),
        Some(_) => None,
        None => Some(authority),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_is_the_same_however_it_is_written() {
        for remote in [
            "https://git.example.com/Group/App.git",
            "https://git.example.com/group/app",
            "https://git.example.com/group/app/",
            "https://user:pass-marker@git.example.com/group/app.git",
            "https://marker@git.example.com:8443//group/app.git",
            "https://user:p@ss-marker@git.example.com/group/app.git",
            "https://git.example.com/group/app.git?token=marker#marker",
            "ssh://git@git.example.com:2222/group/app.git",
            "git@git.example.com:group/app.git",
            "git@git.example.com:/group/app.git",
            "user:marker@git.example.com/group/app",
            "git.example.com:Group/App",
            "git.example.com/group/app",
            "  git.example.com/group/app\n",
        ] {
            assert_eq!(label(remote).as_deref(), Ok("git.example.com/group/app"));
        }
        assert_eq!(label("ssh://box/app.git").as_deref(), Ok("box/app"));
        assert_eq!(label("box/app").as_deref(), Ok("box/app"));
    }

    #[test]
    fn a_folder_is_its_name_alone() {
        for (given, expected) in [
            ("folder:App", "folder:app"),
            ("App", "folder:app"),
            ("/home/marker/App/", "folder:app"),
            ("~/marker/app", "folder:app"),
            ("file:///srv/marker/app", "folder:app"),
            ("C:\\marker\\App", "folder:app"),
            ("folder:/home/marker/app", "folder:app"),
        ] {
            assert_eq!(label(given).as_deref(), Ok(expected), "{given}");
        }
    }

    #[test]
    fn what_is_not_clear_is_refused_and_not_quoted() {
        for given in [
            "",
            "/",
            "~",
            "folder:",
            "folder:..",
            "https://marker",
            "https:///marker/app",
            // A password with a character that should have been written in another way.
            "https://user:mar/ker@git.example.com/app",
            "https://user:12/marker@git.example.com/app",
            "https://user:12?marker@git.example.com/app",
            "https://user:12/x#marker@git.example.com/app",
            "https://git.example.com/../marker",
            "https://git.example.com:marker/app",
            "git@git.example.com:marker@app",
            "git.example.com/mar ker",
        ] {
            let why = label(given).unwrap_err();
            assert!(!why.contains("marker") && !why.contains("ker@"), "{why}");
        }
        assert!(label(&format!("git.example.com/{}", "a".repeat(200))).is_err());
    }
}
