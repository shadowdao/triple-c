# Updates: systems, workspaces and the service itself

Status: draft, 2026-12-26. Six points were agreed with the user; they are marked **(agreed)**. All other decisions are **(mine)** and are for them to check.
*Read* means read in this repository's code, in the scripts of Ubuntu 26.04's own packages, or in documentation with a link. *Assumed* means that only a real machine can show it: [What was not tried](#14-what-was-not-tried) lists all of that. Nothing here was run on a VM, on Proxmox or on the deployed service. What says *tried* was run in a throwaway container of Ubuntu 26.04.

Revised the same day after an independent check. The biggest changes: the kit can be called off, it repairs itself without Docker, the door also ends what is open, and a new version of the service is held back until it is well.

It is built after [snapshots](2026-12-26-web-snapshots-design.md) and uses its rule for starting VMs.

## In short

1. **The service can already update every VM, also the old ones.** It may run commands as root in the workspace container, that container has the VM's Docker socket, and whoever has that is root in the VM. No new right at Proxmox, no new template and no guest agent is needed, and it is the same on EC2.
2. A small program, the **kit**, is put into the VM each time. It updates Ubuntu in the VM, Ubuntu in the workspace, and Claude Code, and restarts the VM if something old still runs. It goes on if the connection or the service is lost.
3. **Windows**: every night from 3 to 5 by default. Whoever still works is put off to the next window, for at most 7 days.
4. **At start**: a system that was off, is new or was rebuilt is updated before anybody gets in. If the update cannot begin within 5 minutes, people get in with a warning.
5. **Emergency**: an admin says what and until when. At the deadline it happens in any case, and a system that could not be updated stays locked.
6. **New workspace images and templates come only with a rebuild**, as today, because a rebuild loses what people installed. The page says who is behind. Nobody is rebuilt automatically.
7. **Triple-C itself** is updated by a program on the server's host that takes only releases signed by the maintainer. The service can ask it for an update, and cannot tell it what to install. If the host itself needs a restart, it can do that too, as a switch of its own.

## 1. How it is today

### The VM

| Question | Answer |
|---|---|
| Does the VM install updates by itself? | Yes, Ubuntu's `unattended-upgrades`, daily at 6:00 UTC within an hour. By default it takes the release, `-security` and ESM pockets, **not `-updates`** ([Ubuntu](https://ubuntu.com/server/docs/how-to/software/automatic-updates/); the same in the package's `50unattended-upgrades`) |
| Does it ever restart by itself? | **No.** `Automatic-Reboot` is `false` by default, and `web/proxmox/guest/apt.conf` does not set it |
| Does it get new kernels? | They are probably installed, and not used until the VM is next switched off and on. `linux-image-virtual` is in `-security`, and only Docker and containerd are left out. **`web/proxmox/README.md` says that kernels come only with a rebuild; that is not right** |
| Docker and containerd? | **Today** never, except with a rebuild: the template's `apt.conf` leaves them out. With this design the kit updates them, last of all, and then restarts the VM |
| Old programs in memory? | needrestart restarts most services after an update. It leaves `docker` alone, and ignores what runs in containers (read in its configuration and `CONT/docker.pm`) |

So a VM that runs for three months has a kernel and a Docker that are three months old, with nobody told.

### The workspace container

Its packages are those of the image it was made from. Nothing updates them. `triple-c-guest up` never replaces a container that is there, and only a rebuild brings a new image. `claude update` runs before each new Claude terminal (`terminals.rs`).

### What the service can make an existing VM do

This decides the design, so all ways were looked at:

