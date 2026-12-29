package provider

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"regexp"
	"strings"
	"testing"

	"github.com/hashicorp/terraform-plugin-testing/helper/resource"
	"github.com/hashicorp/terraform-plugin-testing/knownvalue"
	"github.com/hashicorp/terraform-plugin-testing/plancheck"
	"github.com/hashicorp/terraform-plugin-testing/statecheck"
	"github.com/hashicorp/terraform-plugin-testing/terraform"
	"github.com/hashicorp/terraform-plugin-testing/tfjsonpath"
)

// meanwhile does something after the plan was made and before it is applied.
type meanwhile func()

func (m meanwhile) CheckPlan(context.Context, plancheck.CheckPlanRequest, *plancheck.CheckPlanResponse) {
	m()
}

func before(checks ...plancheck.PlanCheck) resource.ConfigPlanChecks {
	return resource.ConfigPlanChecks{PreApply: checks}
}

func has(of, name string, value knownvalue.Check) statecheck.StateCheck {
	return statecheck.ExpectKnownValue(of, tfjsonpath.New(name), value)
}

// pattern finds a sentence also where it was broken into lines.
func pattern(sentence string) *regexp.Regexp {
	words := strings.Fields(sentence)
	for n, word := range words {
		words[n] = regexp.QuoteMeta(word)
	}
	return regexp.MustCompile(strings.Join(words, `[\s│]+`))
}

func idOf(name string) resource.ImportStateIdFunc {
	return func(s *terraform.State) (string, error) { return s.RootModule().Resources[name].Primary.ID, nil }
}

func team(name, group, rest string) string {
	return fmt.Sprintf("resource \"triplec_team\" \"it\" {\n  name = %s\n  oidc_group = %s\n  %s\n}\n", name, group, rest)
}

func TestAccTeam(t *testing.T) {
	const it = "triplec_team.it"
	token := acceptanceToken(t)
	p := newPage(t)
	// With all that a name and a group can have, and spaces around it.
	odd := `"  Ä \"b\" <i>&amp; $${x} %%{y} ${"\\"} 'z'; --  "`
	name := "Ä \"b\" <i>&amp; ${x} %{y} \\ 'z'; --"
	group := `"a/b?c=d&e+f #%25 ü"`
	checkWith(t, provided(serviceURL, token),
		resource.TestStep{
			Config: team(odd, group, `manager_group = "leads"`),
			Check: func(*terraform.State) error {
				if found := p.named("/api/teams", name); found == nil || found["oidc_group"] != "a/b?c=d&e+f #%25 ü" {
					return fmt.Errorf("%v", found)
				}
				return nil
			},
		},
		resource.TestStep{ResourceName: it, ImportState: true, ImportStateVerify: true, ImportStateVerifyIgnore: []string{"name"}},
		// Another name and group, and no managers, for the same team.
		resource.TestStep{
			Config:           team(`"b"`, `"other"`, ""),
			ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate)),
			Check: func(*terraform.State) error {
				if found := p.named("/api/teams", "b"); found["oidc_group"] != "other" || found["manager_group"] != nil {
					return fmt.Errorf("%v", found)
				}
				return nil
			},
		},
		resource.TestStep{ResourceName: it, ImportState: true, ImportStateVerify: true},
		// Changed on the page: it shows, and is changed back.
		resource.TestStep{
			PreConfig: func() {
				id := p.named("/api/teams", "b")["id"].(string)
				p.do("PUT", "/api/teams/"+id, fields{"name": "b", "oidc_group": "theirs", "manager_group": "theirs"})
			},
			Config:           team(`"b"`, `"other"`, ""),
			ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate)),
		},
		// Changed after the plan was made: nothing is done.
		resource.TestStep{
			Config: team(`"c"`, `"other"`, ""),
			ConfigPlanChecks: before(meanwhile(func() {
				id := p.named("/api/teams", "b")["id"].(string)
				p.do("PUT", "/api/teams/"+id, fields{"name": "b", "oidc_group": "theirs"})
			})),
			ExpectError: pattern("It was changed or deleted on the page or by somebody else since Terraform looked"),
		},
		resource.TestStep{Config: team(`"c"`, `"other"`, "")},
		resource.TestStep{
			Config: team(`"d"`, `"other"`, ""),
			ConfigPlanChecks: before(meanwhile(func() {
				p.do("DELETE", "/api/teams/"+p.named("/api/teams", "c")["id"].(string), nil)
			})),
			ExpectError: pattern("It was changed or deleted on the page"),
		},
		resource.TestStep{Config: team(`"c"`, `"other"`, "")},
		// Deleted on the page: made again.
		resource.TestStep{
			PreConfig:        func() { p.do("DELETE", "/api/teams/"+p.named("/api/teams", "c")["id"].(string), nil) },
			Config:           team(`"c"`, `"other"`, ""),
			ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionCreate)),
		},
		// Deleted after the plan to delete it was made: that is what was wanted.
		resource.TestStep{
			Config: "locals {}",
			ConfigPlanChecks: before(meanwhile(func() {
				p.do("DELETE", "/api/teams/"+p.named("/api/teams", "c")["id"].(string), nil)
			})),
		},
	)
}

