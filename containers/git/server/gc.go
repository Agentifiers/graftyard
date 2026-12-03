package main

// Object GC's repack (decisions/DECISIONS.md, "`object-gc`"; design/SHARED.md, "GC is the only deleter of objects").
// The chain's leader reads its roots (the fold's `ref` and `ref_log` values) and its cruft generations, and asks the
// network's home shard, caught up past that read, for two packs: `live`, every object the roots reach, and `cruft`,
// every other object on the disk that no earlier generation holds, which is the next generation. The leader places
// both through the promotion path and commits `Collect`. Nothing in the repository changes, so a refused or lost
// `Collect` leaves the shard as it was; each pack built records its objects under its SHA-256 (`graft/<sum>.objs`),
// as an ingest does, so a later run on this disk can name it as a generation.
//
// A generation that expires is named by a `drop` line and consumed by its `Collect`: its objects that are still
// unreachable then go into neither pack, and an object that became reachable again is in the live pack. A kept
// generation is named by a `gen` line, so its objects keep their generation's age and are not packed again younger.
//
//	POST /gc?net=N&part=live|cruft   body: "root <oid>" lines (each a tip the walk starts from), "gen <sha256>" lines
//	                                 (the cruft generations kept) and "drop <sha256>" lines (those expiring), each
//	                                 ingested or built here. Answers one complete pack, not thin, with x-objects;
//	                                 cruft answers 204 when no object is left. 409 when a root's object or a
//	                                 generation's record is not on this disk, so the leader asks the next site's
//	                                 shard; 503 "maint-held" while maintenance is held.

import (
	"bufio"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

// gcPlan is one /gc body, parsed.
type gcPlan struct {
	roots []string
	gens  []string
	drops []string
}

func readGcPlan(body io.Reader) (gcPlan, error) {
	var p gcPlan
	sc := bufio.NewScanner(body)
	for sc.Scan() {
		kind, v, _ := strings.Cut(strings.TrimSpace(sc.Text()), " ")
		switch {
		case kind == "" && v == "":
		case kind == "root" && hexRe.MatchString(v):
			p.roots = append(p.roots, v)
		case kind == "gen" && sumRe.MatchString(v):
			p.gens = append(p.gens, v)
		case kind == "drop" && sumRe.MatchString(v):
			p.drops = append(p.drops, v)
		default:
			return p, fmt.Errorf("bad line %q", sc.Text())
		}
	}
	return p, sc.Err()
}

func handleGc(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	part := r.URL.Query().Get("part")
	if part != "live" && part != "cruft" {
		fail(w, 400, "part is live or cruft")
		return
	}
	p, err := readGcPlan(r.Body)
	if err != nil {
		fail(w, 400, "%v", err)
		return
	}
	// Kept and expiring generations alike stay out of the new cruft: the first keep their age, the second go.
	held := map[string]bool{}
	for _, sum := range append(append([]string{}, p.gens...), p.drops...) {
		b, err := os.ReadFile(filepath.Join(rp, "graft", sum+".objs"))
		if err != nil {
			fail(w, 409, "generation %s is not on this disk", sum)
			return
		}
		for _, o := range strings.Fields(string(b)) {
			held[o] = true
		}
	}

	// A GC build is maintenance, as a roll's is: one at a time with the repack, and a hold stops it.
	repacking.Lock()
	defer repacking.Unlock()
	ctx, end, ok := maintBegin()
	if !ok {
		fail(w, 503, "maint-held")
		return
	}
	defer end(false)
	l := lock(net)
	l.RLock()
	live, err := gcLive(rp, p.roots)
	var all []string
	if err == nil && part == "cruft" {
		all, err = gcAll(rp)
	}
	l.RUnlock()
	if err != nil {
		fail(w, 409, "%v", err)
		return
	}
	ids := live
	if part == "cruft" {
		isLive := make(map[string]bool, len(live))
		for _, o := range live {
			isLive[o] = true
		}
		ids = nil
		for _, o := range all {
			if !isLive[o] && !held[o] {
				ids = append(ids, o)
			}
		}
		if len(ids) == 0 {
			w.WriteHeader(204)
			return
		}
	}
	// Exactly these objects, deltas only within the pack, so it is complete, written to a file and streamed: a live
	// pack is the whole reachable repository.
	dir := filepath.Join(data, "spool")
	os.MkdirAll(dir, 0o755)
	f, err := os.CreateTemp(dir, "gc-*.pack")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.Remove(f.Name())
	defer f.Close()
	h := sha256.New()
	args := []string{"-c", "pack.threads=2", "-c", "pack.windowMemory=256m", "pack-objects", "--stdout", "-q",
		"--delta-base-offset"}
	if err := gitMaintTo(ctx, rp, io.MultiWriter(f, h), strings.NewReader(strings.Join(ids, "\n")+"\n"), args...); err != nil {
		if ctx.Err() != nil {
			fail(w, 503, "maint-held")
			return
		}
		fail(w, 500, "%v", err)
		return
	}
	if err := writeObjs(rp, hex.EncodeToString(h.Sum(nil)), ids); err != nil {
		fail(w, 500, "%v", err)
		return
	}
	st, err := f.Stat()
	if err == nil {
		_, err = f.Seek(0, io.SeekStart)
	}
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	w.Header().Set("content-type", "application/octet-stream")
	w.Header().Set("content-length", fmt.Sprint(st.Size()))
	w.Header().Set("x-objects", fmt.Sprint(len(ids)))
	io.Copy(w, f)
}

// gcLive lists every object the roots reach, sorted. A root whose object is not on the disk is an error: the leader's
// roots are committed refs, so the disk is behind, and a pack built from it would drop what the roots need.
func gcLive(rp string, roots []string) ([]string, error) {
	if len(roots) == 0 {
		return nil, nil
	}
	out, err := git(rp, []string{derivedEnv}, strings.NewReader(strings.Join(roots, "\n")+"\n"), "rev-list",
		"--objects", "--stdin")
	if err != nil {
		return nil, fmt.Errorf("the roots are not all on this disk: %v", err)
	}
	return firstFields(out), nil
}

// gcAll lists every object in the repository's packs and loose objects, sorted. A pack /validate kept aside is not in
// the repository, so an uncommitted push's objects are not listed.
func gcAll(rp string) ([]string, error) {
	out, err := git(rp, []string{derivedEnv}, nil, "cat-file", "--batch-all-objects", "--batch-check=%(objectname)")
	if err != nil {
		return nil, err
	}
	return firstFields(out), nil
}

func firstFields(out []byte) []string {
	seen := map[string]bool{}
	var objs []string
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		if f := strings.Fields(line); len(f) > 0 && !seen[f[0]] {
			seen[f[0]] = true
			objs = append(objs, f[0])
		}
	}
	sort.Strings(objs)
	return objs
}
