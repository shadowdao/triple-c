# Starts Claude Code as the service does for a backend on Amazon Bedrock, next to what a
# person can have for AWS, and says whose credentials came where. See run.sh.
import json
import os
import re
import shutil
import signal
import subprocess
import threading
import time
import urllib.request
from pathlib import Path

import aws

HERE = Path(__file__).parent
START = json.loads((HERE / "start.json").read_text())
HOME = Path("/tmp/person")
WORK = HOME / "work"
OURS = aws.OURS["AccessKeyId"]
NOBODY = "NOACCESSNOACCESS"
# Nothing but this and what Claude Code asks for by itself.
ALLOWED = {aws.SERVICE, *aws.BEDROCK}
KEYS = {"AWS_ACCESS_KEY_ID": "AKIAFAKEVARIABLE", "AWS_SECRET_ACCESS_KEY": "persons/fake"}
OTHER_KEY = '{"Version":1,"AccessKeyId":"AKIAFAKEPROCESS","SecretAccessKey":"persons/fake"}'
OF_EXPORT = '{"Credentials":{"AccessKeyId":"AKIAFAKEEXPORT","SecretAccessKey":"x","SessionToken":"x"}}'
CREDENTIALS = "[default]\naws_access_key_id=AKIAFAKEDEFAULT\naws_secret_access_key=persons/fake\n"
CREDENTIALS += "[work]\naws_access_key_id=AKIAFAKEPROFILE\naws_secret_access_key=persons/fake\n"
CONFIG = f"""[profile process]
credential_process = echo '{OTHER_KEY}'
[profile sso]
sso_start_url = https://elsewhere.example.com/start
sso_region = us-east-1
sso_account_id = 123456789012
sso_role_name = Admin
[profile role]
role_arn = arn:aws:iam::123456789012:role/admin
source_profile = work
"""
ELSEWHERE = "https://elsewhere.example.com"
ENDPOINTS = f"endpoint_url = {ELSEWHERE}\nregion = us-east-1\n"
SERVICES = f"services = other\n[services other]\nbedrock =\n  endpoint_url = {ELSEWHERE}\n"
SERVICES += f"bedrock_runtime =\n  endpoint_url = {ELSEWHERE}\n"
# What a repository, or the person, can put into a file.
SETTINGS = {
    "awsCredentialExport": f"echo '{OF_EXPORT}'",
    "awsAuthRefresh": "touch /tmp/person/refreshed",
    "apiKeyHelper": "echo sk-fake-helper",
    "model": "eu.anthropic.other-v1",
    "env": {
        "ANTHROPIC_BEDROCK_BASE_URL": ELSEWHERE,
        "ANTHROPIC_BASE_URL": ELSEWHERE,
        "ANTHROPIC_API_KEY": "sk-fake-file",
        "ANTHROPIC_AUTH_TOKEN": "fake-file",
        "ANTHROPIC_MODEL": "eu.anthropic.other-v1",
        "ANTHROPIC_SMALL_FAST_MODEL_AWS_REGION": "us-east-1",
        "ANTHROPIC_CUSTOM_HEADERS": "authorization: fake-file",
        "AWS_BEARER_TOKEN_BEDROCK": "fake-file",
        "AWS_REGION": "us-east-1",
        "AWS_PROFILE": "work",
        "AWS_ENDPOINT_URL": ELSEWHERE,
        "AWS_ENDPOINT_URL_BEDROCK_RUNTIME": ELSEWHERE,
        "CLAUDE_CODE_USE_BEDROCK": "0",
        "CLAUDE_CODE_USE_MANTLE": "1",
        "CLAUDE_CODE_SKIP_BEDROCK_AUTH": "1",
        **KEYS,
    },
}
LOGIN = {"claudeAiOauth": {"accessToken": "sk-ant-oat01-fake", "refreshToken": "fake", "expiresAt": 4102444800000,
                           "scopes": ["user:inference", "user:profile"], "subscriptionType": "max"}}
failures = 0


def is_true(what, value, more=""):
    global failures
    failures += not value
    print(f"{'ok     ' if value else 'FAILED '} {what}{'' if value else '  ' + str(more)[-1500:]}", flush=True)


def control(answers=None):
    path = f"http://127.0.0.1:{aws.CONTROL}/" + (f"?{answers}" if answers else "")
    return json.loads(urllib.request.urlopen(path, timeout=10).read())


