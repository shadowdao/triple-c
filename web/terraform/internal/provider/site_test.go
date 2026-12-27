package provider

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	mathrand "math/rand/v2"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-testing/helper/resource"
)

// The acceptance tests run a real service with a database, which ../../test.sh starts. These name them.
const (
	serviceVariable  = "TRIPLEC_TEST_SERVICE"  // the program
	databaseVariable = "TRIPLEC_TEST_DATABASE" // its URL
	psqlVariable     = "TRIPLEC_TEST_PSQL"     // the command that takes SQL for the same database
	// What Terraform or OpenTofu is, is told by TF_ACC_TERRAFORM_PATH.
	terraformVariable = "TF_ACC_TERRAFORM_PATH"
)

var (
	schemaName = "tf_" + random()
	serviceURL string
	// Between the provider and the service, where a test wants something to go wrong.
	between *middle
	running *exec.Cmd
	// This provider as a program.
	program string
)

func TestMain(m *testing.M) {
	flag.Parse()
	if os.Getenv(resource.EnvTfAcc) == "" {
		os.Exit(m.Run())
	}
	os.Exit(func() int {
		directory, err := os.MkdirTemp("", "tcw-tf-")
		must(err)
		defer os.RemoveAll(directory)
		program = filepath.Join(directory, "terraform-provider-triplec")
		output, err := exec.Command("go", "build", "-o", program, "../..").CombinedOutput()
		if err != nil {
			panic(string(output))
		}
		if isTofu() {
			must(os.Setenv(resource.EnvTfAccProviderHost, "registry.opentofu.org"))
		}
		must(os.Setenv("CHECKPOINT_DISABLE", "1"))
		sql("CREATE SCHEMA " + schemaName)
		defer sql("DROP SCHEMA " + schemaName + " CASCADE")
		start()
		defer stop()
		between = newMiddle()
		return m.Run()
	}())
}

func isTofu() bool { return strings.Contains(filepath.Base(os.Getenv(terraformVariable)), "tofu") }

func must(err error) {
	if err != nil {
		panic(err)
	}
}

func random() string {
	var bytes [16]byte
	_, _ = rand.Read(bytes[:])
	return hex.EncodeToString(bytes[:])
}

func sql(text string) string {
	command := strings.Fields(os.Getenv(psqlVariable))
	command = append(command, "-qAt", "-v", "ON_ERROR_STOP=1")
	psql := exec.Command(command[0], command[1:]...)
	psql.Stdin = strings.NewReader("SET client_min_messages TO warning;" + text)
	psql.Stderr = os.Stderr
	output, err := psql.Output()
	must(err)
	return strings.TrimSpace(string(output))
}

// here is sql on the tables of the service.
func here(text string) string { return sql("SET search_path TO " + schemaName + ";" + text) }

// start runs the service, at the same place as before if there was one.
func start() {
	if serviceURL == "" {
		serviceURL = fmt.Sprintf("http://localhost:%d", freePort())
	}
	database, err := url.Parse(os.Getenv(databaseVariable))
	must(err)
	query := database.Query()
	query.Set("options[search_path]", schemaName)
	database.RawQuery = query.Encode()
	running = exec.Command(os.Getenv(serviceVariable))
	running.Env = []string{
		"TCW_PUBLIC_URL=" + serviceURL,
		"TCW_LISTEN=" + strings.Replace(serviceURL, "http://localhost", "127.0.0.1", 1),
		"TCW_DATABASE_URL=" + database.String(),
		"TCW_OIDC_ISSUER=https://id.example.com",
		"TCW_OIDC_CLIENT_ID=triple-c",
		"TCW_OIDC_CLIENT_SECRET=not-a-real-secret",
		"TCW_MASTER_KEY=BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
		"TCW_ADMIN_GROUP=admins",
	}
	running.Stdout, running.Stderr = os.Stderr, os.Stderr
	if !testing.Verbose() {
		running.Stdout, running.Stderr = nil, nil
	}
	must(running.Start())
	for range 300 {
		if response, err := http.Get(serviceURL + "/healthz"); err == nil {
			_ = response.Body.Close()
			return
		}
		time.Sleep(100 * time.Millisecond)
	}
	panic("the service does not start")
}

