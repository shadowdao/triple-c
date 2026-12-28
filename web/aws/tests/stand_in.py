#!/usr/bin/python3 -I
"""Stands in for AWS's program `aws`. It keeps an account in a file, records each call,
and knows no option that the scripts do not use. FAIL says at which call something goes
wrong, and how:

  before:N  the call fails and did nothing     after:N  it worked, the answer is lost
  killed:N  it worked, then the script is told to end
  away:N    this and all later ones fail       lost:N   it worked, and all later ones fail
"""
import json, os, signal, sys
import jmespath

root = os.path.dirname(os.path.dirname(os.path.abspath(sys.argv[0])))
args = sys.argv[1:]
bad = os.environ.get("BAD", "")
with open(root + "/calls", "a") as log:
    log.write(json.dumps(args) + "\n")
with open(root + "/calls") as log:
    number = len(log.readlines())
how, _, when = os.environ.get("FAIL", ":0").partition(":")
when = int(when)
if (how == "before" and number == when) or (how == "away" and number >= when) \
        or (how == "lost" and number > when):
    sys.exit("aws: [ERROR]: no connection")

# Options, each with its values.
options, words, key = {}, [], None
for arg in args:
    if arg.startswith("--"):
        key = arg[2:]
        options[key] = []
    elif key and key not in ("latest", "no-latest", "set-as-default", "delete-associated-snapshots"):
        options[key].append(arg)
        if key in ("region", "output"):
            key = None  # these come before the verb
    else:
        words.append(arg)
verb = " ".join(words)
state = json.load(open(root + "/account"))


def option(name):
    [value] = options[name]
    return value


def refuse(code):
    print(f"aws: [ERROR]: An error occurred ({code}) when calling an operation: no", file=sys.stderr)
    sys.exit(254)


def new_id(prefix):
    state["last"] += 1
    return f"{prefix}-{state['last']:017x}"


def pairs(text):
    """Key=a,Value=b"""
    return dict(pair.split("=", 1) for pair in text.split(","))


def tags_of(text):
    inside = text.split("[{", 1)[1].rsplit("}]", 1)[0]
    return [pairs(one) for one in inside.split("},{")]


def tags_for(kind):
    for text in options.get("tag-specifications", []):
        if text.startswith(f"ResourceType={kind},"):
            return tags_of(text)
    raise SystemExit("no tags for " + kind)


def has(thing, name, values):
    if name == "tag-key":
        return any(tag["Key"] in values for tag in thing.get("Tags", []))
    if name.startswith("tag:"):
        return any(tag["Key"] == name[4:] and tag["Value"] in values for tag in thing.get("Tags", []))
    found = {
        "subnet-id": lambda: [thing["SubnetId"]], "group-id": lambda: [thing["GroupId"]],
        "vpc-id": lambda: [thing["VpcId"]], "cidr-block": lambda: [thing["CidrBlock"]],
        "instance-id": lambda: [thing["InstanceId"]], "image-id": lambda: [thing["ImageId"]],
        "instance-state-name": lambda: [thing["State"]["Name"]],
        "internet-gateway-id": lambda: [thing["InternetGatewayId"]],
        "route-table-id": lambda: [thing["RouteTableId"]],
        "association.subnet-id": lambda: [one["SubnetId"] for one in thing["Associations"]],
        "state": lambda: [thing["State"]], "zone-type": lambda: [thing["ZoneType"]],
        "opt-in-status": lambda: [thing["OptInStatus"]],
    }[name]()
    return bool(set(found) & set(values))


def filtered(kind):
    things = state[kind]
    for text in options.get("filters", []):
        name, values = text.removeprefix("Name=").split(",Values=")
        things = [thing for thing in things if has(thing, name, values.split(","))]
    return things


def get(kind, key, value, code="NotFound"):
    for thing in state[kind]:
        if thing[key] == value:
            return thing
    refuse(code)


def in_vpc(kind, prefix, key, tag, **more):
    get("vpcs", "VpcId", option("vpc-id"))
    thing = {key: new_id(prefix), "VpcId": option("vpc-id"), "Tags": tags_for(tag), **more}
    state[kind].append(thing)
    return thing


def policy():
    return get("policies", "Arn", option("policy-arn"), "NoSuchEntity")


def iam_tags():
    return [pairs(text) for text in options["tags"]]


