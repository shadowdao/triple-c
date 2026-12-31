"""Stands for the app on the desktop: looks at folders with real git and says what the format
wants to know. Only for tests; it leaves out what each test tells it to."""

import hashlib
import os
import re
import stat
import subprocess

ENVIRONMENT = {
    "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": "/nonexistent", "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_ATTR_NOSYSTEM": "1", "GIT_OPTIONAL_LOCKS": "0", "GIT_NO_LAZY_FETCH": "1",
    "GIT_NO_REPLACE_OBJECTS": "1",
    "GIT_AUTHOR_NAME": "Gardener", "GIT_AUTHOR_EMAIL": "gardener@example.invalid", "GIT_AUTHOR_DATE": "1796083200 +0000",
    "GIT_COMMITTER_NAME": "Gardener", "GIT_COMMITTER_EMAIL": "gardener@example.invalid", "GIT_COMMITTER_DATE": "1796083200 +0000",
}  # fmt: skip
CONFIG = (
    "core.hooksPath=/dev/null", "core.fsmonitor=false", "core.excludesFile=/dev/null", "core.attributesFile=/dev/null",
    "maintenance.auto=false",
)  # fmt: skip
DIGITS = r"([0-9a-f]{40}|[0-9a-f]{64})"
COMES = re.compile(
    rf"(HEAD|index|sharedindex\.{DIGITS}|logs/HEAD|packed-refs|shallow|info/exclude|(logs/)?refs/.+"
    rf"|objects/[0-9a-f]{{2}}/[0-9a-f]+|objects/pack/pack-{DIGITS}\.(pack|idx)|lfs/objects/.+)"
)


def git(place, *arguments, **more):
    settings = [part for one in CONFIG for part in ("-c", one)]
    done = subprocess.run(
        ["git", *settings, *arguments], cwd=place, env={**ENVIRONMENT, **more}, capture_output=True, timeout=120, check=False
    )  # fmt: skip
    if done.returncode:
        raise RuntimeError(f"git {arguments}: {done.stderr.decode()}")
    return os.fsdecode(done.stdout)


def asks(place, *arguments):
    try:
        return git(place, *arguments).strip("\n") or None
    except RuntimeError:
        return None


class Desktop:
    """What is in the folders of `root`, as files and as lines for the end of the list."""

    def __init__(self, archives, root, left_out=(), without_git=(), says=True):
        self.archives, self.root, self.left_out, self.without_git = archives, str(root), set(left_out), set(without_git)
        self.files, self.repositories, self.more, self.links = [], {}, [], []
        self.find(self.root)
        self.gits = {git_folder: place for place, git_folder in self.repositories.items()}
        for place, git_folder in self.repositories.items() if says else ():
            self.tell(place, git_folder)
        self.walk()
        for name in sorted(os.listdir(self.root)):
            if os.path.isdir(f"{self.root}/{name}"):
                links = sum(link["link"].startswith(name + "/") for link in self.links)
                self.more.append(archives.folder(name, self.files, links=links))
        self.more += self.links

    def find(self, path):
        for above, folders, files in os.walk(path):
            place = os.path.relpath(above, self.root)
            if ".git" in folders:
                folders.remove(".git")
                if place not in self.without_git:
                    self.repositories[place] = f"{place}/.git"
            if ".git" in files and place not in self.without_git:
                with open(f"{above}/.git") as file:
                    text = file.read()[len("gitdir: ") :].strip()
                self.repositories[place] = os.path.relpath(os.path.realpath(os.path.join(above, text)), self.root)

    def tell(self, place, git_folder):
        here, archives = f"{self.root}/{place}", self.archives
        said = {"head": asks(here, "rev-parse", "--verify", "HEAD^{commit}"), "branch": asks(here, "symbolic-ref", "--short", "HEAD")}
        for what, command in (
            ("branches", ["for-each-ref", "--format=%(objectname) %(refname)", "refs/heads"]), ("stashes", ["stash", "list", "--format=%H"]),
        ):  # fmt: skip
            lines = git(here, *command)
            said[what], said[what + "_sha256"] = lines.count("\n"), hashlib.sha256(os.fsencode(lines)).hexdigest()
        said.update(self.changes(place))
        for part, kind in (("modules", "module"), ("worktrees", "worktree")):
            above, found, name = git_folder.rpartition(f"/{part}/")
            if found and above in self.gits:
                said.update(kind=kind, of=self.gits[above], name=name)
        said["objects"] = asks(here, "rev-parse", "--show-object-format")
        said["filemode"] = asks(here, "config", "core.filemode") == "true"
        said["autocrlf"] = asks(here, "config", "core.autocrlf")
        self.more.append(archives.repository(place, **said))
        if said.get("kind") == "worktree":
            return
        for name in (asks(here, "remote") or "").splitlines():
            url = asks(here, "config", f"remote.{name}.url")
            fetch = (asks(here, "config", "--get-all", f"remote.{name}.fetch") or "").splitlines()
            if not url.startswith(("/", ".", "file:")):
                self.more.append(archives.remote(name, place, url, fetch=fetch))
        for name in git(here, "for-each-ref", "--format=%(refname:short)", "refs/heads").splitlines():
            merge = asks(here, "config", f"branch.{name}.merge")
            if merge:
                self.more.append(archives.follows(name, place, asks(here, "config", f"branch.{name}.remote"), merge))

    def changes(self, place):
        here = f"{self.root}/{place}"
        lines = git(here, "status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames", "--ignore-submodules=all")
        new, changed = set(), set()
        for line in lines.split("\0"):
            if line:
                (new if line.startswith("??") else changed).add(line[3:])
        tracked = set(git(here, "ls-files", "-z").split("\0"))
        for path in self.left_out:
            if path.startswith(place + "/"):
                inside = path[len(place) + 1 :]
                new.discard(inside)
                if inside in tracked:
                    changed.add(inside)
        filtered = {path for path in changed if "unspecified" not in git(here, "check-attr", "filter", "--", path)}
        return {"new": len(new), "changed": len(changed - filtered)}

    def walk(self):
        for above, folders, files in os.walk(self.root):
            for name in [*folders, *files]:
                path = f"{above}/{name}"
                inside = os.path.relpath(path, self.root)
                if inside in self.left_out:
                    if name in folders:
                        folders.remove(name)
                    continue
                there = os.lstat(path)
                before, found, rest = inside.partition("/.git/")
                if inside.endswith("/.git"):
                    if before[: -len("/.git")] in self.without_git and name in folders:
                        folders.remove(name)
                    continue
                if stat.S_ISLNK(there.st_mode):
                    self.links.append(self.archives.link(inside, os.readlink(path)))
                elif stat.S_ISREG(there.st_mode) and (not found or self.comes(inside)):
                    with open(path, "rb") as file:
                        data = file.read()
                    run = bool(there.st_mode & 0o100) and not found
                    self.files.append(self.archives.File(f"workspace/{inside}", data, int(there.st_mtime), run))

    def comes(self, path):
        above = path
        while "/" in above:
            above = above.rpartition("/")[0]
            if above in self.gits:
                return bool(COMES.fullmatch(path[len(above) + 1 :]))
        return False
