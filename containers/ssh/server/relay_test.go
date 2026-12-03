package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"testing/iotest"
	"time"
)

// F182's relay check against real upload-pack answers: a clean `ls-refs` and `fetch` answer pass, byte for byte and
// with their SHA-256; the three shapes B0-24a d6b's clients refused break at the first byte out of place, in any read
// split. #4320 and #28587: an ls-refs answer cut mid-line, then an earlier part of it again. #13533: a pack answer whose
// length digits are not hex. #15618: a ref line where the fetch answer's next section belongs.

func pktS(s string) string { return fmt.Sprintf("%04x", len(s)+4) + s }

// answers runs git's own upload-pack on a repository of 40 refs and returns its ls-refs and fetch answers.
func answers(t *testing.T) (ls, fetch, acked []byte, tip string) {
	t.Helper()
	dir := t.TempDir()
	run(t, dir, nil, "git", "init", "-q", "-b", "main", "r")
	r := filepath.Join(dir, "r")
	os.WriteFile(filepath.Join(r, "f"), bytes.Repeat([]byte("line\n"), 400), 0o644)
	id := []string{"GIT_AUTHOR_NAME=s", "GIT_AUTHOR_EMAIL=s@x", "GIT_COMMITTER_NAME=s", "GIT_COMMITTER_EMAIL=s@x"}
	run(t, r, nil, "git", "add", "-A")
	run(t, r, id, "git", "commit", "-qm", "c")
	base := strings.TrimSpace(run(t, r, nil, "git", "rev-parse", "HEAD"))
	os.WriteFile(filepath.Join(r, "f"), bytes.Repeat([]byte("more\n"), 400), 0o644)
	run(t, r, id, "git", "commit", "-qam", "d")
	tip = strings.TrimSpace(run(t, r, nil, "git", "rev-parse", "HEAD"))
	for i := 0; i < 40; i++ {
		run(t, r, nil, "git", "branch", fmt.Sprintf("b024a/%d", 12600+i))
	}
	up := func(req string) []byte {
		c := exec.Command("git", "upload-pack", "--stateless-rpc", r)
		c.Env = append(os.Environ(), "GIT_PROTOCOL=version=2")
		c.Stdin = strings.NewReader(req)
		out, err := c.Output()
		if err != nil {
			t.Fatal(err)
		}
		return out
	}
	ls = up(pktS("command=ls-refs\n") + "0001" + pktS("peel\n") + pktS("symrefs\n") + pktS("ref-prefix HEAD\n") +
		pktS("ref-prefix refs/heads/\n") + "0000")
	fetch = up(pktS("command=fetch\n") + "0001" + pktS("thin-pack\n") + pktS("ofs-delta\n") + pktS("want "+tip+"\n") +
		pktS("done\n") + "0000")
	// A fetch that sends a have and no done: acknowledgments, ready, a delim, then packfile.
	acked = up(pktS("command=fetch\n") + "0001" + pktS("ofs-delta\n") + pktS("want "+tip+"\n") + pktS("have "+base+"\n") + "0000")
	return ls, fetch, acked, tip
}

func relayed(t *testing.T, b []byte, cmd string, wrap func(io.Reader) io.Reader) (relay, []byte) {
	t.Helper()
	var out bytes.Buffer
	r, err := copyAnswer(&out, wrap(bytes.NewReader(b)), cmd)
	if err != nil {
		t.Fatal(err)
	}
	return r, out.Bytes()
}

