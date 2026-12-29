package service

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

const (
	token     = "tcwt_not-a-real-token-0000000000000000000000000"
	tokenSays = `{"name":"t","areas":[{"area":"teams","change":true}],
		"ends_at":"2030-01-01T00:00:00+00:00","works_until":"2029-01-01T00:00:00+00:00"}`
)

// fake is a service that answers what the test says, and the token by itself.
func fake(t *testing.T, answer http.HandlerFunc) (*Client, *[]time.Duration) {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/token" {
			fmt.Fprint(w, tokenSays)
			return
		}
		answer(w, r)
	}))
	t.Cleanup(server.Close)
	c, err := New(t.Context(), server.URL, token, "")
	if err != nil {
		t.Fatal(err)
	}
	var waits []time.Duration
	c.wait = func(ctx context.Context, d time.Duration) error {
		waits = append(waits, d)
		return ctx.Err()
	}
	return c, &waits
}

func refuse(w http.ResponseWriter, status int, body string) {
	w.WriteHeader(status)
	fmt.Fprint(w, body)
}

// made answers a POST as the service does.
func made(w http.ResponseWriter, r *http.Request) {
	var sent struct {
		ID string `json:"id"`
	}
	_ = json.NewDecoder(r.Body).Decode(&sent)
	w.WriteHeader(http.StatusCreated)
	_ = json.NewEncoder(w).Encode(sent)
}

func hangUp(http.ResponseWriter) { panic(http.ErrAbortHandler) }

func TestTheTokenGoesOnlyToOnesOwnService(t *testing.T) {
	for given, good := range map[string]bool{
		"https://triple-c.example.com":          true,
		"https://triple-c.example.com:8443/":    true,
		"http://localhost:8080":                 true,
		"http://127.0.0.1:8080":                 true,
		"http://[::1]:8080":                     true,
		"http://triple-c.example.com":           false,
		"http://localhost.example.com":          false,
		"http://localhost@triple-c.example.com": false,
		"https://user:pass@example.com":         false,
		"https://example.com/path":              false,
		"https://example.com/?a=b":              false,
		"https://example.com?":                  false,
		"https://example.com/#a":                false,
		"triple-c.example.com":                  false,
		"https:///":                             false,
		"ftp://example.com":                     false,
	} {
		if err := CheckURL(given); (err == nil) != good {
			t.Errorf("%s: %v", given, err)
		} else if err != nil && strings.Contains(err.Error(), "pass") {
			t.Errorf("%s is quoted: %v", given, err)
		}
	}
}

func TestARedirectIsNotFollowed(t *testing.T) {
	other := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		t.Errorf("%s got a request, with %q", r.Host, r.Header.Get("Authorization"))
	}))
	defer other.Close()
	for _, status := range []int{301, 302, 303, 307, 308} {
		c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) { http.Redirect(w, r, other.URL, status) })
		if _, err := c.Teams(t.Context()); err == nil || !strings.Contains(err.Error(), "redirect") {
			t.Errorf("%d: %v", status, err)
		}
	}
}

func TestNothingShowsASecret(t *testing.T) {
	c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, 500, "") })
	key := NewKey("not-a-real-key")
	_, err := c.CreateBackend(t.Context(), Backend{}, key)
	shown := fmt.Sprintf("%v %+v %#v %s %q %x %v", c, c, c, c.token, c.token, c.token, err)
	shown += fmt.Sprintf("%v %+v %#v %s %q", key, key, key, key.value, struct{ hidden any }{key})
	_, wrong := New(t.Context(), "http://localhost:1", token+"\n", "")
	shown += wrong.Error()
	for _, secret := range []string{"not-a-real", fmt.Sprintf("%x", "not-a-real")} {
		if strings.Contains(shown, secret) {
			t.Error(shown)
		}
	}
}

func TestOnlyTheGivenAuthorityIsTrusted(t *testing.T) {
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { fmt.Fprint(w, tokenSays) }))
	defer server.Close()
	started := time.Now()
	if _, err := New(t.Context(), server.URL, token, ""); err == nil {
		t.Error("an unknown certificate was taken")
	}
	if time.Since(started) > 5*time.Second {
		t.Error("it was tried again, though it cannot get better")
	}
	file := filepath.Join(t.TempDir(), "ca.pem")
	pem := "-----BEGIN CERTIFICATE-----\n" + base64Lines(server.Certificate().Raw) + "-----END CERTIFICATE-----\n"
	if err := os.WriteFile(file, []byte(pem), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := New(t.Context(), server.URL, token, file); err != nil {
		t.Error(err)
	}
	if _, err := New(t.Context(), server.URL, token, file+"x"); err == nil || !strings.Contains(err.Error(), "ca_file") {
		t.Error(err)
	}
}

