#!/usr/bin/python3 -I
"""Makes bundles as in docs/superpowers/specs/2026-12-28-web-move-format.md, good ones and
such as an attacker would send. Everything in them is made up.

  python3 web/moves/tests/archives.py       writes the samples in web/moves/samples anew
"""

import gzip
import hashlib
import json
import sys
from pathlib import Path

SAMPLES = Path(__file__).resolve().parent.parent / "samples"
MOVE = "00000000-0000-4000-8000-000000000001"
FIRST, SECOND, SCRIPTED = (f"{n}{n}{n}{n}{n}{n}{n}{n}-1111-4111-8111-111111111111" for n in (1, 2, 3))
FOLDER = "projects/-workspace"
# 2026-12-01, and long before.
TIME, OLD = 1796083200, 1764547200


class File:
    def __init__(self, path, data=b"", time=TIME, run=False, **other):
        self.path, self.data, self.time, self.run = path, data, time, run
        # What the list says instead of the truth, or besides.
        self.other = other

    def line(self):
        said = {
            "path": self.path, "size": len(self.data), "time": self.time, "run": self.run,
            "sha256": hashlib.sha256(self.data).hexdigest(),
        }  # fmt: skip
        return {**said, **self.other}


def lines(*values):
    return "".join(json.dumps(value) + "\n" for value in values).encode()


def listing(files, move=MOVE, bundle=1, **other):
    head = {
        "format": 1, "move": move, "bundle": bundle, "files": len(files),
        "bytes": sum(len(file.data) for file in files), **other,
    }  # fmt: skip
    return lines(head, *(file.line() for file in files))


def member(name, data=b"", kind=b"0", size=None, link=b"", magic=b"ustar\x0000", mode=b"0000600\0", checksum=None,
           prefix=b"", padding=b"\0"):  # fmt: skip
    if size is None:
        size = b"%011o\0" % len(data)
    parts = [
        name.encode().ljust(100, b"\0"), mode, b"0001750\0", b"0001750\0", size, b"%011o\0" % TIME, b" " * 8, kind,
        link.ljust(100, b"\0"), magic, b"claude".ljust(32, b"\0"), b"claude".ljust(32, b"\0"),
        b"0000000\0", b"0000000\0", prefix.ljust(155, b"\0"), bytes(12),
    ]  # fmt: skip
    if checksum is None:
        checksum = sum(b"".join(parts))
    parts[6] = b"%06o\0 " % checksum
    head = b"".join(parts)
    assert len(head) == 512
    return head + data + padding * (-len(data) % 512)


def tar(files, said=None, members=None, end=bytes(1024), **other):
    if said is None:
        said = listing(files, **other)
    if members is None:
        members = [member(str(n), file.data) for n, file in enumerate(files)]
    return member("list", said) + b"".join(members) + end


def bundle(files, **other):
    return gzip.compress(tar(files, **other), mtime=0)


def talk(identifier, *texts, cwd="/workspace", entry="cli", title=None):
    """A conversation in few words."""
    said = [
        {
            "type": "user", "uuid": f"{n:08d}-0000-4000-8000-000000000000", "sessionId": identifier, "cwd": cwd,
            "entrypoint": entry, "timestamp": f"2026-12-01T10:00:{n:02d}.000Z",
            "message": {"role": "user", "content": text},
        }
        for n, text in enumerate(texts)
    ]  # fmt: skip
    if title:
        said.append({"type": "ai-title", "aiTitle": title, "sessionId": identifier})
    return lines(*said)


def first_bundle():
    extras = f"{FOLDER}/{FIRST}"
    return [
        File(f"{extras}/subagents/agent-a1b2c3.jsonl", talk(FIRST, "Look for it.")),
        File(f"{extras}/subagents/agent-a1b2c3.meta.json", b'{"agentType":"Explore"}'),
        File(f"{extras}/tool-results/toolu_01.txt", b"a long output\n" * 50),
        File(f"{extras}/custom-title.json", b'{"title":"Fruit"}'),
        File(f"{FOLDER}/{FIRST}.jsonl", talk(FIRST, "Which fruit?", "Thanks.", title="A talk about fruit")),
    ]


def second_bundle():
    return [
        File(f"{FOLDER}/{SECOND}.jsonl", talk(SECOND, "An old talk", cwd="/workspace/app"), OLD),
        File(f"{FOLDER}/{SCRIPTED}.jsonl", talk(SCRIPTED, "Every night", entry="sdk-cli")),
        File(f"{FOLDER}/memory/MEMORY.md", b"- [Fruit](fruit.md): what they like\n"),
        File(f"{FOLDER}/memory/fruit.md", b"Papaya.\n"),
        File("plans/quiet-river.md", b"# Plan\n", OLD),
        File("skills/peel/SKILL.md", b"---\nname: peel\ndescription: Peels fruit\n---\n"),
        File("skills/peel/scripts/peel.sh", b"#!/bin/sh\necho peeled\n", run=True),
        File("agents/gardener.md", b"---\nname: gardener\n---\n"),
        File("commands/garden/water.md", b"Water the plants.\n"),
        File("CLAUDE.md", b"Be kind to plants.\n"),
    ]


