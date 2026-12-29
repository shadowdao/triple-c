package service

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"time"
)

// Areas of what a token may do.
const (
	Teams        = "teams"
	Limits       = "limits"
	Backends     = "backends"
	BackendRules = "backend_rules"
	Platforms    = "platforms"
	Users        = "users"
	Secrets      = "secrets"
)

// ErrChanged is for a change that was made from an older state than the present one.
var ErrChanged = errors.New("It was changed or deleted on the page or by somebody else since Terraform looked, so nothing was " +
	"done. Run the plan again to see what it is now.")

// errUnclear is for a change whose answer was lost, where what is there now is not what was asked for.
var errUnclear = errors.New("The answer of the service was lost, and what is there now is neither what was there " +
	"before nor certainly what was sent. Run the plan again to see what it is now.")

var errNoUser = errors.New("There is no user with this ID. A user is there after signing in for the first time.")

// ErrExists is for something new that is there already.
var ErrExists = errors.New("It is there already, and not in Terraform's state. Import it, or remove it on the page.")

type Token struct {
	Name       string    `json:"name"`
	Areas      []Grant   `json:"areas"`
	EndsAt     time.Time `json:"ends_at"`
	WorksUntil time.Time `json:"works_until"`
}

type Grant struct {
	Area   string `json:"area"`
	Change bool   `json:"change"`
}

func (t Token) MayChange(area string) bool { return slices.Contains(t.Areas, Grant{area, true}) }

// MayRead says it also of an area that may be changed.
func (t Token) MayRead(area string) bool {
	return slices.ContainsFunc(t.Areas, func(g Grant) bool { return g.Area == area })
}

type Team struct {
	ID           string  `json:"id,omitempty"`
	Name         string  `json:"name"`
	OIDCGroup    string  `json:"oidc_group"`
	ManagerGroup *string `json:"manager_group"`
	// Names the state that this is. In a change, the one it was made from: also if it is empty, since the
	// service replaces whatever is there if none is named.
	Version string `json:"version"`
}

// Is says whether the service, which has `t`, got it by being sent `sent`.
func (t Team) Is(sent Team) bool {
	return t.Name == CleanName(sent.Name) && t.OIDCGroup == sent.OIDCGroup && same(t.ManagerGroup, sent.ManagerGroup)
}

func same(a, b *string) bool { return a == b || a != nil && b != nil && *a == *b }

type seen struct {
	Version string `json:"version"`
}

func (c *Client) Teams(ctx context.Context) ([]Team, error) {
	var teams []Team
	return teams, c.get(ctx, "/api/teams", Teams, patience, &teams)
}

// Team is nil if there is none with this ID.
func (c *Client) Team(ctx context.Context, id string) (*Team, error) {
	teams, err := c.Teams(ctx)
	return first(teams, func(t Team) bool { return t.ID == strings.ToLower(id) }), err
}

func first[T any](all []T, is func(T) bool) *T {
	if n := slices.IndexFunc(all, is); n >= 0 {
		return &all[n]
	}
	return nil
}

func (c *Client) CreateTeam(ctx context.Context, team Team) (Team, error) {
	body := map[string]any{"name": team.Name, "oidc_group": team.OIDCGroup, "manager_group": team.ManagerGroup}
	return create(ctx, c, "/api/teams", Teams, body, func(id string) (*Team, error) {
		made, err := c.Team(ctx, id)
		if made != nil && !made.Is(team) {
			made.Version = ""
		}
		return made, err
	}, func(t Team) string { return t.ID })
}

// create makes something with an ID of its own. If the answer is lost, only that ID proves that what is there was
// made here: somebody else can have made the same. `find` looks for it, and leaves the version empty if
// somebody has already changed it.
func create[T any](
	ctx context.Context, c *Client, path, area string, body map[string]any, find func(id string) (*T, error), idOf func(T) string,
) (T, error) {
	id := newID()
	body["id"] = id
	var made, none T
	err := c.change(ctx, http.MethodPost, path, area, body, &made, func() (bool, error) {
		found, err := find(id)
		if found != nil {
			made = *found
		}
		return found != nil, err
	})
	if err == nil && idOf(made) != id {
		err = &foreign{http.MethodPost, c.origin + path, http.StatusCreated}
	}
	if err != nil {
		return none, err
	}
	return made, nil
}