// freePort is below those that the system gives to connections, which could take it before the service does.
func freePort() int {
	for {
		port := 20000 + mathrand.IntN(12000)
		if listener, err := net.Listen("tcp4", fmt.Sprintf("127.0.0.1:%d", port)); err == nil {
			must(listener.Close())
			return port
		}
	}
}

func stop() {
	_ = running.Process.Signal(syscall.SIGTERM)
	_ = running.Wait()
}

func addUser(name, groups string, isAdmin bool) string {
	return here(fmt.Sprintf(`INSERT INTO users (id, issuer, subject, email, is_admin, groups) VALUES
		(gen_random_uuid(), 'https://id.example.com', '%s', '%[1]s@example.com', %t, '%s') RETURNING id`,
		name, isAdmin, groups))
}

const (
	all      = "teams limits backends backend_rules secrets platforms users"
	allAreas = 7
)

// newToken makes a token for these areas, to change, that works for so many days, as an admin would on the page.
func newToken(days int, change bool, areas string) string {
	maker := addUser("admin-"+random(), "{admins}", true)
	value := "tcwt_" + strings.Repeat("0", 11) + random()
	hash := sha256.Sum256([]byte(value))
	grants := []map[string]any{}
	for area := range strings.FieldsSeq(areas) {
		grants = append(grants, map[string]any{"area": area, "change": change})
	}
	shown, err := json.Marshal(grants)
	must(err)
	here(fmt.Sprintf(`INSERT INTO api_tokens (id, token_hash, name, areas, made_by, created_at, ends_at) VALUES
		(gen_random_uuid(), '\x%x', 'terraform', '%s', '%s', now(), now() + interval '%d days')`,
		hash, shown, maker, days))
	return value
}

// page is somebody else who changes things, with a token of their own.
type page struct {
	t     *testing.T
	token string
}

func newPage(t *testing.T) page { return page{t, newToken(1, true, all)} }

func (p page) ask(method, path string, body any) (int, []byte) {
	p.t.Helper()
	text, err := json.Marshal(body)
	must(err)
	request, err := http.NewRequest(method, serviceURL+path, bytes.NewReader(text))
	must(err)
	request.Header.Set("Authorization", "Bearer "+p.token)
	if body == nil {
		request.Body, request.ContentLength = http.NoBody, 0
	} else {
		request.Header.Set("Content-Type", "application/json")
	}
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		p.t.Fatal(err)
	}
	defer response.Body.Close()
	answer, err := io.ReadAll(response.Body)
	must(err)
	return response.StatusCode, answer
}

type fields = map[string]any

// do is ask for what has to work, and answers what is in the answer.
func (p page) do(method, path string, body any) fields {
	p.t.Helper()
	status, answer := p.ask(method, path, body)
	if status >= 300 {
		p.t.Fatalf("%s %s: %d %s", method, path, status, answer)
	}
	var shown fields
	if len(answer) > 0 {
		must(json.Unmarshal(answer, &shown))
	}
	return shown
}

// named is the one with this name in a list, or nil.
func (p page) named(path, name string) fields {
	p.t.Helper()
	status, answer := p.ask("GET", path, nil)
	if status != 200 {
		p.t.Fatalf("%s: %d %s", path, status, answer)
	}
	var list []fields
	must(json.Unmarshal(answer, &list))
	for _, one := range list {
		if one["name"] == name {
			return one
		}
	}
	return nil
}

