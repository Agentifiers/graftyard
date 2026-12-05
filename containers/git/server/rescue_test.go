package main

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// F229's rescue (decisions/DECISIONS.md, "`network-gc`"): a committed push P, thin against objects a network GC run
// took off this disk (here, never ingested), ingests with &rescue=1 once the shard staged the run's consumed packs
// with /spool &rescue=1. The deltas and the links (the parent commit, the unchanged blobs) come from a side directory
// only that index-pack and its checks see: a validate during the rescue cannot use it, and nothing is left of it
// after. With nothing staged that holds the base, the same call answers 424, the status the shard pages on.
func TestRescueCompletesACommittedPackFromStagedPacksOnly(t *testing.T) {
	s := serve(t)
	call(t, s, "POST", "/init?net=7")
	wt := t.TempDir()
	base := history(t, wt, 4, 120, 2)
	tip := commit(t, wt, map[string]string{"d0/f0.txt": "changed\n" + run(t, wt, "", "show", "HEAD:d0/f0.txt")})
	consumed, thin := selfPack(t, wt, base), packOfWt(t, wt, tip, base)
	sum := sumOf(thin)

	if code, body := postBody(t, s.URL+"/ingest?net=7&sha256="+sum, thin); code != 409 {
		t.Fatalf("P before any rescue: %d %s", code, body)
	}
	if code, body := postBody(t, s.URL+"/ingest?net=7&rescue=1&sha256="+sum, thin); code != 424 {
		t.Fatalf("P with nothing staged that holds its base: %d %s, want 424", code, body)
	}

	if code, body := postBody(t, s.URL+"/spool?net=7&rescue=1&sha256="+sumOf(consumed), consumed); code != 200 {
		t.Fatalf("stage the consumed pack: %d %s", code, body)
	}
	// A push thin against the same base, validated while the rescue's side directory exists, is refused: the side
	// directory is in no validate's alternates.
	push := commit(t, wt, map[string]string{"d1/f1.txt": "push\n" + run(t, wt, "", "show", base+":d1/f1.txt")})
	pushPack := packOfWt(t, wt, push, tip)
	rp7 := repo("7")
	oldPause := pauseAt
	t.Cleanup(func() { pauseAt = oldPause })
	validated := -1
	pauseAt = func(at, rp string) {
		if at != "rescue-side" || rp != rp7 {
			return
		}
		if sides, _ := filepath.Glob(filepath.Join(data, "spool", "side-*")); len(sides) != 1 {
			t.Errorf("side directories during the rescue: %v", sides)
		}
		validated, _ = postBody(t, s.URL+"/validate?net=7&tips="+push, pushPack)
	}
	if code, body := postBody(t, s.URL+"/ingest?net=7&rescue=1&sha256="+sum, thin); code != 200 {
		t.Fatalf("P with the consumed pack staged: %d %s", code, body)
	}
	pauseAt = oldPause
	if validated != 422 {
		t.Fatalf("a validate during the rescue answered %d, want 422: it must not see the side directory", validated)
	}
	if sides, _ := filepath.Glob(filepath.Join(data, "spool", "side-*")); len(sides) != 0 {
		t.Fatalf("side directory left after the ingest: %v", sides)
	}

	// X, every object P reaches, is on the disk now, and recorded under P's sum, so the next walk can name it.
	run(t, rp7, "", "rev-list", "--objects", tip)
	want := reachable(t, wt, tip)
	if miss := setMinus(want, objsOf(t, "7", sum)); len(miss) != 0 {
		t.Fatalf("P's record misses %v", miss)
	}
	// The staged packs stay for the catch-up's other rescues until the shard drops them; they are not ingested.
	if code, _ := call(t, s, "POST", "/rescue-drop?net=7"); code != 200 {
		t.Fatalf("rescue-drop: %d", code)
	}
	if left, _ := filepath.Glob(filepath.Join(data, "spool", "rescue-*")); len(left) != 0 {
		t.Fatalf("staged rescue packs left: %v", left)
	}
	if _, err := os.Stat(filepath.Join(rp7, "graft", sumOf(consumed)+".objs")); err == nil {
		t.Fatal("a staged rescue pack was ingested as a pack of its own")
	}

	// The next GC walk from P's tip puts X in the live pack.
	code, live, _ := gcPart(t, s.URL, "live", gcBody([]string{tip}, nil, nil))
	if code != 200 || !reflect.DeepEqual(live, want) {
		t.Fatalf("the walk after the rescue: %d, missing %v", code, setMinus(want, live))
	}
	if strings.Contains(run(t, rp7, "", "count-objects", "-v"), "garbage: 1") {
		t.Fatal("the rescue left garbage in the repository")
	}
}
