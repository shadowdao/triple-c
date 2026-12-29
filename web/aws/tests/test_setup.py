"""Tests of setup.sh, with a stand-in for AWS."""

import json
import os
import re
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from kit import ACCOUNT, HERE, OTHERS, OURS, AwsTest, account  # noqa: E402

INSTALLATION = "11111111-2222-4333-8444-555555555555"
OTHER = "99999999-2222-4333-8444-555555555555"
REGION = ("--region", "us-west-2")
ARN = f"arn:aws:iam::{ACCOUNT}:policy/triple-c-web-systems"


class PartsTest(AwsTest):
    def network(self, *args, **environment):
        return self.script("setup.sh", "network", *REGION, *args, **environment)

    def access(self, *args, installation=INSTALLATION, source="203.0.113.7", **environment):
        return self.script("setup.sh", "access", *REGION, "--installation", installation,
                           "--from", source, *args, **environment)

    def budget(self, *args, **environment):
        return self.script("setup.sh", "budget", "--mail", "admin@example.com", *args, **environment)

    def ready(self):
        """An account with the network."""
        self.begin()
        self.assertEqual(self.network("--make"), 0, self.output)

    def new(self, kind):
        return [one for one in self.account()[kind] if one not in OTHERS[kind]]

    def assert_whole_network(self):
        [vpc], [gateway], [table], [group] = (
            self.new(kind) for kind in ("vpcs", "internet_gateways", "route_tables", "security_groups"))
        self.assertEqual(gateway["Attachments"], [{"VpcId": vpc["VpcId"]}])
        self.assertIn({"DestinationCidrBlock": "0.0.0.0/0", "GatewayId": gateway["InternetGatewayId"]},
                      table["Routes"])
        self.assertEqual(len(table["Routes"]), 2)
        subnets = self.new("subnets")
        self.assertEqual([one["Zone"] for one in subnets], ["us-west-2a", "us-west-2b"])
        self.assertEqual(table["Associations"], [{"SubnetId": one["SubnetId"]} for one in subnets])
        self.assertEqual(group["IpPermissions"], [])
        for one in (vpc, gateway, table, group, *subnets):
            self.assertIn({"Key": "triple-c", "Value": "network"}, one["Tags"])
        for one in (table, group, *subnets):
            self.assertEqual(one["VpcId"], vpc["VpcId"])
        self.assert_others_untouched()


class FailureTest(PartsTest):
    def test_after_a_failure_at_any_call_it_goes_on(self):
        self.ready()
        failures = [*self.failures()]
        self.assertGreater(len(failures), 40)
        for fail in failures:
            with self.subTest(fail):
                self.begin()
                self.assertNotEqual(self.network("--make", FAIL=fail), 0, self.output)
                self.assert_others_untouched()
                self.assertIn("not finished", self.output)
                self.assertEqual(self.network("--make"), 0, self.output)
                self.assert_whole_network()

    def test_after_a_failure_at_any_call_the_access_goes_on(self):
        self.ready()
        network = self.account()
        self.assertEqual(self.access("--make"), 0, self.output)
        failures, whole = [*self.failures()], self.account()
        self.assertGreater(len(failures), 10)
        for fail in failures:
            with self.subTest(fail):
                self.begin(network)
                self.assertNotEqual(self.access("--make", FAIL=fail), 0, self.output)
                self.assert_others_untouched()
                self.assertEqual(self.access("--make"), 0, self.output)
                self.assertEqual(self.account(), whole)