func TestRelayFindsTheBreakAtItsByte(t *testing.T) {
	ls, fetch, acked, tip := answers(t)
	splits := map[string]func(io.Reader) io.Reader{
		"whole":    func(r io.Reader) io.Reader { return r },
		"one byte": iotest.OneByteReader,
		"halves":   iotest.HalfReader,
	}
	// Cut the 17th line after 21 hex digits of its oid and play the answer again from its first ref line, after
	// HEAD's, as #4320 and #28587 read.
	lines := bytes.SplitAfter(ls, []byte("\n"))
	firstRef := len(lines[0])
	cut := 0
	for _, l := range lines[:17] {
		cut += len(l)
	}
	cutLine := cut
	cut += 4 + 21
	replay := append(append([]byte{}, ls[:cut]...), ls[firstRef:]...)
	// The second packet after `packfile`: its four length digits become "!?" and two pack bytes, as #13533 read.
	second := 13 + hexAt(t, fetch, 13)
	badLen := append(append([]byte{}, fetch[:second]...), append([]byte("!?\x8e\x01"), fetch[second+4:]...)...)
	// After the acknowledgments' delim, a ref line where `packfile` belongs, as #15618 read.
	pf := bytes.Index(acked, []byte("0001000dpackfile\n")) + 4
	if pf < 4 || !bytes.HasPrefix(acked, []byte("0014acknowledgments\n")) {
		t.Fatalf("the acknowledged fetch answer is %q", acked[:min(60, len(acked))])
	}
	wrongSection := append(append([]byte{}, acked[:pf]...), pktS(tip+" refs/heads/b024a/12638\n")...)
	wrongSection = append(wrongSection, acked[pf+13:]...)
	three := append(append([]byte{}, ls[:len(lines[0])]...), append([]byte("0003"), ls[len(lines[0])+4:]...)...)
	cases := []struct {
		name  string
		b     []byte
		cmd   string
		broke string
		at    int
	}{
		{"clean ls-refs", ls, "ls-refs", "", 0},
		{"clean fetch", fetch, "fetch", "", 0},
		{"clean acknowledged fetch", acked, "fetch", "", 0},
		// git read the cut line's 63 bytes as one ref line and refused it: the break is that line.
		{"#4320: cut mid-line, replayed", replay, "ls-refs", "ls-refs line", cutLine},
		{"#13533: not a length", badLen, "fetch", "pkt-line length", second},
		{"#15618: a ref line for a section", wrongSection, "fetch", "fetch section", pf},
		{"length 3", three, "ls-refs", "pkt-line length", len(lines[0])},
		{"cut short", ls[:len(ls)-2], "ls-refs", "cut mid-packet", len(ls) - 2},
		{"no final flush", ls[:len(ls)-4], "ls-refs", "no final flush", len(ls) - 4},
	}
	for _, c := range cases {
		for split, wrap := range splits {
			r, out := relayed(t, c.b, c.cmd, wrap)
			if !bytes.Equal(out, c.b) {
				t.Fatalf("%s, %s: the relay changed the bytes", c.name, split)
			}
			sum := sha256.Sum256(c.b)
			if r.n != int64(len(c.b)) || r.sum != sum {
				t.Fatalf("%s, %s: %d bytes, sum %x; want %d, %x", c.name, split, r.n, r.sum, len(c.b), sum)
			}
			if r.check.broke != c.broke || (c.broke != "" && r.check.at != int64(c.at)) {
				t.Fatalf("%s, %s: broke %q at %d, want %q at %d", c.name, split, r.check.broke, r.check.at, c.broke, c.at)
			}
			if c.broke == "" {
				continue
			}
			// The window holds the bytes around the break, at the offset it names.
			var v map[string]any
			json.Unmarshal([]byte(r.line("/o/r.git", 200, time.Second)), &v)
			w, _ := hex.DecodeString(v["hex"].(string))
			from := int(v["from"].(float64))
			if from > c.at || from+len(w) <= c.at && c.at < len(c.b) || !bytes.Equal(w, c.b[from:from+len(w)]) {
				t.Fatalf("%s, %s: window from %d (%d bytes) does not hold the bytes around %d", c.name, split, from, len(w), c.at)
			}
			if c.at-from < min(c.at, relayWindow) || (c.at < len(c.b) && from+len(w)-c.at < min(len(c.b)-c.at, relayWindow)) {
				t.Fatalf("%s, %s: window [%d, %d) is short around %d", c.name, split, from, from+len(w), c.at)
			}
		}
	}
}

// hexAt is the pkt-line length at b[i:i+4].
func hexAt(t *testing.T, b []byte, i int) int {
	t.Helper()
	n, ok := hexLen([4]byte(b[i : i+4]))
	if !ok {
		t.Fatalf("no pkt-line length at %d: %q", i, b[i:i+4])
	}
	return n
}