func TestAChangeWaitsForRoom(t *testing.T) {
	asked := 0
	c, waits := fake(t, func(w http.ResponseWriter, r *http.Request) {
		if asked++; asked <= 2 {
			w.Header().Set("Retry-After", "37")
			refuse(w, 429, `{"error":"too many attempts; try again later"}`)
			return
		}
		made(w, r)
	})
	if _, err := c.CreateTeam(t.Context(), Team{Name: "a"}); err != nil || asked != 3 {
		t.Error(asked, err)
	}
	if len(*waits) != 2 || (*waits)[0] < 37*time.Second || (*waits)[0] > 38*time.Second {
		t.Error(*waits)
	}
}

func TestNobodyWaitsTenMinutes(t *testing.T) {
	c, waits := fake(t, func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Retry-After", "600")
		refuse(w, 429, `{"error":"too many attempts; try again later"}`)
	})
	if _, err := c.Teams(t.Context()); err == nil || len(*waits) != 0 {
		t.Error(*waits, err)
	}
}

// teams is a service with teams, of which a test can lose requests and answers.
type teams struct {
	sync.Mutex
	all         []Team
	posts, puts int
	loseRequest int
	loseAnswer  int
	onLost      func(*teams)
}

func (s *teams) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	s.Lock()
	defer s.Unlock()
	if r.Method == http.MethodGet {
		_ = json.NewEncoder(w).Encode(s.all)
		return
	}
	if s.loseRequest > 0 {
		s.loseRequest--
		hangUp(w)
	}
	var team Team
	_ = json.NewDecoder(r.Body).Decode(&team)
	status := s.change(r, team)
	if s.loseAnswer > 0 {
		s.loseAnswer--
		if s.onLost != nil {
			s.onLost(s)
		}
		hangUp(w)
	}
	if status >= 400 {
		refuse(w, status, `{"error":"no"}`)
		return
	}
	w.WriteHeader(status)
	if status == 201 {
		_ = json.NewEncoder(w).Encode(s.all[len(s.all)-1])
	}
}

func (s *teams) change(r *http.Request, team Team) int {
	switch r.Method {
	case http.MethodPost:
		s.posts++
		if first(s.all, func(t Team) bool { return t.Name == team.Name || t.ID == team.ID }) != nil {
			return 409
		}
		team.Version = "1"
		s.all = append(s.all, team)
		return 201
	case http.MethodPut:
		s.puts++
		old := first(s.all, func(t Team) bool { return "/api/teams/"+t.ID == r.URL.Path })
		if old == nil {
			return 404
		}
		if old.Version != team.Version {
			return 409
		}
		team.ID, team.Version = old.ID, old.Version+"1"
		*old = team
		return 204
	default:
		if len(s.all) == 0 {
			return 404
		}
		s.all = nil
		return 204
	}
}

func TestALostChangeIsMadeOnce(t *testing.T) {
	for _, lose := range []struct{ request, answer int }{{1, 0}, {0, 1}, {2, 1}} {
		start := func() (*teams, *Client) {
			s := &teams{loseRequest: lose.request, loseAnswer: lose.answer}
			c, _ := fake(t, s.ServeHTTP)
			return s, c
		}
		s, c := start()
		made, err := c.CreateTeam(t.Context(), Team{Name: "a"})
		if err != nil || len(s.all) != 1 || made != s.all[0] || made.ID == "" || s.posts != 1 {
			t.Errorf("create: %v, %+v, %+v", err, made, s.all)
		}
		s, c = start()
		s.all = []Team{{ID: "7", Name: "a", Version: "1"}}
		version, err := c.UpdateTeam(t.Context(), "7", Team{Name: "b", Version: "1"})
		if err != nil || version != "11" || s.puts != 1 {
			t.Errorf("update: %v, %s, %d", err, version, s.puts)
		}
		s, c = start()
		s.all = []Team{{ID: "7", Name: "a", Version: "1"}}
		if err := c.DeleteTeam(t.Context(), "7", "1"); err != nil || len(s.all) != 0 {
			t.Errorf("delete: %v", err)
		}
	}
}

