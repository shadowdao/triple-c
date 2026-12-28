"""What the tests of both scripts share: an account in a file, and the stand-in for `aws`."""

import json
import os
import signal
import struct
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
ACCOUNT = "111122223333"
CANONICAL = "099720109477"
UBUNTU = "ami-0aaaaaaaaaaaaaaaa"
OURS = [{"Key": "triple-c", "Value": "network"}, {"Key": "Name", "Value": "triple-c-systems"}]

READING = ("describe-", "get-", "list-", "wait")


def account():
    """One with things of other projects, which nothing may touch."""
    zone = {"State": "available", "ZoneType": "availability-zone", "OptInStatus": "opt-in-not-required"}
    return {
        "id": ACCOUNT, "last": 0, "ubuntu": UBUNTU,
        "images": [
            {"ImageId": UBUNTU, "OwnerId": CANONICAL, "Architecture": "x86_64", "State": "available",
             "RootDeviceName": "/dev/sda1", "Name": "ubuntu"},
            {"ImageId": "ami-0ffff", "OwnerId": ACCOUNT, "State": "available", "Name": "other"}],
        "snapshots": [{"SnapshotId": "snap-0ffff", "of": "ami-0ffff"}],
        "instances": [{"InstanceId": "i-0ffff", "State": {"Name": "running"}, "Tags": [],
                       "token": "other", "looks": 0, "said": ""}],
        "buckets": [{"Name": "of-another-project", "keys": ["x"]}],
        "availability_zones": [{"ZoneName": "us-west-2" + letter, **zone} for letter in "cab"]
        + [{"ZoneName": "us-west-2-lax-1a", **zone, "ZoneType": "local-zone"}],
        "vpcs": [{"VpcId": "vpc-0ffff", "CidrBlock": "10.83.0.0/16", "Tags": []}],
        "subnets": [{"SubnetId": "subnet-0ffff", "VpcId": "vpc-0ffff", "CidrBlock": "10.83.0.0/24"}],
        "security_groups": [{"GroupId": "sg-0ffff", "VpcId": "vpc-0ffff", "IpPermissions": []}],
        "internet_gateways": [{"InternetGatewayId": "igw-0ffff",
                               "Attachments": [{"VpcId": "vpc-0ffff"}]}],
        "route_tables": [{"RouteTableId": "rtb-0ffff", "VpcId": "vpc-0ffff", "Associations": [],
                          "Routes": []}],
        "policies": [], "cost tags": {"project": "Active"},
        "budgets": [{"BudgetName": "of-another-project", "Tags": []}],
        "users": [{"UserName": "somebody", "Tags": [], "attached": [], "keys": []}],
        "roles": [{"RoleName": "service", "attached": ["arn:aws:iam::aws:policy/Other"]}],
    }


OTHERS = account()


def program(kinds):
    """The head of a program for x86_64 with these program headers."""
    head = b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HHIQQQI", 2, 62, 1, 0, 64, 0, 0)
    head += struct.pack("<HHHHHH", 64, 56, len(kinds), 0, 0, 0)
    return head + b"".join(struct.pack("<I", kind) + bytes(52) for kind in kinds)


class AwsTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="triple-c-aws-test-")
        self.addCleanup(directory.cleanup)
        self.scratch = Path(directory.name)

    def begin(self, state=None):
        """A new account, and an empty list of calls."""
        self.root = Path(tempfile.mkdtemp(dir=self.scratch))
        (self.root / "bin").mkdir()
        (self.root / "tmp").mkdir()
        (self.root / "bin/aws").symlink_to(HERE / "tests/stand_in.py")
        # os.path.abspath, in the stand-in, does not follow that link.
        (self.root / "bin/sleep").symlink_to("/bin/true")
        self.write(state or account())

    def write(self, state):
        (self.root / "account").write_text(json.dumps(state))

    def account(self):
        return json.loads((self.root / "account").read_text())

    def script(self, name, *args, **environment):
        (self.root / "calls").write_text("")
        done = subprocess.run(
            ["bash", "-c", 'export SCRIPT=$$; exec "$0" "$@"', HERE / name, *args],
            env={"PATH": f"{self.root}/bin:/usr/bin:/bin", "TMPDIR": f"{self.root}/tmp", **environment},
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, timeout=60,
            preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
        self.output = done.stdout
        self.assertEqual(list((self.root / "tmp").iterdir()), [], "temporary files are left")
        self.assertNotIn("no stand-in", self.output)
        self.assertNotIn("Traceback", self.output)
        if keep := os.environ.get("KEEP_CALLS"):
            with open(keep, "a") as file:
                file.write((self.root / "calls").read_text())
        return done.returncode

    def calls(self):
        """Without the options that are the same for all."""
        calls = [json.loads(line) for line in (self.root / "calls").read_text().splitlines()]
        return [call[4:] if call[0] == "--region" else call for call in calls]

    def changes(self):
        return [call for call in self.calls() if not call[1].startswith(READING) and call[1] != "presign"]

    def failures(self):
        """Ways to go wrong for each call of the run before, from its first change on. For
        one that only reads, an answer that is lost is the same as none."""
        calls, changes = self.calls(), self.changes()
        for number in range(calls.index(changes[0]) + 1, len(calls) + 1):
            yield f"before:{number}"
            if calls[number - 1] in changes:
                yield f"after:{number}"
                yield f"killed:{number}"

    def assert_others_untouched(self):
        now = self.account()
        for kind, things in OTHERS.items():
            if isinstance(things, list):
                for thing in things:
                    self.assertIn(thing, now[kind], self.output)
