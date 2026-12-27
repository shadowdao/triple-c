# Runs in the VM, as `python3 -I -c`: keeps the kit, which came in KIT, and becomes it.
import os, sys

DIRECTORY = "/usr/local/lib/triple-c"
KIT = DIRECTORY + "/triple-c-update"
sent = os.environ.pop("KIT").encode()
try:
    with open(KIT, "rb") as file:
        there = file.read()
except FileNotFoundError:
    there = None
if there != sent:
    os.makedirs(DIRECTORY, mode=0o755, exist_ok=True)
    new = f"{KIT}.{os.getpid()}"
    # One of a call that was killed may be there.
    with open(new, "wb") as file:
        file.write(sent)
        file.flush()
        os.fsync(file.fileno())
    os.chmod(new, 0o755)
    os.rename(new, KIT)
os.execv("/usr/bin/python3", ["python3", "-I", KIT, *sys.argv[1:]])
