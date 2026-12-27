# Releases of the web service

A release is a signed file, `release.json`, at a release `web-v1.2.3` of this repository.
It names the image by its digest. The image is built, pushed and signed on the
maintainer's own machine, from the commit that is checked out there. A server installs
only what the signed file says.

## Whom one has to trust

Whoever runs releases trusts:

- **the maintainer**: their key, their machine, and that they know the commit that they
  release. `sign.sh` shows it. Nothing here reviews it for them: a bad
  change that was merged and checked out is released like a good one.
- **every container on that machine that has its Docker's socket**, so also an agent in
  Triple-C with access to Docker. It can change the builder during a build, and it can read
  every file of the machine. Best is a machine, or a VM, without any.
- **whoever wrote what goes into the image**: the crates in `web/server/Cargo.lock`, fixed
  by their hashes, what `web/server/static/vendor` has (xterm.js and its addon, in the
  repository, with their sums), the base images in `web/Dockerfile` and the BuildKit that builds, both
  fixed by digest.
- **Debian**, for the package `ca-certificates`. Its archive is signed, but the version is
  not fixed.

One does not have to trust the forge, the registry or the CI, nor who can write to them.
They cannot give a server another image. They can refuse a release, or hide it for a
while: see below. `web.yml` only tests. Nothing that it makes is released.

## Making one

It needs Docker with buildx, `docker login` at the registry, and some minutes.

1. Raise `version` in `web/server/Cargo.toml` and merge that.
2. Start the workflow *Web Service* (`web.yml`) by hand on `main`, and wait until it is
   green. It otherwise runs for pull requests only. `sign.sh` asks the
   forge whether it was, so as not to forget it. That is no proof: the forge could lie.
3. In a clean checkout of that commit, after looking at what is new in it:

   ```
   export TCW_FORGE=https://<forge>/api/v1/repos/<owner>/<name>
   export TCW_FORGE_TOKEN=<a token that may write releases>
   export TCW_IMAGE=<registry>/<owner>/<name>/triple-c-web
   web/release/sign.sh release 1.2.3 ~/.triple-c-release/key --from 1.0.0
   ```

   `--from` is the oldest version that can be updated to this one. `--critical` and
   `--by-hand` are there too. After a release with `--by-hand`, `--from` is never lower
   than that one, or a server could go past it. It shows the commit, and builds once the version was typed.

If it ends without a result, nothing was published, and the same command can be run again.

## The newest one

With each release, `sign.sh` also signs a statement: this is the newest release, as of
today, for 90 days. A server that has seen it notices if the forge later shows less.
**One that has not does not notice it at once:** if the forge goes on showing the state
from before a release, the page says "up to date" until the statement of then has run
out, for up to 90 days, and `first` installs the older one. Renewing it makes no
difference to that; only a shorter time would. If there was no release for 90 days, the page says that
nobody knows any more whether there is a newer one. This renews it, and builds nothing:

```
web/release/sign.sh renew 1.2.3 ~/.triple-c-release/key
```

If that is forgotten, nothing stops: updates are installed as before. Only the page says
it, and `triple-c-web-updater first` asks for `--old`.

## The key

**It does not belong where a container can read it.** That is `~/.ssh`: Triple-C copies the
directory that is set there into the containers of its projects, so every agent there would
have the file, and only the passphrase would protect it. `sign.sh` refuses a key from there.
It is also every directory of a machine where a container has Docker's socket.

Best is a hardware key. The file is then no secret, and each signature needs a touch:

```
mkdir -m 700 ~/.triple-c-release
ssh-keygen -t ed25519-sk -f ~/.triple-c-release/key -C triple-c-web-release
```

Without one, `-t ed25519` with a passphrase, on a machine or in a VM where no container has
Docker's socket. The directory must not be mounted into any container.

The key gets neither into the repository nor into its secrets. The public half is a line in the configuration of each server's updater.
It accepts two, so a key can be exchanged: first the new one is added on the servers, then
releases are signed with it, then the old one goes. From then on nothing counts that only
the old one has signed.

## Its tags

`web-v…`, not `v…`: the app's workflows take the newest tag of that form for theirs.
`cleanup-releases.yml` and `backfill-releases.yml` leave ours alone.

`tests/run.sh` checks all of it, with a forge of its own on 127.0.0.1.
