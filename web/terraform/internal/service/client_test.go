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
	c, waits := fake(t, func(w http.ResponseWriter, _ *http.Request) {
		if asked++; asked <= 2 {
			w.Header().Set("Retry-After", "37")
			refuse(w, 429, `{"error":"too many attempts; try again later"}`)
			return
		}
		fmt.Fprint(w, `{"id":"1"}`)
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
		if first(s.all, func(t Team) bool { return t.Name == team.Name }) != nil {
			return 409
		}
		team.ID, team.Version = fmt.Sprint(s.posts), "1"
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
		if err != nil || made.ID != "1" || len(s.all) != 1 || s.posts != 1 {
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
	c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) {
		asked++
		cancel()
		time.Sleep(50 * time.Millisecond)
		fmt.Fprint(w, `{"id":"1"}`)
	})
	if made, err := c.CreateTeam(ctx, Team{}); err != nil || made.ID != "1" {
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
		{200, `<html>sign in</html>`, "Is url right", "sign in<"},
	} {
		c, _ := fake(t, func(w http.ResponseWriter, _ *http.Request) { refuse(w, one.status, one.body) })
		_, err := c.Teams(t.Context())
		if err == nil || !strings.Contains(err.Error(), one.says) || one.not != "" && strings.Contains(err.Error(), one.not) {
			t.Errorf("%d: %v", one.status, err)
		}
	}
}