// sizes makes a platform with two sizes.
func (p page) sizes() (small, large string) {
	p.t.Helper()
	platform := p.do("POST", "/api/platforms", fields{
		"name": "Home " + random(), "url": "https://192.0.2.30:8006", "node": "pve1", "pool": "tcw", "storage": "local",
		"token":  "tcw@pve!web=00000000-0000-0000-0000-000000000000",
		"bridge": "vmbr0", "template_vmid": 9000, "vmid_first": 8000, "vmid_last": 8099,
		"network": fields{"addressing": "dhcp", "allowed": []any{}}, "image": "example.com/image:latest",
		"max_running_cores": 16, "max_running_memory_mib": 32768, "max_data_gib": nil, "enabled": false,
	})
	size := func(name string, cores int) string {
		made := p.do("POST", fmt.Sprintf("/api/platforms/%s/sizes", platform["id"]),
			fields{"name": name, "cores": cores, "memory_mib": 4096, "data_gib": 20})
		return made["id"].(string)
	}
	return size("small", 2), size("large", 8)
}

// middle is a proxy that can lose requests and answers.
type middle struct {
	url        string
	loseAnswer atomic.Int32
	loseBefore atomic.Int32
	slow       atomic.Int64
	changes    atomic.Int32
	// Answers a request instead of the service, if it says so.
	instead atomic.Pointer[func(http.ResponseWriter, *http.Request) bool]
	// Is done once, after the next PUT and before its answer.
	afterPut atomic.Pointer[func()]
	// Whether the service is one from before snapshots, which does not say how many there may be, and refuses it.
	isBeforeSnapshots atomic.Bool
}

var snapshotsShown = regexp.MustCompile(`"max_snapshots":\d+,`)

func newMiddle() *middle {
	target, err := url.Parse(serviceURL)
	must(err)
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	must(err)
	m := &middle{url: fmt.Sprintf("http://localhost:%d", listener.Addr().(*net.TCPAddr).Port)}
	proxy := httputil.NewSingleHostReverseProxy(target)
	proxy.ErrorHandler = func(w http.ResponseWriter, _ *http.Request, _ error) { w.WriteHeader(http.StatusBadGateway) }
	proxy.ModifyResponse = func(response *http.Response) error {
		if response.Request.Method != http.MethodGet && m.loseAnswer.Add(-1) >= 0 {
			return errors.New("lost")
		}
		if response.Request.Method == http.MethodPut {
			if after := m.afterPut.Swap(nil); after != nil {
				(*after)()
			}
		}
		if m.isBeforeSnapshots.Load() {
			content, err := io.ReadAll(response.Body)
			if err != nil {
				return err
			}
			replaceBody(&response.Body, &response.ContentLength, response.Header, snapshotsShown.ReplaceAll(content, nil))
		}
		return nil
	}
	go func() {
		_ = http.Serve(listener, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if instead := m.instead.Load(); instead != nil && (*instead)(w, r) {
				return
			}
			if r.Method != http.MethodGet {
				m.changes.Add(1)
				if m.loseBefore.Add(-1) >= 0 {
					panic(http.ErrAbortHandler)
				}
				time.Sleep(time.Duration(m.slow.Load()))
			}
			if m.isBeforeSnapshots.Load() {
				content, err := io.ReadAll(r.Body)
				must(err)
				r.Header.Set("Accept-Encoding", "identity")
				// Any name that the service does not know.
				replaceBody(&r.Body, &r.ContentLength, r.Header, bytes.Replace(content, []byte("max_snapshots"), []byte("max_unknown"), 1))
			}
			proxy.ServeHTTP(w, r)
		}))
	}()
	return m
}

func replaceBody(body *io.ReadCloser, length *int64, header http.Header, content []byte) {
	*body, *length = io.NopCloser(bytes.NewReader(content)), int64(len(content))
	header.Set("Content-Length", fmt.Sprint(len(content)))
}

func (m *middle) lose(before, answers int32) {
	m.loseBefore.Store(before)
	m.loseAnswer.Store(answers)
}