NOTE = f"{FOLDER}/memory/note.md"
SHORT = [File(NOTE, b"a note\n")]


def nested(depth):
    return b"[" * depth + b"]" * depth + b"\n"


def bad_names():
    """What no path in a list may be."""
    conversation = f"{FOLDER}/{FIRST}"
    return {
        "leads-out": "../../.ssh/authorized_keys",
        "leads-out-in-the-middle": f"{FOLDER}/memory/../../../../.bashrc",
        "leads-out-of-a-skill": "skills/peel/../../settings.json",
        "absolute": "/home/claude/.bashrc",
        "empty": "",
        "empty-part": "skills//peel.md",
        "dot-part": "skills/./peel.md",
        "ends-with-slash": "skills/peel/",
        "backslash": "skills/peel/a\\b.md",
        "nul": f"{FOLDER}/memory/a\0.md",
        "new-line": f"{FOLDER}/memory/a\n.md",
        "new-line-at-the-end": f"{conversation}.jsonl\n",
        "escape": f"{FOLDER}/memory/a\x1b]0;x\x07.md",
        "turns-round": f"{FOLDER}/memory/a\u202edm.md",
        "half-a-character": f"{FOLDER}/memory/a\ud800.md",
        "space-at-the-end": "skills/peel /SKILL.md",
        "like-an-option": "skills/-rf/SKILL.md",
        "part-too-long": f"skills/{'a' * 201}/SKILL.md",
        "part-too-long-in-bytes": f"skills/{'é' * 101}/SKILL.md",
        "too-deep": "skills" + "/a" * 9,
        "too-long": "skills" + ("/" + "a" * 180) * 7,
        "folder-too-long": f"projects/{'a' * 209}/{FIRST}.jsonl",
        "folder-with-dot": f"projects/a.b/{FIRST}.jsonl",
        "conversation-without-uuid": f"{FOLDER}/one.jsonl",
        "conversation-with-more": f"{FOLDER}/{FIRST}more.jsonl",
        "conversation-in-capitals": f"{FOLDER}/{FIRST.replace('1', 'A')}.jsonl",
        "other-file-of-a-conversation": f"{conversation}/precompact.json",
        "model-calls": f"{conversation}/subagents/model-calls/calls.jsonl",
        "hidden-result": f"{conversation}/tool-results/.hidden",
        "note-in-a-folder": f"{FOLDER}/memory/more/a.md",
        "note-of-another-kind": f"{FOLDER}/memory/a.sh",
        "git-hook": "skills/peel/.git/hooks/pre-commit",
        "a-hidden-file": "skills/peel/.env",
        "a-hidden-example-as-a-folder": "skills/peel/.env.example/a.md",
        "a-hidden-example-as-a-skill": "skills/.env.example/a.md",
        "a-hidden-example-of-an-agent": "agents/.env.example",
        "a-file-as-skill": "skills/peel.md",
        "agent-of-another-kind": "agents/a.sh",
        "plan-in-a-folder": "plans/a/b.md",
        "settings": "settings.json",
        "local-settings": "settings.local.json",
        "sign-in": ".credentials.json",
        "keys-of-the-scheduler": "scheduler/.env",
        "plugins": "plugins/config.json",
        "file-history": f"file-history/{FIRST}/a",
        "history": "history.jsonl",
        "ours": f".triple-c-moves/{MOVE}/state.json",
    }


