//! Pictures for Claude Code in a terminal. A browser cannot put one into a system's
//! clipboard, so it becomes a file there, and its path is pasted: see [`crate::message`].

use std::fmt;
use std::str::FromStr;

use bytes::Bytes;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError};
use crate::terminals::{self, TerminalId};

/// The largest picture. The page makes a larger one smaller.
pub const MOST: usize = 700 * 1024;

const FOLDER: &str = "/tmp/triple-c-pictures";

/// Makes room for one more in the folder $2, for the terminal $1: what is older than a day
/// goes, and the oldest of more than 100. Prints whose the new one is to be, since the
/// agent writes it as root. Names end with a NUL byte, for they can have anything else in them.
const MAKE_ROOM: &str = r#"umask 077
d=$2
mkdir -p "$d/$1" && [ ! -L "$d" ] && [ ! -L "$d/$1" ] && [ -O "$d" ] && [ -O "$d/$1" ] || exit 1
find "$d" -mindepth 2 -maxdepth 2 -type f -mmin +1440 -delete
find "$d" -mindepth 2 -maxdepth 2 -type f -printf '%T@ %p\0' | sort -zrn | tail -zn +100 | cut -zd' ' -f2- | xargs -0r rm -f --
find "$d" -mindepth 1 -maxdepth 1 -type d ! -name "$1" -empty -delete
[ "$(df --output=avail -k "$d" | tail -n 1)" -gt 10240 ] || exit 3
echo "$(id -u) $(id -g)"
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpeg,
}

impl PictureKind {
    /// By the first bytes, whatever the browser calls it.
    pub fn of(bytes: &[u8]) -> Option<PictureKind> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(PictureKind::Png)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(PictureKind::Jpeg)
        } else {
            None
        }
    }

    fn ending(self) -> &'static str {
        match self {
            PictureKind::Png => "png",
            PictureKind::Jpeg => "jpg",
        }
    }
}

/// One that is in a system. Its name is the service's, never the person's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    id: Uuid,
    kind: PictureKind,
}

impl Picture {
    /// Where it is, if it was put in for this terminal.
    pub fn path(self, terminal: TerminalId) -> String {
        format!("{FOLDER}/{}/{self}", terminal.0)
    }
}

impl fmt::Display for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.id, self.kind.ending())
    }
}

impl FromStr for Picture {
    type Err = ();

    /// Only what [`Picture`] is written as: it becomes a part of a path.
    fn from_str(name: &str) -> Result<Picture, ()> {
        let (id, ending) = name.split_once('.').ok_or(())?;
        let kind = [PictureKind::Png, PictureKind::Jpeg];
        let kind = kind.into_iter().find(|kind| kind.ending() == ending);
        let picture = Picture {
            id: Uuid::parse_str(id).map_err(|_| ())?,
            kind: kind.ok_or(())?,
        };
        (picture.to_string() == name).then_some(picture).ok_or(())
    }
}

impl Serialize for Picture {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Picture {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Picture, D::Error> {
        let name = String::deserialize(deserializer)?;
        name.parse()
            .map_err(|()| serde::de::Error::custom("no name of a picture"))
    }
}

/// Why a picture is not there.
#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    /// The system's disk has no room.
    DiskFull,
    /// The agent there is one that takes no files.
    TooOld,
    Agent(AgentError),
}

impl From<AgentError> for Problem {
    fn from(error: AgentError) -> Problem {
        Problem::Agent(error)
    }
}

/// Puts a picture into the system, for the prompt of `terminal`.
pub async fn put(
    agent: &AgentClient,
    terminal: TerminalId,
    kind: PictureKind,
    bytes: Bytes,
) -> Result<Picture, Problem> {
    let id = terminal.0.to_string();
    let command = ["sh", "-c", MAKE_ROOM, "triple-c-picture", &id, FOLDER];
    let done = terminals::run(agent, command.map(String::from).to_vec(), &[]).await?;
    match done.exit_code {
        0 => {}
        3 => return Err(Problem::DiskFull),
        _ => return Err(AgentError::Broken.into()),
    }
    let owner = owner(&done.stdout).ok_or(AgentError::Broken)?;
    let picture = Picture {
        id: Uuid::new_v4(),
        kind,
    };
    let folder = format!("{FOLDER}/{id}");
    let name = picture.to_string();
    match agent.put_file(&folder, &name, 0o600, owner, bytes).await {
        Ok(()) => Ok(picture),
        // Without its folder it is this too, but that was there just now.
        Err(AgentError::Refused(404 | 405)) => Err(Problem::TooOld),
        Err(error) => Err(error.into()),
    }
}

fn owner(printed: &[u8]) -> Option<(u32, u32)> {
    let printed = std::str::from_utf8(printed).ok()?;
    let (user, group) = printed.trim_end().split_once(' ')?;
    Some((user.parse().ok()?, group.parse().ok()?))
}

