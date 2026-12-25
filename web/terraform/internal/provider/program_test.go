package provider

import (
	"archive/zip"
	"bytes"
	"encoding/base64"
	"fmt"
	"io"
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
	newPage(t).do("PUT", "/api/limits", fields{
		"max_systems": 7, "max_cores": 8, "max_memory_mib": 9, "max_data_gib": 10, "sizes": nil,
	})
	f := newFolder(t, fromFile+at(serviceURL)+limits(`default_limits" "it" {`, 3, ""), token)
	if output := f.mustRun("plan", "-no-color"); !strings.Contains(output, "They are: max_systems 7, max_cores 8") {
		t.Error(output)
	}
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
	f.env = append(f.env, "TF_VAR_litellm_key=not-a-real-key")
	f.mustRun("fmt", "-check")
	f.mustRun("apply", "-no-color", "-auto-approve")
	f.isDone()
	f.mustRun("destroy", "-no-color", "-auto-approve")
}