// newID is a random UUID.
func newID() string {
	var b [16]byte
	_, _ = rand.Read(b[:])
	b[6], b[8] = b[6]&0x0f|0x40, b[8]&0x3f|0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[:4], b[4:6], b[6:8], b[8:10], b[10:])
}

// UpdateTeam answers the new version.
func (c *Client) UpdateTeam(ctx context.Context, id string, team Team) (string, error) {
	return update(ctx, c, "/api/teams/"+url.PathEscape(id), Teams, team, team.Version, state[Team]{
		find:    func() (*Team, error) { return c.Team(ctx, id) },
		version: func(t Team) string { return t.Version },
		is:      func(t Team) bool { return t.Is(team) },
		isPlain: true, notFound: ErrChanged,
	})
}

func (c *Client) DeleteTeam(ctx context.Context, id, version string) error {
	return remove(ctx, c, "/api/teams/"+url.PathEscape(id), Teams, version, state[Team]{
		find:    func() (*Team, error) { return c.Team(ctx, id) },
		version: func(t Team) string { return t.Version },
	})
}

// state is how to look at the thing that a change is about.
type state[T any] struct {
	// Nil if it is not there.
	find    func() (*T, error)
	version func(T) string
	// Whether it is as it was sent.
	is func(T) bool
	// Whether all that was sent can be seen, unlike a key.
	isPlain bool
	// What it means that it, or what it belongs to, is not there. A default and a group always are.
	notFound error
}

// update puts `body`, made from the state `from`, and answers the version it has then. That is empty if somebody
// has already changed it again. The service refuses a change from there, and the next plan shows theirs.
func update[T any](ctx context.Context, c *Client, path, area string, body any, from string, s state[T]) (string, error) {
	err := c.change(ctx, http.MethodPut, path, area, body, nil, func() (bool, error) {
		now, err := s.find()
		switch {
		case err != nil:
			return false, err
		case now == nil:
			// Not there before either, or gone. The service says so.
			return false, nil
		case s.version(*now) == from:
			return false, nil
		case s.is(*now) && s.isPlain:
			return true, nil
		}
		return false, errUnclear
	})
	if err != nil {
		return "", changedMeanwhile(err, from, s)
	}
	// It is saved, so what goes wrong now must not look as if it were not.
	now, err := s.find()
	if err != nil || now == nil || !s.is(*now) {
		return "", nil
	}
	return s.version(*now), nil
}

// remove is no error if it is gone already.
func remove[T any](ctx context.Context, c *Client, path, area, from string, s state[T]) error {
	isGone := func() (bool, error) {
		now, err := s.find()
		return err == nil && now == nil, err
	}
	err := c.change(ctx, http.MethodDelete, path, area, seen{from}, nil, isGone)
	if hasStatus(err, http.StatusNotFound) {
		return nil
	}
	if IsConflict(err) {
		if gone, _ := isGone(); gone {
			return nil
		}
	}
	return changedMeanwhile(err, from, s)
}

// changedMeanwhile tells a conflict about the version from others, such as a name that is taken.
func changedMeanwhile[T any](err error, from string, s state[T]) error {
	if hasStatus(err, http.StatusNotFound) && s.notFound != nil {
		return s.notFound
	}
	if !IsConflict(err) {
		return err
	}
	now, failed := s.find()
	if failed == nil && (now == nil || s.version(*now) != from) {
		return ErrChanged
	}
	return err
}

// LimitValues are what somebody may have at most. Sizes are nil for all, and empty for none.
type LimitValues struct {
	MaxSystems   int32 `json:"max_systems"`
	MaxCores     int32 `json:"max_cores"`
	MaxMemoryMiB int32 `json:"max_memory_mib"`
	MaxDataGiB   int32 `json:"max_data_gib"`
	// Of each system. In a change, nil leaves the number as it is; a service from before snapshots does not say it.
	MaxSnapshots *int32   `json:"max_snapshots,omitempty"`
	Sizes        []string `json:"sizes"`
	Version      string   `json:"version"`
}

func (l LimitValues) Is(sent LimitValues) bool {
	return l.MaxSystems == sent.MaxSystems && l.MaxCores == sent.MaxCores && l.MaxMemoryMiB == sent.MaxMemoryMiB &&
		l.MaxDataGiB == sent.MaxDataGiB && SameIDs(l.Sizes, sent.Sizes) &&
		(sent.MaxSnapshots == nil || l.MaxSnapshots != nil && *l.MaxSnapshots == *sent.MaxSnapshots)
}

