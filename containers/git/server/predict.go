package main

// The conflict predictor's container half (design/AGENT-LAYER.md, Shape, "Overlaps and prediction",
// `GitCacheShard::predict`): POST /predict?net=N, body {"base","head","against":[oid...],"wait_ms"?}.
//
// The head is first landed on base as the queue would land it: `merge-tree --write-tree base head`, then a merge
// commit with parents (base, head). Each other ref is checked to land on base too, and is then merged into that
// commit with git's own merge base (`merge-tree --write-tree --name-only <landed> <other>`). A side that conflicts with
// base itself is "stale": that is the test merge's finding, not an overlap. This is the queue-order method that
// matched queue truth on all 5,637 pairs M0-WP16 ran on linux; tip against tip called 32 of 33 sampled conflicts that
// the queue merges cleanly (tests/m0/results/m0-wp16.md, "What the replay showed about `predict`").
//
// PREDICT_CPU is a semaphore over the container's vCPUs (cgroup cpu.max, else NumCPU): at most
// max(1, floor(0.5 x vCPU)) predictor merge-trees run at once in the whole container, whatever the number of jobs, as
// in M0-WP16, where it held a shard's 2 s peaks near 50% of its 4 vCPU. Each merge-tree is one single-threaded
// process, so the slots are the cap. A pair still waiting for a slot `wait_ms` after its job arrived (30 s, the
// L0-05 target, at most) reports "stale" instead of queueing without limit. Nothing is written to the repository:
// the landed commit and every tree go to a quarantine object directory that is removed with the request.
//
// Answers {"verdicts": [{"verdict": "clean"|"conflict"|"stale", "files"?: [path, <= 8]}], "cpuMs", "pairs", "late"},
// one verdict per `against` in order; 409 when base, head or an `against` commit is not here, so the shard object
// catches up and asks again, as for /merge.

import (
	"bytes"
	"encoding/json"
	"fmt"
	"math"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"
)

const (
	predictCPU      = 0.5   // PREDICT_CPU, compiled
	predictPairs    = 8     // PREDICT_PAIRS
	predictWaitMax  = 30000 // ms: the L0-05 push-to-verdict target
	predictFilesMax = 8     // Verdict::Conflict's SmallVec<[_; 8]>
	landedMax       = 4096  // remembered (base, other) landings before the memo is cleared
)

var (
	predictOnce sync.Once
	predictSem  chan struct{}
	// landed remembers whether `other` lands on `base` without a conflict: the same for every job until base moves.
	// M0-WP16's container kept the same memo per (base, x).
	landedMu sync.Mutex
	landed   = map[string]bool{}
)

// predictSlots is PREDICT_CPU of the container's vCPUs, at least one.
func predictSlots() int {
	predictOnce.Do(func() {
		_, cpus, ok := cgroupCPU()
		if !ok {
			cpus = float64(runtime.NumCPU())
		}
		n := max(1, int(math.Floor(predictCPU*cpus)))
		predictSem = make(chan struct{}, n)
	})
	return cap(predictSem)
}

type predictVerdict struct {
	Verdict string   `json:"verdict"`
	Files   []string `json:"files,omitempty"`
}

// predictTree runs one predictor merge-tree under a slot taken by the caller, metered.
func predictTree(m *cpuMeter, mu *sync.Mutex, rp string, env []string, ours, theirs string) (string, []string, error) {
	cmd := exec.Command("git", "merge-tree", "--write-tree", "--name-only", "-z", "--no-messages", ours, theirs)
	cmd.Dir = rp
	cmd.Env = append(append(os.Environ(), ident...), env...)
	var errb bytes.Buffer
	cmd.Stderr = &errb
	out, err := cmd.Output()
	mu.Lock()
	m.add(cmd)
	mu.Unlock()
	f := strings.Split(strings.TrimRight(string(out), "\x00"), "\x00")
	if err != nil {
		if cmd.ProcessState != nil && cmd.ProcessState.ExitCode() == 1 && len(f) > 1 {
			return "", f[1:], nil
		}
		return "", nil, fmt.Errorf("merge-tree: %v: %s", err, strings.TrimSpace(errb.String()))
	}
	return f[0], nil, nil
}