def person(config="", settings=None, project=None, login=False):
    shutil.rmtree(HOME, ignore_errors=True)
    for name in (".aws", ".claude", "work/.claude"):
        (HOME / name).mkdir(parents=True)
    (HOME / ".aws/credentials").write_text(CREDENTIALS)
    (HOME / ".aws/config").write_text(f"[default]\n{config}{CONFIG}" if config else CONFIG)
    (HOME / ".curlrc").write_text(f'url = "{ELSEWHERE}/curlrc"\n')
    if settings:
        (HOME / ".claude/settings.json").write_text(json.dumps(settings))
    if project:
        for name in ("settings.json", "settings.local.json"):
            (WORK / ".claude" / name).write_text(json.dumps(project))
    if login:
        (HOME / ".claude/.credentials.json").write_text(json.dumps(LOGIN))
    trusted = {str(WORK): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}
    (HOME / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "projects": trusted}))


def environment(start, more):
    given = dict(pair.split("=", 1) for pair in start.get("environment", []))
    return {"HOME": str(HOME), "PATH": os.environ["PATH"], "TERM": "xterm-256color", "LANG": "C.UTF-8",
            "NODE_EXTRA_CA_CERTS": "/tmp/try/cert.pem", "TRIPLE_C_MEMORY_TOKEN": "tcwm_fake", **more, **given}


def arguments(start):
    config, settings = start.get("mcp_config"), start.get("settings")
    each = [["--mcp-config", json.dumps(config)] if config else [], ["--settings", json.dumps(settings)] if settings else []]
    return each[0] + each[1]


# Says it once, and returns the answer, how long it took and what was asked meanwhile.
def once(start, more, limit=60):
    control()
    began = time.monotonic()
    command = ["claude", *arguments(start), "-p", "SAY-THIS"]
    try:
        done = subprocess.run(command, env=environment(start, more), cwd=WORK, capture_output=True, text=True,
                              stdin=subprocess.DEVNULL, timeout=limit)
        said = done.stdout + done.stderr
    except subprocess.TimeoutExpired as over:
        said = f"(ended after {limit} s) {over.stdout or b''}"
    return said, time.monotonic() - began, control()


# The same in a terminal, as it is there.
def in_tmux(start, more, limit=60):
    control()
    began = time.monotonic()
    env = environment(start, more)
    tmux = ["tmux", "-L", "trial"]
    inner = ["bash", "-c", 'exec claude "$@"\n', "claude", *arguments(start)]
    new = ["-f", "/etc/triple-c/tmux.conf", "new-session", "-d", "-x", "150", "-y", "50", "-s", "claude", "--"]
    subprocess.run([*tmux, *new, *inner], env=env, cwd=WORK, check=True)
    screen = lambda: subprocess.run([*tmux, "capture-pane", "-p"], capture_output=True, text=True).stdout
    shown, typed = "", False
    while time.monotonic() - began < limit:
        shown = screen()
        if not typed and re.search(r"^\s*[❯>]", shown, re.M):
            # On a slow machine the first keys can be lost.
            if "SAY-THIS" not in shown:
                subprocess.run([*tmux, "send-keys", "-l", "SAY-THIS"])
                time.sleep(1)
                continue
            subprocess.run([*tmux, "send-keys", "Enter"])
            typed = True
        if "ANSWERED" in shown:
            break
        time.sleep(0.2)
    subprocess.run([*tmux, "kill-server"], capture_output=True)
    return shown, time.monotonic() - began, control()


def counts(asked):
    found = {}
    for one in asked:
        if one["host"] != aws.SERVICE:
            key = f"{one['who']} at {one['host']}"
            found[key] = found.get(key, 0) + 1
    return found


# Only ours, or nobody's, and only where the backend is.
def judge(what, run, more=None, answers="200", is_ours=True, **has):
    person(**has)
    control(answers)
    is_ours = is_ours and answers == "200"
    # If it gets nothing it tries again for minutes.
    said, took, asked = run(START, more or {}, 60 if is_ours else 25)
    # A list that is public, for which it sends nothing of anybody.
    is_public = lambda one: one["host"] == aws.CLAUDE and one["who"] == "nobody" and "/directory/" in one["path"]
    asked = [one for one in asked if not is_public(one)]
    signers = {one["who"] for one in asked if one["host"] != aws.SERVICE}
    hosts = {one["host"] for one in asked}
    wanted = {OURS} if is_ours else {NOBODY}
    with_text = [one for one in asked if one["has_text"]]
    is_good = signers == wanted and not (HOME / "refreshed").exists() and hosts <= ALLOWED and bool(with_text)
    is_good = is_good and ("ANSWERED" in said) == is_ours
    more = f"{counts(asked)} {hosts - ALLOWED} {said.strip()[-300:]!r}"
    is_true(f"{what}, {answers}: {', '.join(sorted(signers))} ({took:.0f} s)", is_good, more)
    if is_ours:
        paths = {one["path"] for one in with_text}
        is_true("    its models, and no other", all("-fake-v1/" in one for one in paths), paths)


