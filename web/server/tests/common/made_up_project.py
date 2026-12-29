"""Makes a project up, in the ~/.claude of whoever runs this. For the test of a copy into a real VM.

  made_up_project.py MEGABYTES

The conversation to go on with is as Claude Code writes it. The others only look like it, as do
the subagents. The same each time, but for what cannot be packed.
"""

import base64
import json
import os
import random
import sys
import uuid

WHOLE = int(sys.argv[1]) << 20
CLAUDE = os.path.expanduser("~/.claude")
HERE = "projects/-workspace"
# Of a folder that no new system has.
ELSEWHERE = "projects/-workspace-beans-and-peas"
CALLED = "0000beef-1111-4111-8111-111111111111"
random.seed(7)
BEGAN = 1796119200  # 2026-12-01
WRITTEN = []
WORDS = ["".join(random.choices("aeioubcdfglmnprst", k=random.randint(2, 11))) for _ in range(4000)]


def write(path, *data):
    path = os.path.join(CLAUDE, path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as out:
        for piece in data:
            out.write(piece if isinstance(piece, bytes) else piece.encode())
    # A minute after the one before it, so that it is known which are the newest.
    WRITTEN.append(path)
    at = BEGAN + 60 * len(WRITTEN)
    os.utime(path, (at, at))


def line(**what):
    # Without spaces, as Claude Code writes: in another folder it looks for the plain text.
    return json.dumps(what, separators=(",", ":")) + "\n"


def said():
    """A quarter of the lines can hardly be packed, such as pictures."""
    if random.random() < 0.25:
        text = base64.b64encode(os.urandom(random.randint(300, 4000))).decode()
    else:
        text = " ".join(random.choices(WORDS, k=random.randint(20, 600)))
    number = str(uuid.UUID(int=random.getrandbits(128)))
    return line(type="assistant", uuid=number, timestamp="2026-12-01T10:00:05.000Z", message={"content": text}).encode()


LINES = [said() for _ in range(12_000)]


def filled(size):
    """At least so many bytes, in whole lines."""
    while size > 0:
        at = random.randrange(len(LINES))
        some = b"".join(LINES[at : at + max(1, min(400, size // 2000))])
        size -= len(some)
        yield some


def conversation(folder, name, size, question, **more):
    where = "/workspace" if folder == HERE else "/workspace/beans and peas"
    first = line(type="user", cwd=where, entrypoint="cli", timestamp="2026-12-01T10:00:00.000Z", message={"content": question}, **more)
    write(f"{folder}/{name}.jsonl", first, *filled(size))


def to_go_on_with():
    each = {"sessionId": CALLED, "cwd": "/workspace/beans and peas", "version": "2.0.0", "gitBranch": "", "isSidechain": False, "userType": "external", "entrypoint": "cli"}
    ids = [f"00000000-0000-4000-8000-00000000000{n}" for n in (1, 2)]
    question = {"role": "user", "content": "How do beans grow?"}
    answer = {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-made-up", "stop_reason": "end_turn",
        "content": [{"type": "text", "text": "Towards the sun."}], "usage": {"input_tokens": 1, "output_tokens": 1},
    }
    write(
        f"{ELSEWHERE}/{CALLED}.jsonl",
        line(**each, parentUuid=None, type="user", uuid=ids[0], timestamp="2026-12-02T10:00:00.000Z", message=question),
        line(**each, parentUuid=ids[0], type="assistant", uuid=ids[1], timestamp="2026-12-02T10:00:05.000Z", message=answer),
    )


large = min(WHOLE // 6, 100 << 20)
left = WHOLE - large
conversation(HERE, f"{9999:08x}-1111-4111-8111-111111111111", large, "Which one is large?")
for number in range(1, 241):
    folder = ELSEWHERE if number % 4 == 0 else HERE
    name = f"{number:08x}-1111-4111-8111-111111111111"
    # Few are large, as with real ones.
    size = int(left * 0.5 / 240 * random.choice([0.1, 0.3, 0.6, 1, 3]))
    more = {"slug": "green-beans"} if number == 1 else {}
    conversation(folder, name, size, f"Question {number}: {random.choice(WORDS)}?", **more)
    if number <= 60:
        for agent in range(4):
            path = f"{folder}/{name}/subagents/agent-a{number:03x}{agent}"
            write(f"{path}.jsonl", *filled(int(left * 0.17 / 240)))
            write(f"{path}.meta.json", '{"agentType":"gardener"}')
    if number <= 100:
        for output in range(3):
            write(f"{folder}/{name}/tool-results/toolu_{number:03}{output}.txt", *filled(int(left * 0.17 / 300)))
to_go_on_with()
for folder in (HERE, ELSEWHERE):
    write(f"{folder}/memory/MEMORY.md", "- [Beans](beans.md)\n")
    write(f"{folder}/memory/beans.md", "Beans like the sun.\n")
write("plans/green-beans.md", "# Green beans\n\nWater them.\n")
write("skills/peel/SKILL.md", "---\nname: peel\ndescription: Peels vegetables\n---\nPeel them.\n")
write("skills/peel/scripts/peel.sh", "#!/bin/sh\necho peeled\n")
os.chmod(os.path.join(CLAUDE, "skills/peel/scripts/peel.sh"), 0o755)
write("agents/gardener.md", "---\nname: gardener\ndescription: Digs\n---\nDig.\n")
write("commands/garden/water.md", "Water the beans.\n")