/// Deletes the pictures of a terminal that has ended. If that does not work, the next
/// picture in the system does it, once they are a day old.
pub async fn forget(agent: &AgentClient, terminal: TerminalId) {
    let folder = format!("{FOLDER}/{}", terminal.0);
    let command = ["rm", "-rf", "--", &folder].map(String::from).to_vec();
    let _ = terminals::run(agent, command, &[]).await;
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::os::unix::fs::{chown, symlink, MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, SystemTime};

    use super::*;

    const ID: &str = "00000000-0000-4000-8000-000000000001";

    fn make_room(folder: &Path) -> (i32, String) {
        let mut command = Command::new("sh");
        command.args(["-c", MAKE_ROOM, "triple-c-picture", ID]);
        let done = command.arg(folder).output().unwrap();
        let printed = String::from_utf8(done.stdout).unwrap();
        (done.status.code().unwrap(), printed)
    }

    fn add(path: &Path, hours: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let when = SystemTime::now() - Duration::from_secs(hours * 3600);
        File::create(path).unwrap().set_modified(when).unwrap();
    }

    #[test]
    fn only_the_first_bytes_say_what_it_is() {
        assert_eq!(
            PictureKind::of(b"\x89PNG\r\n\x1a\nx"),
            Some(PictureKind::Png)
        );
        assert_eq!(
            PictureKind::of(b"\xff\xd8\xff\xe0"),
            Some(PictureKind::Jpeg)
        );
        for other in [
            &b""[..],
            b"\x89PNG\r\n\x1a",
            b"GIF89a",
            b"<svg xmlns=",
            b"\xff\xd8",
        ] {
            assert_eq!(PictureKind::of(other), None);
        }
    }

    #[test]
    fn a_name_is_parsed_strictly() {
        for name in [format!("{ID}.png"), format!("{ID}.jpg")] {
            assert_eq!(name.parse::<Picture>().unwrap().to_string(), name);
        }
        for name in [
            "",
            "../x.png",
            ID,
            &format!("{ID}.png/"),
            &format!("{ID}.png\n"),
            &format!("{ID}.PNG"),
            &format!("{ID}.svg"),
            &format!("{ID}.png.png"),
            &format!("{{{ID}}}.png"),
            &format!("{}.png", ID.replace('-', "")),
            "ABCDEF00-0000-4000-8000-000000000001.png",
        ] {
            assert_eq!(name.parse::<Picture>(), Err(()), "{name:?}");
        }
    }

    #[test]
    fn what_is_old_goes() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("pictures");
        let (code, printed) = make_room(&folder);
        assert_eq!(code, 0);
        assert!(owner(printed.as_bytes()).is_some(), "{printed:?}");
        let mode = fs::metadata(folder.join(ID)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        // Also where there are few.
        add(&folder.join("ended/day-old"), 25);
        add(&folder.join("other/young"), 23);
        assert_eq!(make_room(&folder).0, 0);
        assert!(!folder.join("ended").exists());
        assert!(folder.join("other/young").exists());
        fs::remove_file(folder.join("other/young")).unwrap();

        let kept = place.path().join("kept");
        add(&kept, 100);
        // The path of another file is in its name.
        let evil = format!("evil\n0 {}", kept.to_str().unwrap().replace('/', "_"));
        add(&folder.join("other").join(evil), 23);
        for at in 0..120 {
            add(&folder.join("other").join(at.to_string()), at / 10);
        }
        assert_eq!(make_room(&folder).0, 0);
        assert!(kept.exists());
        assert!(folder.join(ID).exists(), "the folder it was asked for");
        let left = fs::read_dir(folder.join("other")).unwrap();
        let left: Vec<_> = left.map(|one| one.unwrap().file_name()).collect();
        // With the one that is to come there are 100.
        assert_eq!(left.len(), 99);
        assert!((0..90).all(|at| left.contains(&at.to_string().into())));
    }

    #[test]
    fn a_link_in_place_of_the_folder_is_refused() {
        let place = tempfile::tempdir().unwrap();
        let elsewhere = place.path().join("elsewhere");
        add(&elsewhere.join("other/old"), 100);
        let folder = place.path().join("pictures");
        symlink(&elsewhere, &folder).unwrap();
        assert_eq!(make_room(&folder), (1, String::new()));
        fs::remove_file(&folder).unwrap();
        fs::create_dir(&folder).unwrap();
        symlink(elsewhere.join("other"), folder.join(ID)).unwrap();
        assert_eq!(make_room(&folder), (1, String::new()));
        assert!(elsewhere.join("other/old").exists());
    }

    /// Another user of the system made it first, and lets everybody write there.
    #[test]
    fn a_folder_of_somebody_else_is_not_used() {
        let folder = tempfile::tempdir().unwrap();
        // Only root can give one away. Everybody else has one that is root's.
        let (theirs, is_root) = match chown(folder.path(), Some(65_534), None) {
            Ok(()) => (folder.path(), true),
            Err(_) => (Path::new("/tmp"), false),
        };
        let mode = fs::Permissions::from_mode(0o1777);
        if is_root {
            fs::set_permissions(theirs, mode).unwrap();
        }
        let mine = fs::metadata("/proc/self").unwrap().uid();
        assert_ne!(fs::metadata(theirs).unwrap().uid(), mine);
        let said = make_room(theirs);
        let _ = fs::remove_dir(theirs.join(ID));
        assert_eq!(said, (1, String::new()));
    }
}