def document(name):
    return json.load(open(option(name).removeprefix("file://")))


def answer():
    if verb == "sts get-caller-identity":
        return {"Account": state["id"]}
    if verb == "ssm get-parameter":
        return {"Parameter": {"Value": state["ubuntu"]}}
    if words[1] == "wait":
        return {}
    # What is there
    if verb == "ec2 describe-images":
        if "image-ids" in options:
            return {"Images": [get("images", "ImageId", option("image-ids"))]}
        images = [one for one in filtered("images") if one["OwnerId"] == state["id"]]
        for image in images:
            if image["State"] == "pending":
                image["looks"] += 1
                if image["looks"] > 1:
                    image["State"] = "failed" if bad == "image" else "available"
        return {"Images": images}
    if verb == "ec2 describe-instances":
        found = filtered("instances")
        for one in found:
            # It says how it went, and is off a little later.
            one["looks"] += 1
            if one["looks"] > 1 and one["State"]["Name"] == "running":
                one["said"] = {"": "ok", "inside": "failed"}.get(bad, "")
            if one["looks"] > 2 and one["State"]["Name"] == "running":
                one["State"]["Name"] = "terminated" if bad == "removed" else "stopped"
        return {"Reservations": [{"Instances": [one]} for one in found]}
    if verb == "ec2 get-console-output":
        one = get("instances", "InstanceId", option("instance-id"))
        mark = [tag["Value"] for tag in one["Tags"] if tag["Key"] == "triple-c-run"][0]
        said = f"\r\ntriple-c-image {mark} {one['said']}\r\n" * 3 if one["said"] else ""
        if bad == "another mark":
            said = "\r\ntriple-c-image 0123456789abcdef ok\r\n"
        return {"Output": "[    0.0] Linux\r\nwhat went wrong\r\n" + said}
    if verb == "s3api list-buckets":
        return {"Buckets": state["buckets"]}
    if words[0] == "ec2" and words[1].startswith("describe-"):
        kind = words[1].removeprefix("describe-").replace("-", "_")
        things = filtered(kind)
        if "group-ids" in options:
            things = [get(kind, "GroupId", option("group-ids"))]
        name = {"availability_zones": "AvailabilityZones", "vpcs": "Vpcs", "subnets": "Subnets",
                "route_tables": "RouteTables", "internet_gateways": "InternetGateways",
                "security_groups": "SecurityGroups", "snapshots": "Snapshots"}[kind]
        return {name: things}
    # Building an image
    if verb == "s3api create-bucket":
        region = args[args.index("--region") + 1]
        place, tags = option("create-bucket-configuration").split("Tags=")
        if place != ("" if region == "us-east-1" else f"LocationConstraint={region},"):
            refuse("IllegalLocationConstraintException")
        state["buckets"].append({"Name": option("bucket"), "keys": [], "Tags": tags_of(tags)})
        return {}
    if words[0] == "s3api":
        bucket = get("buckets", "Name", option("bucket"), "NoSuchBucket")
        if words[1] == "get-bucket-tagging":
            if not bucket.get("Tags"):
                refuse("AccessDenied" if bad == "tags" else "NoSuchTagSet")
            return {"TagSet": bucket["Tags"]}
        if words[1] == "put-object":
            bucket["keys"].append(option("key"))
            with open(option("body"), "rb") as body, open(root + "/sent.tar", "wb") as sent:
                sent.write(body.read())
        elif words[1] == "delete-object":
            bucket["keys"] = [key for key in bucket["keys"] if key != option("key")]
        elif words[1] == "delete-bucket":
            if bucket["keys"]:
                refuse("BucketNotEmpty")
            state["buckets"].remove(bucket)
        elif words[1] != "put-public-access-block":
            sys.exit("no stand-in for " + verb)
        return {}
    if words[:2] == ["s3", "presign"]:
        print(words[2].replace("s3://", "https://s3.example/") + "?X-Amz-Signature=fake")
        return None
    if verb == "ec2 run-instances":
        for one in state["instances"]:
            if one["token"] == option("client-token"):
                return {"Instances": [one]}
        user_data = open(option("user-data").removeprefix("file://")).read()
        open(root + "/user-data", "w").write(user_data)
        one = {"InstanceId": new_id("i"), "State": {"Name": "running"}, "Tags": tags_for("instance"),
               "token": option("client-token"), "looks": 0, "said": ""}
        tags_for("volume"), tags_for("network-interface")
        state["instances"].append(one)
        return {"Instances": [one]}
    if verb == "ec2 terminate-instances":
        get("instances", "InstanceId", option("instance-ids"))["State"]["Name"] = "terminated"
        return {}
    if verb == "ec2 create-image":
        one = get("instances", "InstanceId", option("instance-id"))
        if one["State"]["Name"] != "stopped":
            refuse("IncorrectState")
        image = {"ImageId": new_id("ami"), "OwnerId": state["id"], "State": "pending", "looks": 0,
                 "CreationDate": "2026-12-28T00:00:00.000Z",
                 "Name": option("name"), "Description": option("description"), "Tags": tags_for("image")}
        state["images"].append(image)
        state["snapshots"].append({"SnapshotId": new_id("snap"), "of": image["ImageId"],
                                   "StartTime": "2026-12-28T00:00:00+00:00",
                                   "Tags": tags_for("snapshot")})
        return image
    if verb == "ec2 deregister-image":
        image = get("images", "ImageId", option("image-id"), "InvalidAMIID.NotFound")
        state["images"].remove(image)
        # AWS leaves it if it was not finished; at least that has to be reckoned with.
        if image["State"] == "available" and "delete-associated-snapshots" in options:
            state["snapshots"] = [one for one in state["snapshots"] if one["of"] != image["ImageId"]]
        return {}
    if verb == "ec2 delete-snapshot":
        one = get("snapshots", "SnapshotId", option("snapshot-id"), "InvalidSnapshot.NotFound")
        state["snapshots"].remove(one)
        return {}
    # The network
    if verb == "ec2 create-vpc":
        vpc = {"VpcId": new_id("vpc"), "CidrBlock": option("cidr-block"), "Tags": tags_for("vpc")}
        state["vpcs"].append(vpc)
        return {"Vpc": vpc}
    if verb == "ec2 create-internet-gateway":
        one = {"InternetGatewayId": new_id("igw"), "Attachments": [], "Tags": tags_for("internet-gateway")}
        state["internet_gateways"].append(one)
        return {"InternetGateway": one}
    if verb == "ec2 attach-internet-gateway":
        one = get("internet_gateways", "InternetGatewayId", option("internet-gateway-id"))
        get("vpcs", "VpcId", option("vpc-id"))
        if one["Attachments"]:
            refuse("Resource.AlreadyAssociated")
        one["Attachments"].append({"VpcId": option("vpc-id")})
        return {}
    if verb == "ec2 create-route-table":
        return {"RouteTable": in_vpc("route_tables", "rtb", "RouteTableId", "route-table",
                                     Associations=[], Routes=[{"GatewayId": "local",
                                                               "DestinationCidrBlock": "10.83.0.0/16"}])}
    if verb == "ec2 create-route":
        get("route_tables", "RouteTableId", option("route-table-id"))["Routes"].append(
            {"DestinationCidrBlock": option("destination-cidr-block"), "GatewayId": option("gateway-id")})
        return {"Return": True}
    if verb == "ec2 create-subnet":
        if any(one["CidrBlock"] == option("cidr-block") and one["VpcId"] == option("vpc-id")
               for one in state["subnets"]):
            refuse("InvalidSubnet.Conflict")
        return {"Subnet": in_vpc("subnets", "subnet", "SubnetId", "subnet",
                                 CidrBlock=option("cidr-block"), Zone=option("availability-zone"))}
    if verb == "ec2 associate-route-table":
        get("subnets", "SubnetId", option("subnet-id"))
        get("route_tables", "RouteTableId", option("route-table-id"))["Associations"].append(
            {"SubnetId": option("subnet-id")})
        return {}
    if verb == "ec2 create-security-group":
        return in_vpc("security_groups", "sg", "GroupId", "security-group", IpPermissions=[])
    # The access
    if verb == "iam get-policy":
        return {"Policy": policy()}
    if verb == "iam list-policy-tags":
        return {"Tags": policy()["Tags"]}
    if verb == "iam get-policy-version":
        return {"PolicyVersion": {"Document": policy()["versions"][option("version-id")]}}
    if verb == "iam list-policy-versions":
        return {"Versions": [{"VersionId": one, "IsDefaultVersion": one == policy()["DefaultVersionId"]}
                             for one in policy()["versions"]]}
    if verb == "iam create-policy":
        state["policies"].append({"Arn": f"arn:aws:iam::{state['id']}:policy/{option('policy-name')}",
                                  "Tags": iam_tags(), "DefaultVersionId": "v1",
                                  "versions": {"v1": document("policy-document")}})
        return {}
    if verb == "iam create-policy-version":
        name = f"v{int(max(policy()['versions'])[1:]) + 1}"
        policy()["versions"][name] = document("policy-document")
        policy()["DefaultVersionId"] = name
        return {}
    if verb == "iam delete-policy-version":
        if option("version-id") == policy()["DefaultVersionId"]:
            refuse("DeleteConflict")
        del policy()["versions"][option("version-id")]
        return {}
    if verb == "iam list-entities-for-policy":
        return {"PolicyRoles": [{"RoleName": one["RoleName"]} for one in state["roles"]
                                if option("policy-arn") in one["attached"]]}
    if words[0] == "iam":
        if verb == "iam create-user":
            state["users"].append({"UserName": option("user-name"), "Tags": iam_tags(),
                                   "attached": [], "keys": []})
            return {}
        kind, key = ("roles", "RoleName") if "role-name" in options else ("users", "UserName")
        one = get(kind, key, option("role-name" if kind == "roles" else "user-name"), "NoSuchEntity")
        if words[1] in ("get-user", "get-role"):
            return {}
        if words[1] == "list-user-tags":
            return {"Tags": one["Tags"]}
        if words[1] == "list-access-keys":
            return {"AccessKeyMetadata": [{"AccessKeyId": key} for key in one["keys"]]}
        if words[1].startswith("list-attached-"):
            return {"AttachedPolicies": [{"PolicyArn": arn} for arn in one["attached"]]}
        if words[1] in ("attach-user-policy", "attach-role-policy"):
            policy()
            if option("policy-arn") not in one["attached"]:
                one["attached"].append(option("policy-arn"))
            return {}
    # The budget
    if verb == "ce list-cost-allocation-tags":
        status = state["cost tags"].get(option("tag-keys"))
        return {"CostAllocationTags": [{"TagKey": option("tag-keys"), "Status": status}] if status else []}
    if verb == "ce update-cost-allocation-tags-status":
        change = pairs(option("cost-allocation-tags-status"))
        if change["TagKey"] not in state["cost tags"]:
            refuse("ValidationException")
        if bad == "cost tag":
            return {"Errors": [{"TagKey": change["TagKey"], "Code": "InternalFailure"}]}
        state["cost tags"][change["TagKey"]] = change["Status"]
        return {"Errors": []}
    if verb == "budgets create-budget":
        state["budgets"].append(document("budget") | {
            "mails": document("notifications-with-subscribers"),
            "Tags": [pairs(option("resource-tags"))]})
        return {}
    if verb == "budgets describe-budget":
        return {"Budget": get("budgets", "BudgetName", option("budget-name"), "NotFoundException")}
    if verb == "budgets list-tags-for-resource":
        name = option("resource-arn").rsplit("/", 1)[1]
        return {"ResourceTags": get("budgets", "BudgetName", name)["Tags"]}
    sys.exit("no stand-in for " + verb)


def as_text(value):
    """As the real program: lists of words on one line with tabs, `None` for nothing."""
    if isinstance(value, dict):
        sys.exit("a script should ask for less: " + " ".join(args))
    if isinstance(value, list):
        if any(isinstance(one, list) for one in value):
            for one in value:
                as_text(one)
        elif value:
            print("\t".join(map(str, value)))
    else:
        print(value)


result = answer()
json.dump(state, open(root + "/account", "w"))
if how == "after" and number == when:
    sys.exit("aws: [ERROR]: the connection was lost")
if how == "killed" and number == when:
    os.kill(int(os.environ["SCRIPT"]), signal.SIGTERM)
if result is not None:
    if "query" in options:
        result = jmespath.search(option("query"), result)
        if option("output") == "json":
            print(json.dumps(result))
        else:
            as_text(result)
    elif result and not verb.endswith(("get-policy", "describe-budget")) and "--output" not in args:
        sys.exit("an answer that nobody asked for")