func TestAccATeamThatIsThereIsNotTaken(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	made := p.do("POST", "/api/teams", fields{"name": "Taken", "oidc_group": "taken"})
	checkWith(t, provided(serviceURL, token),
		resource.TestStep{Config: team(`"Taken"`, `"x"`, ""), ExpectError: pattern("import it")},
		resource.TestStep{
			Config:       team(`"Taken"`, `"taken"`, ""),
			ResourceName: "triplec_team.it", ImportState: true, ImportStateId: strings.ToUpper(made["id"].(string)),
			ImportStatePersist: true,
		},
		resource.TestStep{
			Config:           team(`"Taken"`, `"taken"`, ""),
			ConfigPlanChecks: before(plancheck.ExpectEmptyPlan()),
		},
		resource.TestStep{
			ResourceName: "triplec_team.it", ImportState: true, ImportStateId: "00000000-0000-0000-0000-000000000000",
			ExpectError: pattern("Cannot import non-existent remote object"),
		},
	)
}

func TestAccATeamWithASecretOrABackendStays(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	id := func() string { return p.named("/api/teams", "Full")["id"].(string) }
	var secret, backend string
	checkWith(t, provided(serviceURL, token),
		resource.TestStep{Config: team(`"Full"`, `"full"`, "")},
		resource.TestStep{
			PreConfig: func() {
				secret = p.do("POST", "/api/secrets", fields{
					"scope": "team", "team_id": id(), "name": "s",
					"value": fields{"env": fields{"variable": "A", "value": "not-a-real-value"}},
				})["id"].(string)
			},
			Config: "locals {}", ExpectError: pattern("still has secrets: 1."),
		},
		resource.TestStep{
			PreConfig: func() {
				p.do("DELETE", "/api/secrets/"+secret, nil)
				backend = p.do("POST", "/api/backends", fields{
					"scope": "team", "team_id": id(), "name": "b", "kind": "ollama", "address": "http://ollama", "model": "m",
				})["id"].(string)
			},
			Config: "locals {}", ExpectError: pattern("this team still has 1 backend"),
		},
		// Its group can change all the same.
		resource.TestStep{Config: team(`"Full"`, `"fuller"`, "")},
		resource.TestStep{
			PreConfig: func() { p.do("DELETE", "/api/backends/"+backend, nil) },
			Config:    "locals {}",
		},
	)
}

func limits(of string, systems int, sizes string) string {
	return fmt.Sprintf("resource \"triplec_%s\n  max_systems = %d\n  max_cores = 8\n  max_memory_mib = 0\n"+
		"  max_data_gib = 100\n  %s\n}\n", of, systems, sizes)
}

