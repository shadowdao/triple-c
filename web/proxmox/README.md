# Setting up Proxmox

The service makes one VM for each system, on a node of a Proxmox VE 9 cluster. Each is a linked clone
of a template. In it, Docker runs the workspace image, and the [connector](../connector/README.md)
connects it to the service. A VM has two disks: `scsi0`, which a rebuild replaces, and `scsi1` with
`/home/claude` and `/workspace`, which stays until the system is deleted.

All commands here are for a root shell on the node. The names are examples: pool `triple-c-web`,
storage `local-zfs`, bridge `vmbr0`, template `9000`.

## What is needed

- **A pool for these VMs and nothing else.** The service's token can delete every VM in it. **Above all
  the service's own VM must not be in it.** The template belongs there.
- **Storage that hands out zeroed volumes** and can make linked clones: ZFS, LVM-thin, Ceph RBD, or a
  directory with qcow2, but without *Snapshots as Volume-Chain*. Not plain LVM, which cannot hold templates and shows in a new volume what was
  there before.
- **A bridge or VNet** from which VMs reach the service and the internet. While the template is built it
  also needs DHCP.
- **Addresses.** Either DHCP, or a range of fixed ones. Take that range out of what the DHCP server
  gives away, or two machines will have the same address one day.

Clones are on the node and storage of their template, so another node needs a template of its own, and
is another platform in the service.

## The pool and the token

```bash
pveum pool add triple-c-web

pveum role add TripleCVMs --privs "Pool.Audit VM.Allocate VM.Audit VM.Clone VM.Config.CPU VM.Config.Cloudinit VM.Config.Disk VM.Config.Memory VM.Config.Network VM.Config.Options VM.PowerMgmt VM.Snapshot VM.GuestAgent.Audit VM.GuestAgent.FileWrite"
pveum role add TripleCStorage --privs "Datastore.Audit Datastore.AllocateSpace"
pveum role add TripleCNetwork --privs "SDN.Use"

pveum user add triple-c@pve --comment "Triple-C Web"
pveum user token add triple-c@pve web --privsep 1
```

The last command shows the token's secret, once. In the service it is entered as
`triple-c@pve!web=<secret>`.

A token with `--privsep 1` can do what it **and** its user are both allowed, so both get each role. Keep
the single quotes: without them bash takes `!web` for something else.

```bash
pveum acl modify /pool/triple-c-web --users triple-c@pve --roles TripleCVMs
pveum acl modify /pool/triple-c-web --tokens 'triple-c@pve!web' --roles TripleCVMs
pveum acl modify /storage/local-zfs --users triple-c@pve --roles TripleCStorage
pveum acl modify /storage/local-zfs --tokens 'triple-c@pve!web' --roles TripleCStorage
pveum acl modify /sdn/zones/localnetwork/vmbr0 --users triple-c@pve --roles TripleCNetwork
pveum acl modify /sdn/zones/localnetwork/vmbr0 --tokens 'triple-c@pve!web' --roles TripleCNetwork
pveum user token permissions triple-c@pve web
```

For a VNet the last path is `/sdn/zones/<zone>/<vnet>`. If there is a role already,
`pveum role modify <role> --append 1 --privs "…"` adds to it, wherever that role is used.