class SetupTest(PartsTest):
    # The network

    def test_the_network_is_made_once(self):
        self.ready()
        self.assert_whole_network()
        for one in self.new("subnets"):
            self.assertIn(one["SubnetId"], self.output)
        self.assertIn(self.new("security_groups")[0]["GroupId"], self.output)
        before = self.account()
        self.assertEqual(self.network("--make"), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.account(), before)
        self.assertIn("nothing to do", self.output)

    def test_what_is_made_was_said_before(self):
        self.begin()
        self.assertEqual(self.network(), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.account(), account())
        steps = [line[4:] for line in self.output.splitlines() if line.startswith("  + ")]
        self.assertEqual(self.network("--make"), 0, self.output)
        self.assertEqual(len(steps), len(self.changes()))
        done = [line.split("] ", 1)[1] for line in self.output.splitlines() if line.startswith("[")]
        self.assertEqual(done, steps)

    def test_a_network_that_somebody_changed_is_not_used(self):
        def inbound(state):
            state["security_groups"][-1]["IpPermissions"] = [{"IpProtocol": "tcp"}]

        def second(state):
            state["vpcs"].append(state["vpcs"][-1] | {"VpcId": "vpc-0b"})

        def route(state):
            state["route_tables"][-1]["Routes"][-1]["GatewayId"] = "igw-0b"

        def elsewhere(state):
            state["internet_gateways"][-1]["Attachments"] = [{"VpcId": "vpc-0b"}]

        for change, said in ((inbound, "inbound rule"), (second, "more than one VPC"),
                             (route, "sends everything to"), (elsewhere, "belongs to vpc-0b")):
            with self.subTest(change.__name__):
                self.ready()
                state = self.account()
                change(state)
                self.write(state)
                self.assertEqual(self.network("--make"), 1)
                self.assertIn(said, self.output)
                self.assertEqual(self.changes(), [])

    def test_a_vpc_with_a_copied_tag_is_not_touched(self):
        """Each has our tag; only with all the rest is it ours."""
        ours = {"VpcId": "vpc-0c", "CidrBlock": "10.83.0.0/16", "Tags": OURS}
        guest = {"SubnetId": "subnet-0c", "VpcId": "vpc-0c", "CidrBlock": "10.83.9.0/24"}
        for name, vpc, subnets in (("range", ours | {"CidrBlock": "10.0.0.0/8"}, []),
                                   ("name", ours | {"Tags": OURS[:1]}, []),
                                   ("subnets of others", ours, [guest])):
            with self.subTest(name):
                state = account()
                state["vpcs"].append(vpc)
                state["subnets"] += subnets
                state["security_groups"].append(
                    {"GroupId": "sg-0c", "VpcId": "vpc-0c", "IpPermissions": [], "Tags": OURS})
                self.begin(state)
                for run in (self.network, self.access):
                    self.assertEqual(run("--make"), 1)
                    self.assertIn("setup.sh did not make it", self.output)
                    self.assertEqual(self.account(), state)
                self.assertEqual(self.network("--list"), 0, self.output)
                self.assertIn("Leave it alone", self.output)
                self.assertNotIn("delete-", self.output)

    def test_nothing_comes_from_the_shell_of_whoever_runs_it(self):
        mine = self.scratch / "mine"
        mine.mkdir()
        (mine / "file").write_text("kept")
        shell = {"WORK": str(mine), "VPC": "vpc-0ffff", "GROUP": "sg-0ffff", "FOUND": "vpc-0ffff",
                 "SUBNETS": "subnet-0ffff", "ACCOUNT": "999988887777", "ROLE": "service", "MODE": "make",
                 "NEW": "1", "DOING": "1"}
        for args in ((), ("--list",), ("--make",)):
            self.known_tag()
            self.assertEqual(self.network(*args, **shell), 0, self.output)
            self.assertTrue((mine / "file").exists(), args)
            self.assertEqual(self.changes() != [], args == ("--make",))
        self.assert_whole_network()
        for run in (self.access, self.budget):
            for args in ((), ("--make",)):
                self.assertEqual(run(*args, **shell), 0, self.output)
                self.assertTrue((mine / "file").exists(), args)
        self.script("setup.sh", "budget", "--mail", "nobody", **shell)
        self.access(source="home", **shell)
        self.script("setup.sh", "access", *REGION, "--list", **shell)
        self.assertTrue((mine / "file").exists())
        self.assert_others_untouched()

    def test_the_list_of_the_network_says_how_it_goes(self):
        self.ready()
        self.assertEqual(self.network("--list"), 0, self.output)
        self.assertEqual(self.changes(), [])
        keys = {"vpcs": "VpcId", "internet_gateways": "InternetGatewayId", "route_tables": "RouteTableId",
                "subnets": "SubnetId", "security_groups": "GroupId"}
        for kind, key in keys.items():
            for one in self.new(kind):
                self.assertRegex(self.output, f"delete-.* {one[key]}")
            for one in OTHERS[kind]:
                self.assertNotIn(one[key], self.output)
        self.begin()
        self.assertEqual(self.network("--list"), 0)
        self.assertIn("There is nothing", self.output)

    # The access

    def test_the_access_is_made_once_and_without_a_key(self):
        self.ready()
        self.assertEqual(self.access("--make"), 0, self.output)
        [user], [policy] = self.new("users"), self.new("policies")
        self.assertEqual((user["UserName"], user["attached"]), ("triple-c-web", [ARN]))
        for one in (user, policy):
            self.assertEqual({tag["Key"]: tag["Value"] for tag in one["Tags"]},
                             {"triple-c": "access", "triple-c-installation": INSTALLATION})
        self.assertNotIn("create-access-key", [call[1] for call in self.calls()])
        self.assertNotIn("create-login-profile", [call[1] for call in self.calls()])
        self.assertIn("Create access key", self.output)
        self.assert_others_untouched()
        before = self.account()
        self.assertEqual(self.access("--make"), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.account(), before)

    def test_without_make_the_whole_policy_is_shown(self):
        self.ready()
        before = self.account()
        self.assertEqual(self.access(), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.account(), before)
        for word in ("ec2:TerminateInstances", INSTALLATION, "203.0.113.7/32", "a user triple-c-web"):
            self.assertIn(word, self.output)

    def policy(self):
        [policy] = self.new("policies")
        return policy["versions"][policy["DefaultVersionId"]]

    def test_the_policy_is_about_our_things_only(self):
        self.ready()
        self.assertEqual(self.access("--make"), 0, self.output)
        policy = self.policy()
        text = json.dumps(policy)
        for word in ("REGION", "ACCOUNT", "INSTALLATION", "SUBNETS", "GROUP"):
            self.assertNotIn(f'"{word}"', text)
            self.assertNotIn(f"{word}:", text)
            self.assertNotIn(f"/{word}", text)
        statements = {one["Sid"]: one for one in policy["Statement"]}
        self.assertEqual(len(statements), len(json.loads((HERE / "policy.json").read_text())["Statement"]))
        for name, one in statements.items():
            self.assertEqual(one["Effect"], "Allow")
            self.assertEqual(one["Condition"]["IpAddress"], {"aws:SourceIp": ["203.0.113.7/32"]})
            if name != "Look":
                self.assertNotEqual(one["Resource"], "*")
        base = f"arn:aws:ec2:us-west-2:{ACCOUNT}:"
        self.assertEqual(statements["RunOnlyInOurNetwork"]["Resource"],
                         [base + "subnet/" + one["SubnetId"] for one in self.new("subnets")]
                         + [base + "security-group/" + self.new("security_groups")[0]["GroupId"]])
        self.assertEqual(statements["ChangeOnlyOurs"]["Condition"]["StringEquals"],
                         {"aws:ResourceTag/triple-c": "system",
                          "aws:ResourceTag/triple-c-installation": INSTALLATION})
        # What a stolen key could otherwise make expensive.
        disks = statements["RunOnlyWithSmallEncryptedDisks"]["Condition"]
        self.assertEqual(disks["NumericLessThanEquals"], {
            "ec2:VolumeSize": "200", "ec2:VolumeIops": "3000", "ec2:VolumeThroughput": "125"})
        self.assertEqual(disks["StringEquals"]["ec2:VolumeType"], "gp3")
        self.assertEqual(statements["RunOnlyMarkedSmallInstances"]["Condition"]["StringEquals"]["ec2:Tenancy"],
                         "default")
        # The budget counts by this tag, so nothing may be made without it.
        for name in ("RunOnlyMarkedSmallInstances", "RunOnlyWithSmallEncryptedDisks", "RunOnlyWithNewNetworkCards"):
            self.assertEqual(statements[name]["Condition"]["StringEquals"]["aws:RequestTag/triple-c"], "system")
        self.assertEqual(statements["RunOnlyOurImage"]["Resource"], "arn:aws:ec2:us-west-2::image/*")
        # AWS counts without white space.
        self.assertLess(len(json.dumps(policy, separators=(",", ":"))), 6144)

    def test_from_anywhere_has_no_condition_on_addresses(self):
        self.ready()
        self.assertEqual(self.access("--make", source="anywhere"), 0, self.output)
        self.assertNotIn("aws:SourceIp", json.dumps(self.policy()))

    def test_another_address_replaces_the_policy_and_shows_how(self):
        self.ready()
        self.assertEqual(self.access("--make"), 0, self.output)
        self.assertEqual(self.access(source="198.51.100.0/24,2001:db8::/48"), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertRegex(self.output, r"(?m)^-.*203\.0\.113\.7/32")
        self.assertRegex(self.output, r"(?m)^\+.*198\.51\.100\.0/24")
        for _ in range(7):  # AWS keeps five versions
            for source in ("198.51.100.0/24,2001:db8::/48", "203.0.113.7"):
                self.assertEqual(self.access("--make", source=source), 0, self.output)
        [policy] = self.new("policies")
        self.assertEqual(len(policy["versions"]), 1)

    def test_a_role_is_given_the_policy_and_no_user_is_made(self):
        self.ready()
        self.assertEqual(self.access("--role", "service", "--make", source="anywhere"), 0, self.output)
        self.assertEqual(self.new("users"), [])
        [role] = self.account()["roles"]
        self.assertEqual(role, {"RoleName": "service",
                                "attached": ["arn:aws:iam::aws:policy/Other", ARN]})
        self.assertNotIn("Create access key", self.output)
        self.assertEqual(self.access("--role", "service", "--make", source="anywhere"), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.access("--role", "nobody", "--make"), 1)
        self.assertIn("there is no role", self.output)

    def test_what_others_made_under_these_names_is_left_alone(self):
        self.ready()
        network = self.account()
        self.assertEqual(self.access("--make"), 0, self.output)
        whole = self.account()
        for kind in ("users", "policies"):
            for tags in ([], [{"Key": "triple-c-installation", "Value": INSTALLATION}],
                         [{"Key": "triple-c", "Value": "access"},
                          {"Key": "triple-c-installation", "Value": OTHER}]):
                with self.subTest(kind=kind, tags=tags):
                    state = json.loads(json.dumps(whole))
                    state[kind][-1]["Tags"] = tags
                    if kind == "users":
                        state["policies"] = network["policies"]
                    self.begin(state)
                    self.assertEqual(self.access("--make"), 1)
                    self.assertEqual(self.changes(), [])
                    self.assertEqual(self.account(), state)

    def test_an_answer_that_is_unclear_is_not_taken_for_nothing_there(self):
        self.ready()
        self.assertEqual(self.access("--make"), 0, self.output)
        number = [call[1] for call in self.calls()].index("get-policy") + 1
        self.assertEqual(self.access("--make", FAIL=f"before:{number}"), 1)
        self.assertEqual(self.changes(), [])

    def test_the_list_of_the_access_says_how_it_goes(self):
        self.ready()
        self.assertEqual(self.access("--make"), 0, self.output)
        state = self.account()
        state["users"][-1]["keys"] = ["a-key-that-is-not-real"]
        state["roles"][0]["attached"].append(ARN)
        self.write(state)
        self.assertEqual(self.script("setup.sh", "access", *REGION, "--list"), 0, self.output)
        self.assertEqual(self.changes(), [])
        for command in ("delete-access-key --user-name triple-c-web --access-key-id a-key-that-is-not-real",
                        f"detach-user-policy --user-name triple-c-web --policy-arn {ARN}",
                        "delete-user --user-name triple-c-web",
                        f"detach-role-policy --role-name service --policy-arn {ARN}",
                        f"delete-policy --policy-arn {ARN}"):
            self.assertIn(command, self.output)
        state["users"][-1]["Tags"] = []
        self.write(state)
        self.assertEqual(self.script("setup.sh", "access", *REGION, "--list"), 0, self.output)
        self.assertNotIn("delete-user", self.output)
        self.assertIn("not from this script", self.output)

    def test_there_is_no_access_without_a_network(self):
        self.begin()
        self.assertEqual(self.access("--make"), 1)
        self.assertIn("setup.sh network", self.output)
        self.assertEqual(self.changes(), [])

    # The budget

    def known_tag(self, status="Inactive"):
        state = account()
        state["cost tags"]["triple-c"] = status
        self.begin(state)

    def test_the_budget_counts_only_ours_and_is_made_once(self):
        self.known_tag()
        self.assertEqual(self.budget(), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertIn("active", self.output)
        self.assertEqual(self.budget("--make"), 0, self.output)
        self.assertEqual(self.account()["cost tags"], {"project": "Active", "triple-c": "Active"})
        self.assert_others_untouched()
        [budget] = self.new("budgets")
        self.assertEqual(budget["BudgetLimit"], {"Amount": "50", "Unit": "USD"})
        self.assertEqual(budget["TimeUnit"], "MONTHLY")
        tags = budget["FilterExpression"]["And"][0]["Tags"]
        self.assertEqual(tags["Key"], "user:triple-c")
        self.assertEqual([(one["Notification"]["NotificationType"], one["Notification"]["Threshold"])
                          for one in budget["mails"]],
                         [("ACTUAL", 80), ("ACTUAL", 100), ("FORECASTED", 100)])
        for one in budget["mails"]:
            self.assertEqual(one["Subscribers"],
                             [{"SubscriptionType": "EMAIL", "Address": "admin@example.com"}])
        self.assertEqual(self.budget("--make", "--amount", "40"), 0, self.output)
        self.assertEqual(self.changes(), [])
        self.assertIn("of 50 dollars", self.output)
        self.assertEqual(self.script("setup.sh", "budget", "--list"), 0, self.output)
        self.assertIn("delete-budget", self.output)

    def test_the_budget_counts_every_value_that_the_tag_is_given(self):
        given = set(re.findall(r"tags (image[a-z-]*)\)", (HERE / "build-image.sh").read_text()))
        given |= set(re.findall(r"Key=triple-c,Value=([a-z-]+)", (HERE / "setup.sh").read_text()))
        given |= set(re.findall(r'RequestTag/triple-c": "([a-z]+)"', (HERE / "policy.json").read_text()))
        self.assertEqual(given, {"system", "image", "image-build", "network", "access", "budget"})
        self.known_tag("Active")
        self.assertEqual(self.budget("--make"), 0, self.output)
        self.assertEqual([call[1] for call in self.changes()], ["create-budget"])
        [budget] = self.new("budgets")
        self.assertEqual(set(budget["FilterExpression"]["And"][0]["Tags"]["Values"]), given)

    def test_there_is_no_budget_before_aws_knows_the_tag(self):
        self.begin()
        for args in ((), ("--make",)):
            self.assertEqual(self.budget(*args), 1)
            self.assertEqual(self.account(), account())
            self.assertIn("24 hours", self.output)
            self.assertIn("run this again", self.output)

    def test_there_is_no_budget_if_the_tag_could_not_be_made_active(self):
        self.known_tag()
        self.assertEqual(self.budget("--make", BAD="cost tag"), 1)
        self.assertEqual(self.new("budgets"), [])

    def test_a_budget_of_somebody_else_is_left_alone(self):
        self.known_tag()
        self.assertEqual(self.budget("--make"), 0, self.output)
        state = self.account()
        state["budgets"][-1]["Tags"] = []
        self.write(state)
        self.assertEqual(self.budget("--make"), 1)
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.script("setup.sh", "budget", "--list"), 1)
        self.assertNotIn("delete-budget", self.output)

    def test_arguments_are_checked_before_anything_is_done(self):
        access = ("access", *REGION, "--installation", INSTALLATION, "--from")
        for args in (
            (), ("everything",), ("network",), ("network", "--region"), ("network", "--region", "x y"),
            ("network", *REGION, "--make", "--list"), ("network", *REGION, "--mail", "a@example.com"),
            access[:-1], ("access", *REGION, "--from", "anywhere"),
            ("access", *REGION, "--installation", "*", "--from", "anywhere"),
            (*access, "anywhere", "--role", "a/b"),
            ("budget",), ("budget", "--mail", "nobody"), ("budget", "--mail", "a@example.com", "--amount", "x"),
        ):
            with self.subTest(args):
                self.begin()
                self.assertNotEqual(self.script("setup.sh", *args), 0)
                self.assertEqual(self.calls(), [])
        self.ready()
        for source in ("192.168.1.4", "10.0.0.0/8", "home", "203.0.113.7,", "203.0.113.7/24", "100.64.0.1"):
            with self.subTest(source):
                self.assertEqual(self.access("--make", source=source), 1)
                self.assertEqual(self.changes(), [])


if __name__ == "__main__":
    unittest.main()