| Way | What it can do | Verdict |
|---|---|---|
| Proxmox's guest agent | The token has `VM.GuestAgent.FileWrite` and `Audit`, not the right to run commands | Writing a file that something then runs as root would work around the missing right. Only Proxmox has it. **No** |
| The enrolment file | `triple-c-guest` of the template reads it: address, token, image. Nothing more, and it cannot be changed in old VMs | **No** |
| The connector | Passes streams to `127.0.0.1:47900` and does nothing else. Its hello says its version, which the service does not use today | Only to show its version |
| **The agent in the workspace** | Runs commands as any user, root included. `settings.rs` does so today to write `/etc/claude-code` | **Yes** |
| **The VM's Docker socket in the workspace** | `triple-c-guest` mounts `/var/run/docker.sock`. Docker's documentation: a container [can be given the host's `/`](https://docs.docker.com/engine/security/#docker-daemon-attack-surface) "without any restriction" | **Yes: together with the agent this is root in the VM** |

This opens nothing. The owner of the system has had the same way to root in their own VM from the first day.

**It has one condition: the system is connected and its workspace runs.** If somebody has broken their Docker, removed `docker` from the workspace or stopped the agent, nothing can be updated in place, and a rebuild is the way out. The page says so for that system.

### The service

It is built from source on its server, with version `0.1.0` since the beginning, and published nowhere. sqlx refuses to start on a database with a migration that it does not know.

## 2. What "up to date" means

| Layer | Up to date if | Updated |
|---|---|---|
| Ubuntu in the VM, with kernel, Docker and containerd | `apt` has nothing to install, and nothing old still runs | in place, by the kit |
| Ubuntu in the workspace | the same | in place, by the kit |
| Claude Code | its own updater has nothing | in place, by the kit and before each terminal |
| Workspace image: agent, tmux settings, tools in `/usr/local` | the container was made from the image that the platform has now | rebuild |
| Template: connector, `triple-c-guest`, units | the VM was made from the platform's present template | rebuild |
| What somebody installed without `apt` (pip, npm, their containers) | not known | the owner |
| Triple-C Web | it is the newest signed release | the updater on its host |
| The host of the service | it does not ask for a restart | itself; the updater restarts it, if that is switched on |
| Proxmox's nodes | not known | the operator; the README says how |

**Everything `apt` offers, not only security. (mine)** The user asked for "OS updates". With `-updates` also come fixes that are not called security fixes. The command is `apt-get upgrade --with-new-pkgs`: it installs new kernels and never removes a package. A new Ubuntu release is never installed.

**"Something old still runs"** if a package was unpacked since the VM started (`dpkg` then writes its list of files; its status it also writes if there was nothing to do), and either `/run/reboot-required` exists or a process has a file below `/usr` open that was deleted since, which is what an update leaves (`/proc/*/exe` and `maps`). Then the VM is restarted. Restarting single services would be quicker, but leaves cases, and Docker is always one of them.

- **Only processes of the VM itself and of the workspace count**, told apart by their control group. The owner's other containers do not: a server there that replaces its own program would look old for ever. The mount namespace would not do as the mark, since many of systemd's own services have one of their own.
- **At most one restart for each run**, and none if no package was changed since the last start. So one program cannot make a system restart each night. If something still looks old after a restart, the page says so, and the update counts as done.

**What waits** is what `apt-get -s upgrade --with-new-pkgs` would really install. What Ubuntu gives out in phases, or what would need a removal, is counted apart as "kept back", and is not "out of date".

**Ubuntu's own daily security updates leave out Docker and containerd**, as today. A fix for these two waits for the next window or start, at most 7 days if somebody works. If that is too long, there is the emergency.

### Measured without starting VMs and without a load on mirrors

- **A system that runs** is asked once a day, at a minute that follows from its id, so that they are spread over the day. In the VM the lists are there already, because Ubuntu's own timer fetches them. In the workspace the kit fetches them, at most once in 20 hours.
- **A system that is off is not started.** The page shows what was last known, with its date, and "is updated at its next start".
- Image and template are compared in the database, and nobody is asked.
- If an update or a check has just run, its result counts, and nobody asks again.

## 3. Approaches

| | A. The kit, sent by the service | B. Only settings of `unattended-upgrades` | C. A new program in the template | D. The platform's tools (guest agent, AWS Patch Manager) |
|---|---|---|---|---|
| Reaches existing VMs | yes | yes, with A's way to write files | only after a rebuild | Proxmox: only with a new right |
| Waits for people who work | yes | no: it knows logins, not our terminals | yes | no |
| Closes the door at start | yes | no | yes | no |
| Updates the workspace too | yes | no | yes | no |
| The same on EC2 | yes | yes | yes | no |
| Changes with the service | yes | – | no: each fix needs a rebuild of all | – |

**A.** It is also how settings reach systems today: the service sends its own script each time, so there are never two versions to think of. On AWS, [Patch Manager](https://docs.aws.amazon.com/systems-manager/latest/userguide/patch-manager.html) can patch an instance and restart it, but it needs its own agent and rights and knows nothing of the workspace. An operator may use it for reports beside this.

**Ubuntu's daily security updates stay on. (mine)** They work also when our service is away, and they do not interrupt anybody. Windows are for what interrupts. `apt.conf` stays as it is, so Docker is left to the kit.

### Can Docker be updated without ending containers?

Partly, and it is not worth it.

- [Live restore](https://docs.docker.com/engine/daemon/live-restore/) keeps containers running while the daemon is away, but "is only supported when installing patch releases (YY.MM.x), not for major (YY.MM) daemon upgrades". If the daemon is away for long, a container's log can fill up and block it.
- Ubuntu's `docker.io` does not restart the daemon by default when it is upgraded (its question `docker.io/restart` has the default `false`). The question's text warns that Docker then "will often have trouble starting new containers". So without a restart one has an old daemon that runs, and may not work well.
- containerd's package restarts containerd. Containers go on (`KillMode=process`).

A new kernel needs a restart of the VM anyway. So there is **one way for everything: install, Docker last, then restart the VM** (always after Docker or a kernel, otherwise only if something old still runs). No live restore, and no second path that is rarely used and rarely tested.

## 4. The kit

One Python file, `triple-c-update`, part of the service's program, for the Python that the VM has (`triple-c-guest` needs it too). The service runs, as root in the workspace:

```
docker --config <an empty directory> -H unix:///var/run/docker.sock
    run --rm --privileged --pid=host --userns=host --network=none --entrypoint nsenter
    -e KIT  <the image that the workspace runs, by its id>
    -t 1 -m -u -i -n -p -- /usr/bin/python3 -I -c '<write KIT to its place, run it>'
```

The image is there already, so nothing is pulled. The socket is named, so `DOCKER_HOST` or a Docker context in the workspace changes nothing. **No secret is ever passed to the kit.**

| Verb | |
|---|---|
| `check` | Reads what is installed, and how the last run ended. Installs nothing |
| `state` | Only the run, the boot id and the VM's clock. For asking every few seconds |
| `prepare` | Starts a unit of systemd that fetches lists and downloads the packages, and returns. Installs nothing, disturbs nobody. A second one joins the first. `state` says whether it still works |
| `run ID, boot id, time` | Starts the update as a unit (`systemd-run`), and returns. The same ID a second time starts nothing new |
| `cancel ID` | Calls it off if installing has not begun. Answers `cancelled` or `installing` |

Everything that takes long is a unit, because a command of the service may take 60 seconds only.

### It can be called off until it begins

**Installing begins before the time given, or never.** Beginning and calling off take the same lock on a file, so exactly one of them wins, and the answer is always clear.

- **The time is a moment, not a number of seconds from the call on**: the VM's clock since its start (`CLOCK_BOOTTIME`, which nobody can set), together with the boot id. So a `run` that hangs somewhere and arrives late does not begin.
- **`cancel` of an ID that the kit does not know yet is remembered**, the last 20 of them. A `run` with it that arrives afterwards does not begin.
- A run that had not begun when the VM went off is over.
- If the VM shuts down, a run that has not begun does not begin, and one that has is given 15 minutes to finish.

**Once installing has begun, nobody interrupts it**, whatever the clock says. So:

- the service opens the door only after `cancelled`, or after the run has ended. If `cancel` gets no answer and a `run` was sent, it may have begun: the door stays closed, and the job goes to `back`;
- a job never ends while the kit may still install. Only then may a snapshot, a stop or a rebuild begin.

### Preparing

1. **Room.** 2 GB free on the system disk, and 300 MB on `/boot` if that is a disk of its own, otherwise `no_room`. Old kernels are removed after each update that went well: those that `apt` itself would remove, which are never the running one or the newest. Nothing else is ever removed.
2. **Lists**, then **packages, into a directory of the kit's own** (`Dir::Cache::archives`), so nobody else empties it. This takes at most 10 minutes. Without internet: `no_network`. The lists count as fresh for 20 hours **only if every source has answered**. Otherwise they are fetched again each time, and the result is never `ok`, since nobody knows what the missing one has. If a cut has left `dpkg` interrupted, `apt` downloads nothing. Finishing that runs scripts of packages, so preparing does not do it while people work: it says `interrupted`. A run begins, which nobody can call off any more, finishes it, and downloads then, for at most 10 minutes.
3. **It ends at once if the VM shuts down or the run is called off.** Only what installs is given time.

Until here nobody has noticed anything. If it fails, no terminal was ended for nothing.

**Locks.** Ubuntu's own timers often run right after a start. `DPkg::Lock::Timeout` waits only for dpkg's lock, but not for that of the lists, and `dpkg --configure -a` does not wait at all (tried by the check). So the kit repeats these itself until its time is over. Whoever holds the lock in the workspace does not keep the VM from its update: after half of the time the kit goes on without the workspace, and says `locked`. The third lock, that of the downloads, does not concern it with a directory of its own (tried).

### Installing

1. The repair is switched on (next section).
2. What an earlier cut has left is finished.
3. The workspace's packages (`docker exec`, input closed), then `claude update` as `claude`, then the VM's packages, and **Docker and containerd last**. After that new containers may not start until the restart.
4. `dpkg --audit` has to be empty, in both. What it names is installed again from the downloaded files. And **each package that was planned has to be there**, in the planned version or a newer one. Only then is the result `ok`; otherwise the kit says how many stayed old. A package may refuse in its own script: then `apt` says so, and `dpkg` finds nothing wrong.
5. The result is saved on the VM's disk, and the repair is switched off.
6. If something old still runs, or a newer kernel lies unused, the kit restarts the VM, once. **Never while somebody installs packages**, in the VM or in any container of it: as long as a process has one of the lock files of `dpkg` or `apt` open, the kit waits. systemd would not wait for the workspace, and `--force` would go over the inhibitor that `apt` holds. If systemd refuses for another reason, the kit asks again for 5 minutes, then with `--force`. After 20 minutes it gives up and says so (`no_restart`).

`apt` and `dpkg` are never asked questions (`noninteractive`, `--force-confdef`, `--force-confold`): a configuration file that somebody changed is kept. needrestart is suspended for the run.

**If Docker does not say what is with the workspace**, or it is stopped, the kit asks for 20 seconds and then updates the VM alone. The result is `workspace`, never `ok`. Only if Docker says that there is no such container is there nothing to do there.

**Packages on hold** (`apt-mark hold`) are respected and counted. That is how an owner keeps a version that they need. It is on the page.

**Who works without a terminal** is a process `claude` in the workspace without one, as scheduled tasks are. Two do not count, since the service starts them itself: `claude agents --json`, every few seconds on each system with a Claude terminal, and `claude update`.

**The restart comes from inside**, not from Proxmox. **(mine)** So it is the same on every platform, needs no right, and starts no VM: the rule of the snapshots' `MachineWork::runs` is not touched. That the VM really has restarted shows in its boot id (`/proc/sys/kernel/random/boot_id`), which is another one after each start.

### It repairs itself without Docker

If the power fails while Docker is exchanged, there may be no Docker afterwards, so no workspace, no agent, and nobody whom the service could ask. So the repair may not depend on any of these:

- Before the first package is installed, the kit switches on a unit of its own, `triple-c-update-repair`. It is switched off when the run has ended.
- If the VM starts with a run that was not finished, the unit runs `dpkg --configure -a`, and then `dpkg --install` with the files that this run has downloaded. It needs neither network nor package sources. At most 3 starts, then `failed`; each is counted on the disk before the work begins, and a state that cannot be read switches the unit off.
- **In rounds**, at most 5, until nothing is left to do: `dpkg` refuses a package whose dependency comes later in the same command (tried). It takes only files of this run that are newer than what is installed, or whose package is broken. So nothing ever goes back to an older version.
- Then **one restart** if something old still runs, like after a run. Otherwise it starts Docker and the workspace, if they do not run.
- **Its result is `cut_off`, never `ok`**: it has not looked at the workspace. The job then runs the kit once more, which mends the workspace, and only that run says `ok`.
- If only the kit was killed and not the VM, the next question starts the repair. What the kit had begun in the workspace goes on without it. So the run is over only when that has ended, which `timeout` brings about after at most 30 minutes. If the VM is switched off meanwhile, systemd ends this repair first, and Docker after it, so `dpkg` has up to 15 minutes. If the power fails, the next run repairs the workspace.
- The workspace does not wait for it, so an unfinished run never holds up a VM that is well.

`dpkg --configure -a` alone is not enough: a package that was cut off at the wrong moment is reported as repaired with exit code 0, by this and by `apt-get --fix-broken install`, and is not there. Installing the downloaded file again does repair it (both tried, without network and without sources).

**It does not help** if a new Docker is installed in full and does not start, for instance because of somebody's old `daemon.json`. That needs a rebuild, or going back to a snapshot.

### A new kernel is tried once

Before each restart the kit looks whether the newest kernel that is installed is the running one. **Who installed it does not matter**: mostly that is Ubuntu's `unattended-upgrades`. If it is not, it is started one time only (`grub-reboot`), and the running one stays the default (`GRUB_DEFAULT=saved`).

At the next start a unit of its own, `triple-c-update-kernel`, makes the new one the default, once the workspace runs with it and `dpkg --audit` is empty, within 10 minutes. If it does not come up, switching the VM off and on brings back the old one, with nobody at a console. It then counts as failed, is on the page, and is not tried again. If the power failed while it was being looked at, it gets one more try.

This part is separate: without it everything else works, and the VM starts as it always did. It is also what happens if GRUB does not do what the kit asks. It depends on the boot disk of our template, so **the trial on a real VM decides whether it stays.** If it does not work there: a rebuild, or for a system with snapshots, going back to one; the page says so.

### If it is cut off

| Cut | What happens |
|---|---|
| Connection lost, service restarted | The kit goes on. The job asks for its state later, and ends or calls it off by that |
| VM off before installing has begun | Nothing has changed, the run is over. The start looks anew |
| VM off while installing | The repair finishes it at the next start |
| The VM does not answer at all for 10 minutes (Proxmox: its guest agent; EC2: the instance's check) | The service switches it off and starts it once more, through `runs`: it comes up with the old kernel |
| The VM answers, but does not connect | It may be at the repair. After 40 minutes, off and on, once |
| Installing takes more than 90 minutes | Off and on, once: only with the VM off is it certain that nothing goes on. The repair does the rest |
| None of that helps | "The system did not come back after an update. A rebuild keeps your files." The admins are told |

### No snapshot before an update

**(mine)** The snapshots' design already says that none is taken by itself, and the reasons hold here:

- Only the newest can be gone back to. An automatic one each night would hide the one that a person took.
- With a snapshot there is no rebuild, and the storage fills up.
- Going back would bring back the hole that was just closed, and all files of `/workspace` of then.

The way back for the system disk is the rebuild, which keeps files. The page offers "Snapshot first" beside "Update now". Systems **with** snapshots are updated like all others. After going back to a snapshot a system counts as not updated, so it is updated before anybody gets in.

## 5. Windows

A window has days of the week, a start time, a length from 1 to 12 hours, and a time zone. **Changed on 27 December 2026: there is none until an admin has saved one**, so nothing restarts by itself because a new version runs. The page for admins proposes every day, 3:00 to 5:00, in the time zone of the browser. Saving that switches updates by themselves on, for everybody, and an admin can switch them off again. "Update now" works without.

| Set by | For | |
|---|---|---|
| Admin | everybody | the switch: without it none counts, also no person's own; may be *enforced* |
| Admin | a group | may be *enforced*. Built last |
| Person | all of their systems | counts only if nothing that is enforced applies to them |

Which one applies: an enforced one of the person's groups, else an enforced one for everybody, else the person's own, else one of their groups, else everybody's. **If several groups apply, all of their windows do**: the first that comes is used. "Update when a system starts" is a switch beside the window with the same rules, on by default; with several groups it is on if one has it on. **Only admins can switch them off**, others choose when.

For each person and not for each system **(mine)**: people think "at night", not "this one at 3 and that one at 4".

### Who still works

Looked at after everything is downloaded. Then the door lets nothing new through, and it is looked at once more. Only if nobody works then is what is open ended. A system is in use if one of these is true:

- a Claude terminal is *working*, *needs you* or *starting*, or nobody can say how it is doing;
- a terminal has had input or output in the last 30 minutes;
- a terminal has a program in front that is neither a shell nor Claude Code: a build, an editor, a server;
- **a `claude` runs without a terminal**: that is how scheduled tasks run, and 3 o'clock is their time. A `claude` *with* a terminal does not count by itself, or each terminal that was forgotten open would;
- **a port was used**: a request in the last 30 minutes, or an open WebSocket or stream of events with traffic in that time;
- its set-up runs.

An open browser tab alone is no work. Other programs in the background are not seen; the page says so. **The owner sees what is in the way**, by name: "Terminal *build* is waiting for you". The admin sees only "in use".

### Put off, for at most 7 days **(agreed)**

If somebody works, nothing at all is installed, only downloaded: also an update without a restart exchanges programs that are in use. The system is put off to its next window, and the time of the first putting-off is saved. The last window that begins within 7 days of that time is used **whatever runs**. With one window a week, that is the second. **Moving the window does not move this**: if none of the person's windows begins in what is left of the 7 days, the end of the 7 days is itself the turn, for 2 hours, and after that the same hour of each day. That is an hour that they had chosen, since they were put off in it. **In days that an admin has enforced it is the next turn instead**: only the admin can move that, and other days are not used. Terminals are ended only when everything is downloaded. If the mirror does not answer in the last window, nobody loses anything, and the next turn after the 7 days is the last.

From the first putting-off the owner sees: "Updates are waiting. They are installed on Tuesday at 3:00 at the latest, even if something runs then." In the last 24 hours it is a warning, also on the terminal's page. **Nobody is interrupted by a last turn that they were not told of a day before**: a system that was off for days, or a service that was, gets the first turn after that day.

### Many at once

- **Downloading** disturbs nobody and begins up to an hour before the window, 4 systems at a time.
- **Installing:** at most 2 systems of a platform together, and none begins in the last 20 minutes of a window.
- **In this order:** those whose last window it is, then those that had no turn the last time, then the others by chance.
- **Those whose last window it is** may also use the 5 places that updates at start and after a deadline have for themselves.

At 15 minutes each (assumed), that is about 14 systems a night on a platform, and up to 50 whose time is over. If there are more, 7 days cannot be kept. The page then tells the admins that the window is too short, and for how many. Having no turn does not count as put off.

Each system gets its packages from Ubuntu's servers, as today. A proxy for packages at the operator's place is a good idea for many systems, and is not part of this.

### Time zones and clock changes

The database calculates with its own table of zones, so there is no new dependency. A window belongs to the local day on which it begins, and there is **one for each day**, so none comes twice. A start time that does not exist in spring becomes the one an hour later, and one that exists twice in autumn is the second one ([PostgreSQL](https://www.postgresql.org/docs/18/datetime-invalid-input.html); tried with 18). The length is real time: 2 hours are 2 hours. A zone that the database does not know is refused when it is entered.

## 6. When a system starts **(agreed)**

Whenever a system is seen to be off, it is noted that it has to be looked at. When it is connected again, **the door stays closed** until that is done. The same holds for a **new** and for a **rebuilt** system, whose template may be months old, and after **going back to a snapshot**: these jobs write the note themselves, because nobody else sees the system off in between.

| | |
|---|---|
| Its last good update was less than 24 hours ago | open at once |
| Nothing to install | open after about a minute |
| Something to install | some minutes, with a restart if needed |
| It has not begun to install within **5 minutes** of the connection: no internet, slow downloads, a lock, no room, no answer | It is called off. **Normal: open, with a clear warning.** Emergency: section 7 |

**The 5 minutes are until it begins.** An update that has begun is finished before anybody gets in, since nobody may interrupt `dpkg`. The page says so, with the number of packages.

It is not the button "Start" that sets this off but what the machine did. So it holds also if an admin starts the VM in Proxmox, or if it was switched off from inside.

In a new or rebuilt system this comes before the owner's repositories and script. It changes nothing about whether the creation went well.

While it waits, the page shows **Updating** with its step: *looking for updates*, *downloading*, *installing 12 packages*, *restarting*. Each step says that it can take some minutes.

After a failure the service tries again each hour, **in the background and only the download**, so that nobody is shut out a second time in the middle of work. When it works: "Updates are ready. Update now, or wait for tonight at 3:00."

## 7. Emergencies

An admin makes one at **Updates > Emergency**:

- **What:** all updates, or up to 20 packages by name, each with the lowest good version if they know it.
- **For whom:** everybody, or a group. To try it, use a small group first; the page recommends that.
- **Until when:** at least 15 minutes from now, or "at once" after typing a word; at most 14 days.
- **Why:** a text that people see.

**Until the deadline** everybody it concerns sees a banner on every page and at the terminal, and gets a notification on devices that have them switched on ("An urgent update is due by 17:00"; without names of systems). Everybody has **Update now**. Windows go on, too: a system that is updated tonight is done.

**At the deadline** the door is closed for every system that is not done, and the update runs, whoever works. The packages were downloaded before, so that a slow mirror does not cost time then.

**Done** is a system if every package that was named is there in its lowest version or newer, or is not installed, in the VM **and** in the workspace, and the VM was restarted if that was needed. Something that still looks old after that restart is shown and does not keep a system locked. For "all updates": if a run has ended with `ok` since the emergency was made, so every package source has answered, and no newer package is kept back while something is on hold. What Ubuntu itself keeps back, because it gives it out in phases, does not lock anybody out; the list says how many there are. After a rebuild, or after going back to a snapshot, it is not done any more and is looked at again.

**If it fails, the system stays locked.** It is tried again after 10 minutes, and later each hour. The admin's list says who is locked and why, with **Let through** for one system. That is in the activity log, with the admin's name, and ends with this emergency. A package on hold and one that Ubuntu does not have yet also mean "not done"; the list says which it is.

**Some reasons do not go away by trying again:** no room, a package on hold, one that Ubuntu does not offer, a system that did not come back. For these **the admins are told at once**, by notification and with a sentence at the top of the page, since only the owner can make room or end a hold, and the owner cannot get in. **Let through** lets them in to do it. If the owner has Docker's own `docker-ce` instead of `docker.io`, the list says so beside "not installed", because then "done" says nothing about their Docker.

The owner of a locked system can stop, start, rebuild and delete it, and take or go back to a snapshot. What runs in it goes on running: **locked means that nobody gets in through the service, not that the machine is off.** An admin can stop it, as today.

An admin ends an emergency at any time. Ended or not, it stays in the list.

**What an emergency cannot do in place** is repair our own agent, connector or image. Then a new image and a rebuild are needed. The admin's list has "behind" for these, and the owner is asked to rebuild. The service never rebuilds by itself, because that destroys packages, databases in Docker and more.

## 8. The door

All that a person does on a system through the service needs `Hub::agent`: terminals, ports, finishing a sign-in. So **the door is there, in one place**, and a route that is added later cannot forget it. The service's own jobs use another method. A system's door is closed while

1. an update runs on it, or
2. it has to be looked at first (section 6), or
3. it has an emergency whose deadline is over, that is not done, and that nobody has let through.

**Closing it also ends what is open or on its way.** What `Hub::agent` gives out today is a copy that goes on working. So each one belongs to one *opening* of the door. When the door closes, that opening is over: terminals, WebSockets and streams of events to ports end, commands under way end, and a new stream through an old copy is refused. A terminal that is being made in this moment is not made. People are told why.

All this follows from the database. A system is registered with its door closed, and it is opened by what the database says. So it is right after a restart of the service too, and there is no moment between "connected" and "closed".

## 9. What is lost when a system restarts

The same as when it is stopped today: **all terminals, with what runs in them and what was typed and not saved.** Files in `/workspace` and the home folder stay, and so does everything installed. Containers of the owner come back if they have a restart policy. Claude's conversations are files in the home folder, and `claude --resume` goes on with them. Notes in shared memory are in the service's database and are not concerned; an agent that is cut off in the middle has perhaps not written its last one.

After it, the page says what happened: "Updated today at 3:12 and restarted. 2 terminals were ended." The service knows that number because it counts them before.

## 10. The page

**Updates**, a new part of the administration:

- One line for each system: owner, name, Ubuntu's version, kernel, Docker, Claude Code, connector; how many updates wait, and how many of them for security; whether something old still runs; image and template present or behind; last looked at; last updated; next window; and *put off since*, *failed: no internet*, *locked*.
- Above it the sums: up to date, waiting, needs a restart, needs a rebuild, not known.
- The default window, windows of groups, *enforced*, *update at start*.
- Emergencies.
- Triple-C itself (section 11).

**An admin sees numbers and versions of a fixed list, and no names of other packages.** What somebody has installed says something about their work. For an emergency they see "done" or not for the packages they named themselves. They do not see what a terminal was called or what ran in it, only "in use".

**The owner** sees at their system the same numbers, the next window, **Update now**, and in their settings their own window. If something is enforced it says so and cannot be changed.

## 11. Triple-C updates itself

### Releases

None exists yet, so this has to come first. **(mine; nothing is published before the user agrees)**

- A release is made by hand, by a script on the maintainer's own machine. The tag is `web-v1.2.3`. **Not `v1.2.3`**: `build.yml` and `build-stt.yml` take the newest tag of that form for the app's own release. And `cleanup-releases.yml` deletes releases with any other tag today, and `backfill-releases.yml` copies all of them to GitHub, where ours could become the app's "latest". Both have to learn to leave ours alone first.
- The image goes to the registry of this repository, as `triple-c-web:1.2.3`. There is no `latest`.
- `release.json` says what belongs together: version, commit, the digest of the image, the oldest version from which one can update, the oldest updater that understands it, whether it is critical, and whether somebody has to do something by hand first.
- **Its signature decides, not the registry.** The maintainer signs `release.json` with `ssh-keygen -Y sign`, namespace `triple-c-web-release`, and attaches it. The updater checks that with `ssh-keygen -Y verify` ([manual](https://man.openbsd.org/ssh-keygen.1#Y)) against a public key that is in its configuration since it was installed, and then pulls the image **by its digest**, which always names the same content ([Docker](https://docs.docker.com/reference/cli/docker/image/pull/#pull-an-image-by-digest-immutable-identifier)).

[cosign](https://docs.sigstore.dev/cosign/verifying/verify/) signs images with the same result. It would be one more program to install and to keep up to date on each server. `ssh-keygen` is on every one of them. The signed file can also say more than an image can, and so it is one signature for all.

**The key is on the maintainer's own machine, not in the CI**, unless the user decides otherwise. Whoever can push a workflow to this repository can use its secrets. The whole worth of the signature is that this is not enough. For the same reason **the image is built there too**: whoever signs a digest that a workflow names has to believe the workflow. What one still has to trust is in [the README of releases](../../../web/release/README.md). For the updater it makes no difference: the public key is a line in its configuration. **There may be two**, so a key can be exchanged: first the new one is added, then the old one goes.

### The updater

A Python file and a timer of systemd on the server's host, as root, every 10 minutes. It can reach Docker, so it is as powerful as root whatever one does. So it is small, listens on nothing, takes no command and has no network address:

- **What it installs** is only in its own configuration and in the signed file: address of the releases, public key, name of the image.
- **Whether and when** it reads from one row in the service's database: on or off, window, "now". It reads each with a fixed query and accepts only what fits a fixed pattern.
- It writes back to the same row: its own version, when it last looked **with success**, what there is, what came of it, and since when the host needs a restart. If it has not looked with success for a day, the page says "not known" and not "up to date": so it shows if nobody answers.
- **Whether a release is held back** it knows from a second signed line: which one is the newest, and until when that counts (90 days). Each release brings a new one. If it is missing, has run out, goes backwards or names a release that is not there, the page says so. That stops no update; only `first` then asks for `--old`.
- **One bad release does not stop the others.** What cannot be read or is not signed is left out and named on the page.

So **somebody who has taken over the service can make a genuine, newer release be installed at a time of their choice, stop updates, or let the host restart once a day when it needs it anyway.** Nothing else: no other image, no older version, no command, no file. `updates = no` and `restart_host = no` in the updater's file on the host stand above the row.

**The updater does not update itself.** A release that needs a newer one is only announced, with the command that the operator runs.

What the updater gets from the database's container it treats as untrusted. Backups are read and restored only inside that container, never by a program on the host.

### One update

1. Is there a newer release, signed, and can it be reached from this version? A release that needs somebody's hand is only announced, and so is everything if the service runs an image of the operator's own, as with a [private certificate authority](../../../web/README.md#private-certificate-authority).
2. Pull by digest. A left-over `tcw_trial` is removed. **Is there room?** On each disk: twice the database, twice a backup, and 2 GiB, because the copy lies beside the running database, and a full disk would stop that one too. It is asked again right before the stop, and a reserve is taken that the way back can use.
3. **Try it on a copy**: a backup is restored into a second database, `tcw_trial`, and the new version runs there with `--check`: it brings the database up to date, checks the master key, and ends. It opens no port, runs no job and calls no Proxmox. So the README's rule about a second service on a copy is not broken. The old version goes on meanwhile. Most bad updates end here, and nobody has noticed.
4. Stop the service. **Only now the real backup**, so it has everything. It is read to its end once, and its size, hash and numbers of rows are written beside it. Before the stop the window is looked at again: if too little of it is left, it waits for the next one, and the trial counts until then.
5. Start the new version. **It starts held** (below). It is well if `/healthz` is good three times within 3 minutes, or three times what the trial has needed if that is more, and `--version` in its container says the new version.
6. Well: the updater opens it. Not well: stop it, restore the backup into a new database, compare that, let the two change names, start the old version, and drop the other database once that is well. If the new one has not changed the database, nothing is restored. If it has and the backup is damaged, the service stays off and a person decides, with the commands in the journal and in the README. A version that fell over is not tried again. One that was only slow gets one more try with more time, and an admin's "Update now" tries in any case. If Docker gave no answer about it for 2 minutes, it goes the same way back, but the version may be tried again, 3 times in all.
7. Keep the last 3 backups, and the one from before the version that runs, readable for root only. That holds after failed updates too.

**Held** means: it has brought the database up to date and answers `/healthz`, and does nothing else. People get a page that says "being updated". No connector is let in, nobody signs in, no token is used, no job runs, and nothing calls a platform. What opens it is a file that only the host writes, mounted read-only, with the version that may open. After a normal restart the file is still right, so the service opens at once. If the host fails in between, the service stays held until the updater goes on.

People see a gap of about a minute. Terminals go on in their systems, and the page attaches again. Jobs go on where they were. So nobody who works has to be waited for, but there is a window here too, with its own switch **(agreed)**: off until an admin turns it on, and "critical releases at once" beside it. By default it is from 2:00 to 3:00, before the systems' window, so that it does not stop the service in the middle of theirs.

### What going back loses

- **In step 6: nothing.** From the backup until then nobody and nothing could change anything but the migration.
- **Once it was opened, the updater never goes back**, whatever happens. It looks for 3 more minutes, and if the service is not well then, it says so in its log on the host and in the row. The rest is a decision for a person:
- **Later, by hand:** everything since the backup: systems made since (their VMs stay in Proxmox, unknown to the service), systems rebuilt since cannot connect any more, notes, settings, blocks and revoked tokens. The README has the list. The other way is the README's SQL for going back one migration, as long as no later one was applied.
- The master key is not in the backup, and the updater does not touch it. The README's rule to keep the two apart now also concerns `/var/backups/triple-c-web`: it is on the same host as the key. That protects against a bad update, and is no backup against losing the server. The README says both.

### The host

The host's own Ubuntu installs its updates by itself (`unattended-upgrades`; the README says how to check that), and like the VMs it never restarts by itself. The updater does that: **"Restart the server when it needs it"**, a switch beside the self-update, in the same window, off by default.

- Only if the host itself says so (`/run/reboot-required`), and at most once a day, so that a host which asks again after each start does not go round in circles.
- After an update of the service in the same window, never during one, and never while one waits to be finished.
- Not while a system's update is installing: the kit would go on, but its owner would see nothing.
- The service comes back by itself (`restart: unless-stopped`), and the updater looks whether it is well and says so.

Everything else on that host restarts too, a proxy for instance. The page and the README say so. With the switch off the page still shows "the server needs a restart, since 3 days". A host with another system than Ubuntu or Debian does not have this file; then it says "not known".

Proxmox's nodes are not the updater's business. The README names Proxmox's own way.

## 12. What is Proxmox's, and what is general

| General | Proxmox's |
|---|---|
| kit with repair and kernel, windows, who works, the door, emergencies, page, updater | whether a VM answers (`agent_ping`), and switching it off and on if it does not come back (`power_off`, `runs`) |
| restart from inside | "template behind": on EC2 it is the AMI |

On EC2 nothing has to change as long as the instance gets its workspace with the Docker socket, as `triple-c-guest` does it. The updater works on any host with Docker Compose. A service on ECS with a database on RDS would need another one; releases and signature would be the same.

## 13. What cannot be enforced

**Whoever has a system is root in it, also in the VM.** They can stop the kit, put packages on hold, change what it reports, or say that all is well when nothing was done. No software in that VM can prevent it, and this design does not pretend to.

What the service can hold to is what does not depend on the machine's word:

- it lets nobody in through itself, and an admin can stop the VM;
- an update that never reports back counts as failed, and in an emergency the system stays locked;
- a rebuild from a new template and image gives a VM that is known.

So updates protect people from holes and from forgetting. **They are no proof against an owner who does not want them.** Against that one there are only the network's rules around the VM, and people. The page says "as the system reports it" above the list.

More security points:

1. **Facts are untrusted.** At most 8 KiB, closed fields, numbers with limits, versions of at most 64 characters from a fixed alphabet. Errors are words from a list of ours. Nothing that a system said goes into the log.
2. **Package names of an emergency** go into a command. Each fits `[a-z0-9][a-z0-9+.-]{1,63}`, each version `[A-Za-z0-9.+:~-]{1,64}`, and each is an argument of its own, never a part of a script.
3. **The kit is root in the VM and nowhere else.** The container that starts it has no network and is gone after a second.
4. **The door is no wall inside the VM.** A tunnel that somebody built out of it themselves stays.
5. **Emergencies interrupt everybody.** Only admins, never API tokens, with the deadline's limits, and in the activity log.
6. **A bad update from Ubuntu** can break all systems in one night. Two together per platform make that slower, and the page shows failures. Counted is what did not come back from a window, and never what somebody has asked for. If that happens to systems of 3 different people with none coming back in between, windows stop on the platform and admins read it; "Go on" continues. **3 systems of one person stop the windows for that person's systems there**, until an update has worked in one of them: that also stops a bad update where only one person has systems, and nobody can stop those of others.

## Known limits

- Old images and templates stay until their owners rebuild. With snapshots they have to delete those first.
- An update at start takes some minutes, each time a system was off for more than a day, and with every new system. If it has begun, it can take more than 5.
- A system that is never started is never updated, and never dangerous either.
- A development server in a terminal counts as work, so such a system is updated after 7 days, and not before.
- Packages from sources that a person added are updated too. If one of these sources is broken, the rest is updated, and the page says "a package source does not answer".
- Systems that somebody connected by hand, without a machine of ours, are only shown.
- API tokens and Terraform know nothing of updates, for now.

## 14. What was not tried

**On a real VM on 26 December 2026** (task 1b of the plan; 2 cores, 4 GB): the way in, preparing, calling off, an update with a new Docker (59 s with the restart), one with nothing to do (11 s), a newer kernel, power cuts during containerd, docker.io and a kernel, the second without a network, and a kernel that does not start. All as described. A power cut in the workspace and a program that always looks old showed two faults. They were mended and tried again on a new VM the same day, together with packages that refuse and a refused restart (forced after 353 s): all as described. Then all 19 steps of the trial once more on another VM, with somebody else's installation when the restart is due and a kit that is killed alone: all as described. While systemd executes itself anew, `docker run` fails with 125 for a moment.

What was to be shown there:

1. The kit's way in: `nsenter` from a privileged container, `systemd-run`, and writing below `/usr/local/lib`.
2. That a kernel from `-security` really is installed in our VMs today, and used after a restart.
3. How long looking, downloading and installing take on an ordinary system, and how much is downloaded.
4. That deleted files in `/proc` find what an update leaves, and find nothing after a restart.
5. That asking the kit still works between the update of Docker and the restart. If not, the job only waits, and the boot id decides.
6. That the workspace, its connector and the owner's containers come back after a restart from inside.
7. A power cut while docker.io, containerd and the kernel are installed, and the repair after it.
8. A kernel that does not start: that the old one comes back by switching off and on.
9. Whether `/boot` is a disk of its own in our template.
10. That Ubuntu's timers right after a start only cost time.
11. That a kernel stays after a second restart, and that one from `unattended-upgrades` is used.
12. A power cut during the workspace's packages, and a `run` that arrives after `cancel`.
13. That updating the workspace harms none of the image's tools (Node, Docker's client, `coreutils-from-gnu`).

On a throwaway server (task 17): the whole updater. A good release, one whose migration fails, one that starts and is not well, a power cut, and a restart of the host.