func TestALostChangeDoesNotUndoSomebodyElses(t *testing.T) {
	s := &teams{all: []Team{{ID: "7", Name: "a", Version: "1"}}, loseAnswer: 1}
	s.onLost = func(s *teams) { s.all[0].Name, s.all[0].Version = "theirs", "2" }
	c, _ := fake(t, s.ServeHTTP)
	_, err := c.UpdateTeam(t.Context(), "7", Team{Name: "b", Version: "1"})
	if !errors.Is(err, errUnclear) || s.puts != 1 || s.all[0].Name != "theirs" {
		t.Error(err, s.puts, s.all)
	}
}

func TestAChangeFromAnOldStateIsSaidPlainly(t *testing.T) {
	s := &teams{all: []Team{{ID: "7", Name: "a", Version: "2"}, {ID: "8", Name: "b", Version: "1"}}}
	c, _ := fake(t, s.ServeHTTP)
	if _, err := c.UpdateTeam(t.Context(), "7", Team{Name: "c", Version: "1"}); !errors.Is(err, ErrChanged) {
		t.Error(err)
	}
	c, _ = fake(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			s.ServeHTTP(w, r)
			return
		}
		refuse(w, 409, `{"error":"there is already a team with this name"}`)
	})
	_, err := c.UpdateTeam(t.Context(), "8", Team{Name: "a", Version: "1"})
	if err == nil || !strings.Contains(err.Error(), "already a team with this name") {
		t.Error(err)
	}
}

func TestPatienceEnds(t *testing.T) {
	c, waits := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, 503, "<html>down</html>") })
	_, err := c.Teams(t.Context())
	var all time.Duration
	for _, wait := range *waits {
		all += wait
	}
	if !isLost(err) || all < patience || all > patience+15*time.Second {
		t.Error(all, err)
	}
}

// Else Terraform would not know of what the service has just made.
func TestWhatWasBegunIsFinished(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	asked := 0
	c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) {
		asked++
		cancel()
		time.Sleep(50 * time.Millisecond)
		made(w, r)
	})
	if made, err := c.CreateTeam(ctx, Team{}); err != nil || made.ID == "" {
		t.Error(made, err)
	}
	if _, err := c.CreateTeam(ctx, Team{}); !errors.Is(err, context.Canceled) || asked != 1 {
		t.Error(asked, err)
	}
}

func TestRefusalsAreExplained(t *testing.T) {
	for _, one := range []struct {
		status          int
		body, says, not string
	}{
		{401, `{"error":"not signed in"}`, "does not work", ""},
		{403, `{"error":"no","code":"not_in_area"}`, `area "teams"`, ""},
		{400, `{"error":"name is odd"}`, "name is odd", ""},
		{500, `<html>stack trace</html>`, "status 500", "stack"},
		{404, `{"error":"not found"}`, "not found", ""},
		{200, `<html>sign in</html>`, "Is url right", "sign in<"},
	} {
		c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, one.status, one.body) })
		_, err := c.Teams(t.Context())
		if err == nil || !strings.Contains(err.Error(), one.says) || one.not != "" && strings.Contains(err.Error(), one.not) {
			t.Errorf("%d: %v", one.status, err)
		}
	}
}

func TestTheAreaOfRulesIsNamed(t *testing.T) {
	c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, 403, `{"error":"no","code":"not_in_area"}`) })
	_, _, reads := c.BackendRule(t.Context(), BackendRule{})
	_, sets := c.SetBackendRule(t.Context(), BackendRule{})
	for what, err := range map[string]error{
		"read": reads, "set": sets, "remove": c.RemoveBackendRule(t.Context(), BackendRule{}),
	} {
		if err == nil || !strings.Contains(err.Error(), `area "backend_rules"`) {
			t.Errorf("%s: %v", what, err)
		}
	}
}

