# Uses the shared memory from two systems, and says what comes of it. See service.sh.
import hashlib
import json
import re
import secrets
import subprocess
import sys
import time
import uuid

name = sys.argv[1]
failures = 0


def docker(*command, given=None, check=True):
    done = subprocess.run(["docker", *command], input=given, capture_output=True, text=True, timeout=300)
    if check and done.returncode:
        raise RuntimeError(f"{command[:3]}: {done.stdout[-2000:]} {done.stderr[-2000:]}")
    return done.stdout


def sql(query):
    return docker("exec", "-i", f"{name}-db", "psql", "-U", "tcw", "-qAtX", "-v", "ON_ERROR_STOP=1", given=query).strip()


def token():
    return secrets.token_urlsafe(32)


def hashed(text):
    return f"decode('{hashlib.sha256(text.encode()).hexdigest()}', 'hex')"


def is_true(what, value, more=""):
    global failures
    failures += not value
    print(f"{'ok     ' if value else 'FAILED '} {what}{'' if value else '  ' + str(more)[-1500:]}", flush=True)


def wait(what, most=60):
    end = time.monotonic() + most
    while time.monotonic() < end:
        if found := what():
            return found
        time.sleep(0.3)
    raise RuntimeError("it never was")


class System:
    def __init__(self, which, user, session):
        self.box, self.id = f"{name}-{which}", str(uuid.uuid4())
        enrol, agent = token(), token()
        sql(f"INSERT INTO systems (id, owner_id, name) VALUES ('{self.id}', '{user}', '{which}');"
            f"INSERT INTO enrolments (token_hash, system_id, expires_at) VALUES ({hashed(enrol)}, '{self.id}', now() + interval '30 minutes')")
        config = json.dumps({"url": "ws://127.0.0.1:8080/connect", "agent": "127.0.0.1:47900"})
        trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
        projects = {folder: trusted for folder in ("/workspace", "/home/claude", "/tmp")}
        state = {"hasCompletedOnboarding": True, "theme": "dark", "projects": projects}
        for path, text in (("session", session), ("state/config.json", config), ("state/agent-token", agent), ("run/token", enrol)):
            self.write(f"/tmp/try/{path}", text)
        self.write("/home/claude/.claude.json", json.dumps(state))
        self.start("python3 /tmp/try/box.py serve", '["service"]')
        # As in the image: as root, with a token of root's and the image's environment.
        docker("exec", "-i", "-u", "root", self.box, "sh", "-c", "umask 077 && cat > /root/agent-token", given=agent)
        docker("exec", "-d", "-u", "root", "-w", "/workspace", "-e", "TRIPLEC_AGENT_TOKEN_FILE=/root/agent-token", self.box,
               "/tmp/try/agent")
        self.start("/tmp/try/connector --state-dir /tmp/try/state --run-dir /tmp/try/run")

    def write(self, path, text):
        docker("exec", "-i", self.box, "sh", "-c", 'mkdir -p "$(dirname "$1")" && umask 077 && cat > "$1"', "sh", path, given=text)

    def start(self, command, given=""):
        login = f"printf %s '{given}' | {command} > /tmp/try/$$.log 2>&1"
        docker("exec", "-d", self.box, "bash", "-lc", login)

    def does(self, what, *given):
        said = docker("exec", "-i", self.box, "bash", "-lc", 'exec python3 /tmp/try/box.py "$1"', "box", what, given=json.dumps(given))
        return json.loads(said)

    def ask(self, method, path, body=None):
        return self.does("ask", method, path, body)

    def open(self):
        opened = self.does("open", self.id)
        if "times" not in opened or opened["times"]["start"] is None:
            raise RuntimeError(f"it did not start: {opened}")
        return opened


def tool(name, **given):
    return f"DO:mcp:{name}:{json.dumps(given, separators=(',', ':'))}"


