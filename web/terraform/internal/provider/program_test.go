package provider

import (
	"archive/zip"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

// These run the provider as people do: as a program that Terraform or OpenTofu starts.

func TestAccNoSecretIsWrittenDown(t *testing.T) {
	token, key := acceptanceToken(t), "not-a-real-key-"+random()
	p := newPage(t)
	f := newFolder(t, fromFile+strings.Replace(at(serviceURL), "}", "  token = var.token\n}", 1)+`
		variable "token" {
		  type      = string
		  ephemeral = true
		}
		variable "key" {
		  type      = string
		  ephemeral = true
		}
		variable "key_version" {}
		variable "model" {}
		resource "triplec_backend" "it" {
		  scope       = "global"
		  kind        = "compatible"
		  name        = "Quiet"
		  address     = "https://litellm.example.com"
		  model       = var.model
		  key         = var.key
		  key_version = var.key_version
		}`, token)
	f.env = append(f.env, "TF_VAR_key="+key, "TF_VAR_token="+token, tokenVariable+"=", "TF_LOG=trace", "TF_LOG_PATH="+filepath.Join(f.path, "log"))
	step := func(name, version, model string) {
		f.mustRun("plan", "-no-color", "-out", name, "-var", "key_version="+version, "-var", "model="+model)
		f.mustRun("apply", "-no-color", name)
	}
	step("first.plan", "1", "m")
	step("second.plan", "2", "m")
	// One that the service refuses, as errors quote things.
	f.mustRun("plan", "-out", "third.plan", "-var", "key_version=3", "-var", "model=n")
	p.do("DELETE", "/api/backends/"+p.named("/api/backends", "Quiet")["id"].(string), nil)
	output, err := f.run("apply", "-no-color", "third.plan")
	if err == nil {
		t.Error("what is gone was changed")
	}
	must(os.WriteFile(filepath.Join(f.path, "output"), []byte(output), 0o600))

	files := 0
	look := func(name string, content []byte) {
		files++
		for _, secret := range []string{token, key} {
			for _, form := range []string{secret, base64.StdEncoding.EncodeToString([]byte(secret)), fmt.Sprintf("%x", secret)} {
				if bytes.Contains(content, []byte(form)) {
					t.Errorf("%s has a secret", name)
				}
			}
		}
	}
	must(filepath.WalkDir(f.path, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		content, err := os.ReadFile(path)
		look(path, content)
		if strings.HasSuffix(path, ".plan") {
			archive, err := zip.OpenReader(path)
			must(err)
			defer archive.Close()
			for _, inside := range archive.File {
				file, err := inside.Open()
				must(err)
				content, err := io.ReadAll(file)
				must(err)
				look(path+"/"+inside.Name, content)
			}
		}
		return err
	}))
	log, err := os.ReadFile(filepath.Join(f.path, "log"))
	if err != nil || files < 10 || !bytes.Contains(log, []byte("asked the service")) {
		t.Error("the test does not see the provider's log", files, err)
	}
}

func TestAccATokenThatEndsSoonIsSaid(t *testing.T) {
	acceptanceToken(t)
	one := fromFile + at(serviceURL) + `data "triplec_token" "own" {}`
	for days, warns := range map[int]bool{13: true, 15: false} {
		output := newFolder(t, one, newToken(days, true, "teams")).mustRun("plan", "-no-color")
		if strings.Contains(output, "The API token works only until") != warns {
			t.Errorf("%d days: %s", days, output)
		}
	}
}

func TestAccTheFirstLimitsForEverybodyAreNotReplacedInSilence(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	p.do("PUT", "/api/limits", fields{
		"max_systems": 7, "max_cores": 8, "max_memory_mib": 9, "max_data_gib": 10, "max_snapshots": 4, "sizes": nil,
	})
	f := newFolder(t, fromFile+at(serviceURL)+limits(`default_limits" "it" {`, 3, "max_snapshots = 3"), token)
	if output := f.mustRun("plan", "-no-color", "-out", "first.plan"); !strings.Contains(output, "They are: max_systems 7, max_cores 8, max_memory_mib 9, max_data_gib 10, max_snapshots 4, sizes all") {
		t.Error(output)
	}
	// The number stays without this, so it is not replaced.
	without := newFolder(t, fromFile+at(serviceURL)+limits(`default_limits" "it" {`, 3, ""), token)
	if output := without.mustRun("plan", "-no-color"); !strings.Contains(output, "max_data_gib 10, sizes all") {
		t.Error(output)
	}
	// As the README says of a change after the plan.
	p.do("PUT", "/api/limits", fields{"max_systems": 6, "max_cores": 5, "max_memory_mib": 4, "max_data_gib": 3, "sizes": nil})
	if output := f.mustRun("apply", "-no-color", "first.plan"); !strings.Contains(output, "They are: max_systems 6, max_cores 5") {
		t.Error(output)
	}
}

