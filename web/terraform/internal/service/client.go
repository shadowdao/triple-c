// Package service talks to the public API of the Triple-C web service.
package service

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/rand/v2"
	"net"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"strconv"
	"time"

	"github.com/hashicorp/terraform-plugin-log/tflog"
)

const (
	// The service gives up on a request before that.
	requestTimeout = 90 * time.Second
	// How long to wait for a service that does not answer, such as while it restarts.
	patience = 2 * time.Minute
	// The same for the first request, where the address may just be wrong.
	firstPatience = 15 * time.Second
	// The limit on changes has room again within a minute. A longer wait is asked for
	// after many wrong tokens, and does not help.
	longestWait = 90 * time.Second
	// How long one change waits for room in all, if others take it each time.
	limitPatience = 15 * time.Minute
	mostAnswer    = 32 << 20
)

// A secret that no way of printing shows. It is behind a pointer because fmt does not ask the fields of
// a struct how they want to be printed if they are private.
type secret struct{ text *string }

func (secret) Format(f fmt.State, _ rune) { _, _ = io.WriteString(f, "<redacted>") }

// Client sends the token to one origin and nowhere else.
type Client struct {
	origin string
	token  secret
	http   *http.Client
	// Token is what the service says about the token.
	Token Token
	// Replaced in tests.
	wait func(context.Context, time.Duration) error
}

// Error is a refusal of the service.
type Error struct {
	Status  int
	Message string
	area    string
	wait    time.Duration
}

func (e *Error) Error() string {
	switch {
	case e.area != "":
		return fmt.Sprintf("The API token was not given the area %q for this.", e.area)
	case e.Status == http.StatusUnauthorized:
		return "The API token does not work: it is wrong, has ended or was revoked, or whoever made it has not " +
			"signed in to the service lately."
	}
	return fmt.Sprintf("The service refused it: %s.", e.Message)
}

// foreign is an answer that the service does not give, so perhaps one of a proxy. It says nothing about what is
// there, and is not quoted: nobody knows what is in it.
type foreign struct {
	method, address string
	status          int
}

func (f *foreign) Error() string {
	return fmt.Sprintf("The answer to %s %s is not one of the Triple-C web service: status %d. Is url right, or did a "+
		"proxy before it answer, which perhaps wants a sign-in first?", f.method, f.address, f.status)
}

// lost says that no answer came: nobody knows whether the request was carried out.
type lost struct {
	why string
	// Whether it will be the same the next time.
	hopeless bool
}

func (l *lost) Error() string { return "The service cannot be reached: " + l.why }

func hasStatus(err error, status int) bool {
	var refused *Error
	return errors.As(err, &refused) && refused.Status == status
}

// IsConflict says whether the service refused a change because of what is there.
func IsConflict(err error) bool { return hasStatus(err, http.StatusConflict) }

func isLost(err error) bool {
	var l *lost
	return errors.As(err, &l)
}

// CheckURL says whether the token may be sent to this address.
func CheckURL(given string) error {
	_, err := origin(given)
	return err
}

// The address is not quoted: it may hold a password.
func origin(given string) (string, error) {
	u, err := url.Parse(given)
	if err != nil || u.Hostname() == "" || u.User != nil || u.Opaque != "" || u.RawQuery != "" || u.ForceQuery ||
		u.Fragment != "" || (u.Path != "" && u.Path != "/") {
		return "", errors.New("url must be only https://, a host and perhaps a port, such as " +
			"https://triple-c.example.com")
	}
	host := u.Hostname()
	isHere := host == "localhost" || host == "127.0.0.1" || host == "::1"
	if u.Scheme != "https" && (u.Scheme != "http" || !isHere) {
		return "", errors.New("url must begin with https://, or the token could be read on its way; " +
			"http:// is only for localhost")
	}
	return u.Scheme + "://" + u.Host, nil
}

var tokenForm = regexp.MustCompile(`^tcwt_[A-Za-z0-9_-]+$`)

// New asks the service what the token is.
func New(ctx context.Context, address, token, caFile string) (*Client, error) {
	origin, err := origin(address)
	if err != nil {
		return nil, err
	}
	if !tokenForm.MatchString(token) {
		return nil, errors.New("token is no API token of the service: those begin with tcwt_ and have no spaces " +
			"or line breaks")
	}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	if caFile != "" {
		pem, err := os.ReadFile(caFile)
		if err != nil {
			return nil, fmt.Errorf("ca_file cannot be read: %w", err)
		}
		roots := x509.NewCertPool()
		if !roots.AppendCertsFromPEM(pem) {
			return nil, errors.New("ca_file holds no certificate in PEM form")
		}
		transport.TLSClientConfig = &tls.Config{RootCAs: roots, MinVersion: tls.VersionTLS12}
	}
	c := &Client{
		origin: origin,
		token:  secret{&token},
		http: &http.Client{
			Transport: transport,
			Timeout:   requestTimeout,
			// The token would go along.
			CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		},
		wait: sleep,
	}
	return c, c.get(ctx, "/api/token", "", firstPatience, &c.Token)
}