`VM.Snapshot` is only for [snapshots](../README.md#snapshots), and everything else works without it. A role from
before them gets it with `pveum role modify TripleCVMs --append 1 --privs "VM.Snapshot"`.

The service also needs the certificate of the cluster's own CA, `/etc/pve/pve-root-ca.pem`, unless the
API has a public one.

## The template

On a machine with Docker, in `web/`, build the connector and copy it to the node with what else is
needed:

```bash
docker build -f connector/Dockerfile --output connector/dist .
tar -cf - proxmox/build-template.sh proxmox/ubuntu-cloud-image-key.asc proxmox/guest \
    proxmox/image connector/triple-c-connect.service connector/dist/triple-c-connector |
  ssh root@NODE 'mkdir -p /root/triple-c && tar -xf - --no-same-owner -C /root/triple-c'
```

Then on the node:

```bash
cd /root/triple-c
proxmox/build-template.sh 9000 --connector connector/dist/triple-c-connector \
  --storage local-zfs --bridge vmbr0 --pool triple-c-web
```

It downloads Ubuntu 26.04, checks its signature, starts it once to install Docker and the files in
`guest/`, removes what makes it one particular machine, and turns it into a template. It needs about
1 GB in `/var/tmp`, or where `TMPDIR` says, and installs nothing on the node. If it fails or is
interrupted, it removes the VM it made, and no other: a VMID that is taken is refused. Only if it is cut
off in the moment in which Proxmox creates the VM, an empty one can stay, which it then says.

`ubuntu-cloud-image-key.asc` is Ubuntu's public key for these images, "UEC Image Automatic Signing Key
<cdimage@ubuntu.com>", fetched from keyserver.ubuntu.com on 2026-12-23. The script accepts only a signature
of the key with the fingerprint that is written in it,
`D2EB 4462 6FDD C30B 513D 5BB7 1A5D 6C4C 7DB8 7C81`, whatever is in the file. If Ubuntu changes its key, both
have to be changed.

Nobody can sign in to these VMs: there is no password, and SSH is off.

**Updates.** In VMs that are there, they come in three ways:

- **Ubuntu's own**, by themselves each day: security updates, also new kernels. A new kernel is used only after a restart,
  and Ubuntu does not restart the VM. Docker and containerd are left out, since restarting Docker ends all terminals.
- **With the service's [updates](../README.md#updates-of-systems)**, at a time that is set there: all that Ubuntu has, and
  last of all Docker and containerd. Then the VM restarts, which also puts a new kernel into use.
- **With a rebuild**: the connector and the rest of the template.

So from time to time build a new template, under another VMID, and enter that in the service. Its page for admins then
says which systems still have the old one: it goes by the VMID, so a template that was changed under the same VMID is not
noticed. The old one can be deleted once no VM is a clone of it; Proxmox refuses before that.

## Keeping systems apart

Whoever has a system is root in its VM. Without more, that VM reaches your home or office network, the
other systems and the Proxmox login page.

**Best is a network of their own**, which changes nothing for the rest of the cluster: a VLAN or a VNet
(Datacenter → SDN) whose router lets the systems reach the internet and the service, and nothing else of
yours, neither the nodes nor their web interface. In the VNet turn on "Isolate Ports", or the systems
still see each other. Use the VNet as the bridge for the template and in the service, and give the token
its network role on the VNet's path. If you use a VLAN without a VNet, set the tag on the template's
network card after the build; VMs keep it:

```bash
qm set 9000 --net0 virtio,bridge=vmbr0,tag=30
```

**The other way is Proxmox's own firewall.** For each VM the service sets rules: nothing comes in; going
out, private networks are blocked but for the DNS servers and what you allow, all IPv6 is blocked, and
the VM cannot use the address of another. These rules do nothing until the firewall is on for the whole
datacenter, and it is off in a new installation. Turning it on concerns every node and every guest:

- All **nodes** then refuse incoming connections, except the web interface, SSH and consoles from their own
  network, and what the nodes need among each other. If you manage them from another network, or a node
  offers anything else, such as NFS, monitoring or a backup server, add rules for that first.
- **Other guests are concerned too, even those with their own firewall off.** All traffic that crosses a
  node's bridges then passes the node's connection tracking, which drops packets that belong to no
  connection it has seen from the start. A guest for which only one direction passes through the node
  loses connections: one behind a second router, a VPN gateway, a cluster with floating addresses. The
  node's option `nf_conntrack_allow_invalid` allows such packets; set it on every node first if you have
  such guests, or are not sure.
- Rules that somebody set for a guest and forgot begin to work.

Look at what is there, allow such packets on each node, then turn it on, and keep a shell on the node open:

```bash
pvesh get /cluster/firewall/rules
pvesh get /cluster/firewall/options
pvesh set /nodes/NODE/firewall/options --nf_conntrack_allow_invalid 1
pvesh set /cluster/firewall/options --enable 1
```

`pvesh set /cluster/firewall/options --enable 0` turns it off again.

Until one of these is done, only people you trust with your network should have a system.

## In a VM

| | |
|---|---|
| `triple-c-enrol.path`, `.service` | Take the file that the service sends through the guest agent, with a token that works once |
| `triple-c-data.service` | Mounts the data disk at `/data`. Docker does not start without it |
| `triple-c-workspace.service` | Starts Docker, pulls the image, fills an empty home folder and runs the container `workspace` |
| `triple-c-connect.service` | The connector. It does not start in a VM that was cloned from another system's |

To see what they say, on the node:

```bash
qm guest exec VMID -- journalctl -b --no-pager -n 50 -u 'triple-c*' -u docker
```

**A disk with anything on it is never formatted.** It has to be blank, and the service must have called
it new since the VM started. So if a VM is cut off in the second in which its new disk is being
formatted, its creation fails, and the system has to be created again.

On EC2 it need not be zero: a new encrypted disk there reads as noise. It is formatted if the service called it new, in the
first start of the instance, and nothing that `blkid` knows is on it.

A disk that carries another system's name is refused too, as is one that names none but has files.

**If the log says that the filesystem needs somebody to repair it**, Docker does not start until that is
done. Nobody can sign in, so it goes through the guest agent. Make a backup of the VM first: a repair can
lose files.

```bash
qm guest exec VMID --timeout 0 -- systemctl stop triple-c-workspace.service
qm guest exec VMID --timeout 0 -- fsck.ext4 -y /dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1
qm guest exec VMID -- systemctl start --no-block triple-c-workspace.service
```

`"exitcode" : 1` from the second means that it was repaired, 4 or more that it was not. Files that it
found without a name are in `/data/lost+found`.

## Tests

`tests/run.sh` needs neither Proxmox nor root.