// limitsOfAll are those of everybody, a group and a user, each with one more line.
func limitsOfAll(address, user string, systems int, line string) string {
	return fromFile + at(address) + limits(`default_limits" "it" {`, systems, line) +
		limits("group_limits\" \"it\" {\n  group = \"snapshots\"", systems, line) +
		limits(fmt.Sprintf("user_limits\" \"it\" {\n  user_id = %q", user), systems, line)
}

func TestAccHowManySnapshotsStaysAsItIsUnlessItIsSaid(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	user := addUser("snapshots-"+random(), "{}", false)
	paths := []string{"/api/limits", "/api/limits/groups?group=snapshots", "/api/users/" + user + "/limits"}
	saved := func(want string) {
		t.Helper()
		if now := here("SELECT max_snapshots FROM limits WHERE user_id IS NULL OR user_id = '" + user +
			"' UNION ALL SELECT max_snapshots FROM group_limits WHERE oidc_group = 'snapshots'"); now != want+"\n"+want+"\n"+want {
			t.Errorf("it is %q", now)
		}
	}
	var sent sync.Map
	look := func(_ http.ResponseWriter, r *http.Request) bool {
		if r.Method == http.MethodPut {
			content, err := io.ReadAll(r.Body)
			must(err)
			r.Body = io.NopCloser(bytes.NewReader(content))
			var body fields
			must(json.Unmarshal(content, &body))
			sent.Store(r.URL.RequestURI(), body["max_snapshots"])
		}
		return false
	}
	between.instead.Store(&look)
	defer between.instead.Store(nil)
	apply := func(f folder, want any) {
		t.Helper()
		sent.Clear()
		f.mustRun("apply", "-no-color", "-auto-approve")
		for _, path := range paths {
			if number, isThere := sent.Load(path); !isThere || number != want {
				t.Errorf("%s: sent %v, %t", path, number, isThere)
			}
		}
		f.isDone()
	}

	// Which holds for the group and the user too, as long as they have no limits.
	p.do("PUT", "/api/limits", fields{
		"max_systems": 1, "max_cores": 1, "max_memory_mib": 1, "max_data_gib": 1, "max_snapshots": 3, "sizes": nil,
	})
	f := newFolder(t, limitsOfAll(between.url, user, 1, ""), token)
	apply(f, nil)
	saved("3")
	for n, path := range paths {
		theirs := fields{"max_systems": 1, "max_cores": 8, "max_memory_mib": 0, "max_data_gib": 100, "max_snapshots": 5, "sizes": nil}
		if n == 1 {
			theirs["name"] = nil
		}
		p.do("PUT", path, theirs)
	}
	f.isDone()
	f.write(limitsOfAll(between.url, user, 2, ""))
	apply(f, nil)
	saved("5")

	f.write(limitsOfAll(between.url, user, 2, "max_snapshots = 0"))
	apply(f, 0.0)
	saved("0")
	for _, number := range []string{"11", "-1"} {
		f.write(limitsOfAll(between.url, user, 2, "max_snapshots = "+number))
		if output, err := f.run("plan", "-no-color"); err == nil || !strings.Contains(output, "It must be from 0 to 10") {
			t.Error(number, err, output)
		}
	}
	// Without it again, the number stays.
	f.write(limitsOfAll(between.url, user, 2, ""))
	f.isDone()

	// The state as the provider before this attribute wrote it.
	path := filepath.Join(f.path, "terraform.tfstate")
	content, err := os.ReadFile(path)
	must(err)
	older := regexp.MustCompile(`\s*"max_snapshots": \d+,`).ReplaceAll(content, nil)
	if strings.Count(string(content), `"max_snapshots"`) != 3 || strings.Contains(string(older), "max_snapshots") {
		t.Fatal("the state looks otherwise now")
	}
	must(os.WriteFile(path, older, 0o600))
	f.mustRun("plan", "-no-color", "-detailed-exitcode", "-refresh=false")
	f.isDone()
	f.mustRun("destroy", "-no-color", "-auto-approve")
}