func TestALookAlikeIsNotTaken(t *testing.T) {
	theirs := Team{ID: "7", Name: "a", OIDCGroup: "g", Version: "1"}
	sent := Team{Name: "a", OIDCGroup: "g"}
	for name, s := range map[string]*teams{
		"there before":    {all: []Team{theirs}, loseRequest: 1},
		"made meanwhile":  {loseAnswer: 1, onLost: func(s *teams) { s.all = []Team{theirs} }},
		"there all along": {all: []Team{theirs}, loseRequest: 1, loseAnswer: 1},
	} {
		c, _ := fake(t, s.ServeHTTP)
		made, err := c.CreateTeam(t.Context(), sent)
		if !IsConflict(err) || made.ID != "" || len(s.all) != 1 || s.all[0] != theirs {
			t.Errorf("%s: %v, %+v, %+v", name, err, made, s.all)
		}
	}
	posts := 0
	theirBackend := Backend{ID: "7", Scope: "global", Kind: "ollama", Name: "a", Model: "m", HasKey: true, Version: "1"}
	c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			_ = json.NewEncoder(w).Encode([]Backend{theirBackend})
			return
		}
		if posts++; posts == 1 {
			refuse(w, 503, "<html>down</html>")
			return
		}
		refuse(w, 409, `{"error":"there is already a backend with this name"}`)
	})
	mine := theirBackend
	mine.ID, mine.Version = "", ""
	made, err := c.CreateBackend(t.Context(), mine, NewKey("not-a-real-key"))
	if !IsConflict(err) || made.ID != "" || posts != 2 {
		t.Error(err, made, posts)
	}
}

// Whoever changed it since then made another version, which is not the one that Terraform sent.
func TestWhatWasChangedRightAfterItWasMadeIsNotKnown(t *testing.T) {
	s := &teams{loseAnswer: 1}
	s.onLost = func(s *teams) { s.all[0].OIDCGroup, s.all[0].Version = "theirs", "2" }
	c, _ := fake(t, s.ServeHTTP)
	made, err := c.CreateTeam(t.Context(), Team{Name: "a", OIDCGroup: "g"})
	if err != nil || made.ID != s.all[0].ID || made.Version != "" {
		t.Error(err, made, s.all)
	}
	var there Backend
	c, _ = fake(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			_ = json.NewEncoder(w).Encode([]Backend{there})
			return
		}
		_ = json.NewDecoder(r.Body).Decode(&there)
		there.HasKey, there.Model, there.Version = true, "theirs", "2"
		hangUp(w)
	})
	backend, err := c.CreateBackend(t.Context(), Backend{Scope: "global", Name: "a"}, NewKey("not-a-real-key"))
	if err != nil || backend.ID != there.ID || backend.Version != "" {
		t.Error(err, backend, there)
	}
}

func TestAnAnswerOfSomebodyElseCountsForNothing(t *testing.T) {
	const page = `<html>not-for-errors</html>`
	do := map[string]func(*Client) error{
		"GET": func(c *Client) error {
			_, err := c.UserLimits(t.Context(), "7")
			return err
		},
		"POST": func(c *Client) error {
			_, err := c.CreateTeam(t.Context(), Team{Name: "a"})
			return err
		},
		"PUT": func(c *Client) error {
			_, err := c.UpdateTeam(t.Context(), "7", Team{Name: "b", Version: "1"})
			return err
		},
		"DELETE": func(c *Client) error { return c.DeleteTeam(t.Context(), "7", "1") },
	}
	for _, one := range []struct {
		method string
		status int
		body   string
	}{
		{"GET", 200, page}, {"GET", 404, page}, {"GET", 404, `{"message":"not-for-errors"}`}, {"GET", 404, ``},
		{"GET", 202, `{"limits":null}`},
		{"POST", 200, page}, {"POST", 201, page}, {"POST", 201, `{"id":"not-for-errors"}`}, {"POST", 409, page},
		{"PUT", 200, page}, {"PUT", 200, `{}`}, {"PUT", 404, page}, {"PUT", 409, page},
		{"DELETE", 200, page}, {"DELETE", 202, ``}, {"DELETE", 404, page}, {"DELETE", 404, `"not-for-errors"`},
		{"DELETE", 401, page}, {"DELETE", 429, page},
	} {
		c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) {
			if r.Method == one.method {
				refuse(w, one.status, one.body)
				return
			}
			fmt.Fprint(w, `[{"id":"7","name":"a","version":"1"}]`)
		})
		err := do[one.method](c)
		if err == nil || IsConflict(err) || errors.Is(err, ErrChanged) || strings.Contains(err.Error(), "not-for-errors") ||
			!strings.Contains(err.Error(), fmt.Sprint(one.status)) || !strings.Contains(err.Error(), c.origin+"/api/") {
			t.Errorf("%s %d %s: %v", one.method, one.status, one.body, err)
		}
	}
	c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, 404, `{"error":"not found"}`) })
	if err := do["DELETE"](c); err != nil {
		t.Error("what the service itself calls gone:", err)
	}
}

