package main

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"testing"
)

// packObjects indexes a complete pack in an empty repository, which fails for a pack that needs an outside base, and
// lists its objects.
func packObjects(t *testing.T, pack []byte) []string {
	t.Helper()
	dir := t.TempDir()
	run(t, dir, "", "init", "-q", "--bare", "check.git")
	check := filepath.Join(dir, "check.git")
	run(t, check, string(pack), "index-pack", "--stdin")
	idx, _ := filepath.Glob(filepath.Join(check, "objects", "pack", "pack-*.idx"))
	if len(idx) != 1 {
		t.Fatalf("index-pack left %v", idx)
	}
	return indexObjects(t, idx[0])
}

func gcBody(roots, gens, drops []string) []byte {
	var b strings.Builder
	for _, r := range roots {
		fmt.Fprintf(&b, "root %s\n", r)
	}
	for _, s := range gens {
		fmt.Fprintf(&b, "gen %s\n", s)
	}
	for _, s := range drops {
		fmt.Fprintf(&b, "drop %s\n", s)
	}
	return []byte(b.String())
}

// gcPart asks for one part and answers its status and, for a pack, its objects and SHA-256.
func gcPart(t *testing.T, url, part string, body []byte) (int, []string, string) {
	t.Helper()
	code, pack := postBody(t, url+"/gc?net=7&part="+part, body)
	if code != 200 {
		return code, nil, ""
	}
	s := sha256.Sum256(pack)
	return code, packObjects(t, pack), hex.EncodeToString(s[:])
}

func reachable(t *testing.T, wt string, tips ...string) []string {
	t.Helper()
	set := map[string]bool{}
	for _, line := range strings.Split(run(t, wt, "", append([]string{"rev-list", "--objects"}, tips...)...), "\n") {
		if f := strings.Fields(line); len(f) > 0 {
			set[f[0]] = true
		}
	}
	var out []string
	for o := range set {
		out = append(out, o)
	}
	sort.Strings(out)
	return out
}

func setMinus(a, b []string) []string {
	in := map[string]bool{}
	for _, o := range b {
		in[o] = true
	}
	out := []string{}
	for _, o := range a {
		if !in[o] {
			out = append(out, o)
		}
	}
	sort.Strings(out)
	return out
}

// A force-push away, then two GC runs. Run 1: `main` stays at base and the branch that moved to tip is gone from the
// roots, so the live pack holds exactly what base reaches, complete, and the cruft pack exactly the branch's own
// objects; the work tree's git gives both expectations, not the server's walk. Run 2 keeps run 1's generation: its
// objects are in no new pack, so they keep their age. Run 3 expires it: its objects go into neither pack. Run 4 has
// the branch back as a root before the generation expires: nothing is cruft and the live pack holds the branch again.
func TestGcSplitsLiveAndCruftAndExpiresGenerations(t *testing.T) {
	s := serve(t)
	call(t, s, "POST", "/init?net=7")
	wt := t.TempDir()
	base := history(t, wt, 4, 60, 3)
	ingestPack(t, s.URL, "7", selfPack(t, wt, base))
	tip := moreHistory(t, wt, 4, 60, 2)[1]
	ingestPack(t, s.URL, "7", packOfWt(t, wt, tip, base))
	wantLive := reachable(t, wt, base)
	wantCruft := setMinus(reachable(t, wt, tip), wantLive)
	if len(wantCruft) == 0 {
		t.Fatal("the dropped branch brought no object of its own")
	}

	run1 := gcBody([]string{base}, nil, nil)
	code, live, _ := gcPart(t, s.URL, "live", run1)
	if code != 200 || !reflect.DeepEqual(live, wantLive) {
		t.Fatalf("run 1 live: %d, extra %v, missing %v", code, setMinus(live, wantLive), setMinus(wantLive, live))
	}
	code, cruft, gen := gcPart(t, s.URL, "cruft", run1)
	if code != 200 || !reflect.DeepEqual(cruft, wantCruft) {
		t.Fatalf("run 1 cruft: %d, extra %v, missing %v", code, setMinus(cruft, wantCruft), setMinus(wantCruft, cruft))
	}
	if _, err := os.Stat(filepath.Join(repo("7"), "graft", gen+".objs")); err != nil {
		t.Fatalf("the cruft pack's objects are not recorded under its SHA-256: %v", err)
	}

	if code, _ := postBody(t, s.URL+"/gc?net=7&part=cruft", gcBody([]string{base}, []string{gen}, nil)); code != 204 {
		t.Fatalf("run 2, the generation kept: cruft answered %d, want 204", code)
	}
	if code, _ := postBody(t, s.URL+"/gc?net=7&part=cruft", gcBody([]string{base}, nil, []string{gen})); code != 204 {
		t.Fatalf("run 3, the generation expiring: cruft answered %d, want 204", code)
	}
	code, live, _ = gcPart(t, s.URL, "live", gcBody([]string{base}, nil, []string{gen}))
	if code != 200 || !reflect.DeepEqual(live, wantLive) {
		t.Fatalf("run 3 live holds an expired object: %v", setMinus(live, wantLive))
	}

	back := gcBody([]string{base, tip}, nil, []string{gen})
	if code, _ := postBody(t, s.URL+"/gc?net=7&part=cruft", back); code != 204 {
		t.Fatalf("run 4, the branch a root again: cruft answered %d, want 204", code)
	}
	code, live, _ = gcPart(t, s.URL, "live", back)
	if want := reachable(t, wt, base, tip); code != 200 || !reflect.DeepEqual(live, want) {
		t.Fatalf("run 4 live: %d, missing %v", code, setMinus(want, live))
	}
}

// A root the disk does not hold, or a generation it never recorded, is a disk behind the leader's read: 409, so the
// leader asks the next site's shard and builds nothing from a disk that would drop what the roots need.
func TestGcRefusesADiskBehindTheRead(t *testing.T) {
	s := serve(t)
	call(t, s, "POST", "/init?net=7")
	wt := t.TempDir()
	base := history(t, wt, 2, 20, 1)
	ingestPack(t, s.URL, "7", selfPack(t, wt, base))
	if code, b := postBody(t, s.URL+"/gc?net=7&part=live", gcBody([]string{strings.Repeat("ab", 20)}, nil, nil)); code != 409 {
		t.Fatalf("missing root: %d %s", code, b)
	}
	other := strings.Repeat("1", 64)
	if code, b := postBody(t, s.URL+"/gc?net=7&part=cruft", gcBody([]string{base}, []string{other}, nil)); code != 409 ||
		!strings.Contains(string(b), "is not on this disk") {
		t.Fatalf("unknown generation: %d %s", code, b)
	}
	if code, _ := postBody(t, s.URL+"/gc?net=7&part=all", gcBody([]string{base}, nil, nil)); code != 400 {
		t.Fatalf("bad part: %d", code)
	}
	if code, _ := postBody(t, s.URL+"/gc?net=7&part=live", []byte("keep "+base+"\n")); code != 400 {
		t.Fatalf("bad line: %d", code)
	}
}