func sleep(ctx context.Context, d time.Duration) error {
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

// What the service answers if it did as it was asked.
var expected = map[string]int{
	http.MethodGet: http.StatusOK, http.MethodPost: http.StatusCreated,
	http.MethodPut: http.StatusNoContent, http.MethodDelete: http.StatusNoContent,
}

// once sends a request a single time. `area` is the one it needs.
func (c *Client) once(ctx context.Context, method, path, area string, body, answer any) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	var content io.Reader
	if body != nil {
		text, err := json.Marshal(body)
		if err != nil {
			return errors.New("the request cannot be written")
		}
		content = bytes.NewReader(text)
	}
	// What was begun is finished also if somebody presses Ctrl-C: otherwise Terraform would not know of
	// what the service has just made.
	request, err := http.NewRequestWithContext(context.WithoutCancel(ctx), method, c.origin+path, content)
	if err != nil {
		return errors.New("the request cannot be made")
	}
	request.Header.Set("Authorization", "Bearer "+*c.token.text)
	request.Header.Set("Accept", "application/json")
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	response, err := c.http.Do(request)
	if err != nil {
		return unreachable(err)
	}
	defer response.Body.Close()
	tflog.Debug(ctx, "asked the service", map[string]any{
		"method": method, "path": path, "status": response.StatusCode,
	})
	text, err := io.ReadAll(io.LimitReader(response.Body, mostAnswer))
	if err != nil {
		return unreachable(err)
	}
	switch status := response.StatusCode; {
	case status == expected[method] && (answer == nil || json.Unmarshal(text, answer) == nil):
		return nil
	case status >= 300 && status < 400:
		return errors.New("The service answered with a redirect. It is not followed, since the token would go " +
			"along. Is url right?")
	// Of a proxy, or of a service without room. The first may have come through.
	case status == http.StatusRequestTimeout, status == http.StatusBadGateway,
		status == http.StatusServiceUnavailable, status == http.StatusGatewayTimeout:
		return &lost{why: fmt.Sprintf("status %d", status)}
	case status >= 400:
		if refused := refusal(response, text, area); refused != nil {
			return refused
		}
	}
	return &foreign{method, c.origin + path, response.StatusCode}
}

// refusal is nil if it is not the service that refuses.
func refusal(response *http.Response, text []byte, area string) error {
	var said struct{ Error, Code string }
	if json.Unmarshal(text, &said) != nil || said.Error == "" {
		return nil
	}
	refused := &Error{Status: response.StatusCode, Message: said.Error}
	if said.Code == "not_in_area" {
		refused.area = area
	}
	if seconds, err := strconv.Atoi(response.Header.Get("Retry-After")); err == nil && seconds > 0 {
		refused.wait = time.Duration(seconds) * time.Second
	} else {
		refused.wait = 5 * time.Second
	}
	return refused
}

func unreachable(err error) error {
	var name *net.DNSError
	var certificate *tls.CertificateVerificationError
	var plain tls.RecordHeaderError
	hopeless := errors.As(err, &name) && name.IsNotFound || errors.As(err, &certificate) || errors.As(err, &plain)
	return &lost{why: err.Error(), hopeless: hopeless}
}

// limited sends a request until the service has room for it. One that is over the limit was not
// carried out, whatever it is.
func (c *Client) limited(ctx context.Context, method, path, area string, body, answer any) error {
	for waited := time.Duration(0); ; {
		err := c.once(ctx, method, path, area, body, answer)
		var refused *Error
		if !errors.As(err, &refused) || refused.Status != http.StatusTooManyRequests ||
			refused.wait > longestWait || waited > limitPatience {
			return err
		}
		// Not all at the same moment.
		wait := refused.wait + rand.N(time.Second)
		tflog.Info(ctx, "the service allows 30 changes a minute; waiting", map[string]any{"wait": wait.String()})
		waited += wait
		if err := c.wait(ctx, wait); err != nil {
			return err
		}
	}
}

// retries says how long to wait before the next try, until patience is at an end.
type retries struct {
	next, waited, patience time.Duration
}

func (r *retries) wait(ctx context.Context, c *Client, err error) error {
	var l *lost
	if !errors.As(err, &l) || l.hopeless || r.waited >= r.patience {
		return err
	}
	r.next = min(max(2*r.next, time.Second), 15*time.Second)
	r.waited += r.next
	tflog.Info(ctx, "no answer from the service; trying again", map[string]any{"why": l.why})
	return c.wait(ctx, r.next)
}

func (c *Client) get(ctx context.Context, path, area string, patience time.Duration, answer any) error {
	again := retries{patience: patience}
	for {
		err := c.limited(ctx, http.MethodGet, path, area, nil, answer)
		if err == nil || !isLost(err) {
			return err
		}
		if err := again.wait(ctx, c, err); err != nil {
			return err
		}
	}
}

// change sends a change. If its answer is lost, `isDone` looks whether it was carried out, and it is
// sent again only if not.
func (c *Client) change(
	ctx context.Context, method, path, area string, body, answer any, isDone func() (bool, error),
) error {
	again := retries{patience: patience}
	for wasLost := false; ; wasLost = true {
		err := c.limited(ctx, method, path, area, body, answer)
		// One that was lost may still have come through after `isDone` looked.
		isLate := wasLost && (IsConflict(err) || hasStatus(err, http.StatusNotFound))
		if !isLost(err) && !isLate {
			return err
		}
		if isLate {
			if done, seen := isDone(); seen != nil || done {
				return seen
			}
			return err
		}
		if err := again.wait(ctx, c, err); err != nil {
			return err
		}
		if done, err := isDone(); err != nil || done {
			return err
		}
	}
}