func TestAccLimits(t *testing.T) {
	acceptanceToken(t)
	p := newPage(t)
	small, large := p.sizes()
	user := addUser("ann-"+random(), "{}", false)
	group := "a/b?c=d&e+f #%25 ü " + random()
	for of, one := range map[string]struct{ head, path, id string }{
		"default_limits": {"default_limits\" \"it\" {", "/api/limits", "default"},
		"group_limits": {
			fmt.Sprintf("group_limits\" \"it\" {\n  group = %q\n  name = \"  Developers \"", group),
			"/api/limits/groups?group=" + strings.NewReplacer("%", "%25", "&", "%26", "+", "%2B", "#", "%23").Replace(group),
			group,
		},
		"user_limits": {
			fmt.Sprintf("user_limits\" \"it\" {\n  user_id = %q", strings.ToUpper(user)), "/api/users/" + user + "/limits", user,
		},
	} {
		t.Run(of, func(t *testing.T) {
			it := "triplec_" + of + ".it"
			path := strings.NewReplacer(" ", "+", "ü", "%C3%BC").Replace(one.path)
			theirs := fields{"max_systems": 9, "max_cores": 9, "max_memory_mib": 9, "max_data_gib": 9, "sizes": nil}
			if of == "group_limits" {
				theirs["name"] = nil
			}
			change := func() {
				p.do("PUT", path, theirs)
			}
			imported := resource.TestStep{
				ResourceName: it, ImportState: true, ImportStateId: one.id, ImportStateVerify: true,
				ImportStateVerifyIdentifierAttribute: "version",
			}
			// These are written in another way here than the service does.
			switch of {
			case "group_limits":
				imported.ImportStateVerifyIgnore = []string{"name"}
			case "user_limits":
				imported.ImportStateVerifyIgnore = []string{"user_id"}
			}
			last := limits(one.head, 3, "sizes = []")
			steps := []resource.TestStep{
				{Config: limits(one.head, 51, ""), ExpectError: pattern("It must be from 0 to 50")},
				{Config: limits(one.head, -1, ""), ExpectError: pattern("It must be from 0 to 50")},
				// Neither the order nor how an ID is written, or how often, makes a difference.
				{Config: limits(one.head, 3, fmt.Sprintf("sizes = [%q, %q, %q]", large, strings.ToUpper(small), small))},
				{Config: limits(one.head, 3, fmt.Sprintf("sizes = [%q, %q]", small, large))},
				imported,
				// All sizes, one, and none are three things. So are 0 and more.
				{Config: limits(one.head, 0, ""), ConfigStateChecks: []statecheck.StateCheck{
					has(it, "sizes", knownvalue.Null()), has(it, "max_systems", knownvalue.Int32Exact(0)),
				}},
				{
					PreConfig: func() {
						none := fields{"max_systems": 0, "max_cores": 8, "max_memory_mib": 0, "max_data_gib": 100, "sizes": []string{}}
						if of == "group_limits" {
							none["name"] = "Developers"
						}
						p.do("PUT", path, none)
					},
					Config:           limits(one.head, 0, ""),
					ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate)),
				},
				imported,
				{Config: last, ConfigStateChecks: []statecheck.StateCheck{has(it, "sizes", knownvalue.SetSizeExact(0))}},
				imported,
				{
					PreConfig: change, Config: last,
					ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate)),
				},
				{
					Config: limits(one.head, 4, ""), ConfigPlanChecks: before(meanwhile(change)),
					ExpectError: pattern("It was changed or deleted on the page or by somebody else since Terraform looked"),
				},
				{Config: last},
				{
					Config:      limits(one.head, 3, `sizes = ["00000000-0000-0000-0000-000000000000"]`),
					ExpectError: pattern("sizes has one that does not exist"),
				},
			}
			if of != "default_limits" {
				gone := resource.TestStep{
					PreConfig: func() {
						p.do("DELETE", path, nil)
					},
					Config:           last,
					ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionCreate)),
				}
				steps = append(steps, gone,
					// Those that are there and unknown to Terraform are not replaced, also if they come late.
					resource.TestStep{Config: "locals {}"},
					resource.TestStep{
						Config: last, ConfigPlanChecks: before(meanwhile(change)),
						ExpectError: pattern("It is there already"),
					},
				)
			}
			check(t, steps...)
		})
	}
	if left := p.do("GET", "/api/limits", nil)["default"].(fields); left["max_systems"] != 3.0 {
		t.Error("the limits for everybody did not stay", left)
	}
}

func backend(kind, rest string) string {
	return fmt.Sprintf("resource \"triplec_backend\" \"it\" {\n  scope = \"global\"\n  kind = %q\n  name = \" House \"\n"+
		"  model = \"m\"\n  %s\n}\n", kind, rest)
}

