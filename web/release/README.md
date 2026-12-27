# Releases of the web service

A release is a signed file, `release.json`, at a release `web-v1.2.3` of this
repository. It names the image by its digest. A server installs only what this file
says, and only if the signature is good. So whoever can write to the repository, its
workflows or its registry still cannot give a server another image.

## Making one

1. Raise `version` in `web/server/Cargo.toml` and merge that.
2. Start the workflow *Web Service* (`web.yml`) by hand on `main`. It runs for pull
   requests only, and a release needs it green for its very commit.
3. Start *Release the Web Service* on `main` with the version, and `publish` on. It
   pushes the image and makes a **draft**. Its last lines name the image. Without
   `publish` it checks and builds, and changes nothing.
4. On your own machine, in a checkout of `main`:

   ```
   TCW_FORGE=https://<forge>/api/v1/repos/<owner>/<name> \
   TCW_FORGE_TOKEN=<a token that may write releases> \
     web/release/sign.sh 1.2.3 ~/.ssh/triple-c-web-release
   ```

   It shows the file. Compare the image with that of the workflow and type the version.
   It then signs the file, checks the signature, adds it, and publishes the draft.

If one of these steps ends without a result, nothing was published, and it can be done
again. If the workflow left a draft, remove that first.

## The key

`ssh-keygen -t ed25519 -f ~/.ssh/triple-c-web-release -C triple-c-web-release`, with a
passphrase. It stays on the maintainer's machine and gets neither into the repository nor
into its secrets. The public half is a line in the configuration of each server's updater.
It accepts two, so a key can be exchanged: first the new one is added on the servers, then
releases are signed with it, then the old one goes.

## Its tags

`web-v…`, not `v…`: the app's workflows take the newest tag of that form for theirs.
`cleanup-releases.yml` and `backfill-releases.yml` leave ours alone.

`tests/run.sh` checks all of it, with a forge of its own on 127.0.0.1.
