package service

import (
	"encoding/base64"
	"encoding/json"
	"os"
	"testing"
)

func base64Lines(raw []byte) string {
	text, lines := base64.StdEncoding.EncodeToString(raw), ""
	for len(text) > 64 {
		lines, text = lines+text[:64]+"\n", text[64:]
	}
	return lines + text + "\n"
}

func TestAnAddressIsWrittenAsTheServiceWritesIt(t *testing.T) {
	text, err := os.ReadFile("testdata/addresses.json")
	if err != nil {
		t.Fatal(err)
	}
	// The acceptance tests ask the service itself about the same.
	var addresses map[string]string
	if err := json.Unmarshal(text, &addresses); err != nil || len(addresses) == 0 {
		t.Fatal(err)
	}
	for given, clean := range addresses {
		if err := CheckAddress(given); err != nil {
			t.Errorf("%s: %v", given, err)
		}
		if now := CleanAddress(given); now != clean {
			t.Errorf("%s: %s", given, now)
		}
	}
	for _, bad := range []string{
		"", "ollama", "ftp://a", "http://", "http://a b", "http://ü.example.com", "http://a/ü", "http://u@a", "http://a?b",
		"http://a#b", "http://127.1", "http://0x7f.0.0.1", "http://2130706433", "http://192.0.2.007", "http://a/../b",
		"http://a/%2E/b", "http://a/%zz", "HTTP://a", "http://[::ffff:192.0.2.7]", "http://a:080", "http://192.0.2.7.",
	} {
		if CheckAddress(bad) == nil {
			t.Errorf("%q is taken", bad)
		}
	}
}
