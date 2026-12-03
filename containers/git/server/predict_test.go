package main

import (
	"bytes"
	"encoding/json"
	"net/http"
	"strings"
	"testing"
	"time"
)

// The predictor with real git: each pair is judged as the queue would merge it, the head landed on base and the
// other ref merged into that, so a ref that conflicts with base itself is stale even where its tip conflicts with
// the head's tip, and the repository is left unchanged.

type predictOut struct {
	Verdicts []predictVerdict `json:"verdicts"`
	Pairs    int              `json:"pairs"`
	Late     int              `json:"late"`
	Slots    int              `json:"slots"`
}

func predict(t *testing.T, url string, body map[string]any) (int, predictOut, string) {
	t.Helper()
	b, _ := json.Marshal(body)
	r, err := http.Post(url+"/predict?net=7", "application/json", bytes.NewReader(b))
	if err != nil {
		t.Fatal(err)
	}
	defer r.Body.Close()
	var buf bytes.Buffer
	buf.ReadFrom(r.Body)
	var o predictOut
	json.Unmarshal(buf.Bytes(), &o)
	return r.StatusCode, o, buf.String()
}

func TestPredict(t *testing.T) {
	s := serve(t)
	call(t, s, "POST", "/init?net=7")
	wt := t.TempDir()
	run(t, wt, "", "init", "-q", "-b", "main")
	root := commit(t, wt, map[string]string{"f": "1\n2\n3\n4\n5\n", "g": "a\nb\nc\n", "h": "x\n"})
	// Branches cut from root, before main moves.
	branch := func(name string, files map[string]string) string {
		run(t, wt, "", "checkout", "-qb", name, root)
		c := commit(t, wt, files)
		run(t, wt, "", "checkout", "-q", "main")
		return c
	}
	// The other side of a real conflict with head: both change g's first line.
	clash := branch("clash", map[string]string{"g": "A2\nb\nc\n"})
	// A clean other: it changes only h.
	clean := branch("clean", map[string]string{"h": "y\n"})
	// Conflicts with base itself (main rewrites f's first line below), and with head's tip, since head changes f's
	// first line too: tip against tip would call it a conflict; the queue never merges it before a rebase.
	drift := branch("drift", map[string]string{"f": "one\n2\n3\n4\n5\n"})
	// main moves: f's first line changes.
	base := commit(t, wt, map[string]string{"f": "ONE\n2\n3\n4\n5\n"})
	// The head is cut from the new base: it edits f's first line on top of main's, and g's first line.
	run(t, wt, "", "checkout", "-qb", "head", base)
	head := commit(t, wt, map[string]string{"f": "ONE!\n2\n3\n4\n5\n", "g": "A1\nb\nc\n"})
	// A head that conflicts with base itself.
	run(t, wt, "", "checkout", "-qb", "oldhead", root)
	oldHead := commit(t, wt, map[string]string{"f": "uno\n2\n3\n4\n5\n"})
	run(t, wt, "", "push", "-q", repo("7"), "main", "clash", "clean", "drift", "head", "oldhead")
	if _, err := gitWithMeter(nil, repo("7"), nil, nil, "merge-tree", "--write-tree", head, drift); err == nil {
		t.Fatal("the fixture's drift ref must conflict with head tip against tip")
	}
	before := run(t, repo("7"), "", "count-objects", "-v")

	code, o, body := predict(t, s.URL, map[string]any{"base": base, "head": head, "against": []string{clash, clean, drift}})
	if code != 200 || len(o.Verdicts) != 3 {
		t.Fatalf("predict: %d %s", code, body)
	}
	if v := o.Verdicts[0]; v.Verdict != "conflict" || strings.Join(v.Files, ",") != "g" {
		t.Fatalf("clash: %+v", v)
	}
	if v := o.Verdicts[1]; v.Verdict != "clean" || len(v.Files) != 0 {
		t.Fatalf("clean: %+v", v)
	}
	if v := o.Verdicts[2]; v.Verdict != "stale" {
		t.Fatalf("a ref that conflicts with base is stale, not %+v", v)
	}
	if o.Pairs != 2 || o.Late != 0 || o.Slots < 1 {
		t.Fatalf("pairs %d late %d slots %d", o.Pairs, o.Late, o.Slots)
	}
	// Order follows `against`, and a second job hits the landing memo with the same answers.
	_, again, _ := predict(t, s.URL, map[string]any{"base": base, "head": head, "against": []string{drift, clean, clash}})
	if got := again.Verdicts[0].Verdict + again.Verdicts[1].Verdict + again.Verdicts[2].Verdict; got != "staleclean"+"conflict" {
		t.Fatalf("reordered: %+v", again.Verdicts)
	}
	// A head that conflicts with base: every pair is stale, and no pair runs.
	_, o, body = predict(t, s.URL, map[string]any{"base": base, "head": oldHead, "against": []string{clean, clash}})
	if len(o.Verdicts) != 2 || o.Verdicts[0].Verdict != "stale" || o.Verdicts[1].Verdict != "stale" || o.Pairs != 0 {
		t.Fatalf("head stale: %s", body)
	}
	if after := run(t, repo("7"), "", "count-objects", "-v"); after != before {
		t.Fatalf("the repository changed: %s then %s", before, after)
	}
	if code, _, _ := predict(t, s.URL, map[string]any{"base": base, "head": head, "against": []string{strings.Repeat("e", 40)}}); code != 409 {
		t.Fatalf("a missing ref answered %d", code)
	}
	nine := make([]string, 9)
	for i := range nine {
		nine[i] = clean
	}
	if code, _, _ := predict(t, s.URL, map[string]any{"base": base, "head": head, "against": nine}); code != 400 {
		t.Fatalf("nine refs answered %d", code)
	}

	// Every slot held: a job reports stale for each pair once its wait ends, and runs no merge-tree.
	for range cap(predictSem) {
		predictSem <- struct{}{}
	}
	t0 := time.Now()
	_, o, body = predict(t, s.URL, map[string]any{"base": base, "head": head, "against": []string{clash, clean}, "wait_ms": 200})
	for range cap(predictSem) {
		<-predictSem
	}
	if len(o.Verdicts) != 2 || o.Verdicts[0].Verdict != "stale" || o.Verdicts[1].Verdict != "stale" || o.Late != 2 || o.Pairs != 0 {
		t.Fatalf("past the wait: %s", body)
	}
	if d := time.Since(t0); d < 200*time.Millisecond || d > 5*time.Second {
		t.Fatalf("the wait took %v", d)
	}
}
