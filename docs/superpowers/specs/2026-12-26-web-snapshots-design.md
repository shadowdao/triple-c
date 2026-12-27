# Snapshots of a system: go back to how it was

Status: checked twice, 2026-12-26. The user asked for snapshots on Proxmox and on AWS EC2. The roadmap puts Proxmox first; EC2 comes with the AWS phase. The user decided earlier that an admin can set limits for everybody, for a group and for a person. All other decisions here are **(mine)** and are for them to check.
*Read* means read in the source, with a link. *Assumed* means that only a real Proxmox can show it: [What was not tried](#13-what-was-not-tried) lists all of that. Nothing was run.

## Why

Claude works on a system with full rights. Sometimes it breaks it: a package upgrade goes wrong, or files are deleted. A rebuild helps only with the system disk, and keeps the broken files. A snapshot is a point to go back to, for both disks, taken before something risky.

## In short

1. At a system, **Snapshots** has one button, "Take a snapshot". It takes seconds on most storages, and the system goes on running.
2. "Go back" returns **both disks** to that moment. Everything done since then is lost. The snapshot itself stays, and can be used again. The system is switched off for it, and started again if it was running.
3. Only the **newest** snapshot can be gone back to. To reach an older one, the newer ones are deleted first.
4. Only the owner takes snapshots and goes back. An admin can see that there are some, and delete them.
5. Each system may have 2 by default. An admin changes that, down to 0, which switches snapshots off.
6. Memory is never saved, nothing is taken by itself, and nothing expires by itself.

**A snapshot is not a backup.** The page says it like this, beside the button and not behind a link:

> A snapshot is a bookmark on the same disk, not a copy. It helps if something in the system goes wrong. If the disk or the server breaks, or the system is deleted, the snapshot is lost with it. Push or copy elsewhere what you cannot lose.

| Term | Meaning |
|---|---|
| take, go back, delete | the three things that can be done; in code `take`, `restore`, `drop` |
| ours | a snapshot that the service took: its name in Proxmox is that of a row in the database |
| foreign | any other snapshot of the VM, made by an admin or a tool |
| between | what a system is after a rollback that began and was not seen to end well: its disks may be of two different moments |
| newest | the snapshot that nothing was taken after, ours or foreign |

## 1. How it is today

- A system is a VM, a linked clone of the platform's template. `scsi0` is the system disk and `scsi1` the data disk with `/home/claude` and `/workspace`. A rebuild replaces `scsi0`.
- `machines/rebuild.rs` refuses a VM that has any snapshot, and `machines/leftover.rs` destroys no old system disk while there is one. Both say that an admin has to remove it in Proxmox.
- The token has no right to take snapshots.
- Every change to a VM is a job. A job survives a restart of the service, and there is one at a time for each system. Its steps look at Proxmox before they act.

## 2. What Proxmox does

Links go to the source at one commit, so that they stay true. Versions: qemu-server 9.2.26, pve-guest-common 6.0.16, pve-storage 9.1.26, documentation 9.3.1.

### Calls and rights

| Call, below `/nodes/{node}/qemu/{vmid}` | Right | Notes |
|---|---|---|
| `GET snapshot` ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/API2/Qemu.pm#L6403)) | `VM.Audit` | also lists `current`, which is no snapshot; `snapstate` is there if one is unfinished |
| `POST snapshot` ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/API2/Qemu.pm#L6493)) | `VM.Snapshot` | `snapname`, `vmstate`, `description`; a task |
| `POST snapshot/{name}/rollback` ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/API2/Qemu.pm#L6696)) | `VM.Snapshot` or `VM.Snapshot.Rollback` | also `VM.PowerMgmt` if it changes whether the VM runs; a task |
| `DELETE snapshot/{name}` ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/API2/Qemu.pm#L6796)) | `VM.Snapshot` | a task |
| `GET snapshot/{name}/config` ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/API2/Qemu.pm#L6654)) | `VM.Audit` is enough | the VM's settings of then |
| `GET feature?feature=snapshot` ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/API2/Qemu.pm#L4562)) | `VM.Audit` | whether every disk of the VM is on a storage that can |

**`VM.Snapshot` is the one right that is new.** None of the three changes takes a digest, so the service cannot say "only if nothing has changed". It looks right before each call instead, as it does for destroying a VM.

A name is at most 40 characters, starts with a letter and has only letters, digits, `-` and `_` ([`pve-snapshot-name`](https://git.proxmox.com/?p=pve-common.git;a=blob;f=src/PVE/JSONSchema.pm)).

### Taking one

- With `vmstate=1` all of the VM's memory is written to the storage, in a volume of twice the memory and 500 MB more. Without it only the disks are kept.
- If the VM runs and its guest agent is on, Proxmox asks the agent to write everything to disk and hold still ([documentation](https://github.com/proxmox/pve-docs/blob/a253d3b3f2488a87286ff0e4b444b75ef9c2a970/qm.adoc#L1623)). A failure of that is only a warning ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/QemuConfig.pm#L324)).
- The disks are done one after the other. Proxmox pauses the VM meanwhile: `savevm-start` without a file ([source](https://github.com/proxmox/qemu-server/blob/f3896e47bef4c01587ecd38656f1ef22d4d40e3e/src/PVE/QemuConfig.pm#L383)) stops the VM and saves nothing ([Proxmox's patch for QEMU](https://github.com/proxmox/pve-qemu/blob/ce51aa70259dea60c09681d490aadf4dd4829c15/debian/patches/pve/0015-PVE-add-savevm-async-for-background-state-snapshots.patch#L566)). So both disks are of the same moment.
- The cloud-init drive is not part of it.

### Going back

[`snapshot_rollback`](https://github.com/proxmox/pve-guest-common/blob/72546145d88bc4321b1108c75eeab7fa1a297a64/src/PVE/AbstractConfig.pm#L1361) works in this order:

1. It asks the storage of **every** disk whether it can go back. If one cannot, it ends here, and nothing has changed.
2. It checks that nobody has the VM locked, stops the VM, and locks it as `rollback`.
3. It takes the disks back, one after the other. Right before each it [asks its storage once more](https://github.com/proxmox/pve-storage/blob/3ac027fd9fcd8fdfe6bb3acb1e4b58e8cd1cfde8/src/PVE/Storage.pm#L517) whether that disk can go back. So the words of step 1, "is not most recent snapshot", can also come when another disk is back already, for example because a timer on the server has taken ZFS snapshots meanwhile.
4. It puts the VM's settings of then in place of the present ones, and unlocks. The list of snapshots, the description and the unused disks stay as they are now.

If it fails in step 3 or 4 the lock stays, and one disk may be of then and the other of now.

**Can it be repeated after that?** Read for each storage:

| Storage | A second rollback after one that was cut off |
|---|---|
| ZFS, Ceph RBD | works: the same command again |
| qcow2 without a chain | the same command again; that a file cut off in the middle takes it is assumed |
| Btrfs | works: the new volume is made first, and then exchanged with the old one |
| LVM-thin | [removes the volume and makes it anew](https://github.com/proxmox/pve-storage/blob/3ac027fd9fcd8fdfe6bb3acb1e4b58e8cd1cfde8/src/PVE/Storage/LvmThinPlugin.pm#L400). Cut off in between, the volume is missing, and every further rollback fails at removing it |
| volume chains | the same: [on a directory](https://github.com/proxmox/pve-storage/blob/3ac027fd9fcd8fdfe6bb3acb1e4b58e8cd1cfde8/src/PVE/Storage/Plugin.pm#L1665) always; [on LVM](https://github.com/proxmox/pve-storage/blob/3ac027fd9fcd8fdfe6bb3acb1e4b58e8cd1cfde8/src/PVE/Storage/LVMPlugin.pm#L2171) Proxmox puts the old one back after an error, but not after a cut |

The content of the snapshot is not harmed in any of these cases. But on the last two, somebody with root may have to make the volume again before it can go on.

### Storages

| Storage | Snapshots | Which one can be gone back to |
|---|---|---|
| ZFS | yes | [only the newest](https://github.com/proxmox/pve-storage/blob/3ac027fd9fcd8fdfe6bb3acb1e4b58e8cd1cfde8/src/PVE/Storage/ZFSPoolPlugin.pm#L678) of the volume |
| LVM-thin, Ceph RBD, Btrfs | yes | any |
| directory with qcow2 | yes | any |
| volume chains, on LVM or a directory | yes | only the newest |
| directory with raw disks, plain LVM | no | |

ZFS goes further: `zfs rollback` could reach an older one only [by destroying all newer ones](https://openzfs.github.io/openzfs-docs/man/master/8/zfs-rollback.8.html). Proxmox does not do that. It does remove the snapshots of its own replication if they are in the way.

On a directory, taking or deleting a snapshot inside a qcow2 file [blocks a running VM](https://github.com/proxmox/pve-docs/blob/a253d3b3f2488a87286ff0e4b444b75ef9c2a970/pvesm.adoc#L91), for minutes with large disks and in extreme cases hours.

### What else touches snapshots

- **Deleting the VM** destroys its disks, and on ZFS (`zfs destroy -r`) and LVM-thin their snapshots with them.
- **Making a disk larger:** the snapshot keeps the old size, and going back brings that back. The service never changes a size, so this comes up only if an admin does it.
- **A new system disk** (a rebuild) leaves the old one in the snapshot, and Proxmox keeps it as an unused disk.
- **Template and clones:** a linked clone can have snapshots of its own. They do not touch the template, and the template needs none for them. Nothing here clones a system.
- **Backups** lock the VM. While one runs, the other three wait.

### Failing halfway

- **Taking:** Proxmox tidies up by itself after an error. If the task is killed, for example because the node loses power, the VM stays locked, and the snapshot is in the list with `snapstate: prepare`. **It is listed like that also while it is still being taken.**
- **Deleting:** [`snapshot_delete`](https://github.com/proxmox/pve-guest-common/blob/72546145d88bc4321b1108c75eeab7fa1a297a64/src/PVE/AbstractConfig.pm#L1159) locks the VM first and removes the disks' snapshots then. **An error there leaves the lock.** So deleting one that was cut off while it was taken fails at the disk that has none, and locks the VM again. With `force=1` such errors are only warnings, the entry goes, and the lock too.
- **A deletion that is cut off hides what was there before.** Proxmox sets `snapstate: delete` before the first disk, also with `force` and also for one that was `prepare`. With `force` it does not take the finished disks out of the entry either. So an ordinary deletion after that fails each time, and locks the VM again: only `force` helps. The same is left if the node dies while Proxmox tidies up after a snapshot that failed.
- **What `force` leaves**, if the storage really had something there and could not remove it: a snapshot of that disk that Proxmox does not list any more. On ZFS it is in the way of going back to an older one. On a volume chain it stays a part of the disk, and must not be removed by hand. On all storages it goes when the disk is destroyed.
- **Replication** refuses a deletion before anything is locked, until it has run again.
- Only root can take a lock away, with [`qm unlock`](https://github.com/proxmox/pve-docs/blob/a253d3b3f2488a87286ff0e4b444b75ef9c2a970/qm.adoc#L2551) on the node. The service never can.
- The service sees [only the tasks of its own token](https://github.com/proxmox/pve-manager/blob/ca3bcb0f76d464d365294baa4e571388a6f21912/PVE/API2/Tasks.pm#L27). A backup by root shows only as the lock `backup`. The end of its own task it can ask for by the task's name (UPID) at any time later.

### Space

A snapshot costs almost nothing when it is taken. It grows with everything that is changed or deleted afterwards, up to the full content of both disks. So a system with 2 snapshots can need three times its space.

**The space of one snapshot cannot be asked for.** For ZFS, Proxmox reports only [what the disk itself uses](https://github.com/proxmox/pve-storage/blob/3ac027fd9fcd8fdfe6bb3acb1e4b58e8cd1cfde8/src/PVE/Storage/ZFSPoolPlugin.pm#L590), without its snapshots. What can be asked is how much of the whole storage is free.

On a ZFS storage without "thin provision", a snapshot needs as much free space as the disk has content, [or it is refused](https://openzfs.github.io/openzfs-docs/man/master/7/zfsprops.7.html) (`refreservation`).

## 3. Approaches

| | A. Snapshots of the VM | B. Backups (`vzdump`, Proxmox Backup Server) | C. Copies made by the service |
|---|---|---|---|
| What it is | Proxmox's own, on the same storage | a full copy on another storage | a full clone of the VM, or an archive of `/workspace` |
| Time | seconds, mostly | minutes to hours | minutes to hours |
| Space | what changes afterwards | everything, or what is new with Backup Server | everything |
| Survives a broken disk | **no** | yes | only on another storage |
| Going back | off, seconds, on | the VM is replaced: new disks, new checks of whose it is | many new parts, and a clone needs a VMID and an address |
| Needs from the operator | one more right | a backup storage, `VM.Backup`, a plan for old ones | space |
| Fits EBS | yes | no: AWS Backup is another thing | no |

**A**, because "I want to go back to before lunch" is what people need while Claude works, and it has to be quick enough to be used each time. B answers another question, "the disk is gone". The operator can already set that up in Proxmox, for all systems at once, and the README says so. C is slower than both. An archive of `/workspace` alone would miss the installed packages, which are what usually breaks.

## 4. What is taken

**No memory, ever. (mine)** Memory holds what the service takes care never to write to a disk: chosen secrets, variables, git tokens, the credential for shared memory. A snapshot with memory would put them on the storage, and going back would bring them to life after they were withdrawn. It would also cost twice the memory, and the VM would wake up with the wrong time. The service always sends `vmstate=0`, and there is no switch for it.

**The system runs on. (mine)** Terminals stay open, and everything stands still for a moment. The result is like a computer whose plug was pulled just after it had saved its files: file systems and databases can handle that. If the repositories and the script of a new system are still waiting to begin, it is refused: "Its set-up has not begun yet." Somebody who wants to be quite sure stops the system first, and then takes one; that is allowed. On a directory with qcow2 the system can stand still for long and lose its connection; it comes back by itself. The README says so.

The person may give it a name of at most 60 characters. Without one it is called by its time. **The name stays in the service's database.** In Proxmox a snapshot is called `tcw` and its id without dashes, and the description says that the service made it.

## 5. Who may do what

| | Take | Go back | Delete | See |
|---|---|---|---|---|
| Owner | yes | yes | yes | all |
| Admin | no | no | yes | how many, and since when; no names |
| Team manager | no | no | no | nothing |
| API token | no | no | no | nothing |

- An admin does not go back for somebody else: it destroys that person's work of hours or days, and only they know what that is. An admin may delete, because the space belongs to everybody and a full storage stops all systems.
- A manager sees nothing of members' systems today, and snapshots do not change that.
- API tokens reach no systems at all today. Terraform sets only the limit.
- Somebody else's snapshot is "not found", like somebody else's system.

## 6. Going back

### What happens

1. The page says what will be lost and asks for the system's name, as for deleting a system: the files since then are gone for good. It also says that the snapshot stays.
2. **The service checks while the system still runs**, and refuses with "Nothing was changed":
   - the snapshot is there, complete and the newest;
   - the system's own two disks are where they should be;
   - **the VM's settings of then and of now are the same**, network card, devices and further disks included. Only cores, memory and protection may differ, because the service sets those itself; and a few that Proxmox writes by itself (`parent`, `description`, `meta`, `vmgenid`, unused disks). If something else differs: "An administrator has changed the machine since this snapshot (`net0`), and going back would undo that. Ask them, or delete the snapshot." Putting such things right would mean to guess what the admin wants.
3. It shuts the system down gently, and after 90 seconds pulls the plug. **Always itself, before the rollback**, because Proxmox gives the system only a moment.
4. It saves that the system is **between**, and only then asks Proxmox to go back.
5. It sees the good end of that task, looks at the settings once more, and sets protection, cores and memory. Now the system is no longer between.
6. It starts the system if it was running. A system that was stopped stays stopped. The room for a running system is kept all the time, so it cannot happen that there is none left at the end. If it cannot be started all the same, for example because the server has too little memory, the job ends: "The system went back, but could not be started." It is then stopped like any other.

All terminals end, with what runs in them. Whoever has a page of a [port](2026-12-26-web-ports-design.md) open signs in to it anew; its address stays.

### Between two moments

A system disk of then with a data disk of now can destroy files when it starts. So one rule stands above the others: **a system that is between is never started by the service, whoever asks and however long ago it was.** It is a column of the machine and not of the job, and every start looks at it.

It ends in two ways only:

- A rollback whose good end was seen, in this job or a later one.
- Proof that nothing was touched. The mark was set by this job, it made one call only, and one of these holds:
  - Proxmox refused the call itself, with a 4xx or 501. Any other 5xx is no refusal: Proxmox lets the task go and may fail after that, and then the task runs without being in the list.
  - The task ended with "VM is locked (…)" as its whole text. Proxmox says that only before it locks anything itself.
  - The task ended badly, whatever it says, and the VM's settings, read after that and **within 30 seconds of the call**, show no lock. Proxmox writes the lock `rollback` before it touches the first disk, and leaves it after every error from then on. So without it nothing had begun, unless somebody took it away in these seconds, or everything went back: the last write takes it away too, and an error may follow. **Therefore the VM must also have the same `vmgenid` as before the call.** Proxmox makes a new one with that last write. If it is new, and the VM comes from this snapshot, everything went back, whatever the task said. A VM without `vmgenid` has only the first two proofs. This rule also decides for "not the newest" and "not there": the same words come before the first disk and between two.

If the service sees the lock `rollback` although its own rollback is over, somebody has begun another one in Proxmox. It waits for that, and then asks for yet another `vmgenid`: without one that rollback was cut off and unlocked, and the system stays between.

After the 30 seconds a missing lock proves nothing: somebody may have removed it. The price is that a refusal which the service sees only later, because it was away, leaves the system between though nothing had happened. A text about a lock *file* or a storage's lock is never a proof by itself, since both also come after the first disk. The README forbids scripts on the server that remove locks by themselves.

**One task for each request.** The service does not try again by itself after a task that ended badly. If there is no proof, the job **ends**, and does not wait for an admin. The system is "Failed": "Going back was cut off, so the system is not started: its disks may be of two different moments. An administrator has to look at it first. Then go back again, or delete the system." Both are possible then, and nothing else: no start, no rebuild, no new snapshot, and no deletion of the one that is needed. After a later way back that ends well, the owner starts it.

### What is of the past afterwards, and what is not

| | After going back |
|---|---|
| Files, packages, Docker's containers and volumes | of then |
| **Security updates** | of then: what was installed since has to be installed again |
| Claude's own sign-in, in the home folder | of then. It may have expired; Claude then asks to sign in again |
| Tokens that somebody wrote into a file | of then: **one that was deleted from a file is there again**. If it was revoked where it came from, it does not work |
| The system's credential for the service | the same: see below |
| Chosen secrets, variables, git access | of now: they are given to each new terminal and never stored in the system |
| Credential for shared memory | withdrawn with the terminals; a new terminal gets a new one |
| Enforced settings for Claude Code | the files are of then until the first terminal starts: the service writes them anew before each one |
| Notes in shared memory, set-up, ports, limits | of now: they are in the service's database |
| Firewall and network card | of now: Proxmox keeps the rules apart, and going back is refused if the card is another one |
| Time | of now: the VM starts afresh and takes it from the server |
| Address, VMID | the same |
| The snapshot | still there |

### The credential

Only a rebuild gives a system a new credential, and a system with snapshots is not rebuilt. So every snapshot has the credential that is in use, and the connector calls again by itself.

**Nothing that was revoked becomes valid.** Whether a credential is good is decided in the database, which does not go back. If a system was disconnected in an emergency, going back is allowed, and the system stays shut out: only a rebuild lets it in. That gives a good way out after a break-in: go back to before it, delete the snapshots, rebuild.

If the two ever differ, for example after an old backup of the database was restored, the system does not connect. It never happens that an old credential is accepted.

### No snapshot is taken by itself

- **Not before going back.** On ZFS the new snapshot would itself be the newest, and going back would be impossible. A dialog that says clearly what is lost is honest; a safety net that exists only on some storages is not.
- **Not before a rebuild.** It would keep the old system disk, and the rebuild refuses systems with snapshots. A rebuild already goes back by itself if the new machine does not work.
- **Not on a schedule**, for now. It needs rules for what is deleted when, and it would hide the newest snapshot that a person took: they could go back to theirs only after deleting the automatic ones. Backups by the operator fit better there. If it is asked for later, it is a small addition: the same job, asked for by a clock.

### Only the newest, on every storage

ZFS forces it. LVM-thin and others could do more, but then the page would behave differently from platform to platform, and going back to an older one leaves branches that nobody can picture. One rule holds everywhere: only the newest has "Go back". An older one has the text "Delete the newer ones first to go back to this one." There is no "delete all newer ones and go back" in one step, because that destroys several things with one click.

A **foreign** snapshot that is newer is in the way too. The service never deletes one, and says that an admin has to. If there is none, but an admin went back to an older one in Proxmox, the text is "An administrator has gone back to another snapshot in Proxmox."

## 7. Limits

- **`max_snapshots`, for each system**, beside the other limits: for everybody, for a group, for a person. Of several groups the highest counts, as for all limits. Default **2** (one to rely on and one before the next risk), from 0 to 10. 0 means none can be taken; those that exist stay, and can be gone back to and deleted.
- It counts for each system and not for each person, because the space depends on the system.
- **Snapshots do not count toward the limit for data disks.** Their size cannot be measured, and a guess would refuse people for no reason they could see. The admin's page says beside the limit what 2 snapshots can cost.
- **None is taken if less than 10% is free** on a storage that holds one of the system's disks. A full storage stops the systems of everybody. This checks only the start: a snapshot that is there can still fill a storage. The README says that the operator has to watch the space.
- **Nothing expires.** The page shows the age. Deleting somebody's only way back without asking would be worse than the space.

## 8. What the operator has to do

A platform that is in use gets one more right, on the node:

```bash
pveum role modify TripleCVMs --append 1 --privs "VM.Snapshot"
```

Until then everything else works as before. The service says so in three places:

- **The platform's check** has a *warning*, not an error: "the token lacks the privilege VM.Snapshot on /pool/…, so nobody can take snapshots; everything else works", with that command. An error would call a platform broken that is not.
- **The page**, if somebody tries: "Snapshots are not switched on for this platform. An administrator can do that; Admin > Platforms > Check says how."
- **The README**, in "Add a platform" and in the notes on updating. `web/proxmox/README.md` has the right in the role for new platforms.

If a storage cannot do it, the message is another one: "The storage of this system cannot take snapshots."

Both are asked by the job's first step, about a second after the click, and not kept in the database. A saved answer would be wrong as soon as the operator changes something.

## 9. While it runs, and when something fails

Three new kinds of job. Taking and deleting leave the system's state as it is, "Running" or "Stopped", with a line below it: "Taking a snapshot". Going back has the state **Going back** (`restoring`) with its steps, and "Starting" at the end. During any of them, starting, stopping, rebuilding and deleting are refused as for every job.

**No job waits for an admin.** Each ends, says what it found, and leaves the system in a state from which there is a next step. So nobody is stuck with a job that never ends.

| What happens | What the service does | What the person sees |
|---|---|---|
| Proxmox refuses to take one | removes the row; does not try again | "No snapshot was taken", and why |
| Proxmox refuses to go back, and that is proven | starts the system again | "Nothing was changed", and why |
| Going back was cut off, or that cannot be ruled out | ends; the system is between | see section 6 |
| A task takes long, for hours if it has to | asks for its end by its name, and makes no second call | the step goes on |
| **The service restarts** | the same: the task's name is saved | the step goes on |
| The answer to a call is lost, and with it the task's name | waits until no task of its own runs for the VM, then looks at the list; going back is asked for again, if there is still no newer snapshot. After three calls without a known end it gives up | the step goes on |
| Taking was cut off | keeps the row as *broken* | "This one is not complete", with Delete only |
| Deleting was cut off, or failed halfway | keeps the row as *broken* | "It could not be deleted. An administrator has to look at the machine; then delete it again." |
| Something else has the VM locked, such as a backup | waits up to 10 minutes, then ends without having done anything | "Proxmox is busy with the machine, for example with a backup. Try again later." |
| The same, once the system was switched off for going back, or went back | waits up to 12 hours, and starts the system then | what is busy and since when; the admin sees the lock |
| Proxmox is away | waits; meanwhile an admin can have the system forgotten, as one that is being deleted | the step goes on |
| An admin deleted it in Proxmox | removes the row at the next job | "That snapshot is no longer in Proxmox" |

**"Why"** is one of a few sentences of ours: not the newest, no longer there, no room, replication has to run first, the VM is locked. Everything else is "Proxmox refused; the reason is in the service's log." Proxmox's own words name VMIDs and storages, and stay in the log.

**Deleting a broken one.** Proxmox's list says what is unfinished about it. `prepare` was never complete, and an ordinary deletion of it would fail and lock the VM: the service sends `force=1` at once, for its own row, if the list says `prepare`. **But Proxmox says `prepare` also while the snapshot is still being taken.** So the service first makes sure that the VM has no lock and that none of its own tasks runs there, and only then reads the list. Without the lock `snapshot` Proxmox [makes none complete](https://github.com/proxmox/pve-guest-common/blob/72546145d88bc4321b1108c75eeab7fa1a297a64/src/PVE/AbstractConfig.pm#L1023), so a `prepare` that is read in this order is final. If the lock or the tasks cannot be read, nothing is deleted. If the list shows it as complete, it is deleted in the ordinary way, whatever was saved before. **Right before the first call with `force` it saves with the row that this one was never complete** (`never_complete`), since Proxmox says `delete` from then on, whatever becomes of the call. With that saved, `force` is allowed for this row again, as long as the list shows it unfinished. `delete` without it is taken for one that was complete once, and whose deletion was cut off: it is deleted in the ordinary way again, which goes on where it stopped. If that keeps failing, an admin removes it with `qm delsnapshot VMID NAME --force`; the README has it. **One that Proxmox itself was tidying up when the node died** says `delete` too. The service saves that it was never complete if all three hold: it asked for it exactly once, that very task is known to have failed, and the list, read after that, says `delete`. The task completes a snapshot only at its very end, so one that has failed completed none. An administrator unlocks the VM (`qm unlock`), and the owner deletes the snapshot. If one of the three is not certain, there is no `force`, and the way is the one with `qm delsnapshot`. Never `force` for a complete one, and never for a foreign one.

**If the VM cannot be proven to be the system's any more**, because it was destroyed, lost a tag, or the token may not read it, each of the three jobs looks a few times and then ends: one that was being taken stays as *broken*, other rows stay as they are, and a system that is between stays so. Then the owner can delete the system, and if that fails too, an admin can have it forgotten, both as today.

**What the admin sees.** `/api/admin/systems` and the page name the lock (`rollback`, `snapshot` or `snapshot-delete`), when it was seen, and the VMID. That stays until a later look finds no lock, whatever is done with the system meanwhile. They say:

> Proxmox still has VM 123 locked (`rollback`). This can be right: the service cannot see tasks that others have begun. **First look in Proxmox**, at the VM under *Task History* and at the server's task list, whether a backup, a replication or another task of this VM still runs, and wait for it. Only if none does, unlock it on the server with `qm unlock 123`. Then the owner can try again.

For a lock with another name, such as `backup`, it says only that Proxmox is busy, and no command.

## 10. With the other things a person can do

- **Rebuild:** refused while there are snapshots: "This system has 2 snapshots. A rebuild gives it a new system disk, and they belong to the old one. Delete them first." For a foreign one the text of today stays. The alternative, deleting them silently, takes away the way back at the moment in which it matters most.
- **Take, shortly after a rebuild:** refused while the old system disk is still being removed: "The service is still tidying up after the rebuild. Try again in a few minutes." The snapshot would stop that work. If that work has failed, the text is "An old disk of a rebuild could not be removed yet. The service tries again once a day; an administrator can see why."
- **Start and stop:** no difference.
- **Disconnect:** snapshots stay.
- **A system that is between:** only going back again, and deleting the system.
- **Delete the system:** they are destroyed with it. The dialog says "Its 2 snapshots are destroyed too."
- **Forget a system** (admin): the rows go; in Proxmox nothing changes. It is also possible while one of these jobs is unfinished and Proxmox has been away for 10 minutes, as for a deletion; and a job for a snapshot after a failed deletion does not prevent it.
- **A blocked owner:** the system is not started after going back.
- **Restoring an old database:** snapshots taken since then are foreign to the service, and block a rebuild. An admin removes them in Proxmox. Rows whose snapshot is gone vanish at the next job.

## 11. API, Terraform, and EC2 later

| Route | Who | |
|---|---|---|
| `GET /api/systems/{id}/snapshots` | owner | `{"max": 2, "snapshots": [{"id", "label", "created_at", "state", "is_newest"}]}`, newest first |
| `POST /api/systems/{id}/snapshots` `{"label": "…"}` | owner | 202 with `id` |
| `POST /api/systems/{id}/snapshots/{snapshot}/restore` `{"name": "…"}` | owner | 202; the system's exact name |
| `DELETE /api/systems/{id}/snapshots/{snapshot}` | owner | 202 |
| `DELETE /api/admin/systems/{id}/snapshots/{snapshot}` | admin | 202 |
| `GET /api/admin/systems` | admin | each system also has `snapshots: [{"id", "created_at"}]` |

Activity log: `take_snapshot`, `restore_snapshot`, `delete_snapshot`, and how each ended. It has the snapshot's id and never its name, because admins read it.

**Limits:** `max_snapshots` may be left out when limits are set. Then the present value stays. If there is no row yet, it is what applies to that user or group at that moment, so nobody gets less by it. One exception: if an API token without the area `users` sets a user's limits, it is the number for everybody, in a group or not. The token can read back what was saved, and must not learn from it which group somebody is in. An older Terraform provider or script goes on working and changes nothing by accident.
**Terraform** gets `max_snapshots` in its three resources for limits, optional. There is no resource for a snapshot: it is an event in time, not a wanted state, and `terraform destroy` would take somebody's way back.

**EC2 is not built now**, but nothing here may be in its way. The jobs need four things of a platform: take under our id, list, go back, drop.

| | Proxmox | EBS |
|---|---|---|
| Both disks at one moment | one snapshot of the VM | [`CreateSnapshots`](https://aws.amazon.com/blogs/storage/taking-crash-consistent-snapshots-across-multiple-amazon-ebs-volumes-on-an-amazon-ec2-instance/) for the instance: one for each volume |
| Found again by our id | the name | a tag on each |
| Finished | the end of a task, in seconds | a state that is asked for, perhaps much later |
| Going back | the disk itself changes | [a snapshot never overwrites a volume](https://repost.aws/knowledge-center/restore-ec2windows-volume-from-snapshot): new volumes are made and take the place of the old ones |
| Which ones | the newest | any |
| If the disk is lost | gone too | still there |

From this follow four rules that cost nothing today. The row has our id, and nothing with a Proxmox word in it. `state` can be `taking` for a long time. After going back, the volumes are read again from the platform and never assumed. "Only the newest" and "lost with the disk" are said by the platform's side of the code, and not by the page alone.

## 12. Security

1. **No memory in a snapshot** (section 4). A test looks at every call for `vmstate=0`.
2. **Nothing revoked comes back** (section 6). Whether something is valid is decided in the database. Before the rollback, the terminals' credentials are withdrawn, and the cookies for ports.
3. **A secret in a file comes back.** The dialog says it: "Passwords and tokens that you have deleted from files since then are there again." The service cannot prevent this, since it does not know the files. Whoever wants to be rid of a secret revokes it where it came from, and deletes the snapshots.
4. **Old security updates.** The dialog says that updates since then are gone. The README recommends to update after going back.
5. **Never somebody else's VM.** Each call needs the proof that the VM is ours (tags, pool, node), not older than 10 seconds, as for every change today. The settings of then are compared with those of now before anything happens, and once more before the VM is started.
6. **Never two moments in one system.** Section 6: saved before the call, and every start looks at it.
7. **Never a foreign snapshot.** The name for each call is made from a row's id, and no name from the network ever gets into a path.
8. **One more right for the token.** `VM.Snapshot` lets whoever steals the token take, delete and go back, for all VMs in the pool. The token can already destroy these VMs, so it adds little: **going back without a trace on the machine** is new. It is still a reason to have only the service's VMs in that pool, which the README already says.
9. **Filling the storage.** Limited by number, by the 10% and by the 30 changes a minute that everybody has. Not fully prevented: 2 snapshots and a system that writes all day fill three times its disks.
10. **Names are text** from a person: checked like a system's name, shown only as text, not in logs, not in Proxmox.

## Known limits

- It is no backup.
- A snapshot does not include what is outside the system, such as a database elsewhere or what was pushed to git.
- Both disks go back together. Single files cannot be fetched from a snapshot. The way to do that is to copy them elsewhere before going back.
- Older ones can be reached only by deleting the newer ones.
- The page does not know of foreign snapshots until a job meets one.
- Nobody can say how much space one takes.
- With snapshots there is no rebuild, so also no newer template or image.
- A VM that Proxmox left locked needs somebody with root on the node. On LVM-thin and volume chains, going back that was cut off may need a repair by hand; the README has it.
- A system that is between keeps the work since the snapshot on its disks, if nothing was touched after all, but the service cannot know. An admin who has checked both disks can remove the mark; the README has how, and when it is wrong.
- After an admin has changed the machine's settings in Proxmox, older snapshots cannot be gone back to.
- **Snapshots that other tools make on ZFS** (`sanoid`, `zfs-auto-snapshot`) are not in Proxmox's list. The rollback is then refused only after the system was switched off, and it is started again. The README tells operators to leave the systems' disks out of such tools.

## 13. What was not tried

All of this is read in the source, and has to be seen on a real Proxmox before the release:

1. How long everything stands still when one is taken on ZFS, with an ordinary load, and whether the connection and terminals survive it.
2. That the guest agent of our template does hold the file systems still, with Docker running.
3. That a system comes back after the rollback, with its connector, its workspace and the right time.
4. What a task says that was killed between the two disks, and that a second rollback after `qm unlock` then works.
5. That `force=1` deletes one that was cut off while being taken, and what is left. The same for a deletion with `force=1` that is cut off itself.
6. That a token with `VM.Snapshot` on the pool gets all three calls through, and what exactly one without it is told.
7. The exact words of the refusals that the service recognizes: not the newest, no longer there, no room (ZFS without thin provisioning above all), replication. If one is not recognized, the lock decides, and only a task that ends more than 30 seconds after the call leaves the system between for nothing.
8. That the settings of then and of now really are the same for a system that nobody touched, so that going back is not refused for nothing.
9. That nothing is left on ZFS and on LVM-thin after a system with snapshots was deleted.