// Without a version the service replaces whatever is there.
func TestEachChangeNamesItsVersion(t *testing.T) {
	var bodies []map[string]any
	c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			refuse(w, 404, `{"error":"not found"}`)
			return
		}
		var body map[string]any
		_ = json.NewDecoder(r.Body).Decode(&body)
		bodies = append(bodies, body)
		refuse(w, 409, `{"error":"this was changed meanwhile"}`)
	})
	ctx := t.Context()
	_, err1 := c.UpdateTeam(ctx, "7", Team{})
	_, err2 := c.SetDefaultLimits(ctx, LimitValues{})
	_, err3 := c.SetGroupLimits(ctx, "g", GroupLimits{})
	_, err4 := c.SetUserLimits(ctx, "7", LimitValues{})
	_, err5 := c.UpdateBackend(ctx, "7", Backend{}, Key{})
	_, err6 := c.SetBackendRule(ctx, BackendRule{Group: new("g")})
	errs := []error{err1, err2, err3, err4, err5, err6, c.DeleteTeam(ctx, "7", ""), c.RemoveGroupLimits(ctx, "g", ""),
		c.DeleteBackend(ctx, "7", ""), c.RemoveBackendRule(ctx, BackendRule{})}
	for n, err := range errs {
		if version, isThere := bodies[n]["version"]; err == nil || !isThere || version != "" {
			t.Error(n, err, bodies[n])
		}
	}
	// The service takes none for something new.
	_, _ = c.CreateTeam(ctx, Team{Version: "1"})
	if _, isThere := bodies[len(errs)]["version"]; isThere {
		t.Error(bodies[len(errs)])
	}
}

func TestLimitsWithoutTheVersionOfNoneAreRefused(t *testing.T) {
	c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { fmt.Fprint(w, `{"default":{"version":"1"},"groups":[]}`) })
	if _, err := c.Limits(t.Context()); err == nil || !strings.Contains(err.Error(), "older") {
		t.Error(err)
	}
}

func TestHowManySnapshotsIsComparedOnlyIfItWasSent(t *testing.T) {
	two, three := int32(2), int32(3)
	now := LimitValues{MaxSystems: 1, MaxSnapshots: &two}
	for want, sent := range map[bool][]*int32{true: {nil, new(int32(2))}, false: {&three, new(int32(0))}} {
		for _, number := range sent {
			if now.Is(LimitValues{MaxSystems: 1, MaxSnapshots: number}) != want {
				t.Error(want, number)
			}
		}
	}
	if (LimitValues{}).Is(LimitValues{MaxSnapshots: &two}) {
		t.Error("a service that does not say it does not have it")
	}
}

func TestOnlyAServiceWithoutSnapshotsIsCalledTooOld(t *testing.T) {
	zero := int32(0)
	for _, one := range []struct {
		shown  string
		status int
		sent   *int32
		isOld  bool
	}{
		{"", 400, &zero, true},
		{"", 400, nil, false},
		{"", 403, &zero, false},
		{`"max_snapshots":0,`, 400, &zero, false},
	} {
		c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) {
			if r.Method == http.MethodGet {
				fmt.Fprintf(w, `{"default":{%s"version":"1"},"groups":[],"version_of_none":"0"}`, one.shown)
				return
			}
			refuse(w, one.status, `{"error":"the reason"}`)
		})
		values := LimitValues{MaxSnapshots: one.sent, Version: "1"}
		_, err1 := c.SetDefaultLimits(t.Context(), values)
		_, err2 := c.SetGroupLimits(t.Context(), "g", GroupLimits{LimitValues: values})
		_, err3 := c.SetUserLimits(t.Context(), "7", values)
		for n, err := range []error{err1, err2, err3} {
			said := "the reason"
			if one.isOld {
				said = "migration 21"
			}
			if err == nil || !strings.Contains(err.Error(), said) {
				t.Errorf("%+v, %d: %v", one, n, err)
			}
		}
	}
}

