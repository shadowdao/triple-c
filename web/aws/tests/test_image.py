"""Tests of build-image.sh and in-the-instance.sh, with a stand-in for AWS."""

import base64
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from kit import ACCOUNT, HERE, OTHERS, OURS, AwsTest, account, program  # noqa: E402

PROXMOX = HERE.parent / "proxmox"


def with_network():
    state = account()
    state["vpcs"].append({"VpcId": "vpc-0a", "CidrBlock": "10.83.0.0/16", "Tags": OURS})
    state["subnets"].append({"SubnetId": "subnet-0a", "VpcId": "vpc-0a", "CidrBlock": "10.83.0.0/24",
                             "Tags": OURS})
    state["security_groups"].append({"GroupId": "sg-0a", "VpcId": "vpc-0a", "IpPermissions": [],
                                     "Tags": OURS})
    return state


class BuildTest(AwsTest):
    def setUp(self):
        super().setUp()
        self.connector = self.scratch / "connector"
        self.connector.write_bytes(program([1, 1]))

    def build(self, *args, state=None, subnet="subnet-0a", group="sg-0a", region="us-west-2",
              **environment):
        self.begin(state or with_network())
        return self.script("build-image.sh", "--region", region, "--subnet", subnet, "--group", group,
                           "--connector", str(self.connector), *args, **environment)

    def left(self):
        """What there is that costs money and was not there before."""
        now = self.account()
        return [one["InstanceId"] for one in now["instances"]
                if one["State"]["Name"] != "terminated" and one not in OTHERS["instances"]
                and one["InstanceId"] != "i-0ffff"] \
            + [one["Name"] for one in now["buckets"] if one not in OTHERS["buckets"]] \
            + [one["ImageId"] for one in now["images"] if one not in OTHERS["images"]] \
            + [one["SnapshotId"] for one in now["snapshots"] if one not in OTHERS["snapshots"]]

    def at_each_call(self, *ways):
        """Something goes wrong at each call. Nothing of the run is left, or the script
        says what is. Returns how many runs named something."""
        self.assertEqual(self.build("--make"), 0, self.output)
        calls = self.calls()
        first = calls.index(self.changes()[0]) + 1
        self.assertGreater(len(calls), 20)
        named = 0
        # Before that nothing was made yet, and one way is enough.
        runs = [("before", number) for number in range(1, first)] if "before" in ways else []
        for how, number in runs + [(how, number) for how in ways
                                   for number in range(first, len(calls) + 1)]:
            with self.subTest(how=how, call=calls[number - 1][:2], number=number):
                code = self.build("--make", FAIL=f"{how}:{number}")
                self.assert_others_untouched()
                left = self.left()
                if " is ready" in self.output:
                    image = [one for one in left if one.startswith(("ami-", "snap-"))]
                    self.assertEqual(len(image), 2)
                    left = [one for one in left if one not in image]
                else:
                    self.assertNotEqual(code, 0)
                if left:
                    # Only if AWS was away for good.
                    self.assertIn(how, ("away", "lost"), self.output)
                    self.assertNotEqual(code, 0)
                    self.assertNotIn("nothing of this run is left", self.output)
                    self.assert_named(left)
                    named += 1
                elif "AWS shows no instance" in self.output:
                    self.assertIn("run-instances", calls[number - 1])
                    self.assertIn("--list", self.output)
                elif "removing what this run made" in self.output and how not in ("away", "lost"):
                    self.assertIn("nothing of this run is left", self.output)
        return named

    def assert_named(self, left):
        """By its ID, or if AWS never told it, with a command that finds it."""
        mark = re.search(r"bucket triple-c-image-(\w+)", self.output)[1]
        by_run = f"--filters Name=tag:triple-c-run,Values={mark}"
        for one in left:
            if one.startswith("i-"):
                self.assertTrue(f"--instance-ids {one}" in self.output
                                or f"describe-instances {by_run}" in self.output, self.output)
            elif one.startswith("ami-"):
                self.assertTrue(f"--image-id {one}" in self.output
                                or f"describe-images --owners self {by_run}" in self.output, self.output)
            elif one.startswith("snap-"):  # goes with its image, or is in the list
                self.assertRegex(self.output, "--delete-associated-snapshots|describe-images|--list")
            else:
                self.assertIn(f"s3 rb s3://{one} --force", self.output)