def main():
    wait(lambda: docker("exec", f"{name}-db", "pg_isready", "-h", "127.0.0.1", "-U", "tcw", check=False).count("accepting"))
    docker("start", f"{name}-service")
    log = lambda: subprocess.run(["docker", "logs", f"{name}-service"], capture_output=True, text=True)
    lines = lambda: log().stdout + log().stderr
    wait(lambda: "listening on" in lines())
    user, session = str(uuid.uuid4()), token()
    sql(f"INSERT INTO users (id, issuer, subject, email) VALUES ('{user}', 'https://id.example.com', 'ann', 'ann@example.com');"
        f"INSERT INTO sessions (token_hash, user_id) VALUES ({hashed(session)}, '{user}')")
    one, two = (System(which, user, session) for which in ("one", "two"))
    for system in (one, two):
        wait(lambda: system.ask("GET", f"/api/systems/{system.id}")[1]["connected"])
    for variable, value in (("ANTHROPIC_BASE_URL", "http://127.0.0.1:9999"), ("ANTHROPIC_AUTH_TOKEN", "fake")):
        new = {"scope": "user", "name": variable, "value": {"env": {"variable": variable, "value": value}}, "on_all_systems": True}
        code, reply = one.ask("POST", "/api/secrets", new)
        assert code == 201, reply
    print(docker("exec", one.box, "bash", "-lc", "claude --version").strip())

    # In "auto" Claude Code would ask its API whether a change is safe, and nobody plays that.
    def set_memory(value):
        _, now = one.ask("GET", "/api/me/settings")
        code, reply = one.ask("PUT", "/api/me/settings", {"settings": {**now["settings"], "permission_mode": "default", "shared_memory": value}, "version": now["version"]})
        assert code == 204, reply

    kept = lambda: int(sql("SELECT count(*) FROM terminal_credentials"))
    # The first start of all makes files that the others find.
    set_memory("off")
    first = one.open()
    one.does("say", first["id"], "hello")
    print("How long the service, the start of claude and the first question take, in ms:")
    slowest = {}
    for value in ("off", "write"):
        set_memory(value)
        for _ in range(3):
            opened = one.open()
            said = one.does("say", opened["id"], "hello")
            times = {**opened["times"], "question": said.get("ms")}
            print(f"        {value:6} {times}  {opened['memory_problem'] or ''}")
            slowest[value] = max(slowest.get(value, 0), times["start"] + (times["question"] or 10**6))
            one.ask("DELETE", f"/api/systems/{one.id}/terminals/{opened['id']}")
    is_true("the memory does not slow the start", slowest["write"] < slowest["off"] + 1000, slowest)
    is_true("ending a terminal ends its credential", kept() == 0, kept())

    a, b = one.open()["id"], two.open()["id"]
    is_true("each has a credential", kept() == 2)
    held = one.does("credential", a)
    where = {name: value for name, value in held.items() if name != "credential"}
    is_true("it is in the environment and nowhere else on the system", where == {"in_arguments": 0, "in_files": [], "tmux": 0}, where)
    is_true("the instructions reach the model", "Shared memory: notes" in one.does("say", a, "hello")["sent"])
    said = one.does("say", a, tool("write_note", title="Build", text="two-steps"))
    is_true("writing is asked for", said["asks"], said)
    said = one.does("yes", a)
    is_true("and done after a yes", said["told"] and not said["told"][1], said)
    note = sql("SELECT id FROM notes")
    is_true("there is one note", re.fullmatch("[0-9a-f-]{36}", note), note)
    said = two.does("say", b, tool("search_notes", words="build"))
    is_true("the other system finds it unasked", said["told"] and note in said["told"][0], said)
    said = two.does("say", b, tool("read_note", id=note))
    is_true("and reads it", said["told"] and "two-steps" in said["told"][0], said)

    set_memory("read")
    said = one.does("say", a, tool("search_notes", words="build"))
    is_true("reading only: it still finds", note in said["told"][0], said)
    one.does("say", a, tool("write_note", title="Other", text="x"))
    said = one.does("yes", a)
    is_true("and does not write", said["told"][1] and "reading only" in said["told"][0], said)
    print("        told:", said["told"][0])
    set_memory("off")
    said = one.does("say", a, tool("search_notes", words="build"))
    is_true("off: nothing is read, and the model is told why", said["told"][1] and "switched off in the settings" in said["told"][0] and note not in said["told"][0], said)
    print("        told:", said["told"][0])
    is_true("and claude goes on", one.does("say", a, "hello").get("ms") is not None)
    without = one.open()
    is_true("one that opens now has none, without a word", without["memory_problem"] is None and one.does("credential", without["id"])["credential"] is None)
    set_memory(None)
    said = one.does("say", a, tool("search_notes", words="build"))
    is_true("on again: the open terminal reads again", said["told"] and note in said["told"][0], said)

    docker("stop", "-t", "30", f"{name}-service")
    said = one.does("say", a, tool("search_notes", words="build"))
    is_true("without the service it is said that it did not work", said["told"][1], said)
    print(f"        told after {said['took']} ms:", said["told"][0])
    is_true("and claude goes on", one.does("say", a, "hello").get("ms") is not None)
    docker("start", f"{name}-service")
    for system in (one, two):
        wait(lambda: system.ask("GET", f"/api/systems/{system.id}")[1]["connected"])
    said = one.does("say", a, tool("search_notes", words="build"))
    is_true("once it is back the terminal reads again", said["told"] and note in said["told"][0], said)
    # The service has looked at the systems by then, and keeps what is there.
    time.sleep(35)
    is_true("and keeps its credential", kept() == 2, kept())

    sql(f"DELETE FROM terminal_credentials WHERE terminal = '{a}'")
    said = one.does("say", a, tool("search_notes", words="build"))
    is_true("a credential that is withdrawn is of no use", said["told"][1] and note not in said["told"][0], said)
    print("        told:", said["told"][0])
    is_true("and claude goes on", one.does("say", a, "hello").get("ms") is not None)

    # A terminal that ends by itself: its Claude is told to go.
    of_two = two.does("credential", b)["credential"]
    is_true("the one of the other still counts", two.does("call", of_two)["code"] == 200)
    docker("exec", two.box, "bash", "-lc", f"tmux -L triple-c-{b} send-keys -l /exit; sleep 1; tmux -L triple-c-{b} send-keys Enter")
    sql(f"UPDATE terminal_credentials SET made_at = made_at - interval '2 minutes' WHERE terminal = '{b}'")
    began = time.monotonic()
    wait(lambda: two.does("call", of_two)["code"] == 401)
    print(f"ok      one that ended by itself loses its credential, after {time.monotonic() - began:.0f} s")

    docker("exec", "-u", "root", one.box, "sh", "-c", "mkdir -p /etc/claude-code && echo '{\"mcpServers\":{}}' > /etc/claude-code/managed-mcp.json")
    opened = one.open()
    is_true("with managed-mcp.json it starts and says that it is without", "managed-mcp.json" in (opened["memory_problem"] or ""), opened)
    is_true("and answers", one.does("say", opened["id"], "hello").get("ms") is not None)

    text = lines()
    known = [held["credential"], of_two]
    is_true("no credential is in the log, which has everything else", len(text) > 10_000 and not any(one in text for one in known))
    is_true("nor the note", "two-steps" not in text)
    rows = sql("SELECT string_agg(a::text, ' ') FROM activity a")
    is_true("nor is it in the activity", not any(one in rows for one in known) and "two-steps" not in rows)
    errors = re.findall(r"^.*(?:ERROR|panicked).*$", text, re.M)
    is_true("no error is in the log", not errors, errors[:5])
    sys.exit(failures > 0)


main()