// SameIDs compares IDs as the service does: without order, and each once.
func SameIDs(a, b []string) bool {
	return (a == nil) == (b == nil) && slices.Equal(cleanIDs(a), cleanIDs(b))
}

func cleanIDs(ids []string) []string {
	clean := make([]string, 0, len(ids))
	for _, id := range ids {
		clean = append(clean, strings.ToLower(id))
	}
	slices.Sort(clean)
	return slices.Compact(clean)
}

type GroupLimits struct {
	Group string `json:"group,omitempty"`
	// What admins call it.
	Name *string `json:"name"`
	LimitValues
}

func (l GroupLimits) Is(sent GroupLimits) bool {
	return same(l.Name, CleanLabel(sent.Name)) && l.LimitValues.Is(sent.LimitValues)
}

// AllLimits has no limits of users: those are asked for one by one, with their version.
type AllLimits struct {
	Default LimitValues   `json:"default"`
	Groups  []GroupLimits `json:"groups"`
	// That of a group or user without limits.
	VersionOfNone string `json:"version_of_none"`
}

func (c *Client) Limits(ctx context.Context) (AllLimits, error) {
	var limits AllLimits
	err := c.get(ctx, "/api/limits", Limits, patience, &limits)
	if err == nil && limits.VersionOfNone == "" {
		err = errors.New("The service is older than this provider: it does not say the version of limits that are not " +
			"there, without which somebody else's could be replaced unseen.")
	}
	return limits, err
}

var errNoSnapshots = errors.New("max_snapshots needs a service with migration 21 or later, which is the first that has " +
	"snapshots. This one is older: update it, or leave max_snapshots out.")

// explained says so if limits were refused because the service does not know `max_snapshots`. Its own answer
// does not name the field.
func (c *Client) explained(ctx context.Context, sent LimitValues, version string, err error) (string, error) {
	if sent.MaxSnapshots != nil && hasStatus(err, http.StatusBadRequest) {
		if now, failed := c.Limits(ctx); failed == nil && now.Default.MaxSnapshots == nil {
			err = errNoSnapshots
		}
	}
	return version, err
}

// SetDefaultLimits, like the next ones, answers the new version. The version in `limits` is the one that
// is replaced.
func (c *Client) SetDefaultLimits(ctx context.Context, limits LimitValues) (string, error) {
	version, err := update(ctx, c, "/api/limits", Limits, limits, limits.Version, state[LimitValues]{
		find: func() (*LimitValues, error) {
			all, err := c.Limits(ctx)
			return &all.Default, err
		},
		version: func(l LimitValues) string { return l.Version },
		is:      func(l LimitValues) bool { return l.Is(limits) },
		isPlain: true,
	})
	return c.explained(ctx, limits, version, err)
}

// GroupLimits are nil if the group has none.
func (c *Client) GroupLimits(ctx context.Context, group string) (*GroupLimits, error) {
	all, err := c.Limits(ctx)
	return first(all.Groups, func(l GroupLimits) bool { return l.Group == group }), err
}

func ofGroup(group string) string { return "/api/limits/groups?group=" + url.QueryEscape(group) }

func (c *Client) groupState(ctx context.Context, group string, sent GroupLimits) state[GroupLimits] {
	return state[GroupLimits]{
		find:    func() (*GroupLimits, error) { return c.GroupLimits(ctx, group) },
		version: func(l GroupLimits) string { return l.Version },
		is:      func(l GroupLimits) bool { return l.Is(sent) },
		isPlain: true,
	}
}

func (c *Client) SetGroupLimits(ctx context.Context, group string, limits GroupLimits) (string, error) {
	limits.Group = ""
	version, err := update(ctx, c, ofGroup(group), Limits, limits, limits.Version, c.groupState(ctx, group, limits))
	return c.explained(ctx, limits.LimitValues, version, err)
}

func (c *Client) RemoveGroupLimits(ctx context.Context, group, version string) error {
	return remove(ctx, c, ofGroup(group), Limits, version, c.groupState(ctx, group, GroupLimits{}))
}

func ofUser(id string) string { return "/api/users/" + url.PathEscape(id) + "/limits" }

