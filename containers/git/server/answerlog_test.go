package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"strings"
	"sync"
	"testing"
)

// F182: each upload-pack answer logs one line whose length and SHA-256 are those of the bytes the caller received, for
// the stock ls-refs, the cut ls-refs, the stock fetch and the advertisement alike. A line that
// hashed the request, or upload-pack's output before the reply was cut (`lsRefsOnly`), or only the copy's writes,
// would not match the received bytes.
func TestEachAnswerLogsTheDigestOfWhatItSent(t *testing.T) {
	s := serve(t)
	var mu sync.Mutex
	var logs bytes.Buffer
	answerOut = writerFunc(func(p []byte) (int, error) { mu.Lock(); defer mu.Unlock(); return logs.Write(p) })
	t.Cleanup(func() { answerOut = os.Stderr })
	call(t, s, "POST", "/init?net=31")
	wt := t.TempDir()
	run(t, wt, "", "init", "-q", "-b", "main")
	tip := commit(t, wt, map[string]string{"f": "a\n"})
	refs := []string{tip + ":refs/heads/main", tip + ":refs/graftyard/sessions/1", tip + ":refs/graftyard/sessions/2"}
	for i := 0; i < 40; i++ {
		refs = append(refs, fmt.Sprintf("%s:refs/heads/b024a/%d", tip, 10000+i))
	}
	run(t, wt, "", append([]string{"push", "-q", repo("31")}, refs...)...)
	logs.Reset()

	post := func(path, body string) []byte {
		t.Helper()
		method := "POST"
		if body == "" {
			method = "GET"
		}
		r, _ := http.NewRequest(method, s.URL+path, strings.NewReader(body))
		r.Header.Set("git-protocol", "version=2")
		resp, err := http.DefaultClient.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		b, _ := io.ReadAll(resp.Body)
		return b
	}
	ls := pkt("command=ls-refs\n") + "0001" + pkt("symrefs\n") + pkt("ref-prefix HEAD\n") + pkt("ref-prefix refs/heads/\n") + "0000"
	// A session prefix beside refs/: git lists every session ref under refs/, and the reply is cut to sessions/1
	// (`lsRefsOnly`), so what was sent differs from upload-pack's output.
	lsCut := pkt("command=ls-refs\n") + "0001" + pkt("ref-prefix refs/\n") + pkt("ref-prefix refs/graftyard/sessions/1\n") + "0000"
	got := map[string][]byte{
		"ls":    post("/upload-pack?net=31", ls),
		"cut":   post("/upload-pack?net=31", lsCut),
		"fetch": post("/upload-pack?net=31", fetchBody(tip)),
		"adv":   post("/info-refs?net=31", ""),
	}
	if !bytes.Contains(got["ls"], []byte("refs/heads/b024a/10039")) || !bytes.Contains(got["cut"], []byte("sessions/1\n")) ||
		bytes.Contains(got["cut"], []byte("sessions/2")) {
		t.Fatalf("the answers are not what the test means to check: ls %q, cut %q", got["ls"], got["cut"])
	}
	mu.Lock()
	text := logs.String()
	mu.Unlock()
	var lines []map[string]any
	for _, l := range strings.Split(strings.TrimSpace(text), "\n") {
		var v map[string]any
		if json.Unmarshal([]byte(l), &v) == nil && v["answer"] == "shard" {
			lines = append(lines, v)
		}
	}
	if len(lines) != len(got) {
		t.Fatalf("%d answer lines for %d answers:\n%s", len(lines), len(got), text)
	}
	for name, b := range got {
		sum := sha256.Sum256(b)
		var v map[string]any
		for _, l := range lines {
			if l["sha256"] == hex.EncodeToString(sum[:]) {
				v = l
			}
		}
		if v == nil || int(v["bytes"].(float64)) != len(b) || v["net"] != "31" {
			t.Fatalf("%s: no line with the %d bytes' sha256 %x in\n%s", name, len(b), sum, text)
		}
		total := 0
		for _, n := range v["writes"].([]any) {
			total += int(n.(float64))
		}
		if total != len(b) {
			t.Fatalf("%s: the write sizes %v sum to %d, not the %d bytes sent", name, v["writes"], total, len(b))
		}
	}
}

type writerFunc func([]byte) (int, error)

func (f writerFunc) Write(p []byte) (int, error) { return f(p) }