func handlePredict(w http.ResponseWriter, r *http.Request) {
	t0 := time.Now()
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	var req struct {
		Base    string   `json:"base"`
		Head    string   `json:"head"`
		Against []string `json:"against"`
		WaitMs  int64    `json:"wait_ms"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		fail(w, 400, "bad body: %v", err)
		return
	}
	if !hexRe.MatchString(req.Base) || !hexRe.MatchString(req.Head) || len(req.Against) > predictPairs {
		fail(w, 400, "bad base or head, or more than %d refs", predictPairs)
		return
	}
	for _, o := range req.Against {
		if !hexRe.MatchString(o) {
			fail(w, 400, "bad ref %q", o)
			return
		}
	}
	wait := time.Duration(predictWaitMax) * time.Millisecond
	if req.WaitMs > 0 && req.WaitMs < predictWaitMax {
		wait = time.Duration(req.WaitMs) * time.Millisecond
	}
	deadline := t0.Add(wait)
	slots := predictSlots()
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	os.MkdirAll(filepath.Join(rp, "graft"), 0o755)
	q, err := os.MkdirTemp(filepath.Join(rp, "graft"), "predict-")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.RemoveAll(q)
	env := []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + filepath.Join(rp, "objects")}
	var m cpuMeter
	var mu sync.Mutex
	for _, c := range append([]string{req.Base, req.Head}, req.Against...) {
		if _, err := m.git(rp, env, nil, "cat-file", "-e", c+"^{commit}"); err != nil {
			fail(w, 409, "commit %s is not here", c)
			return
		}
	}
	// take waits for a predictor slot until the job's deadline: false past it.
	take := func() bool {
		left := time.Until(deadline)
		if left <= 0 {
			return false
		}
		tm := time.NewTimer(left)
		defer tm.Stop()
		select {
		case predictSem <- struct{}{}:
			return true
		case <-tm.C:
			return false
		}
	}
	give := func() { <-predictSem }
	out := make([]predictVerdict, len(req.Against))
	stale := func() {
		for i := range out {
			out[i] = predictVerdict{Verdict: "stale"}
		}
	}
	late, pairs := 0, 0
	answer := func() {
		jsonOut(w, map[string]any{"verdicts": out, "cpuMs": ms(m.d), "pairs": pairs, "late": late, "slots": slots})
	}
	if len(req.Against) == 0 {
		answer()
		return
	}
	// The head as the queue would land it.
	if !take() {
		late = len(out)
		stale()
		answer()
		return
	}
	tree, conflict, err := predictTree(&m, &mu, rp, env, req.Base, req.Head)
	give()
	if err != nil {
		fail(w, 422, "land head: %v", err)
		return
	}
	if conflict != nil {
		// The head conflicts with base itself: every pair is stale until the head is rebased.
		stale()
		answer()
		return
	}
	cenv := append(env, "GIT_AUTHOR_DATE=@0 +0000", "GIT_COMMITTER_DATE=@0 +0000")
	lc, err := m.git(rp, cenv, strings.NewReader("predict\n"), "commit-tree", tree, "-p", req.Base, "-p", req.Head)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	landedHead := strings.TrimSpace(string(lc))
	var wg sync.WaitGroup
	var errMu sync.Mutex
	var firstErr error
	for i, o := range req.Against {
		wg.Add(1)
		go func(i int, o string) {
			defer wg.Done()
			key := req.Base + " " + o
			landedMu.Lock()
			lands, known := landed[key]
			landedMu.Unlock()
			if !known {
				if !take() {
					errMu.Lock()
					late++
					errMu.Unlock()
					out[i] = predictVerdict{Verdict: "stale"}
					return
				}
				_, c, err := predictTree(&m, &mu, rp, env, req.Base, o)
				give()
				if err != nil {
					errMu.Lock()
					firstErr = err
					errMu.Unlock()
					return
				}
				lands = c == nil
				landedMu.Lock()
				if len(landed) >= landedMax {
					clear(landed)
				}
				landed[key] = lands
				landedMu.Unlock()
			}
			if !lands {
				out[i] = predictVerdict{Verdict: "stale"}
				return
			}
			if !take() {
				errMu.Lock()
				late++
				errMu.Unlock()
				out[i] = predictVerdict{Verdict: "stale"}
				return
			}
			_, files, err := predictTree(&m, &mu, rp, env, landedHead, o)
			give()
			errMu.Lock()
			defer errMu.Unlock()
			if err != nil {
				firstErr = err
				return
			}
			pairs++
			if files == nil {
				out[i] = predictVerdict{Verdict: "clean"}
				return
			}
			if len(files) > predictFilesMax {
				files = files[:predictFilesMax]
			}
			out[i] = predictVerdict{Verdict: "conflict", Files: files}
		}(i, o)
	}
	wg.Wait()
	if firstErr != nil {
		fail(w, 422, "%v", firstErr)
		return
	}
	answer()
}