func TestAccBackend(t *testing.T) {
	const it = "triplec_backend.it"
	token := acceptanceToken(t)
	p := newPage(t)
	now := func() fields { return p.named("/api/backends", "House") }
	// How often a key was sent, as the service has it.
	sent := func(times string) resource.TestCheckFunc {
		return func(*terraform.State) error {
			count := here(fmt.Sprintf(`SELECT count(*) FROM activity WHERE target_id = '%s' AND
				action = 'update_backend' AND (detail->>'key_changed')::boolean`, now()["id"]))
			if count != times {
				return fmt.Errorf("the key was sent %s times and not %s", count, times)
			}
			return nil
		}
	}
	hasKey := func(value bool) []statecheck.StateCheck {
		return []statecheck.StateCheck{
			has(it, "has_key", knownvalue.Bool(value)), has(it, "key", knownvalue.Null()),
		}
	}
	theirs := func(name string, value any) func() {
		return func() {
			b := now()
			body := fields{
				"kind": b["kind"], "name": b["name"], "address": b["address"], "model": b["model"], "small_model": nil,
			}
			body[name] = value
			p.do("PUT", "/api/backends/"+b["id"].(string), body)
		}
	}
	updated := plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate)
	address := `address = "HTTP://Ollama.Example.com:80/"`
	with := func(key, version string) string {
		return fmt.Sprintf("address = \"http://Ollama.Example.com:80/\"\n  key = %q\n  key_version = %q", key, version)
	}
	first := backend("ollama", with("not-a-real-key-1", "1"))
	checkWith(t, provided(serviceURL, token),
		resource.TestStep{Config: backend("ollama", address), ExpectError: pattern("address must be http://")},
		resource.TestStep{Config: backend("ollama", ""), ExpectError: pattern("the other kinds need one")},
		resource.TestStep{Config: backend("ollama_cloud", with("k", "1")), ExpectError: pattern("always at the same address")},
		resource.TestStep{Config: backend("ollama_cloud", ""), ExpectError: pattern("Ollama Cloud needs a key")},
		resource.TestStep{Config: backend("ollama", "key = \"k\"\n address = \"http://a\""), ExpectError: pattern("go together")},
		resource.TestStep{Config: first, ConfigStateChecks: hasKey(true), Check: sent("0")},
		resource.TestStep{ResourceName: it, ImportState: true, ImportStateVerify: true, ImportStateVerifyIgnore: []string{
			"key_version", "name", "address"}},
		// A key alone is no change, and other changes do not send it.
		resource.TestStep{
			Config:           backend("ollama", with("not-a-real-key-2", "1")),
			ConfigPlanChecks: before(plancheck.ExpectEmptyPlan()),
		},
		resource.TestStep{Config: backend("ollama", with("not-a-real-key-2", "1")+"\n small_model = \"s\""), Check: sent("0")},
		resource.TestStep{Config: backend("ollama", with("not-a-real-key-2", "2")), ConfigStateChecks: hasKey(true), Check: sent("1")},
		// Another server needs the key again.
		resource.TestStep{
			Config:      strings.Replace(backend("ollama", with("not-a-real-key-2", "2")), "Ollama.", "other.", 1),
			ExpectError: pattern("change key_version"),
		},
		resource.TestStep{
			Config: strings.Replace(backend("ollama", with("not-a-real-key-3", "3")), "Ollama.", "other.", 1), Check: sent("2"),
		},
		resource.TestStep{Config: backend("ollama", with("not-a-real-key-3", "4")), Check: sent("3")},
		// Whatever was changed on the page, the key may be another one.
		resource.TestStep{
			PreConfig: theirs("key", "not-a-real-key-of-theirs"), Config: backend("ollama", with("not-a-real-key-3", "4")),
			ConfigPlanChecks: before(updated), Check: sent("5"),
		},
		resource.TestStep{
			PreConfig: theirs("key", nil), Config: backend("ollama", with("not-a-real-key-3", "4")),
			ConfigPlanChecks: before(updated), ConfigStateChecks: hasKey(true),
		},
		resource.TestStep{
			PreConfig: func() {
				b := now()
				p.do("PUT", "/api/backends/"+b["id"].(string), fields{
					"kind": "compatible", "name": "House", "address": "http://192.0.2.9", "model": "m", "small_model": nil, "key": nil,
				})
			},
			Config:           backend("ollama", with("not-a-real-key-3", "4")),
			ConfigPlanChecks: before(updated), ConfigStateChecks: hasKey(true),
		},
		resource.TestStep{
			Config: backend("ollama", with("not-a-real-key-3", "5")), ConfigPlanChecks: before(meanwhile(theirs("model", "x"))),
			ExpectError: pattern("It was changed or deleted on the page or by somebody else since Terraform looked"),
		},
		// Without a key in the configuration, the one that Terraform sent goes.
		resource.TestStep{Config: backend("ollama", `address = "http://ollama.example.com"`), ConfigStateChecks: hasKey(false),
			Check: func(*terraform.State) error {
				if now()["has_key"] != false {
					return fmt.Errorf("the service still has the key")
				}
				return nil
			},
		},
		// One that somebody enters on the page then stays, and is no difference.
		resource.TestStep{
			PreConfig: theirs("key", "not-a-real-key-of-theirs"), Config: backend("ollama", `address = "http://ollama.example.com"`),
			ConfigPlanChecks: before(plancheck.ExpectEmptyPlan()),
		},
		resource.TestStep{
			Config:      backend("ollama", `address = "http://other.example.com"`),
			ExpectError: pattern("a key goes only to the server it was entered for"),
		},
		resource.TestStep{Config: backend("ollama_cloud", "key = \"not-a-real-key\"\n key_version = \"1\""), ConfigStateChecks: hasKey(true)},
		resource.TestStep{
			PreConfig:        func() { p.do("DELETE", "/api/backends/"+now()["id"].(string), nil) },
			Config:           backend("ollama_cloud", "key = \"not-a-real-key\"\n key_version = \"1\""),
			ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionCreate)),
		},
	)
}

