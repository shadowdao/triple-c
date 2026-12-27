# Releases of the web service

A release is a signed file, `release.json`, at a release `web-v1.2.3` of this repository.
It names the image by its digest. The image is built, pushed and signed on the
maintainer's own machine, from the commit that is checked out there. A server installs
only what the signed file says.

## Whom one has to trust

Whoever runs releases trusts:

- **the maintainer**: their key, their machine with its Docker, and that they know the
  commit that they release. `sign.sh` shows it. Nothing here reviews it for them: a bad
  change that was merged and checked out is released like a good one.
- **whoever wrote what goes into the image**: the crates in `web/server/Cargo.lock`, fixed
  by their hashes, the base images in `web/Dockerfile` and the BuildKit that builds, both
  fixed by digest.
- **Debian**, for the package `ca-certificates`. Its archive is signed, but the version is
  not fixed.

One does not have to trust the forge, the registry or the CI, nor who can write to them.
They can refuse a release or hide it, and hiding it shows: see below. They cannot give a
server another image. `web.yml` only tests. Nothing that it makes is released.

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
   web/release/sign.sh release 1.2.3 ~/.ssh/triple-c-web-release --from 1.0.0
   ```

   `--from` is the oldest version that can be updated to this one. `--critical` and
   `--by-hand` are there too. After a release with `--by-hand`, `--from` is never lower
   than that one, or a server could go past it. It shows the commit, and builds once the version was typed.

If it ends without a result, nothing was published, and the same command can be run again.

## The newest one

With each release, `sign.sh` also signs a statement: this is the newest release, as of
today, for 90 days. So a forge that holds back a release, or shows an old state, is
noticed on the service's page. If there was no release for 90 days, the page says that
nobody knows any more whether there is a newer one. This renews it, and builds nothing:

```
web/release/sign.sh renew 1.2.3 ~/.ssh/triple-c-web-release
```

If that is forgotten, nothing stops: updates are installed as before. Only the page says
it, and `triple-c-web-updater first` asks for `--old`.

## The key

`ssh-keygen -t ed25519 -f ~/.ssh/triple-c-web-release -C triple-c-web-release`, with a
passphrase. It stays on the maintainer's machine and gets neither into the repository nor
into its secrets. The public half is a line in the configuration of each server's updater.
It accepts two, so a key can be exchanged: first the new one is added on the servers, then
releases are signed with it, then the old one goes. From then on nothing counts that only
the old one has signed.

## Its tags

`web-v…`, not `v…`: the app's workflows take the newest tag of that form for theirs.
`cleanup-releases.yml` and `backfill-releases.yml` leave ours alone.

`tests/run.sh` checks all of it, with a forge of its own on 127.0.0.1.
