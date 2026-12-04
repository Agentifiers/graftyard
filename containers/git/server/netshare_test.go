package main

import (
	"context"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// gateAcquire acquires at once or fails the test: the slot must be free for net.
func gateAcquire(t *testing.T, g *validateGate, net string) func() {
	t.Helper()
	result := acquireAsync(g, context.Background(), net, false, 0)
	select {
	case got := <-result:
		if got.err != nil {
			t.Fatalf("acquire for %s: %v", net, got.err)
		}
		return got.release
	case <-time.After(time.Second):
		t.Fatalf("acquire for %s queued, want a slot at once", net)
		return nil
	}
}

// stillWaiting fails the test when result was answered within a short wait.
func stillWaiting(t *testing.T, result <-chan gateResult, what string) {
	t.Helper()
	select {
	case got := <-result:
		if got.release != nil {
			got.release()
		}
		t.Fatalf("%s was answered (err %v), want it still queued", what, got.err)
	case <-time.After(50 * time.Millisecond):
	}
}

func gateNetRunning(g *validateGate, net string) int {
	g.mu.Lock()
	defer g.mu.Unlock()
	return g.netRunning[net]
}

// Per-network CPU caps (design/DESIGN.md, "Failure modes", git caches, noisy-tenant): a network alone takes both
// slots, but while another network waits a freed slot goes to that network even past an older waiter of the first,
// an eligible agent of the waiting network goes before the capped network's human, and once the other network's
// waiters are gone the first is granted again up to every slot.
func TestGateNetShareGivesAFreedSlotToTheWaitingNetwork(t *testing.T) {
	g := newValidateGate(2)
	a1 := gateAcquire(t, g, "A")
	a2 := gateAcquire(t, g, "A")
	ctx := context.Background()
	aw := acquireAsync(g, ctx, "A", false, 0)
	waitGateQueue(t, g, false, 1)
	bw1 := acquireAsync(g, ctx, "B", false, 0)
	waitGateQueue(t, g, false, 2)

	// One of A's validates ends: B's waiter gets the slot, not A's older one.
	a1()
	b1 := receiveGateResult(t, bw1)
	if b1.err != nil {
		t.Fatalf("B's waiter: %v", b1.err)
	}
	stillWaiting(t, aw, "A's waiter, with A at its share and B queued")

	// B's validate ends while another B waits: A, at its share, cannot take the slot back.
	bw2 := acquireAsync(g, ctx, "B", false, 0)
	waitGateQueue(t, g, false, 2)
	b1.release()
	b2 := receiveGateResult(t, bw2)
	if b2.err != nil {
		t.Fatalf("B's second waiter: %v", b2.err)
	}
	stillWaiting(t, aw, "A's waiter, after B's release with B still queued")

	// An agent of B goes before A's human, which is not eligible.
	bw3 := acquireAsync(g, ctx, "B", true, 5*time.Second)
	waitGateQueue(t, g, true, 1)
	b2.release()
	b3 := receiveGateResult(t, bw3)
	if b3.err != nil {
		t.Fatalf("B's agent: %v", b3.err)
	}
	stillWaiting(t, aw, "A's human, with B's eligible agent queued")

	// B's waiters are gone: A takes the slot B frees, and holds every slot again.
	b3.release()
	a3 := receiveGateResult(t, aw)
	if a3.err != nil {
		t.Fatalf("A's waiter after B drained: %v", a3.err)
	}
	if n := gateNetRunning(g, "A"); n != 2 {
		t.Fatalf("A runs %d with no other network waiting, want both slots", n)
	}
	a2()
	a3.release()
	if running := gateRunning(g); running != 0 || len(g.netRunning) != 0 || len(g.queued) != 0 {
		t.Fatalf("running %d, netRunning %v, queued %v at the end, want none", running, g.netRunning, g.queued)
	}
}

// With 4 slots a lone network runs 4 at once; with another network waiting it is held to ceil(4*netShare) = 2, and the
// waiting network to 2 as well.
func TestGateNetShareLoneNetworkTakesEverySlot(t *testing.T) {
	g := newValidateGate(4)
	var held []func()
	for range 4 {
		held = append(held, gateAcquire(t, g, "A"))
	}
	if n := gateNetRunning(g, "A"); n != 4 {
		t.Fatalf("a lone network runs %d of 4", n)
	}
	ctx := context.Background()
	var bw []<-chan gateResult
	for i := range 3 {
		bw = append(bw, acquireAsync(g, ctx, "B", false, 0))
		waitGateQueue(t, g, false, i+1)
	}
	aw := acquireAsync(g, ctx, "A", false, 0)
	waitGateQueue(t, g, false, 4)

	held[0]() // A 3, B 0: B's first
	b1 := receiveGateResult(t, bw[0])
	held[1]() // A 2, B 1: B's second, B under its share of 2
	b2 := receiveGateResult(t, bw[1])
	held[2]() // A 1, B 2: B is at its share, A's waiter goes
	a5 := receiveGateResult(t, aw)
	stillWaiting(t, bw[2], "B's third waiter, with B at its share of 2")
	if a, b := gateNetRunning(g, "A"), gateNetRunning(g, "B"); a != 2 || b != 2 {
		t.Fatalf("A runs %d and B %d, want 2 each", a, b)
	}
	held[3]()
	a5.release()
	b3 := receiveGateResult(t, bw[2])
	for _, r := range []gateResult{b1, b2, b3} {
		if r.err != nil {
			t.Fatal(r.err)
		}
		r.release()
	}
	if running := gateRunning(g); running != 0 {
		t.Fatalf("running %d at the end", running)
	}
}

// A network alone takes every stock slot; while another network started or was refused a stock fetch within
// stockShareWindow, it holds at most its share and the other network gets the rest.
func TestStockShareHoldsANetworkToItsShare(t *testing.T) {
	oldMax, oldWindow := stockMax, stockShareWindow
	t.Cleanup(func() {
		stockMax, stockShareWindow = oldMax, oldWindow
		stockNets.running, stockNets.wanted = map[string]int64{}, map[string]time.Time{}
	})
	stockNets.running, stockNets.wanted = map[string]int64{}, map[string]time.Time{}
	stockMax, stockShareWindow = 4, time.Hour
	take := func(net string, wantOK bool, wantHeld int64) {
		t.Helper()
		held, share, ok := stockTake(net)
		if ok != wantOK || held != wantHeld {
			t.Fatalf("stockTake(%s) = (held %d, share %d, %v), want (held %d, %v)", net, held, share, ok, wantHeld, wantOK)
		}
	}
	for i := range 4 {
		take("A", true, int64(i+1))
	}
	take("A", false, -1) // every slot runs
	for range 4 {
		stockGive("A")
	}
	// B tried within the window: A holds at most 2 of 4, and B gets its slots.
	stockNets.wanted = map[string]time.Time{}
	take("B", true, 1)
	take("A", true, 1)
	take("A", true, 2)
	take("A", false, 2) // its share, with two slots free
	take("B", true, 2)
	take("B", false, -1)
	if n := stockRunning.Load(); n != 4 {
		t.Fatalf("stockRunning %d, want 4", n)
	}
	for _, net := range []string{"A", "A", "B", "B"} {
		stockGive(net)
	}
	// Once B's last try is past the window, A is alone again.
	stockShareWindow = time.Millisecond
	time.Sleep(5 * time.Millisecond)
	for i := range 4 {
		take("A", true, int64(i+1))
	}
	for range 4 {
		stockGive("A")
	}
	if n := stockRunning.Load(); n != 0 || len(stockNets.running) != 0 {
		t.Fatalf("stockRunning %d, running %v at the end", n, stockNets.running)
	}
}

// Over HTTP, with stockMax 4: while network 9's stock fetch runs, network 7 holds at most 2, and its third stock fetch
// is refused for the share with x-graft-stock: full while a slot is still free.
func TestStockShareRefusalOverHTTP(t *testing.T) {
	s := serve(t)
	call(t, s, "POST", "/init?net=7")
	call(t, s, "POST", "/init?net=9")
	defer func(v int64) { stockMax = v }(stockMax)
	stockMax = 4
	wt := t.TempDir()
	tip := history(t, wt, 10, 20, 2)
	pushTip(t, wt)
	run(t, wt, "", "push", "-q", "-f", repo("9"), "HEAD:refs/heads/main")

	// upload-pack waits for `release` before it reads; any other git runs at once.
	real, err := exec.LookPath("git")
	if err != nil {
		t.Fatal(err)
	}
	bin, gate := t.TempDir(), t.TempDir()
	release := filepath.Join(gate, "release")
	wrap := "#!/bin/sh\n" +
		"for a in \"$@\"; do if [ \"$a\" = upload-pack ]; then touch " + gate + "/held.$$; " +
		"while [ ! -e " + release + " ]; do sleep 0.05; done; fi; done\n" +
		"exec " + real + " \"$@\"\n"
	if err := os.WriteFile(filepath.Join(bin, "git"), []byte(wrap), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Cleanup(func() { os.WriteFile(release, nil, 0o644) })
	client := &http.Client{Timeout: 5 * time.Second}
	post := func(net, body string) (int, string, string) {
		req, _ := http.NewRequest("POST", s.URL+"/upload-pack?net="+net, strings.NewReader(body))
		req.Header.Set("git-protocol", "version=2")
		r, err := client.Do(req)
		if err != nil {
			return -1, "", err.Error()
		}
		defer r.Body.Close()
		b, _ := io.ReadAll(r.Body)
		return r.StatusCode, r.Header.Get("x-graft-stock"), string(b)
	}
	waitHeld := func(n int) {
		t.Helper()
		for i := 0; ; i++ {
			if m, _ := filepath.Glob(filepath.Join(gate, "held.*")); len(m) == n {
				return
			}
			if i > 400 {
				t.Fatalf("%d stock fetches never reached upload-pack", n)
			}
			time.Sleep(10 * time.Millisecond)
		}
	}
	stock := fetchBody(tip, "filter blob:none")
	held := make(chan int, 3)
	go func() { c, _, _ := post("9", stock); held <- c }()
	waitHeld(1)
	for i := range 2 {
		go func() { c, _, _ := post("7", stock); held <- c }()
		waitHeld(2 + i)
	}
	code, mark, body := post("7", stock)
	if code != 429 || mark != "full" || !strings.Contains(body, "stock upload-packs: network 7 holds its share (2 of 2)") {
		t.Fatalf("network 7's second stock fetch: %d %q %q", code, mark, body)
	}
	os.WriteFile(release, nil, 0o644)
	for range 3 {
		if c := <-held; c != 200 {
			t.Fatalf("a held stock fetch answered %d", c)
		}
	}
	if n := stockRunning.Load(); n != 0 {
		t.Fatalf("%d slots still counted with nothing running", n)
	}
}