func TestAccAServiceFromBeforeSnapshotsSaysWhichIsNeeded(t *testing.T) {
	token := acceptanceToken(t)
	between.isBeforeSnapshots.Store(true)
	defer between.isBeforeSnapshots.Store(false)
	user := addUser("before-"+random(), "{}", false)
	f := newFolder(t, limitsOfAll(between.url, user, 1, ""), token)
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	f.write(limitsOfAll(between.url, user, 1, "max_snapshots = 1"))
	output, err := f.run("apply", "-no-color", "-auto-approve")
	if err == nil || strings.Count(output, "max_snapshots needs a service with migration 21") != 3 {
		t.Error(err, output)
	}
	f.write(limitsOfAll(between.url, user, 2, ""))
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	f.mustRun("destroy", "-no-color", "-auto-approve")
}

func someTeams(address, prefix string, count int) string {
	return fromFile + at(address) + fmt.Sprintf(`
		resource "triplec_team" "each" {
		  count      = %d
		  name       = "%s ${count.index}"
		  oidc_group = "%[2]s-${count.index}"
		}
		`, count, prefix)
}

// numbered says how many teams there are with this prefix.
func numbered(prefix string) string {
	return here("SELECT count(*) FROM teams WHERE starts_with(name, '" + prefix + "')")
}

func TestAccLostAnswersMakeNothingTwice(t *testing.T) {
	token := acceptanceToken(t)
	defer between.lose(0, 0)
	everything := func(name, model, version string) string {
		return someTeams(between.url, name, 3) + backend("ollama", fmt.Sprintf(
			"address = \"http://ollama\"\n small_model = %q\n key = \"not-a-real-key\"\n key_version = %q", model, version)) +
			limits("group_limits\" \"it\" {\n group = \"lost\"", 2, "")
	}
	f := newFolder(t, everything("Lost", "a", "1"), token)
	between.lose(2, 5)
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	if numbered("Lost") != "3" {
		t.Error(numbered("Lost"))
	}
	f.write(everything("Lost2", "b", "1"))
	between.lose(2, 4)
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	// Whether a lost key arrived cannot be seen. That is said, and the next apply sends it again.
	f.write(everything("Lost2", "b", "2"))
	between.lose(0, 1)
	if output, err := f.run("apply", "-no-color", "-auto-approve"); err == nil || !strings.Contains(output, "The answer of the service was lost") {
		t.Error(err, output)
	}
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	between.lose(2, 3)
	f.mustRun("destroy", "-no-color", "-auto-approve")
	if numbered("Lost") != "0" {
		t.Error(numbered("Lost"))
	}
}

func TestAccALookAlikeIsNotTakenForOnesOwn(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	p.do("POST", "/api/teams", fields{"name": "Twin 0", "oidc_group": "Twin-0"})
	p.do("POST", "/api/backends", fields{
		"scope": "global", "kind": "ollama", "name": "Twin", "address": "http://ollama", "model": "m", "key": "the-page's",
	})
	theirs := func() string {
		return here("SELECT id FROM teams WHERE name = 'Twin 0'") +
			here("SELECT id || ' ' || version || ' ' || md5(sealed) FROM backends WHERE name = 'Twin'")
	}
	before := theirs()
	for what, configuration := range map[string]string{
		"team": someTeams(between.url, "Twin", 1),
		"backend": fromFile + at(between.url) + strings.Replace(backend("ollama",
			"address = \"http://ollama\"\n  key = \"not-a-real-key\"\n  key_version = \"1\""), " House ", "Twin", 1),
	} {
		f := newFolder(t, configuration, token)
		// The service restarts, and never gets the first one.
		between.answerFirst(t, "POST", 503, "<html>down</html>")
		if output, err := f.run("apply", "-no-color", "-auto-approve"); err == nil || !strings.Contains(output, "import it") {
			t.Errorf("%s: %v\n%s", what, err, output)
		}
		f.mustRun("destroy", "-no-color", "-auto-approve")
		if now := theirs(); now != before {
			t.Errorf("%s: it was %s, and is %s", what, before, now)
		}
	}
}