func TestAccTheComputerOfABackendCanBeWoken(t *testing.T) {
	const it = "triplec_backend.house"
	p := newPage(t)
	of := func(kind, rest string) string {
		return fmt.Sprintf("resource \"triplec_backend\" \"house\" {\n  scope = \"global\"\n  kind = %q\n"+
			"  name = \"House\"\n  model = \"m\"\n  %s\n}\n", kind, rest)
	}
	const address = "address = \"http://192.0.2.7:11434\"\n  "
	is := func(mac any) resource.TestCheckFunc {
		return func(*terraform.State) error {
			if b := p.named("/api/backends", "House"); b["mac_address"] != mac {
				return fmt.Errorf("the service has %v", b)
			}
			return nil
		}
	}
	const upper = address + "mac_address = \"00-00-5E-00-53-01\""
	check(t,
		resource.TestStep{Config: of("bedrock", "region = \"us-west-2\"\n  mac_address = \"00:00:5e:00:53:01\""),
			ExpectError: pattern("computer that can be woken")},
		resource.TestStep{Config: of("ollama", address+"mac_address = \"192.0.2.7\""), ExpectError: pattern("hardware address of one")},
		resource.TestStep{Config: of("ollama", upper), Check: is("00:00:5e:00:53:01")},
		// The service writes it in another way, which is no difference.
		resource.TestStep{Config: of("ollama", upper), ConfigPlanChecks: before(plancheck.ExpectEmptyPlan())},
		resource.TestStep{Config: of("ollama", address), Check: is(nil)},
	)
}

func TestAccABackendOnBedrock(t *testing.T) {
	const it = "triplec_backend.bedrock"
	p := newPage(t)
	// The secret is made up, and nothing here speaks to AWS.
	const keyed = "key = \"AKIAFAKEFAKE1234:madeup/secret+for+tests\"\n  key_version = %q"
	const role = "role_arn = \"arn:aws:iam::123456789012:role/bedrock\""
	on := func(region, model, rest string) string {
		return fmt.Sprintf("resource \"triplec_backend\" \"bedrock\" {\n  scope = \"global\"\n  kind = \"bedrock\"\n"+
			"  name = \"On AWS\"\n  region = %q\n  model = %q\n  %s\n}\n", region, model, rest)
	}
	const west, central, gov = "us-west-2", "eu-central-1", "us-gov-west-1"
	const opus, inEurope, inGov = "us.anthropic.claude-opus-4-8", "eu.anthropic.claude-opus-4-8", "us-gov.anthropic.claude-opus-4-8"
	withKey := func(version string) string { return fmt.Sprintf(keyed, version) }
	is := func(region string, role any) resource.TestCheckFunc {
		return func(*terraform.State) error {
			if b := p.named("/api/backends", "On AWS"); b["region"] != region || b["role_arn"] != role {
				return fmt.Errorf("the service has %v", b)
			}
			return nil
		}
	}
	const arn = "arn:aws:iam::123456789012:role/bedrock"
	imported := resource.TestStep{ResourceName: it, ImportState: true, ImportStateVerify: true,
		ImportStateVerifyIgnore: []string{"key_version"}}
	updated := before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate))
	check(t,
		resource.TestStep{Config: backend("bedrock", withKey("1")), ExpectError: pattern("bedrock needs a region")},
		resource.TestStep{Config: backend("ollama", "address = \"http://a\"\n region = \"us-west-2\""),
			ExpectError: pattern("the other kinds have none")},
		resource.TestStep{Config: backend("ollama", "address = \"http://a\"\n "+role), ExpectError: pattern("Only bedrock has a role")},
		resource.TestStep{Config: on(west, opus, "address = \"http://a\"\n "+role), ExpectError: pattern("follows from its region")},
		resource.TestStep{Config: on(west, opus, ""), ExpectError: pattern("Amazon Bedrock needs a key or a role")},
		// What only the service checks.
		resource.TestStep{Config: on(gov, inGov, role), ExpectError: pattern("role_arn must be the ARN of a role")},
		// A role alone has no key, neither in the plan nor afterwards.
		resource.TestStep{
			Config: on(west, opus, role), ConfigStateChecks: []statecheck.StateCheck{
				has(it, "has_key", knownvalue.Bool(false)), has(it, "address", knownvalue.Null()),
			}, Check: is(west, arn),
		},
		resource.TestStep{Config: on(west, opus, role), ConfigPlanChecks: before(plancheck.ExpectEmptyPlan())},
		imported,
		resource.TestStep{Config: on(west, opus, role+"\n "+withKey("1")), ConfigStateChecks: []statecheck.StateCheck{
			has(it, "has_key", knownvalue.Bool(true)),
		}, Check: is(west, arn)},
		resource.TestStep{Config: on(west, opus, withKey("1")), ConfigPlanChecks: updated, Check: is(west, nil)},
		resource.TestStep{Config: on(west, opus, withKey("1")), ConfigPlanChecks: before(plancheck.ExpectEmptyPlan())},
		imported,
		// A key is for all regions of AWS, and not for GovCloud.
		resource.TestStep{Config: on(central, inEurope, withKey("1")), ConfigPlanChecks: updated, Check: is(central, nil)},
		resource.TestStep{Config: on(gov, inGov, withKey("1")), ExpectError: pattern("change key_version")},
		resource.TestStep{Config: on(gov, inGov, withKey("2")), ConfigPlanChecks: updated, Check: is(gov, nil)},
		resource.TestStep{
			PreConfig: func() {
				p.do("DELETE", "/api/backends/"+p.named("/api/backends", "On AWS")["id"].(string), nil)
			},
			Config:           on(gov, inGov, withKey("2")),
			ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionCreate)),
		},
	)
	if left := p.named("/api/backends", "On AWS"); left != nil {
		t.Error("it is still there", left)
	}
}