// answerFirst gives the next request with this method an answer that is not the service's, which does not get it.
func (m *middle) answerFirst(t *testing.T, method string, status int, body string) {
	var isDone atomic.Bool
	instead := func(w http.ResponseWriter, r *http.Request) bool {
		if r.Method != method || isDone.Swap(true) {
			return false
		}
		w.Header().Set("Content-Type", "text/html")
		w.WriteHeader(status)
		_, _ = io.WriteString(w, body)
		return true
	}
	m.instead.Store(&instead)
	t.Cleanup(func() { m.instead.Store(nil) })
}

var factories = map[string]func() (tfprotov6.ProviderServer, error){
	"triplec": providerserver.NewProtocol6WithError(New("test")()),
}

func provided(address, token string) string {
	return fmt.Sprintf("provider \"triplec\" {\n  url   = %q\n  token = %q\n}\n", address, token)
}

// check runs steps with a token for all areas. After each step the next plan has to be empty: the testing
// library sees to that.
func check(t *testing.T, steps ...resource.TestStep) {
	t.Helper()
	checkWith(t, provided(serviceURL, acceptanceToken(t)), steps...)
}

func acceptanceToken(t *testing.T) string {
	t.Helper()
	if os.Getenv(resource.EnvTfAcc) == "" {
		t.Skip("needs a service: see test.sh")
	}
	return newToken(90, true, all)
}

func checkWith(t *testing.T, head string, steps ...resource.TestStep) {
	t.Helper()
	for n := range steps {
		if steps[n].Config != "" {
			steps[n].Config = head + steps[n].Config
		}
	}
	resource.Test(t, resource.TestCase{ProtoV6ProviderFactories: factories, Steps: steps})
}

// folder is a configuration that a real Terraform or OpenTofu runs with this provider as a program of its own.
type folder struct {
	t    *testing.T
	path string
	env  []string
}

func newFolder(t *testing.T, configuration, token string) folder {
	t.Helper()
	path := t.TempDir()
	rc := fmt.Sprintf("provider_installation {\n  dev_overrides {\n    \"terraform.local/triple-c/triplec\" = %q\n  }\n"+
		"  direct {}\n}\n", filepath.Dir(program))
	must(os.WriteFile(filepath.Join(path, "cli.tfrc"), []byte(rc), 0o600))
	f := folder{t, path, append(os.Environ(), "TF_CLI_CONFIG_FILE="+filepath.Join(path, "cli.tfrc"), tokenVariable+"="+token,
		"TF_IN_AUTOMATION=1")}
	f.write(configuration)
	return f
}

const fromFile = `
terraform {
  required_providers {
    triplec = { source = "terraform.local/triple-c/triplec" }
  }
}
`

func at(address string) string {
	return fmt.Sprintf("provider \"triplec\" {\n  url = %q\n}\n", address)
}

func (f folder) write(configuration string) {
	must(os.WriteFile(filepath.Join(f.path, "main.tf"), []byte(configuration), 0o600))
}

func (f folder) command(arguments ...string) *exec.Cmd {
	ctx, cancel := context.WithTimeout(f.t.Context(), 4*time.Minute)
	f.t.Cleanup(cancel)
	command := exec.CommandContext(ctx, os.Getenv(terraformVariable), arguments...)
	command.Dir, command.Env = f.path, f.env
	return command
}

func (f folder) run(arguments ...string) (string, error) {
	output, err := f.command(arguments...).CombinedOutput()
	// As it breaks lines wherever they are full.
	return strings.Join(strings.Fields(strings.NewReplacer("│", " ", "╷", " ", "╵", " ").Replace(string(output))), " "), err
}

func (f folder) mustRun(arguments ...string) string {
	f.t.Helper()
	output, err := f.run(arguments...)
	if err != nil {
		f.t.Fatalf("%v: %v\n%s", arguments, err, output)
	}
	return output
}

// isDone fails unless there is nothing left to do.
func (f folder) isDone() {
	f.t.Helper()
	if output, err := f.run("plan", "-no-color", "-detailed-exitcode"); err != nil {
		f.t.Errorf("the next plan is not empty: %v\n%s", err, output)
	}
}