func TestAccTheAnswerOfAProxyIsNoSuccess(t *testing.T) {
	token := acceptanceToken(t)
	f := newFolder(t, someTeams(between.url, "Proxy", 1), token)
	f.mustRun("apply", "-no-color", "-auto-approve")
	for _, one := range []struct {
		status    int
		method    string
		arguments []string
	}{
		{404, "DELETE", []string{"destroy"}},
		{200, "DELETE", []string{"destroy"}},
		{200, "PUT", []string{"apply"}},
	} {
		if one.method == "PUT" {
			f.write(someTeams(between.url, "Proxy2", 1))
		}
		between.answerFirst(t, one.method, one.status, "<html>sign in</html>")
		output, err := f.run(append(one.arguments, "-no-color", "-auto-approve")...)
		if err == nil || !strings.Contains(output, fmt.Sprintf("status %d", one.status)) || strings.Contains(output, "<html>") {
			t.Errorf("%s %d: %v\n%s", one.method, one.status, err, output)
		}
		if numbered("Proxy") != "1" || !strings.Contains(f.mustRun("state", "list"), "triplec_team.each[0]") {
			t.Errorf("%s %d: it is not there, or not in the state", one.method, one.status)
		}
	}
	f.mustRun("destroy", "-no-color", "-auto-approve")
	if numbered("Proxy") != "0" {
		t.Error("it is still there")
	}
}

// Somebody changes it between Terraform's change and its look at the new version, which it then does not know.
func TestAccAChangeFromAnUnknownVersionIsRefused(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	values := func(most int) fields {
		return fields{"max_systems": most, "max_cores": 1, "max_memory_mib": 1, "max_data_gib": 1, "sizes": nil}
	}
	named := values(9)
	named["name"] = nil
	user := addUser("late-"+random(), "{}", false)
	for what, one := range map[string]struct {
		configuration func(n int) string
		change        func()
		now, theirs   string
	}{
		"team": {
			func(n int) string { return team(`"Late"`, fmt.Sprintf(`"late-%d"`, n), "") },
			func() {
				p.do("PUT", "/api/teams/"+p.named("/api/teams", "Late")["id"].(string),
					fields{"name": "Late", "oidc_group": "theirs", "manager_group": "leads"})
			},
			"SELECT oidc_group || manager_group FROM teams WHERE name = 'Late'", "theirsleads",
		},
		"group": {
			func(n int) string { return limits("group_limits\" \"it\" {\n group = \"late\"", n, "") },
			func() { p.do("PUT", "/api/limits/groups?group=late", named) },
			"SELECT max_systems FROM group_limits WHERE oidc_group = 'late'", "9",
		},
		"user": {
			func(n int) string { return limits(fmt.Sprintf("user_limits\" \"it\" {\n user_id = %q", user), n, "") },
			func() { p.do("PUT", "/api/users/"+user+"/limits", values(9)) },
			"SELECT max_systems FROM limits WHERE user_id = '" + user + "'", "9",
		},
		"backend": {
			func(n int) string {
				return strings.Replace(backend("ollama", fmt.Sprintf("address = \"http://ollama-%d\"", n)), " House ", "Late", 1)
			},
			func() {
				p.do("PUT", "/api/backends/"+p.named("/api/backends", "Late")["id"].(string),
					fields{"kind": "ollama", "name": "Late", "address": "http://theirs", "model": "m", "small_model": nil})
			},
			"SELECT address FROM backends WHERE name = 'Late'", "http://theirs",
		},
	} {
		head := fromFile + at(between.url)
		f := newFolder(t, head+one.configuration(1), token)
		f.mustRun("apply", "-no-color", "-auto-approve")
		between.afterPut.Store(&one.change)
		f.write(head + one.configuration(2))
		f.mustRun("apply", "-no-color", "-auto-approve")
		f.write(head + one.configuration(3))
		output, err := f.run("apply", "-no-color", "-auto-approve", "-refresh=false")
		if err == nil || !strings.Contains(output, "It was changed or deleted on the page or by somebody else") {
			t.Errorf("%s: %v\n%s", what, err, output)
		}
		if now := here(one.now); now != one.theirs {
			t.Errorf("%s: it is %s now", what, now)
		}
		f.mustRun("apply", "-no-color", "-auto-approve")
		f.isDone()
		f.mustRun("destroy", "-no-color", "-auto-approve")
	}
}