func TestAccARuleForBackends(t *testing.T) {
	acceptanceToken(t)
	p := newPage(t)
	user := addUser("ann-"+random(), "{}", false)
	group := "a/b?c=d&e+f #%25 ü " + random()
	escaped := strings.NewReplacer("%", "%25", "&", "%26", "+", "%2B", "#", "%23", " ", "+", "ü", "%C3%BC").Replace(group)
	const it = "triplec_backend_rule.it"
	of := func(whom, backends, more string) string {
		return fmt.Sprintf(`
			resource "triplec_backend" "house" {
			  scope   = "global"
			  kind    = "ollama"
			  name    = "Of the rule"
			  address = "http://ollama.example.com"
			  model   = "m"
			}
			resource "triplec_backend_rule" "it" {
			  %s
			  backends     = [%s]
			  own_backends = false
			  own_keys     = %s
			  claude_login = false
			}
			`, whom, backends, more)
	}
	const house = "triplec_backend.house.id"
	updated := before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionUpdate))
	refused := func(whom, why string) resource.TestStep {
		return resource.TestStep{Config: of(whom, "", "false"), ExpectError: pattern(why)}
	}
	for scope, one := range map[string]struct{ whom, path, id string }{
		"everybody": {`scope = "everybody"`, "/api/backend-rules?everybody", "everybody"},
		"group": {
			fmt.Sprintf("scope = \"group\"\n group = %q\n name = \"  Developers \"", group), "/api/backend-rules?group=" + escaped,
			"group=" + group,
		},
		"user": {
			fmt.Sprintf("scope = \"user\"\n user_id = %q", strings.ToUpper(user)), "/api/backend-rules?user=" + user, "user=" + user,
		},
	} {
		t.Run(scope, func(t *testing.T) {
			theirs := fields{"backends": []string{}, "own_backends": true, "own_keys": true, "claude_login": true}
			if scope == "group" {
				theirs["name"] = nil
			}
			change := func() { p.do("PUT", one.path, theirs) }
			// These are written in another way here than the service does.
			imported := resource.TestStep{
				ResourceName: it, ImportState: true, ImportStateId: one.id, ImportStateVerify: true,
				ImportStateVerifyIdentifierAttribute: "version", ImportStateVerifyIgnore: []string{"name", "user_id"},
			}
			last := of(one.whom, house, "true")
			check(t,
				refused(`scope = "group"`, "needs a group"),
				refused(`scope = "user"`, "needs a user_id"),
				refused("scope = \"everybody\"\n group = \"g\"", "the others have none"),
				refused("scope = \"everybody\"\n name = \"N\"", "Only a rule for a group has a name"),
				resource.TestStep{Config: of(one.whom, `"00000000-0000-0000-0000-000000000000"`, "false"),
					ExpectError: pattern("backends has one that does not exist")},
				resource.TestStep{Config: of(one.whom, "", "false"), ConfigStateChecks: []statecheck.StateCheck{
					has(it, "backends", knownvalue.SetSizeExact(0)),
				}},
				imported,
				// Neither how an ID is written nor how often makes a difference.
				resource.TestStep{Config: of(one.whom, "upper("+house+"), "+house, "true"), ConfigPlanChecks: updated},
				resource.TestStep{Config: last},
				resource.TestStep{Config: last, ConfigPlanChecks: before(plancheck.ExpectEmptyPlan())},
				imported,
				// The backend is replaced: the old one has left the rule before the new one gets into it.
				resource.TestStep{Config: strings.Replace(last, `scope   = "global"`,
					"scope = \"team\"\n team_id = triplec_team.it.id", 1) + team(`"Of the rule"`, `"of-the-rule"`, ""),
					ConfigPlanChecks: updated},
				resource.TestStep{Config: last},
				resource.TestStep{PreConfig: change, Config: last, ConfigPlanChecks: updated},
				resource.TestStep{
					Config: of(one.whom, "", "true"), ConfigPlanChecks: before(meanwhile(change)),
					ExpectError: pattern("It was changed or deleted on the page or by somebody else since Terraform looked"),
				},
				resource.TestStep{Config: last},
				resource.TestStep{
					PreConfig: func() { p.do("DELETE", one.path, nil) }, Config: last,
					ConfigPlanChecks: before(plancheck.ExpectResourceAction(it, plancheck.ResourceActionCreate)),
				},
				resource.TestStep{Config: "locals {}"},
				// One that is there and unknown to Terraform is not replaced, also if it comes late.
				resource.TestStep{
					Config: last, ConfigPlanChecks: before(meanwhile(change)), ExpectError: pattern("It is there already"),
				},
			)
			p.do("DELETE", one.path, nil)
		})
	}
	if left := p.do("GET", "/api/backend-rules", nil)["rules"].([]any); len(left) != 0 {
		t.Error("there are still rules", left)
	}
	// A group that turns out to be none must not become everybody.
	unknown := "resource \"terraform_data\" \"n\" {}\n" + of("scope = \"group\"\n group = terraform_data.n.id == \"\" ? \"g\" : null", "", "false")
	check(t, resource.TestStep{Config: unknown, ExpectError: pattern("A rule with the scope group needs a group")})
	check(t, resource.TestStep{
		Config:      of(`scope = "user"`+"\n user_id = \"00000000-0000-0000-0000-000000000000\"", "", "false"),
		ExpectError: pattern("There is no user with this ID"),
	})
}