// UserLimits are nil if the user has none of their own, or is not there.
func (c *Client) UserLimits(ctx context.Context, id string) (*LimitValues, error) {
	var shown struct {
		Limits  *LimitValues
		Version string
		// Missing for a token that may not read users, which gets the user's own limits only.
		From *struct{ Kind string }
	}
	err := c.get(ctx, ofUser(id), Limits, patience, &shown)
	if hasStatus(err, http.StatusNotFound) {
		return nil, nil
	}
	if err != nil || shown.Limits == nil || shown.From != nil && shown.From.Kind != "user" {
		return nil, err
	}
	shown.Limits.Version = shown.Version
	return shown.Limits, nil
}

func (c *Client) userState(ctx context.Context, id string, sent LimitValues) state[LimitValues] {
	return state[LimitValues]{
		find:    func() (*LimitValues, error) { return c.UserLimits(ctx, id) },
		version: func(l LimitValues) string { return l.Version },
		is:      func(l LimitValues) bool { return l.Is(sent) },
		isPlain: true, notFound: errNoUser,
	}
}

func (c *Client) SetUserLimits(ctx context.Context, id string, limits LimitValues) (string, error) {
	version, err := update(ctx, c, ofUser(id), Limits, limits, limits.Version, c.userState(ctx, id, limits))
	return c.explained(ctx, limits, version, err)
}

func (c *Client) RemoveUserLimits(ctx context.Context, id, version string) error {
	return remove(ctx, c, ofUser(id), Limits, version, c.userState(ctx, id, LimitValues{}))
}

// Backend is one for everybody or of a team.
type Backend struct {
	ID         string  `json:"id,omitempty"`
	Scope      string  `json:"scope"`
	TeamID     *string `json:"team_id"`
	Kind       string  `json:"kind"`
	Name       string  `json:"name"`
	Address    *string `json:"address"`
	Model      string  `json:"model"`
	SmallModel *string `json:"small_model"`
	// Both only for Bedrock.
	Region  *string `json:"region"`
	RoleARN *string `json:"role_arn"`
	// Only for one that HasAddress.
	MacAddress *string `json:"mac_address"`
	// WithMac says that it is to be told to the service even if there is none now. One from before the
	// waking of computers knows no such thing.
	WithMac bool   `json:"-"`
	HasKey  bool   `json:"has_key"`
	Version string `json:"version"`
}

const (
	// OllamaCloud is the kind that is always at the same address.
	OllamaCloud = "ollama_cloud"
	// Bedrock is the kind whose address follows from its region.
	Bedrock = "bedrock"
)

// HasAddress says whether a backend of this kind is given one. The service shows one for the others too.
func HasAddress(kind string) bool { return kind != OllamaCloud && kind != Bedrock }

// Partition is the separate part of AWS that a region is in. A key of one is for all regions of it, and for no other.
func Partition(region string) string {
	if strings.HasPrefix(region, "us-gov-") {
		return "aws-us-gov"
	}
	return "aws"
}

// Key is what a change does to a backend's key. The zero value leaves it as it is.
type Key struct {
	// Without a text to remove it.
	value  secret
	IsSent bool
}

// IsSet says whether there is a key after the change.
func (k Key) IsSet() bool { return k.value.text != nil }

// NewKey is a key to send.
func NewKey(value string) Key { return Key{value: secret{&value}, IsSent: true} }

func (b Backend) Is(sent Backend, key Key) bool {
	address := sent.Address
	if address != nil {
		clean := CleanAddress(*address)
		address = &clean
	}
	mac := sent.MacAddress
	if mac != nil {
		clean := CleanMac(*mac)
		mac = &clean
	}
	isThere := !HasAddress(b.Kind) || same(b.Address, address)
	return isThere && same(b.MacAddress, mac) && same(b.Region, sent.Region) && same(b.RoleARN, sent.RoleARN) && b.isAt(sent) && b.Kind == sent.Kind && b.Model == sent.Model &&
		same(b.SmallModel, sent.SmallModel) && (!key.IsSent || b.HasKey == key.IsSet())
}

func (b Backend) isAt(sent Backend) bool {
	isTeam := sent.TeamID == nil && b.TeamID == nil ||
		sent.TeamID != nil && b.TeamID != nil && strings.EqualFold(*sent.TeamID, *b.TeamID)
	return b.Scope == sent.Scope && isTeam && b.Name == CleanName(sent.Name)
}