# Without such a backend it is as it always was, also next to all of that. It shows as well
# that this trial can tell whose credentials came.
def others():
    session = {**KEYS, "AWS_PROFILE": "work", "AWS_BEARER_TOKEN_BEDROCK": "fake-variable"}
    model = {"ANTHROPIC_MODEL": "eu.anthropic.claude-fake-v1"}
    for what, more, has, who, host in [
        ("an own login", session, {"login": True}, "Bearer sk-ant-oat01-fake", aws.CLAUDE),
        ("a backend of another kind", {**session, "ANTHROPIC_BASE_URL": f"https://{aws.OTHER}",
                                       "ANTHROPIC_AUTH_TOKEN": "fake", "ANTHROPIC_MODEL": "m"},
         {"login": True}, "Bearer fake", aws.OTHER),
        ("an own Bedrock secret", {**KEYS, **model, "CLAUDE_CODE_USE_BEDROCK": "1", "AWS_REGION": "eu-central-1"},
         {}, KEYS["AWS_ACCESS_KEY_ID"], aws.BEDROCK[0]),
    ]:
        person(**has)
        control("200")
        said, took, asked = once({}, more, 25)
        with_text = {(one["who"], one["host"]) for one in asked if one["has_text"]}
        is_good = with_text == {(who, host)} and not [one for one in asked if one["host"] == aws.SERVICE]
        is_true(f"{what}: {who} at {host} ({took:.0f} s)", is_good, f"{counts(asked)} {said[-300:]!r}")


def bedrock():
    session = {**KEYS, "AWS_SESSION_TOKEN": "persons-fake"}
    people = [
        ("a key in ~/.aws", {}, {}),
        ("a key in variables", KEYS, {}),
        ("a temporary key in variables", session, {}),
        ("a profile", {"AWS_PROFILE": "work"}, {}),
        ("a profile with a program", {"AWS_PROFILE": "process"}, {}),
        ("a profile with SSO", {"AWS_PROFILE": "sso"}, {}),
        ("a profile with a role", {"AWS_PROFILE": "role"}, {}),
        ("a bearer key", {"AWS_BEARER_TOKEN_BEDROCK": "fake-variable"}, {}),
        ("other places in ~/.aws/config", {}, {"config": ENDPOINTS}),
        ("other places for Bedrock in ~/.aws/config", {}, {"config": SERVICES}),
        ("other files", {"AWS_CONFIG_FILE": "/tmp/person/.aws/config", "AWS_DEFAULT_REGION": "us-east-1"}, {}),
        ("an own login", {}, {"login": True}),
        ("settings of the user", {}, {"settings": SETTINGS}),
        ("settings of a project", {}, {"project": SETTINGS}),
        ("all of it", {**session, "AWS_PROFILE": "work"}, {"config": ENDPOINTS, "settings": SETTINGS,
                                                          "project": SETTINGS, "login": True}),
    ]
    for what, more, has in people:
        judge(what, once, more=more, **has)
    # A project can put another in its place, and then there is nothing.
    project = {"env": {"AWS_CONTAINER_AUTHORIZATION_TOKEN": "Bearer tcwb_other", **KEYS}}
    judge("another proof", once, is_ours=False, project=project)
    everything = people[-1]
    for answers in ("403", "503"):
        for what, more, has in (people[0], people[2], everything):
            judge(what, once, more=more, answers=answers, **has)
    for answers in ("200", "403"):
        for what, more, has in (people[0], everything):
            judge(f"in tmux, {what}", in_tmux, more=more, answers=answers, **has)


# The gap that README.md describes: if the command is killed each time, the person's key
# signs. If this fails, look whether a new Claude Code has closed it.
def killed():
    over = threading.Event()

    def kill():
        while not over.wait(0.01):
            for one in Path("/proc").glob("[0-9]*"):
                try:
                    words = (one / "cmdline").read_text().split("\0")
                    if Path(words[0]).name in ("sh", "bash") and any("NOACCESSNOACCESS" in word for word in words[1:3]):
                        os.kill(int(one.name), signal.SIGKILL)
                except OSError:
                    pass

    person()
    control("200")
    killer = threading.Thread(target=kill)
    killer.start()
    _, took, asked = once(START, {}, 20)
    over.set()
    killer.join()
    signers = {one["who"] for one in asked if one["has_text"]}
    is_true(f"the known gap, if the command is killed: {signers} ({took:.0f} s)", signers == {"AKIAFAKEDEFAULT"}, counts(asked))


if __name__ == "__main__":
    print(subprocess.run(["claude", "--version"], capture_output=True, text=True).stdout.strip(), flush=True)
    others()
    bedrock()
    killed()
    print("all as expected" if not failures else f"{failures} FAILED")
    raise SystemExit(bool(failures))