// Its backends would be deleted first, and then the team refused.
func TestAccATeamThatWillStaySaysSoBeforeAnythingIsDeleted(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	configuration := fromFile + at(serviceURL) + team(`"Held"`, `"held"`, "") + `
		resource "triplec_backend" "it" {
		  scope   = "team"
		  team_id = triplec_team.it.id
		  kind    = "ollama"
		  name    = "Own"
		  address = "http://ollama"
		  model   = "m"
		}
		`
	f := newFolder(t, configuration, token)
	f.mustRun("apply", "-no-color", "-auto-approve")
	id := p.named("/api/teams", "Held")["id"].(string)
	addSecret := func(team any) string {
		return p.do("POST", "/api/secrets", fields{
			"scope": "team", "team_id": team, "name": "s", "value": fields{"env": fields{"variable": "A", "value": "not-a-real-value"}},
		})["id"].(string)
	}
	secret := addSecret(id)
	// What another team has does not matter.
	other := p.do("POST", "/api/teams", fields{"name": "Other", "oidc_group": "other"})["id"]
	addSecret(other)
	p.do("POST", "/api/backends", fields{
		"scope": "team", "team_id": other, "name": "Not own", "kind": "ollama", "address": "http://ollama", "model": "m",
	})
	isThere := func(name string) bool { return p.named("/api/backends", name) != nil }

	output, err := f.run("destroy", "-no-color", "-auto-approve")
	if err == nil || !strings.Contains(output, `The team "Held" still has secrets: 1.`) || !isThere("Own") {
		t.Error(err, output)
	}
	// This one may not see the secrets, and says so.
	blind := f
	blind.env = append(blind.env, tokenVariable+"="+newToken(90, true, "teams backends"))
	output = blind.mustRun("plan", "-no-color", "-destroy")
	if !strings.Contains(output, `was not given the area "secrets"`) || !strings.Contains(output, "It has these backends: Own.") {
		t.Error(output)
	}
	blind.env = append(blind.env, tokenVariable+"="+newToken(90, true, "teams"))
	blind.write(fromFile + at(serviceURL) + team(`"Held"`, `"held"`, ""))
	blind.mustRun("state", "rm", "triplec_backend.it")
	output = blind.mustRun("plan", "-no-color", "-destroy")
	if !strings.Contains(output, `was not given the area "secrets"`) || !strings.Contains(output, `was not given the area "backends"`) {
		t.Error(output)
	}
	p.do("DELETE", "/api/secrets/"+secret, nil)
	p.do("DELETE", "/api/backends/"+p.named("/api/backends", "Own")["id"].(string), nil)
	output = f.mustRun("destroy", "-no-color", "-auto-approve")
	if strings.Contains(output, "may have to stay") {
		t.Error("there was nothing to warn of:", output)
	}
}

func TestAccTheServiceRestartsInTheMiddle(t *testing.T) {
	token := acceptanceToken(t)
	defer between.slow.Store(0)
	f := newFolder(t, someTeams(between.url, "Restart", 12), token)
	between.slow.Store(int64(300 * time.Millisecond))
	between.changes.Store(0)
	apply := f.command("apply", "-no-color", "-auto-approve", "-parallelism=2")
	var output bytes.Buffer
	apply.Stdout, apply.Stderr = &output, &output
	must(apply.Start())
	waitFor(t, func() bool { return between.changes.Load() >= 3 })
	stop()
	time.Sleep(2 * time.Second)
	start()
	if err := apply.Wait(); err != nil {
		t.Fatal(err, output.String())
	}
	f.isDone()
	if numbered("Restart") != "12" {
		t.Error(numbered("Restart"))
	}
	f.mustRun("destroy", "-no-color", "-auto-approve")
}