func (b Backend) body(key Key) map[string]any {
	body := map[string]any{
		"scope": b.Scope, "team_id": b.TeamID, "kind": b.Kind, "name": b.Name, "address": b.Address,
		"model": b.Model, "small_model": b.SmallModel,
	}
	if b.Kind == Bedrock {
		// Not for the others: a service from before Bedrock knows neither.
		body["region"], body["role_arn"] = b.Region, b.RoleARN
	}
	if HasAddress(b.Kind) && (b.MacAddress != nil || b.WithMac) {
		body["mac_address"] = b.MacAddress
	}
	if key.IsSent {
		body["key"] = nil
		if key.IsSet() {
			body["key"] = *key.value.text
		}
	}
	return body
}

func (c *Client) Backends(ctx context.Context) ([]Backend, error) {
	var backends []Backend
	return backends, c.get(ctx, "/api/backends", Backends, patience, &backends)
}

func (c *Client) Backend(ctx context.Context, id string) (*Backend, error) {
	backends, err := c.Backends(ctx)
	return first(backends, func(b Backend) bool { return b.ID == strings.ToLower(id) }), err
}

func (c *Client) CreateBackend(ctx context.Context, backend Backend, key Key) (Backend, error) {
	return create(ctx, c, "/api/backends", Backends, backend.body(key), func(id string) (*Backend, error) {
		made, err := c.Backend(ctx, id)
		if made != nil && !made.Is(backend, key) {
			made.Version = ""
		}
		return made, err
	}, func(b Backend) string { return b.ID })
}

func (c *Client) backendState(ctx context.Context, id string, sent Backend, key Key) state[Backend] {
	return state[Backend]{
		find:    func() (*Backend, error) { return c.Backend(ctx, id) },
		version: func(b Backend) string { return b.Version },
		is:      func(b Backend) bool { return b.Is(sent, key) },
		isPlain: !key.IsSent || !key.IsSet(), notFound: ErrChanged,
	}
}

func (c *Client) UpdateBackend(ctx context.Context, id string, backend Backend, key Key) (string, error) {
	body := backend.body(key)
	body["version"] = backend.Version
	path := "/api/backends/" + url.PathEscape(id)
	return update(ctx, c, path, Backends, body, backend.Version, c.backendState(ctx, id, backend, key))
}

func (c *Client) DeleteBackend(ctx context.Context, id, version string) error {
	path := "/api/backends/" + url.PathEscape(id)
	return remove(ctx, c, path, Backends, version, c.backendState(ctx, id, Backend{}, Key{}))
}

// BackendRule is what somebody may open Claude Code with.
type BackendRule struct {
	// Both nil for the rule for everybody.
	Group *string `json:"group,omitempty"`
	User  *string `json:"user,omitempty"`
	// What admins call the group.
	Name *string `json:"name"`
	// IDs of shared ones.
	Backends    []string `json:"backends"`
	OwnBackends bool     `json:"own_backends"`
	OwnKeys     bool     `json:"own_keys"`
	ClaudeLogin bool     `json:"claude_login"`
	Version     string   `json:"version"`
}

func (r BackendRule) Is(sent BackendRule) bool {
	return SameIDs(r.Backends, sent.Backends) && r.isBeside(sent)
}

// isBeside compares all but the backends.
func (r BackendRule) isBeside(sent BackendRule) bool {
	return same(r.Name, CleanLabel(sent.Name)) && r.OwnBackends == sent.OwnBackends && r.OwnKeys == sent.OwnKeys &&
		r.ClaudeLogin == sent.ClaudeLogin
}

func (r BackendRule) isFor(whom BackendRule) bool {
	isUser := r.User == nil && whom.User == nil || r.User != nil && whom.User != nil && strings.EqualFold(*r.User, *whom.User)
	return same(r.Group, whom.Group) && isUser
}

func (r BackendRule) path() string {
	switch {
	case r.Group != nil:
		return "/api/backend-rules?group=" + url.QueryEscape(*r.Group)
	case r.User != nil:
		return "/api/backend-rules?user=" + url.QueryEscape(*r.User)
	}
	return "/api/backend-rules?everybody"
}

var errNoRules = errors.New("Rules for backends need a service with migration 28 or later. This one is older: update it.")

