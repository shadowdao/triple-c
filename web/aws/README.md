# Setting up AWS

This prepares an AWS account for systems on EC2, and makes the image that they start from. What the service
does with it is under [A platform at AWS](../README.md#a-platform-at-aws).

Two scripts, both for a person who is signed in to AWS as an administrator. The service never gets these
rights. They run in **AWS CloudShell**, in the region where the systems will be.

| | |
|---|---|
| `setup.sh network` | A network for systems and nothing else |
| `build-image.sh` | The image (AMI) |
| `setup.sh access` | What the service may do in the account: a user, or a policy for a role that you have |
| `setup.sh budget` | Mails when systems cost more than you want |

**Each only shows what it would do, until you add `--make`.** With `--make` it shows the same and then does
it. With `--list` it shows what is there, and the commands that remove it; no script removes what is
finished. What others have in the account is never touched: everything carries a tag `triple-c`, and
something without it that has a name the scripts use makes them stop. So does a network that has the tag
and does not look like the one from here, such as after a copy of tags. The one exception is a role that you
name yourself: it is given the policy.

If a script is cut off, run the same command again. `setup.sh` goes on where it was.

## Bring the files there

On a machine with Docker, in `web/`:

```bash
docker build -f connector/Dockerfile --output connector/dist .
tar -czf triple-c-aws.tar.gz aws/*.sh aws/policy.json proxmox/guest proxmox/image \
    connector/triple-c-connect.service connector/dist/triple-c-connector
```

In CloudShell, *Actions*, *Upload file*, then:

```bash
mkdir triple-c && tar -xzf triple-c-aws.tar.gz -C triple-c && cd triple-c
```

## 1. The network

```bash
aws/setup.sh network --region us-west-2
aws/setup.sh network --region us-west-2 --make
```

It makes one VPC (`10.83.0.0/16`) with an internet gateway, a route table with a route to it, public subnets in
two zones, and a security group that lets nothing in and everything out. All of that is free of charge. At the
end it names the two subnets and the group, which the platform takes. Its first subnet is used; the other one
is for the day on which AWS has no room in the first one's zone.

AWS adds a default security group, route table and access list to each VPC, which nothing here uses.

Systems cannot reach each other through it, since none lets anything in.

## 2. The image

```bash
aws/build-image.sh --region us-west-2 --subnet subnet-… --group sg-… --connector connector/dist/triple-c-connector
```

and again with `--make`. It takes about a quarter of an hour. Keep the CloudShell window open and press a key
now and then: AWS ends a CloudShell in which nobody types for 20 to 30 minutes.

1. It asks AWS for Ubuntu 26.04 and checks that the image belongs to Ubuntu's makers (`099720109477`).
2. It puts the guest files and the connector into a private bucket, with a link that is good for an hour.
3. It starts an instance (`m7i-flex.large`) in the network above, without a role or a key pair. The instance
   updates Ubuntu, fetches the archive, **compares its SHA-256 before anything of it runs**, and does the same
   steps as the template for [Proxmox](../proxmox/README.md#the-template). It says on its console how that
   went and turns itself off.
4. It makes the image of the instance's disk, then removes instance and bucket.

The image and its snapshot stay. They are private to the account and cost at most $1 a month. An hour of the
instance is about 10 cents.

If anything fails or is interrupted, it removes what the run made. **What it could not remove it names, with
the command that does**, and ends with an error. If CloudShell itself is cut off there is nobody to do that:
the instance turns itself off after an hour at the latest, and `--list` shows what is left.

A new image does not change systems that are there. Delete an old one, with the commands of `--list`, when the
platform uses the new one.

## 3. The access

```bash
aws/setup.sh access --region us-west-2 --installation ID --from 203.0.113.7
```

and again with `--make`. `ID` is the installation's, which the page shows under *Admin*, *Platforms*, *Add a platform*, *AWS*, and `--from` the public address, or several with commas,
from which the service calls AWS. **When that address changes, AWS refuses everything** until you run
this with the new one. `--from anywhere` does without; then a stolen key works from everywhere.

It makes the user `triple-c-web`, without a password, and the policy `triple-c-web-systems` from
[policy.json](policy.json), which is shown before. If it is there and differs, the differences are
shown, and `--make` replaces it. One account has one of them, for one installation and one region.

**The access key you make yourself**, so that its secret is in no output: *IAM*, *Users*, `triple-c-web`,
*Security credentials*, *Create access key*, *Application running outside AWS*.

If the service itself runs in AWS, add `--role NAME` with the name of the role that it has there. Then that
role gets the policy, and there is no user and no key. The service must not call through a VPC endpoint if you
give `--from`: AWS does not see a public address there.

What the policy allows: looking at the instances, images and networks of this region, and at
which types its zones have; starting instances from an
image with our tag, of four small types on shared hosts, with encrypted disks of at most 200 GB and ordinary
speed (3,000 IOPS, 125 MiB/s), in this network, with new network cards; and starting, stopping and deleting those with this installation's tag. **It cannot limit how many
there are**: the platform's limit does that, and only for this service.

If you ran this before the types of the zones were part of it, run it again: until then the check of the platform
warns that it cannot see them.

Disks are encrypted with the region's default key for EBS. If somebody has set that to a key of your own, the
service also needs rights on that key, or systems do not start. Look with
`aws ec2 get-ebs-default-kms-key-id --region us-west-2`: `alias/aws/ebs` is AWS's own and needs nothing.

## 4. The budget

```bash
aws/setup.sh budget --mail admin@example.com
```

and again with `--make`. $50 a month, or `--amount`. It counts **only what has the tag `triple-c`**, so not what other
projects in the account cost, and credits are not taken off. Mails come at 80 % and 100 %, and when 100 % are to be
expected. It is a warning and stops nothing, and AWS counts only a few times a day.

**Run it a day after the image was built.** AWS counts by a tag only when it is active for costs, and lets it be made
active only when it has met it, up to 24 hours after the first thing with it. Before that the script says so and
makes nothing. It makes the tag active itself; costs from before are not counted, and it can take another
24 hours to begin. In an organization only the account that pays may do that.

What AWS does not attribute to something with a tag is not in it, which may be a part of the traffic.

## In a system

As [on Proxmox](../proxmox/README.md#in-a-vm), with three differences. The enrolment file comes through cloud-init,
once in an instance's life. And the data disk is found otherwise: of the disks of the model *Amazon Elastic Block
Store*, it is the one that does not carry the system. If there is not exactly one, Docker does not start. And it
need not be zero to be formatted, since a new encrypted disk reads as noise: the service must have called it new, which it
does in the first start of an instance only, and `blkid` must find nothing on it.

**Do not attach another EBS disk to a system, least of all a copy of its data disk, and do not replace its root
volume.** With a new one the machine takes this for its first start. A data disk that is in order is kept even then,
but one whose filesystem is damaged would be formatted.

Nobody can sign in, and there is no guest agent. What a system says when it starts is in the EC2 console under
*Get system log*. To get at the files of a damaged data disk, take a snapshot of it, make a disk of that, and attach it
to a machine of your own.

## Why scripts and not Terraform

A handful of calls that run once, in a shell that has AWS's program and nothing else to install. Terraform would
have to keep a state somewhere, and find it again when the network is to be removed; here the tag is enough. The
image cannot be made with it anyway.

## Tests

`tests/run.sh` needs no account and no network.