func TestAccABackendOfATeam(t *testing.T) {
	configuration := func(scope string) string {
		return team(`"Backed"`, `"backed"`, "") + fmt.Sprintf(`
			resource "triplec_backend" "it" {
			  %s
			  kind    = "compatible"
			  name    = "LiteLLM"
			  model   = "m"
			  address = "https://litellm.example.com"
			}`, scope)
	}
	ofTeam := configuration("scope = \"team\"\n team_id = triplec_team.it.id")
	check(t,
		// One for a team that comes from nowhere must not be for everybody.
		resource.TestStep{Config: configuration("scope = \"team\"\n team_id = null"), ExpectError: pattern("needs a team_id")},
		resource.TestStep{Config: ofTeam},
		resource.TestStep{ResourceName: "triplec_backend.it", ImportState: true, ImportStateVerify: true},
		resource.TestStep{
			Config:           configuration(`scope = "global"`),
			ConfigPlanChecks: before(plancheck.ExpectResourceAction("triplec_backend.it", plancheck.ResourceActionReplace)),
		},
	)
}

// The provider has to know the form that the service gives an address, or each plan would change it.
func TestAccAddressesAreWrittenAsTheProviderExpects(t *testing.T) {
	acceptanceToken(t)
	p := newPage(t)
	text, err := os.ReadFile("../service/testdata/addresses.json")
	must(err)
	var addresses map[string]string
	must(json.Unmarshal(text, &addresses))
	for given, clean := range addresses {
		made := p.do("POST", "/api/backends", fields{
			"scope": "global", "kind": "ollama", "name": random(), "address": given, "model": "m",
		})
		if made["address"] != clean {
			t.Errorf("%s: %s", given, made["address"])
		}
	}
}

