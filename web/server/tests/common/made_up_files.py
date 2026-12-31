"""Makes the files of a project up, in /workspace, as whoever runs this. For the test of a copy into a real VM.

  made_up_files.py MEGABYTES

What it makes says itself what has to become of it: see `live_copy_files.rs`.
"""

import os
import random
import subprocess
import sys

WHOLE = int(sys.argv[1]) << 20
BEGAN = 1796119200  # 2026-12-01
random.seed(7)
os.umask(0o022)
os.chdir("/workspace")
WRITTEN = 0


def write(path, data, mode=0o644):
    """Each a second after the one before it, so that no two times are the same."""
    global WRITTEN
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path, "wb") as out:
        for piece in [data] if isinstance(data, (str, bytes)) else data:
            out.write(piece if isinstance(piece, bytes) else piece.encode())
    os.chmod(path, mode)
    WRITTEN += 1
    os.utime(path, (BEGAN + WRITTEN, BEGAN + WRITTEN))


def noise(size):
    """It can hardly be packed."""
    while size > 0:
        yield os.urandom(min(size, 8 << 20))
        size -= 8 << 20


def git(folder, *what):
    own = {"GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1", "HOME": "/nowhere"}
    for who in ("AUTHOR", "COMMITTER"):
        own |= {f"GIT_{who}_NAME": "Ann", f"GIT_{who}_EMAIL": "ann@example.com", f"GIT_{who}_DATE": f"{BEGAN} +0000"}
    quiet = ["-c", "maintenance.auto=false", "-c", "init.defaultBranch=main"]
    subprocess.run(["git", "-C", folder, *quiet, *what], check=True, env=os.environ | own, stdout=subprocess.DEVNULL)


def shop():
    """A repository in which somebody works."""
    write("shop/README.md", "# Shop\n")
    write("shop/docs/plant.md", "Beans like the sun.\n")
    write("shop/docs/with 'quotes' and ümlauts.txt", "peas\n")
    write("shop/run.sh", "#!/bin/sh\necho runs\n", 0o755)
    write("shop/.gitignore", "ignored/\nnode_modules/\n")
    # Nobody says yes to it, so git misses it there.
    write("shop/.vscode/tasks.json", '{"version": "2.0.0", "tasks": []}\n')
    os.symlink("docs/plant.md", "shop/latest")
    git("shop", "init", "-q")
    for number in range(1, 9):
        # A history with a file of more than 16 MiB is asked about, whatever is in it.
        write("shop/picture.bin", noise(min(WHOLE // 200, 12 << 20)))
        write(f"shop/src/part{number}.txt", f"part {number}\n" * 200)
        git("shop", "add", "-A")
        git("shop", "commit", "-q", "-m", f"Part {number}")
    git("shop", "tag", "first", "HEAD~4")
    git("shop", "checkout", "-q", "-b", "side")
    write("shop/src/side.txt", "on the side\n")
    git("shop", "add", "-A")
    git("shop", "commit", "-q", "-m", "On the side")
    git("shop", "checkout", "-q", "main")
    write("shop/README.md", "# Shop\n\nPut away.\n")
    git("shop", "stash", "push", "-q")
    write("shop/src/part1.txt", "changed, and not committed\n")
    write("shop/src/part2.txt", "changed, and to be committed\n")
    git("shop", "add", "src/part2.txt")
    write("shop/new.txt", "git does not know it\n")
    write("shop/own.txt", "nobody else may read it\n", 0o600)
    # A yes, and no tick.
    write("shop/.envrc", "export GARDEN=beans\n")
    write("shop/.env", "GARDEN_PASSWORD=made-up-Zx81qv\n")
    write("shop/ignored/of-the-build.txt", "it stays here\n")
    for number in range(50):
        write(f"shop/node_modules/bean{number}/index.js", "module.exports = 1;\n")


def vault():
    """A repository whose history has a name that looks like a key."""
    write("vault/a.txt", "a\n")
    write("vault/id_rsa", "made up, and no key\n")
    git("vault", "init", "-q")
    git("vault", "add", "-A")
    git("vault", "commit", "-q", "-m", "With a name")
    git("vault", "rm", "-q", "id_rsa")
    write("vault/b.txt", "b\n")
    git("vault", "add", "-A")
    git("vault", "commit", "-q", "-m", "Without it")


def many():
    """Small files, about 20 KiB each."""
    some = os.urandom(64 << 10)
    for number in range(WHOLE // 5 // 20_000):
        size = random.randint(100, 40_000)
        at = random.randint(0, len(some) - size)
        write(f"many/{number % 100:02}/{number // 100}/file{number}.bin", [f"{number}\n", some[at : at + size]])


shop()
vault()
many()
write("film/film.bin", noise(WHOLE * 7 // 10))
# The system has a folder and a file with these names.
write("shed/a.txt", "ours\n")
write("shed/deep/er/b.txt", "ours too\n")
write("notes.txt", "ours\n")
write("list.txt", "beans\n")
# Nobody ticks it.
write("service.pem", "made up, and no key\n")