class FailureTest(BuildTest):
    def test_after_a_failure_at_any_call_nothing_is_left(self):
        self.assertEqual(self.at_each_call("before"), 0)

    def test_after_an_answer_that_was_lost_nothing_is_left(self):
        self.assertEqual(self.at_each_call("after"), 0)

    def test_after_an_interruption_nothing_is_left(self):
        self.assertEqual(self.at_each_call("killed"), 0)


class AwayTest(BuildTest):
    def test_what_is_left_is_said_when_aws_does_not_answer_any_more(self):
        self.assertGreater(self.at_each_call("away"), 10)

    def test_what_is_left_is_said_when_only_the_last_call_still_worked(self):
        self.assertGreater(self.at_each_call("lost"), 10)


class ImageTest(BuildTest):
    def test_an_image_is_made_and_nothing_else_stays(self):
        self.assertEqual(self.build("--make"), 0, self.output)
        state = self.account()
        [image] = [one for one in state["images"] if one["OwnerId"] == ACCOUNT and "Tags" in one]
        self.assertEqual(image["State"], "available")
        self.assertIn({"Key": "triple-c", "Value": "image"}, image["Tags"])
        self.assertIn(f"image {image['ImageId']} is ready", self.output)
        [snapshot] = [one for one in state["snapshots"] if one not in OTHERS["snapshots"]]
        self.assertEqual(self.left(), [image["ImageId"], snapshot["SnapshotId"]])
        self.assert_others_untouched()
        # The same version as on Proxmox.
        template = (PROXMOX / "build-template.sh").read_text()
        self.assertEqual(image["Description"], re.search(r'^DESCRIPTION="(.*)"$', template, re.M)[1])

    def test_without_make_nothing_changes(self):
        self.assertEqual(self.build(), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.account(), with_network())
        for word in (ACCOUNT, "subnet-0a", "sg-0a", "m7i-flex.large", "bucket", "snapshot", "--make"):
            self.assertIn(word, self.output)

    def test_the_instance_has_no_way_in_and_leaves_nothing(self):
        self.assertEqual(self.build("--make"), 0, self.output)
        [run] = [call for call in self.calls() if call[1] == "run-instances"]
        text = " ".join(run)
        for part in ("HttpTokens=required", "HttpPutResponseHopLimit=1", "Encrypted=true",
                     "--instance-initiated-shutdown-behavior stop", "SubnetId=subnet-0a,Groups=sg-0a"):
            self.assertIn(part, text)
        self.assertEqual(text.count("DeleteOnTermination=true"), 2)
        for word in ("--key-name", "--iam-instance-profile"):
            self.assertNotIn(word, text)
        [access] = [call for call in self.calls() if call[1] == "put-public-access-block"]
        self.assertEqual(access[-1].count("=true"), 4)

    def test_what_goes_wrong_in_the_instance_makes_no_image(self):
        for bad, said in (("inside", "what went wrong"), ("silent", "did not say how it went"),
                          ("removed", "removed the instance"), ("another mark", "did not say how")):
            with self.subTest(bad):
                self.assertEqual(self.build("--make", BAD=bad), 1)
                self.assertIn(said, self.output)
                self.assertNotIn("create-image", [call[1] for call in self.calls()])
                self.assertEqual(self.left(), [])

    def test_an_image_that_aws_could_not_make_is_removed(self):
        self.assertEqual(self.build("--make", BAD="image"), 1)
        self.assertEqual(self.left(), [])

    def test_ubuntu_must_be_from_its_makers(self):
        for change in ({"OwnerId": "999988887777"}, {"Architecture": "arm64"}, {"State": "pending"}):
            with self.subTest(change):
                state = with_network()
                state["images"][0] |= change
                self.assertEqual(self.build("--make", state=state), 1)
                self.assertEqual(self.changes(), [])

    def test_only_the_network_for_systems_is_used(self):
        for name, arguments in (("subnet of others", {"subnet": "subnet-0ffff"}),
                                ("group of others", {"group": "sg-0ffff"}),
                                ("unknown", {"subnet": "subnet-0b"})):
            with self.subTest(name):
                self.assertEqual(self.build("--make", **arguments), 1)
                self.assertEqual(self.changes(), [])
        state = with_network()
        state["security_groups"][-1]["IpPermissions"] = [{"IpProtocol": "-1"}]
        self.assertEqual(self.build("--make", state=state), 1)
        self.assertIn("lets something in", self.output)
        self.assertEqual(self.changes(), [])

    def test_a_network_with_a_copied_tag_is_not_used(self):
        for change in ({"CidrBlock": "10.0.0.0/8"}, {"Tags": OURS[:1]}):
            with self.subTest(change):
                state = with_network()
                state["vpcs"][-1] |= change
                self.assertEqual(self.build("--make", state=state), 1)
                self.assertIn("setup.sh did not make it", self.output)
                self.assertEqual(self.changes(), [])

    def test_a_directory_of_whoever_runs_it_is_not_deleted(self):
        mine = self.scratch / "mine"
        mine.mkdir()
        (mine / "file").write_text("kept")
        for args in ((), ("--make",)):
            for fail in (":0", "before:1", "before:9"):
                self.build(*args, FAIL=fail, WORK=str(mine))
                self.assertTrue((mine / "file").exists(), (args, fail))
        self.assertEqual(self.script("build-image.sh", "--region", "us-west-2", "--list", WORK=str(mine)), 0)
        self.assertTrue((mine / "file").exists())

    def test_everything_that_costs_has_the_tag_for_the_budget(self):
        self.assertEqual(self.build("--make"), 0, self.output)
        tagged = []
        for call in self.calls():
            for text in call:
                for kind in re.findall(r"ResourceType=([a-z-]+),Tags=\[{Key=triple-c,Value=image", text):
                    tagged.append(kind)
            if call[1] == "create-bucket":
                self.assertIn("Tags=[{Key=triple-c,Value=image-build}", call[-1])
        self.assertEqual(sorted(tagged), ["image", "instance", "network-interface", "snapshot", "volume"])

    def test_the_first_region_needs_no_name_for_its_bucket(self):
        self.assertEqual(self.build("--make", region="us-east-1"), 0, self.output)

    def test_arguments_are_checked_before_anything_is_done(self):
        text = self.scratch / "text"
        text.write_text("#!/bin/sh\n")
        good = ["--region", "us-west-2", "--subnet", "subnet-0a", "--group", "sg-0a",
                "--connector", str(self.connector)]
        for args in ([], good[2:], good[:-2], good[:-1], [*good, "--force"], [*good, "--make", "--list"],
                     ["--region", "../x", *good[2:]], [*good, "--subnet", "sg-0a"], [*good, "--group", "x"],
                     [*good, "--connector", str(text)], [*good, "--connector", "/nowhere"]):
            with self.subTest(args):
                self.begin(with_network())
                self.assertNotEqual(self.script("build-image.sh", *args), 0)
                self.assertEqual(self.calls(), [])

    def test_the_list_says_how_each_goes_and_removes_nothing(self):
        # Cut off for good, so that everything stays.
        self.assertNotEqual(self.build("--make", FAIL="away:22"), 0)
        self.assertTrue(self.left())
        state = self.account()
        state["images"].append({"ImageId": "ami-0b", "OwnerId": ACCOUNT, "State": "available",
                                "Name": "x", "looks": 0, "CreationDate": "2026-12-01",
                                "Tags": [{"Key": "triple-c", "Value": "image"},
                                         {"Key": "triple-c-run", "Value": "0123456789abcdef"}]})
        # Of others: a copied tag, and names that are only similar.
        state["images"].append(state["images"][-1] | {"ImageId": "ami-0c",
                                                      "Tags": [{"Key": "triple-c", "Value": "image"}]})
        mine, other = "0123456789abcdef", "triple-c-image-fedcba9876543210"
        state["buckets"] += [
            {"Name": "triple-c-image-uploads-of-other-project", "keys": ["x"]},
            {"Name": f"triple-c-image-{mine}", "keys": ["x"]},
            {"Name": other, "keys": ["x"], "Tags": [{"Key": "triple-c", "Value": "image-build"},
                                                    {"Key": "triple-c-run", "Value": mine}]}]
        self.write(state)
        self.assertEqual(self.script("build-image.sh", "--region", "us-west-2", "--list"), 0, self.output)
        self.assertEqual(self.changes(), [])
        others = ["ami-0c", "triple-c-image-uploads-of-other-project", f"triple-c-image-{mine}", other]
        for one in self.left():
            if one in others:
                self.assertNotIn(f"{one} --", self.output)
            else:
                self.assertRegex(self.output, f"(?m)^  aws .*{one}")
        self.assertIn("leave it alone", self.output)
        self.assertEqual(self.script("build-image.sh", "--region", "us-west-2", "--list", BAD="tags"), 0)
        self.assertIn("does not say whether it is from here", self.output)
        self.assertNotIn(f"s3://triple-c-image-{mine}", self.output)
        for other in ("i-0ffff", "ami-0ffff", "snap-0ffff", "of-another-project"):
            self.assertNotIn(other, self.output)
        # Not an empty list if AWS does not answer.
        for number in range(1, 5 + 1):
            self.assertNotEqual(self.script("build-image.sh", "--region", "us-west-2", "--list",
                                            FAIL=f"before:{number}"), 0)
        self.begin()
        self.assertEqual(self.script("build-image.sh", "--region", "us-west-2", "--list"), 0)
        self.assertIn("There is nothing", self.output)

    def test_what_the_readme_packs_is_all_that_the_scripts_want(self):
        text = (HERE / "README.md").read_text()
        names = re.search(r"^tar -czf \S+ (.*?)\n```$", text, re.M | re.S)[1].replace("\\\n", " ")
        connector = "connector/dist/triple-c-connector"
        self.assertIn(connector, names)
        there = self.scratch / "there"
        there.mkdir()
        subprocess.run(["bash", "-c", f"tar -cf - {names.replace(connector, '')} | tar -xf - -C {there}"],
                       cwd=HERE.parent, check=True)
        self.begin(with_network())
        self.assertEqual(self.script(there / "aws/build-image.sh", "--region", "us-west-2", "--subnet", "subnet-0a",
                                     "--group", "sg-0a", "--connector", str(self.connector), "--make"),
                         0, self.output)
        self.assertEqual(self.script(there / "aws/setup.sh", "access", "--region", "us-west-2", "--list"),
                         0, self.output)
        self.assertTrue((there / "aws/policy.json").exists())

    # What gets into the instance

    def files(self):
        """What cloud-init would write, from the user data."""
        data = (self.root / "user-data").read_text()
        self.assertLess(len(data), 16 * 1024 - 3000)  # a real link is longer
        found = re.findall(r"- path: (\S+)\n(?:    permissions: \S+\n)?    encoding: b64\n    content: (\S+)", data)
        run = re.search(r'in-the-instance.sh, "(\w+)", "(\w+)"\]', data)
        return {name: base64.b64decode(text) for name, text in found}, run[1], run[2]

    def test_the_archive_has_all_and_its_checksum_goes_another_way(self):
        self.assertEqual(self.build("--make"), 0, self.output)
        files, mark, checksum = self.files()
        sent = (self.root / "sent.tar").read_bytes()
        self.assertEqual(hashlib.sha256(sent).hexdigest(), checksum)
        self.assertEqual(files["/run/triple-c-image/in-the-instance.sh"],
                         (HERE / "in-the-instance.sh").read_bytes())
        self.assertIn(b"X-Amz-Signature", files["/run/triple-c-image/link"])
        self.assertNotIn("X-Amz-Signature", self.output)
        archive = tarfile.open(fileobj=io.BytesIO(sent))
        content = {one.name: archive.extractfile(one).read() for one in archive if one.isfile()}
        expected = {f"files/{one.name}": one.read_bytes() for one in (PROXMOX / "guest").iterdir()}
        expected["files/triple-c-connector"] = self.connector.read_bytes()
        expected["files/triple-c-connect.service"] = (
            HERE.parent / "connector/triple-c-connect.service").read_bytes()
        for name in ("install.sh", "clean.sh"):
            expected[name] = (PROXMOX / "image" / name).read_bytes()
        self.assertEqual(content, expected)

    def in_the_instance(self, spoil=False, fail="", snap=True, agent="there"):
        """Runs it with an archive whose scripts only say that they ran."""
        root = Path(tempfile.mkdtemp(dir=self.scratch))
        (root / "bin").mkdir()
        (root / "run").mkdir()
        archive = io.BytesIO()
        with tarfile.open(fileobj=archive, mode="w") as tar:
            for name in ("install.sh", "clean.sh"):
                text = f"echo {name} >>{root}/calls\n[ '{fail}' != {name} ]\n".encode()
                member = tarfile.TarInfo(name)
                member.size = len(text)
                tar.addfile(member, io.BytesIO(text))
        checksum = hashlib.sha256(archive.getvalue()).hexdigest()
        (root / "served").write_bytes(archive.getvalue() + (b"more" if spoil else b""))
        stubs = {
            "cloud-init": f"[ '{fail}' != cloud-init ]",
            "curl": f"cat >{root}/config; [ '{fail}' != curl ] || exit 22; cp {root}/served files.tar",
            "systemctl": ":", "sync": ":", "sleep": ":"}
        if snap:
            stubs["snap"] = f"""[ '{fail}' != "snap $1" ] || exit 1
case $1 in
  list) echo Name; [ {agent} = none ] || [ -e {root}/removed ] || echo amazon-ssm-agent 3 ;;
  remove) [ {agent} = stays ] || touch {root}/removed ;;
esac"""
        for name, text in stubs.items():
            (root / "bin" / name).write_text(f'#!/bin/bash\necho {name} "$@" >>{root}/calls\n{text}\n')
            (root / "bin" / name).chmod(0o755)
        script = root / "run/in-the-instance.sh"
        script.write_bytes((HERE / "in-the-instance.sh").read_bytes())
        (root / "run/link").write_text("https://s3.example/a-link")
        done = subprocess.run(["bash", script, "abc123", checksum], cwd="/", timeout=30,
                              env={"PATH": f"{root}/bin:/usr/bin:/bin", "CONSOLE": f"{root}/console"})
        self.assertEqual(done.returncode, 0)
        self.config = (root / "config").read_text() if (root / "config").exists() else ""
        self.console = (root / "console").read_text()
        return (root / "calls").read_text().splitlines()

    def test_in_the_instance_all_happens_in_order(self):
        calls = self.in_the_instance()
        self.assertEqual([call.split()[0] for call in calls],
                         ["cloud-init", "curl", "snap", "snap", "snap", "snap", "install.sh", "clean.sh", "sync",
                          "sleep", "systemctl"])
        self.assertEqual(calls[-1], "systemctl poweroff")
        self.assertEqual(self.console.count("\ntriple-c-image abc123 ok\n"), 3)
        self.assertEqual(self.config, 'url = "https://s3.example/a-link"\n')
        self.assertNotIn("a-link", self.console + "".join(calls))

    def test_the_ssm_agent_is_gone_or_there_is_no_image(self):
        self.assertIn("snap remove --purge amazon-ssm-agent", self.in_the_instance())
        self.assertNotIn("snap remove", " ".join(self.in_the_instance(agent="none")))
        self.assertIn("abc123 ok", self.console)
        for more in ({"agent": "stays"}, {"fail": "snap list"}, {"fail": "snap remove"}):
            with self.subTest(more):
                self.assertNotIn("install.sh", self.in_the_instance(**more))
                self.assertNotIn("abc123 ok", self.console)

    def test_nothing_of_another_archive_runs(self):
        calls = self.in_the_instance(spoil=True)
        self.assertNotIn("install.sh", calls)
        self.assertNotIn("clean.sh", calls)
        self.assertIn("triple-c-image abc123 failed", self.console)
        self.assertNotIn("abc123 ok", self.console)
        self.assertIn("not the one that was sent", self.console)
        self.assertEqual(calls[-1], "systemctl poweroff")

    def test_each_failure_in_the_instance_is_told(self):
        for fail in ("cloud-init", "curl", "install.sh", "clean.sh"):
            with self.subTest(fail):
                calls = self.in_the_instance(fail=fail)
                self.assertNotIn("abc123 ok", self.console)
                self.assertEqual(self.console.count("\ntriple-c-image abc123 failed\n"), 3)
                self.assertEqual(calls[-1], "systemctl poweroff")
                if fail != "clean.sh":
                    self.assertNotIn("clean.sh", calls)


if __name__ == "__main__":
    unittest.main()