func TestAccDataSources(t *testing.T) {
	acceptanceToken(t)
	p := newPage(t)
	small, _ := p.sizes()
	name := "bob-" + random()
	id := addUser(name, "{b,a}", false)
	check(t, resource.TestStep{
		Config: team(`"Listed"`, `"listed"`, "") + `
			data "triplec_teams" "all" {
			  depends_on = [triplec_team.it]
			}
			data "triplec_users" "all" {}
			data "triplec_platforms" "all" {}
			data "triplec_token" "own" {}
			output "team" {
			  value = one([for t in data.triplec_teams.all.teams : t.id if t.oidc_group == "listed"]) == triplec_team.it.id
			}
			output "user" {
			  value = one([for u in data.triplec_users.all.users : u if u.email == "` + name + `@example.com"])
			}
			output "size" {
			  value = one(flatten([for p in data.triplec_platforms.all.platforms : [for s in p.sizes : s if s.id == "` + small + `"]]))
			}
			output "kind" {
			  value = one([for p in data.triplec_platforms.all.platforms : p.kind if contains(p.sizes[*].id, "` + small + `")])
			}
			output "areas" {
			  value = length(data.triplec_token.own.areas)
			}`,
		ConfigStateChecks: []statecheck.StateCheck{
			statecheck.ExpectKnownOutputValue("team", knownvalue.Bool(true)),
			statecheck.ExpectKnownOutputValue("kind", knownvalue.StringExact("proxmox")),
			statecheck.ExpectKnownOutputValue("areas", knownvalue.Int64Exact(allAreas)),
			statecheck.ExpectKnownOutputValue("user", knownvalue.ObjectExact(map[string]knownvalue.Check{
				"id": knownvalue.StringExact(id), "label": knownvalue.NotNull(),
				"email": knownvalue.StringExact(name + "@example.com"), "is_admin": knownvalue.Bool(false),
				"blocked": knownvalue.Bool(false),
				"groups":  knownvalue.ListExact([]knownvalue.Check{knownvalue.StringExact("b"), knownvalue.StringExact("a")}),
			})),
			statecheck.ExpectKnownOutputValue("size", knownvalue.ObjectExact(map[string]knownvalue.Check{
				"id": knownvalue.StringExact(small), "name": knownvalue.StringExact("small"), "cores": knownvalue.Int64Exact(2),
				"memory_mib": knownvalue.Int64Exact(4096), "data_gib": knownvalue.Int64Exact(20),
			})),
		},
	})
}

func TestAccAMissingAreaIsNamedBeforeAnythingIsChanged(t *testing.T) {
	acceptanceToken(t)
	p := newPage(t)
	both := team(`"Never"`, `"never"`, "") + limits("group_limits\" \"it\" {\n  group = \"never\"", 1, "")
	for token, says := range map[string]string{
		newToken(90, true, "teams"):                  `was not given the area "limits" to change. Nothing was changed`,
		newToken(90, false, "teams limits backends"): `was not given the area "teams" to change. Nothing was changed`,
	} {
		checkWith(t, provided(serviceURL, token), resource.TestStep{Config: both, ExpectError: pattern(says)})
	}
	if p.named("/api/teams", "Never") != nil {
		t.Error("something was changed")
	}
	checkWith(t, provided(serviceURL, newToken(90, true, "teams")), resource.TestStep{
		Config: `data "triplec_users" "all" {}`, ExpectError: pattern(`was not given the area "users"`),
	})
	// Whoever may change backends may not limit people with that, and the other way round.
	group := "area-" + random()
	rule := fmt.Sprintf(`resource "triplec_backend_rule" "it" {
		scope = "group"
		group = %q
		backends = []
		own_backends = true
		own_keys = %%s
		claude_login = true
	}`, group)
	checkWith(t, provided(serviceURL, newToken(90, true, "teams limits backends")), resource.TestStep{
		Config: fmt.Sprintf(rule, "true"), ExpectError: pattern(`was not given the area "backend_rules" to change`),
	})
	checkWith(t, provided(serviceURL, newToken(90, true, "backend_rules")),
		resource.TestStep{Config: fmt.Sprintf(rule, "true")}, resource.TestStep{Config: fmt.Sprintf(rule, "false")})
	// With `limits` alone, own limits of users can be managed all the same.
	user := addUser("eve-"+random(), "{}", false)
	checkWith(t, provided(serviceURL, newToken(90, true, "limits")), resource.TestStep{
		Config: limits(fmt.Sprintf("user_limits\" \"it\" {\n  user_id = %q", user), 1, ""),
	})
}

func TestAccLimitsOfNobody(t *testing.T) {
	check(t, resource.TestStep{
		Config:      limits("user_limits\" \"it\" {\n  user_id = \"00000000-0000-0000-0000-000000000000\"", 1, ""),
		ExpectError: pattern("There is no user with this ID"),
	})
}

func TestAccSettingsOfTheProvider(t *testing.T) {
	acceptanceToken(t)
	t.Setenv(tokenVariable, "")
	one := `data "triplec_token" "own" {}`
	for head, says := range map[string]string{
		`provider "triplec" { url = "http://triple-c.example.com" }`: "url must begin with https://",
		at(serviceURL):                                        "Set TRIPLEC_TOKEN in the environment",
		provided(serviceURL, "not-a-token"):                   "is no API token",
		provided(serviceURL, "tcwt_"+strings.Repeat("0", 43)): "The API token does not work",
		provided(serviceURL, newToken(-1, true, "teams")):     "The API token does not work",
	} {
		checkWith(t, head+"\n", resource.TestStep{Config: one, ExpectError: pattern(says)})
	}
}
