"""One run of the updater, as a process of its own, so it can be cut off.

  one_run.py DIRECTORY [first]

DIRECTORY/run.json says what is different from a real server: the tests' Docker may run on
another machine, which cannot mount a directory of this one, so `go` lies on a volume."""

import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kit

directory = Path(sys.argv.pop(1))
said = json.loads((directory / "run.json").read_text())
updater = kit.load(directory)
for name, value in said["set"].items():
    assert hasattr(updater, name)
    setattr(updater, name, value)
# There is no registry, so the images have no digests. test_updater.py checks that part.
updater.DIGEST = r":[0-9.]+"
updater.GO_VOLUME = "{type: volume, source: go, target: /run/triple-c-web-go, read_only: true}"
updater.PAUSE = 0.2
updater.ENVIRONMENT["HOME"] = str(directory)
updater.ENVIRONMENT["PATH"] = f"{directory}/bin:{updater.ENVIRONMENT['PATH']}"
updater.somebody_installs = lambda: False

CHANGES = (" stop ", " up ", " run ", " rm ", " pull ", " rmi ", "dropdb", "createdb", "pg_dump")
events = []
save, tell = updater.save, updater.tell


def happens(what):
    """Ends before the change number `cut`, as if the power had gone."""
    if len(events) == said["cut"]:
        os._exit(9)
    events.append(what)
    (directory / "events").write_text("\n".join(events))


def saves(path, text, mode=0o600):
    if path == updater.GO + "/go":
        happens(f"open {text!r} at {updater.load().get('step')}")
    else:
        happens(f"save {os.path.basename(path)} {json.loads(text).get('step') if path.endswith('.json') else ''}")
    save(path, text, mode)
    if path == updater.GO + "/go":
        script = "cat > /go/new && mv /go/new /go/go"
        subprocess.run(["docker", "exec", "-i", said["db"], "sh", "-c", script], input=text.encode(), check=True)


def tells(command, *more, **others):
    text = " ".join(command)
    if any(part in text for part in CHANGES):
        happens(text[-60:])
    return tell(command, *more, **others)


updater.save, updater.tell = saves, tells
sys.exit(updater.main())
