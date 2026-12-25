package service

import (
	"errors"
	"net/netip"
	"net/url"
	"regexp"
	"strings"
)

// The service keeps some values in another form than it was sent them. These give that form, so that the
// same thing is no difference in a plan.

// CleanName is without the spaces around it.
func CleanName(name string) string { return strings.TrimSpace(name) }

// CleanLabel is what a group is called: nothing if that is blank.
func CleanLabel(name *string) *string {
	if name == nil || CleanName(*name) == "" {
		return nil
	}
	clean := CleanName(*name)
	return &clean
}

// CleanAddress is that of a backend: without the port that is the usual one, without slashes at the end, and
// with the host in lower case.
func CleanAddress(address string) string {
	u, err := url.Parse(address)
	if err != nil {
		return address
	}
	host := strings.ToLower(u.Host)
	if ip, err := netip.ParseAddr(u.Hostname()); err == nil && ip.Is6() {
		host = "[" + ip.String() + "]"
		if u.Port() != "" {
			host += ":" + u.Port()
		}
	}
	host = strings.TrimSuffix(host, map[string]string{"http": ":80", "https": ":443"}[u.Scheme])
	host = strings.TrimSuffix(host, ":")
	return strings.TrimRight(u.Scheme+"://"+host+u.EscapedPath(), "/")
}

var (
	addressForm = regexp.MustCompile(`^https?://(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9._-]+)(:[0-9]{0,5})?(/[A-Za-z0-9._~%/-]*)?$`)
	dotsForm    = regexp.MustCompile(`(?i)/(\.|%2e){1,2}(/|$)`)
	numberForm  = regexp.MustCompile(`(?i)^(0x[0-9a-f]*|[0-9]+)$`)
	portForm    = regexp.MustCompile(`^(0|[1-9][0-9]*)?$`)
)

// CheckAddress refuses what the service would keep in a form that CleanAddress does not know, such as
// http://127.1 for http://127.0.0.1.
func CheckAddress(address string) error {
	u, err := url.Parse(address)
	if err != nil || !addressForm.MatchString(address) || dotsForm.MatchString(address) || !portForm.MatchString(u.Port()) {
		return errors.New("address must be http:// or https://, a host in plain letters, perhaps a port and a path, and " +
			"nothing else, such as http://ollama.example.com:11434")
	}
	host := strings.TrimSuffix(u.Hostname(), ".")
	last := host[strings.LastIndex(host, ".")+1:]
	ip, err := netip.ParseAddr(host)
	isNumber := numberForm.MatchString(last) || strings.HasPrefix(u.Host, "[")
	if isNumber && (err != nil || ip.Is4In6() || strings.HasSuffix(u.Hostname(), ".")) {
		return errors.New("address must have its IP address written in full, such as http://192.0.2.7:11434")
	}
	return nil
}