def hostile():
    """Bundles that are refused, each for one reason."""
    data = SHORT[0].data
    good = SHORT[0].line()
    head = json.loads(listing(SHORT).split(b"\n")[0])
    found = {f"name-{name}": bundle([File(path, b"x")]) for name, path in bad_names().items()}

    kinds = {
        "hard-link": b"1", "link": b"2", "device": b"3", "disk": b"4", "folder": b"5", "pipe": b"6", "pax": b"x",
        "pax-for-all": b"g", "long-name": b"L", "long-link": b"K", "sparse": b"S", "old": b"\0",
    }  # fmt: skip
    for name, kind in kinds.items():
        found[f"member-{name}"] = bundle(SHORT, members=[member("0", data, kind=kind)])
    members = {
        "name": member("../../x", data),
        "name-with-more": member("0/../../x", data),
        "prefix": member("0", data, prefix=b"/etc"),
        "link-name": member("0", data, link=b"/etc/passwd"),
        "gnu": member("0", data, magic=b"ustar  \0"),
        "checksum": member("0", data, checksum=1),
        "longer": member("0", data + b"!"),
        "shorter": member("0", data[1:]),
        "says-less": member("0", data, size=b"%011o\0" % (len(data) - 1)),
        "size-in-binary": member("0", data, size=b"\x80" + bytes(10) + bytes([len(data)])),
        "size-below-zero": member("0", data, size=b"-0000000001\0"),
        "size-with-spaces": member("0", data, size=b"%11o\0" % len(data)),
        "padding": member("0", data, padding=b"!"),
        "missing": b"",
        "twice": member("0", data) * 2,
        "other-content": member("0", b"A NOTE\n"),
        # Ten million times what was announced, in few bytes.
        "bomb": member("0", bytes(64 << 20)),
        "bomb-that-says-little": member("0", bytes(64 << 20), size=b"%011o\0" % len(data)),
    }
    for name, said in members.items():
        found[f"member-{name}"] = bundle(SHORT, members=[said])

    lists = {
        "not-json": b"hello\n",
        "empty": b"",
        "without-end": listing(SHORT)[:-1],
        "without-files": lines(head),
        "one-more": lines(head, good, {**good, "path": f"{FOLDER}/memory/b.md"}),
        "same-key-twice": lines(head) + json.dumps(good).replace("{", '{"path": "settings.json", ').encode() + b"\n",
        "unknown-key": lines(head, {**good, "owner": 0}),
        "missing-key": lines(head, {key: good[key] for key in good if key != "run"}),
        "link": lines(head, {**good, "link": "/etc/passwd"}),
        "size-is-true": lines(head, {**good, "size": True}),
        "size-with-point": lines(head, {**good, "size": 7.0}),
        "size-below-zero": lines(head, {**good, "size": -1}),
        "size-without-end": lines(head) + json.dumps(good).replace(": 7", ": " + "9" * 3000).encode() + b"\n",
        "size-of-nothing": lines(head) + json.dumps(good).replace(": 7", ": NaN").encode() + b"\n",
        "time-below-zero": lines(head, {**good, "time": -1}),
        "time-far-away": lines(head, {**good, "time": 1 << 60}),
        "sum-in-capitals": lines(head, {**good, "sha256": good["sha256"].upper()}),
        "path-is-a-list": lines(head, {**good, "path": [NOTE]}),
        "runs-outside-of-a-skill": lines(head, {**good, "run": True}),
        "deep": lines(head) + nested(2000),
        "long-line": lines(head) + json.dumps(good).encode() + b" " * 9000 + b"\n",
        "more-behind-its-last-line": listing(SHORT) + b"more",
        "not-utf-8": lines(head) + b'{"path": "\xff"}\n',
        "is-a-list": b"[]\n",
        "of-another-move": listing(SHORT, move=MOVE[:-1] + "2"),
        "of-another-bundle": listing(SHORT, bundle=2),
        "other-format": listing(SHORT, format=2),
        "other-number-of-bytes": listing(SHORT, bytes=8),
        "too-many-files": lines({**head, "files": 1 << 40}, good),
    }
    for name, said in lists.items():
        found[f"list-{name}"] = bundle(SHORT, said=said)
    found["list-is-huge"] = gzip.compress(member("list", size=b"77777777777\0"), mtime=0)
    found["list-is-a-link"] = gzip.compress(member("list", listing(SHORT), kind=b"2"), mtime=0)

    found["list-twice-the-same"] = bundle(SHORT * 2)
    whole = bundle(SHORT)
    found["more-after-the-end"] = bundle(SHORT, end=bytes(1024) + member("1", b"more"))
    found["without-an-end"] = bundle(SHORT, end=b"")
    found["zeros-without-end"] = bundle(SHORT, end=bytes(64 << 20))
    found["second-archive"] = whole + whole
    found["rubbish-after-the-end"] = whole + b"more"
    found["cut-off"] = whole[: len(whole) // 2]
    found["without-its-sum"] = whole[:-8]
    found["not-packed"] = tar(SHORT)
    found["nothing"] = gzip.compress(b"", mtime=0)
    return found


def samples():
    """The files in web/moves/samples. The unpacked content of each counts, since zlib may
    pack it another way tomorrow."""
    found = {"good-1.tar.gz": bundle(first_bundle()), "good-2.tar.gz": bundle(second_bundle(), bundle=2)}
    found.update((f"hostile/{name}.tar.gz", data) for name, data in hostile().items())
    return found


if __name__ == "__main__":
    (SAMPLES / "hostile").mkdir(parents=True, exist_ok=True)
    for sample, content in samples().items():
        (SAMPLES / sample).write_bytes(content)
    print(len(samples()), "samples", file=sys.stderr)