func waitFor(t *testing.T, is func() bool) {
	t.Helper()
	for range 600 {
		if is() {
			return
		}
		time.Sleep(50 * time.Millisecond)
	}
	t.Fatal("it does not happen")
}

func TestAccAnApplyIsCutOff(t *testing.T) {
	token := acceptanceToken(t)
	defer between.slow.Store(0)
	f := newFolder(t, someTeams(between.url, "Cut", 6), token)
	between.slow.Store(int64(time.Second))
	between.changes.Store(0)
	apply := f.command("apply", "-no-color", "-auto-approve", "-parallelism=2")
	// As Ctrl-C does, which all of the processes get.
	apply.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	must(apply.Start())
	waitFor(t, func() bool { return between.changes.Load() >= 3 })
	must(syscall.Kill(-apply.Process.Pid, syscall.SIGINT))
	if apply.Wait() == nil {
		t.Error("it was not cut off")
	}
	between.slow.Store(0)
	made := numbered("Cut")
	if made == "0" || made == "6" {
		t.Error("it was not cut off in the middle", made)
	}
	// Terraform knows of all that was made: else the next apply meets names that are taken.
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	f.mustRun("destroy", "-no-color", "-auto-approve")
}

func TestAccOfTwoAppliesAtOnceOneIsRefused(t *testing.T) {
	acceptanceToken(t)
	configuration := func(systems int) string {
		return fromFile + at(between.url) + limits("group_limits\" \"it\" {\n group = \"both\"", systems, "")
	}
	defer between.slow.Store(0)
	both := func(folders [2]folder) (refused int) {
		// Both have looked by then.
		between.slow.Store(int64(3 * time.Second))
		var wait sync.WaitGroup
		var errs [2]error
		var outputs [2]string
		for n, f := range folders {
			wait.Go(func() { outputs[n], errs[n] = f.run("apply", "-no-color", "-auto-approve") })
		}
		wait.Wait()
		between.slow.Store(0)
		for n, err := range errs {
			if err != nil {
				refused++
				if !strings.Contains(outputs[n], "It was changed or deleted on the page or by somebody else") {
					t.Error(outputs[n])
				}
			}
		}
		return refused
	}
	one := newFolder(t, configuration(1), newToken(90, true, all))
	other := newFolder(t, configuration(2), newToken(90, true, all))
	if refused := both([2]folder{one, other}); refused != 1 {
		t.Error("made at once:", refused)
	}
	for _, f := range []folder{one, other} {
		_ = os.Remove(filepath.Join(f.path, "terraform.tfstate"))
		f.mustRun("import", "triplec_group_limits.it", "both")
	}
	one.write(configuration(3))
	other.write(configuration(4))
	if refused := both([2]folder{one, other}); refused != 1 {
		t.Error("changed at once:", refused)
	}
}

func TestAccMoreChangesThanInAMinute(t *testing.T) {
	token := acceptanceToken(t)
	f := newFolder(t, someTeams(serviceURL, "Many", 35), token)
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	if numbered("Many") != "35" {
		t.Error(numbered("Many"))
	}
}

// The first example is for this provider alone; the others make the groups for it.
func TestAccTheExampleWorks(t *testing.T) {
	token := acceptanceToken(t)
	p := newPage(t)
	p.sizes()
	readme, err := os.ReadFile("../../README.md")
	must(err)
	blocks := regexp.MustCompile("(?s)```hcl\n(.*?)```").FindAllSubmatch(readme, -1)
	if len(blocks) != 3 {
		t.Fatal("the README has other examples now:", len(blocks))
	}
	example := strings.Replace(string(blocks[0][1]), "https://triple-c.example.com", serviceURL, 1)
	groups := "locals {\n  developers = \"example-developers\"\n  leads      = \"example-leads\"\n}\n"
	f := newFolder(t, example+groups, token)
	f.env = append(f.env, "TF_VAR_litellm_key=not-a-real-key",
		"TF_VAR_bedrock_key=AKIAFAKEFAKE1234:madeup/secret+for+tests")
	f.mustRun("fmt", "-check")
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	f.mustRun("destroy", "-no-color", "-auto-approve")
}