// BackendRule is the rule for whom `whom` is, or nil, and the version that is to be named where there is none.
func (c *Client) BackendRule(ctx context.Context, whom BackendRule) (*BackendRule, string, error) {
	var all struct {
		Rules         []BackendRule `json:"rules"`
		VersionOfNone string        `json:"version_of_none"`
	}
	err := c.get(ctx, "/api/backend-rules", BackendRules, patience, &all)
	if hasStatus(err, http.StatusNotFound) {
		err = errNoRules
	}
	return first(all.Rules, func(r BackendRule) bool { return r.isFor(whom) }), all.VersionOfNone, err
}

func (c *Client) ruleState(ctx context.Context, sent BackendRule) state[BackendRule] {
	s := state[BackendRule]{
		find: func() (*BackendRule, error) {
			now, _, err := c.BackendRule(ctx, sent)
			return now, err
		},
		version: func(r BackendRule) string { return r.Version },
		is:      func(r BackendRule) bool { return r.Is(sent) },
		isPlain: true,
	}
	if sent.User != nil {
		s.notFound = errNoUser
	}
	return s
}

// SetBackendRule replaces the rule with the version that `rule` names, and answers the new one.
func (c *Client) SetBackendRule(ctx context.Context, rule BackendRule) (string, error) {
	body := rule
	body.Group, body.User = nil, nil
	return update(ctx, c, rule.path(), BackendRules, body, rule.Version, c.ruleState(ctx, rule))
}

func (c *Client) RemoveBackendRule(ctx context.Context, rule BackendRule) error {
	return remove(ctx, c, rule.path(), BackendRules, rule.Version, c.ruleState(ctx, rule))
}

// WithoutRemoved is the version of the rule that is there now, if it is `was` but for backends that do not exist
// any more: a backend that is removed leaves the rules, which gives them another version. If anything else is
// different, or the token may not see which backends there are, it is the version of `was`.
func (c *Client) WithoutRemoved(ctx context.Context, was BackendRule) (string, error) {
	now, _, err := c.BackendRule(ctx, was)
	if err != nil || now == nil || now.Version == was.Version || !now.isBeside(was) {
		return was.Version, err
	}
	if !c.Token.MayRead(Backends) {
		return was.Version, nil
	}
	there, err := c.Backends(ctx)
	if err != nil {
		return was.Version, err
	}
	left := slices.DeleteFunc(slices.Clone(was.Backends), func(id string) bool {
		return first(there, func(b Backend) bool { return strings.EqualFold(b.ID, id) }) == nil
	})
	if SameIDs(now.Backends, left) {
		return now.Version, nil
	}
	return was.Version, nil
}

// SecretsOfTeam says how many a team has.
func (c *Client) SecretsOfTeam(ctx context.Context, id string) (int, error) {
	var secrets []struct {
		TeamID *string `json:"team_id"`
	}
	err := c.get(ctx, "/api/secrets", Secrets, patience, &secrets)
	count := 0
	for _, secret := range secrets {
		if secret.TeamID != nil && *secret.TeamID == id {
			count++
		}
	}
	return count, err
}

type User struct {
	ID      string   `json:"id"`
	Label   string   `json:"label"`
	Email   *string  `json:"email"`
	IsAdmin bool     `json:"is_admin"`
	Groups  []string `json:"groups"`
	Blocked bool     `json:"blocked"`
}

func (c *Client) Users(ctx context.Context) ([]User, error) {
	var users []User
	return users, c.get(ctx, "/api/users", Users, patience, &users)
}

type Platform struct {
	ID   string `json:"id"`
	Name string `json:"name"`
	// "proxmox" or "aws". A service from before there was a choice does not say it.
	Kind    string `json:"kind"`
	Enabled bool   `json:"enabled"`
	Sizes   []Size `json:"sizes"`
}

type Size struct {
	ID        string `json:"id"`
	Name      string `json:"name"`
	Cores     int32  `json:"cores"`
	MemoryMiB int32  `json:"memory_mib"`
	DataGiB   int32  `json:"data_gib"`
}

func (c *Client) Platforms(ctx context.Context) ([]Platform, error) {
	var platforms []Platform
	err := c.get(ctx, "/api/platforms", Platforms, patience, &platforms)
	for i := range platforms {
		if platforms[i].Kind == "" {
			platforms[i].Kind = "proxmox"
		}
	}
	return platforms, err
}
