package service

import (
	"context"
	"errors"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"time"
)

// Areas of what a token may do.
const (
	Teams     = "teams"
	Limits    = "limits"
	Backends  = "backends"
	Platforms = "platforms"
	Users     = "users"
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

type Team struct {
	ID           string  `json:"id,omitempty"`
	Name         string  `json:"name"`
	OIDCGroup    string  `json:"oidc_group"`
	ManagerGroup *string `json:"manager_group"`
	// Names the state that this is. In a change, the one it was made from.
	Version string `json:"version,omitempty"`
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

// CreateTeam takes the team that is there for its own only if the answer was lost and all of it is as
// it was sent: names are unique, so sending it again makes no second one.
func (c *Client) CreateTeam(ctx context.Context, team Team) (Team, error) {
	var made Team
	err := c.change(ctx, http.MethodPost, "/api/teams", Teams, team, &made, func() (bool, error) {
		teams, err := c.Teams(ctx)
		found := first(teams, func(t Team) bool { return t.Is(team) })
		if found != nil {
			made = *found
		}
		return found != nil, err
	})
	return made, err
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

// update puts `body`, made from the state `from`, and answers the version it has then. That is empty,
// and so none that the service would take, if somebody has already changed it again.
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
	MaxSystems   int32    `json:"max_systems"`
	MaxCores     int32    `json:"max_cores"`
	MaxMemoryMiB int32    `json:"max_memory_mib"`
	MaxDataGiB   int32    `json:"max_data_gib"`
	Sizes        []string `json:"sizes"`
	Version      string   `json:"version,omitempty"`
}

func (l LimitValues) Is(sent LimitValues) bool {
	return l.MaxSystems == sent.MaxSystems && l.MaxCores == sent.MaxCores && l.MaxMemoryMiB == sent.MaxMemoryMiB &&
		l.MaxDataGiB == sent.MaxDataGiB && SameSizes(l.Sizes, sent.Sizes)
}

// SameSizes compares IDs as the service does: without order, and each once.
func SameSizes(a, b []string) bool {
	return (a == nil) == (b == nil) && slices.Equal(cleanSizes(a), cleanSizes(b))
}

func cleanSizes(sizes []string) []string {
	clean := make([]string, 0, len(sizes))
	for _, size := range sizes {
		clean = append(clean, strings.ToLower(size))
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
	return limits, c.get(ctx, "/api/limits", Limits, patience, &limits)
}

// SetDefaultLimits, like the next ones, answers the new version. The version in `limits` is the one that
// is replaced.
func (c *Client) SetDefaultLimits(ctx context.Context, limits LimitValues) (string, error) {
	return update(ctx, c, "/api/limits", Limits, limits, limits.Version, state[LimitValues]{
		find: func() (*LimitValues, error) {
			all, err := c.Limits(ctx)
			return &all.Default, err
		},
		version: func(l LimitValues) string { return l.Version },
		is:      func(l LimitValues) bool { return l.Is(limits) },
		isPlain: true,
	})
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
	return update(ctx, c, ofGroup(group), Limits, limits, limits.Version, c.groupState(ctx, group, limits))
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
	return update(ctx, c, ofUser(id), Limits, limits, limits.Version, c.userState(ctx, id, limits))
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
	HasKey     bool    `json:"has_key"`
	Version    string  `json:"version"`
}

// OllamaCloud is the kind that is always at the same address.
const OllamaCloud = "ollama_cloud"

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
	isThere := b.Kind == OllamaCloud || same(b.Address, address)
	return isThere && b.isAt(sent) && b.Kind == sent.Kind && b.Model == sent.Model &&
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

// CreateBackend does as CreateTeam: names are unique in a team, and among those for everybody.
func (c *Client) CreateBackend(ctx context.Context, backend Backend, key Key) (Backend, error) {
	var made Backend
	err := c.change(ctx, http.MethodPost, "/api/backends", Backends, backend.body(key), &made, func() (bool, error) {
		backends, err := c.Backends(ctx)
		found := first(backends, func(b Backend) bool { return b.Is(backend, key) })
		if found != nil {
			made = *found
		}
		return found != nil, err
	})
	return made, err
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
	ID      string `json:"id"`
	Name    string `json:"name"`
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
	return platforms, c.get(ctx, "/api/platforms", Platforms, patience, &platforms)
}
