# Snapshots of a system: go back to how it was

Status: 2026-12-26, not reviewed yet. The user asked for snapshots on Proxmox and on AWS EC2. The roadmap puts Proxmox first; EC2 comes with the AWS phase. The user decided earlier that an admin can set limits for everybody, for a group and for a person. All other decisions here are **(mine)** and are for them to check.
*Read* means read in the source, with a link. *Assumed* means that only a real Proxmox can show it: [What was not tried](#13-what-was-not-tried) lists all of that. Nothing was run.

## Why

Claude works on a system with full rights. Sometimes it breaks it: a package upgrade goes wrong, or files are deleted. A rebuild helps only with the system disk, and keeps the broken files. A snapshot is a point to go back to, for both disks, taken before something risky.

## In short

1. At a system, **Snapshots** has one button, "Take a snapshot". It takes seconds on most storages, and the system goes on running.
2. "Go back" returns **both disks** to that moment. Everything done since then is lost. The system is switched off for it, and started again if it was running.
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
3. It takes the disks back, one after the other.
4. It puts the VM's settings of then in place of the present ones, and unlocks. The list of snapshots, the description and the unused disks stay as they are now.

If it fails in step 3 the lock stays, and one disk may be of then and the other of now.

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

Proxmox tidies up by itself if taking one fails. If its task is killed, for example because the node loses power, the VM stays locked, and a new snapshot keeps `snapstate`. Only root can take the lock away, with [`qm unlock`](https://github.com/proxmox/pve-docs/blob/a253d3b3f2488a87286ff0e4b444b75ef9c2a970/qm.adoc#L2551) on the node. The service never can.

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

**The system runs on. (mine)** Terminals stay open, and everything stands still for a moment. The result is like a computer whose plug was pulled just after it had saved its files: file systems and databases can handle that. Somebody who wants to be quite sure stops the system first, and then takes one; that is allowed. On a directory with qcow2 the system can stand still for long and lose its connection; it comes back by itself. The README says so.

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

1. The page says what will be lost and asks for the system's name, as for deleting a system: the files since then are gone for good.
2. The service checks everything that can be checked while the system still runs: that the snapshot is there, complete and the newest.
3. It shuts the system down gently, and after 90 seconds pulls the plug. **Always itself, before the rollback**, because Proxmox gives the system only a moment. If the rollback is then refused, nothing is lost and the system is started again.
4. Proxmox goes back.
5. The service checks the machine: its tags, its two disks, no others, and its protection against deletion. Cores and memory are set to what the database says.
6. It starts the system if it was running. A system that was stopped stays stopped. The room for a running system is kept all the time, so it cannot happen that there is none left at the end.

All terminals end, with what runs in them. Whoever has a page of a [port](2026-12-26-web-ports-design.md) open signs in to it anew; its address stays.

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
| Firewall | of now: Proxmox keeps it apart from the VM's settings |
| Time | of now: the VM starts afresh and takes it from the server |
| Address, VMID | the same |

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

A **foreign** snapshot that is newer is in the way too. The service never deletes one, and says that an admin has to.

## 7. Limits

- **`max_snapshots`, for each system**, beside the other limits: for everybody, for a group, for a person. Of several groups the highest counts, as for all limits. Default **2** (one to rely on and one before the next risk), from 0 to 10. 0 means none can be taken; those that exist stay, and can be gone back to and deleted.
- It counts for each system and not for each person, because the space depends on the system.
- **Snapshots do not count toward the limit for data disks.** Their size cannot be measured, and a guess would refuse people for no reason they could see. The admin's page says beside the limit what 2 snapshots can cost.
- **None is taken if less than 10% of the platform's storage is free.** A full storage stops the systems of everybody. This checks only the start: a snapshot that is there can still fill a storage. The README says that the operator has to watch the space.
- **Nothing expires.** The page shows the age, and from 14 days on says "This one is old and may take a lot of space. Delete it if you do not need it." Deleting somebody's only way back without asking would be worse than the space.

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

Three new kinds of job. Taking and deleting leave the system's state as it is, "Running" or "Stopped", with a line below it: "Taking a snapshot". Going back has the state **Going back** (`restoring`) with its steps. During any of them, starting, stopping, rebuilding and deleting are refused as for every job.

| What happens | What the service does | What the person sees |
|---|---|---|
| Proxmox refuses to take one | removes the row; does not try again | "No snapshot was taken", and why |
| Proxmox refuses to go back | nothing has changed; starts the system again | "Nothing was changed", and why |
| Proxmox does not answer | asks again until it does | the step goes on |
| The answer to a call is lost, or **the service restarts** | waits for the task of the VM, then looks at the list | the step goes on |
| Taking was cut off | keeps the row as *broken* | "This one is not complete", with Delete only |
| The VM stays locked for 10 minutes and no task runs | waits, for as long as it takes, and goes on by itself once the lock is gone | "An administrator has to look at it"; the admin sees the VMID and `qm unlock` |
| Going back was cut off between the disks | as the line above, and then goes back once more: that is safe, since the system was not started in between | the same |
| An admin deleted it in Proxmox | removes the row at the next job | "That snapshot is no longer in Proxmox" |

How the service knows what has happened:

- **Taken:** the list has the name, without `snapstate`.
- **Deleted:** the list does not have it.
- **Gone back:** only the task's own good end proves it. `parent` in the VM's settings does not, since it has that value before as well. So if the end was not seen, it goes back again. That changes nothing as long as the VM has not run since, and the service starts it only after it has saved that the way back is complete.
- **Refused, nothing changed:** the task has failed **and** the VM is not locked. With the lock `rollback` it was cut off.

While the VM is locked, the service changes nothing on it. So deleting the system has to wait too.

## 10. With the other things a person can do

- **Rebuild:** refused while there are snapshots: "This system has 2 snapshots. A rebuild gives it a new system disk, and they belong to the old one. Delete them first." For a foreign one the text of today stays. The alternative, deleting them silently, takes away the way back at the moment in which it matters most.
- **Take, shortly after a rebuild:** refused while the old system disk is still being removed: "The service is still tidying up after the rebuild. Try again in a few minutes." The snapshot would stop that work.
- **Start and stop:** no difference.
- **Disconnect:** snapshots stay.
- **Delete the system:** they are destroyed with it. The dialog says "Its 2 snapshots are destroyed too."
- **Forget a system** (admin): the rows go; in Proxmox nothing changes.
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

**Limits:** `max_snapshots` may be left out when limits are set. Then the present value stays, or 2 if there is none. An older Terraform provider or script goes on working and changes nothing by accident.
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
5. **Never somebody else's VM.** Each call needs the proof that the VM is ours (tags, pool, node), not older than 10 seconds, as for every change today. After the rollback it is proven again before the VM is started, since its settings are of the past. A disk, card or device that is not ours stops the job.
6. **Never a foreign snapshot.** The name for each call is made from a row's id, and no name from the network ever gets into a path.
7. **One more right for the token.** `VM.Snapshot` lets whoever steals the token take, delete and go back, for all VMs in the pool. The token can already destroy these VMs, so it adds little: **going back without a trace on the machine** is new. It is still a reason to have only the service's VMs in that pool, which the README already says.
8. **Filling the storage.** Limited by number, by the 10% and by the 30 changes a minute that everybody has. Not fully prevented: 2 snapshots and a system that writes all day fill three times its disks.
9. **Names are text** from a person: checked like a system's name, shown only as text, not in logs, not in Proxmox.

## Known limits

- It is no backup.
- A snapshot does not include what is outside the system, such as a database elsewhere or what was pushed to git.
- Both disks go back together. Single files cannot be fetched from a snapshot. The way to do that is to copy them elsewhere before going back.
- Older ones can be reached only by deleting the newer ones.
- The page does not know of foreign snapshots until a job meets one.
- Nobody can say how much space one takes.
- With snapshots there is no rebuild, so also no newer template or image.
- A VM that Proxmox left locked needs somebody with root on the node.

## 13. What was not tried

All of this is read in the source, and has to be seen on a real Proxmox before the release:

1. How long everything stands still when one is taken on ZFS, with an ordinary load, and whether the connection and terminals survive it.
2. That the guest agent of our template does hold the file systems still, with Docker running.
3. That a system comes back after the rollback, with its connector, its workspace and the right time.
4. What Proxmox writes and leaves when a rollback is refused, and when its task is killed between the two disks. That a second rollback after `qm unlock` then works.
5. That one that was cut off while being taken can be deleted through the API. It may need `force`, which only an admin should use; then the text for *broken* has to say so.
6. That a token with `VM.Snapshot` on the pool gets all three calls through, and what exactly one without it is told.
7. How a ZFS storage without thin provisioning says that there is no room.
8. That nothing is left on ZFS and on LVM-thin after a system with snapshots was deleted.