func TestABackendOnBedrockIsComparedByItsRegionAndRole(t *testing.T) {
	sent := Backend{Kind: Bedrock, Region: new("us-west-2"), RoleARN: new("arn:aws:iam::123456789012:role/bedrock")}
	now := sent
	now.Address = new("https://bedrock-runtime.us-west-2.amazonaws.com")
	if !now.Is(sent, Key{}) {
		t.Error("the address that the service shows is a difference")
	}
	region, role := now, now
	region.Region, role.RoleARN = new("eu-central-1"), nil
	if region.Is(sent, Key{}) || role.Is(sent, Key{}) {
		t.Error("another region or role is none")
	}
	body := sent.body(Key{})
	if body["region"] == nil || body["role_arn"] == nil {
		t.Error(body)
	}
	sent.RoleARN = nil
	if role, isThere := sent.body(Key{})["role_arn"]; !isThere || role.(*string) != nil {
		t.Error("the service has to be told that there is no role")
	}
	if _, isThere := (Backend{Kind: "ollama"}).body(Key{})["region"]; isThere {
		t.Error("a service from before Bedrock would refuse this")
	}
}

func TestAHardwareAddressIsSentOnlyWhereThereIsOneOrWas(t *testing.T) {
	sent := Backend{Kind: "ollama", Address: new("http://a")}
	if _, isThere := sent.body(Key{})["mac_address"]; isThere {
		t.Error("a service from before that would refuse this")
	}
	sent.WithMac = true
	if mac, isThere := sent.body(Key{})["mac_address"]; !isThere || mac.(*string) != nil {
		t.Error("the service has to be told that there is none any more")
	}
	const clean = "00:00:5e:00:53:af"
	now := sent
	now.MacAddress = new(clean)
	if now.Is(sent, Key{}) {
		t.Error("another hardware address is no difference")
	}
	for _, given := range []string{clean, "00-00-5E-00-53-AF", "0000.5e00.53af", "00005E0053AF"} {
		sent.MacAddress = new(given)
		if CheckMac(given) != nil || !now.Is(sent, Key{}) {
			t.Error(given)
		}
	}
	for _, given := range []string{"", "00:00:5e:00:53", "00:00-5e:00:53:af", "00:00:5e:00:53:ag", "192.0.2.1"} {
		if CheckMac(given) == nil {
			t.Error(given)
		}
	}
	if _, isThere := (Backend{Kind: Bedrock, WithMac: true}).body(Key{})["mac_address"]; isThere {
		t.Error("nobody can wake that")
	}
}

func TestARuleThatOnlyLostRemovedBackendsIsStillTheSame(t *testing.T) {
	was := BackendRule{Backends: []string{"A", "b"}, OwnKeys: true, Version: "1"}
	for _, one := range []struct{ rules, backends, want string }{
		{`{"backends":["a"],"own_keys":true,"version":"2"}`, `{"id":"a"}`, "2"},
		// It is still there, so somebody took it out.
		{`{"backends":["a"],"own_keys":true,"version":"2"}`, `{"id":"a"},{"id":"b"}`, "1"},
		{`{"backends":["a"],"own_keys":false,"version":"2"}`, `{"id":"a"}`, "1"},
		{`{"backends":["a","c"],"own_keys":true,"version":"2"}`, `{"id":"a"},{"id":"c"}`, "1"},
		{`{"backends":["a"],"own_keys":true,"version":"2","group":"g"}`, `{"id":"a"}`, "1"},
		{"", `{"id":"a"}`, "1"},
	} {
		c, _ := fake(t, func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/api/backends" {
				fmt.Fprintf(w, "[%s]", one.backends)
				return
			}
			fmt.Fprintf(w, `{"rules":[%s],"version_of_none":"0"}`, one.rules)
		})
		c.Token.Areas = []Grant{{BackendRules, true}, {Backends, false}}
		if got, err := c.WithoutRemoved(t.Context(), was); got != one.want || err != nil {
			t.Errorf("%+v: %q %v", one, got, err)
		}
		// Who may not see the backends cannot say why one is gone.
		c.Token.Areas = []Grant{{BackendRules, true}}
		if got, err := c.WithoutRemoved(t.Context(), was); got != "1" || err != nil {
			t.Errorf("without the backends, %+v: %q %v", one, got, err)
		}
	}
}

func TestAServiceWithoutRulesIsCalledTooOld(t *testing.T) {
	c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, 404, `{"error":"not found"}`) })
	if _, _, err := c.BackendRule(t.Context(), BackendRule{}); err == nil || !strings.Contains(err.Error(), "migration 28") {
		t.Error(err)
	}
}
