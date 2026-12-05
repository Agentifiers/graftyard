// The git cache shard's container server (design/DESIGN.md, Shape, "Git cache shards (derived)"). Its shard object
// reaches it only through getTcpPort(8080), and it reaches nothing: the container starts with enableInternet false, so
// every byte comes in on a request from its object. It holds nothing canonical. Each network is a bare repository
// with reftable at /data/<net>.git, rebuilt by its object's rehydrate.
//
//	GET  /health                     {"disk","boot","git","region","location"}: disk is a random id written at first start,
//	                                 so the object can tell a new disk (an emptied container) from the one its
//	                                 IngestCursor describes; boot is new at each start; region is CLOUDFLARE_REGION,
//	                                 for the start-time check
//	POST /init?net=N[&fresh=1]       git init --bare --ref-format=reftable; fresh deletes the repository first
//	POST /validate?net=N[&tips=a,b][&class=agent]
//	                                 body: a pushed pack, possibly thin. index-pack --strict --fix-thin into a
//	     [&tipsn=K][&derived=1]      quarantine with the repository as alternate, then every tip must be connected
//	                                 against the repository's refs. With tipsn, the body's first K bytes are the tips,
//	                                 one per line, and the pack follows (a 10,000-ref push has too many for a URL).
//	                                 Answers the PackIndex of the pack's bytes: SHA-256, size, objects, trailer. An
//	                                 empty pack (deletes) is 400. The indexed pack is kept aside under its SHA-256 and
//	                                 joins the repository only when /ingest names it after the push committed, so a
//	                                 push that never commits leaves no object a later push could lean on
//	     validated packs older than an hour (PACK_COMMIT_WINDOW) are deleted
//	     [&headsum=S][&packsum=P]    the SHA-256 of the tips and detail, and of the pack, as sent: a body that
//	                                 does not match came through changed, 502, which is not the pack's answer
//	     [&basehead=R]               the ref whose tip is the merge base's other side instead of HEAD: a workspace
//	                                 fork's push names its base's default branch (refs/heads/<b>, or a fork base's
//	                                 refs/namespaces/<id>/refs/heads/<b>), read from the network's disk (fork-mode)
//	     [&detailn=D]                after the tips, D bytes of "<new> <old> <ref>" lines: the reply's "detail" holds,
//	                                 per update with a new tip, its new commits (raw, newest first), the paths it
//	                                 changes against its merge base with HEAD and against the old tip, whether it is a
//	                                 fast-forward, and refs/notes/ai's changed entries. With an empty pack, only
//	                                 "detail", read from the repository's own objects (a REST ref write).
//	                                 At most min(16, max(4, 2*NumCPU)) validates run at once, and one network at most
//	                                 max(1, ceil(slots*netShare)) of them while another network's validate waits (a
//	                                 network alone takes every slot); humans (the default) wait without a deadline and
//	                                 a free slot goes to the oldest human, else agent, whose network is under its cap
//	                                 (FIFO within each lane). Agents wait
//	                                 up to 2s (slot_ms=M: M ms, at most 2s), with at most 8*slots queued and no more
//	                                 queued than drain within that wait, or get 429 and Retry-After whole seconds.
//	                                 derived=1 is the shard's own archive-promotion validate: its CPU is derived
//	                                 and it does not count in the queue depth. Both 200 answers carry
//	                                 "lock_wait_ms", the wait for the network's lock shared (not the admission wait),
//	                                 "index_ms", index-pack's time (0 for detail only), and "walk_ms", the time from
//	                                 after index-pack through the connectivity walk and the detail, up to setting the
//	                                 pack aside (detail only: the detail's time)
//	POST /ingest?net=N&sha256=H      body: a committed pack. A pack /validate kept aside under H moves in without a
//	                                 second index-pack; otherwise verifies H while writing, then index-pack --strict
//	                                 --fix-thin into the repository. 409 when a thin pack's bases are not there yet
//	                                 or an object its objects name is not here yet, 422 on a checksum mismatch.
//	                                 Idempotent per H. {"ingested": true,"adopted": true,"lock_wait_ms"} for a kept
//	                                 pack; otherwise {"ingested","bytes","spool_ms","index_ms","lock_ms","midx_ms",
//	                                 "lock_wait_ms","lock_excl_wait_ms"}: midx_ms the background multi-pack-index
//	                                 writes (one per midxEvery ingests, outside the section) that ended since the
//	                                 network's last ingest answer, 0 for none; lock_wait_ms sums every wait for the
//	                                 network's locks (the writer's section for the adopt check, the lock shared for
//	                                 index-pack, the section for the move), lock_excl_wait_ms the section's waits.
//	                                 The section (`writeLock`) is the writer lock, then the lock shared: a writer
//	                                 waits for other writers and the deleters, not for validates and readers
//	POST /ingest-batch?net=N         body: per pack, "<sha256> <bytes>\n" and its bytes. Each ingested as /ingest
//	                                 does, in order; {"results": ["done"|"later", ...],"lock_wait_ms","midx_ms"},
//	                                 "later" for /ingest's 409; lock_wait_ms the wait for the writer's section,
//	                                 midx_ms as /ingest's.
//	                                 422 for the call on a checksum mismatch or another index-pack failure
//	POST /ingest-spooled-batch?net=N body: one sha256 a line, packs /spool staged. Each ingested in order as
//	                                 /ingest &spooled=1 does with no stored .idx: a pack /validate kept aside
//	                                 moves in first, the rest go into one pack and one index-pack, split in two on
//	                                 failure (ingestRun). {"results": ["done"|"later", ...],"adopted","index_ms",
//	                                 "lock_ms","lock_wait_ms","lock_excl_wait_ms","midx_ms"}; a "later" pack stays
//	                                 spooled. 404 "not spooled" when a pack is neither staged nor here; 422 for the
//	                                 call on another index-pack failure
//	POST /spool?net=N&sha256=H       body: a stored pack, streamed. Spools it, holding no lock, to
//	                                 <data>/spool/stored-<net>-<H>.pack for a later /ingest &spooled=1, so a
//	                                 catch-up fetches several packs at once and still ingests them in log order.
//	                                 {"bytes","spool_ms"}, or {"have": true} when H is already ingested; 422
//	                                 "checksum ..." on a mismatch, leaving nothing behind. Each call deletes stored-*
//	                                 files older than an hour, which a cut-off catch-up leaves
//	PUT  /spool-idx?net=N&sha256=H   body: the stored .idx of pack H (at most 64 MiB), staged beside the spooled
//	                                 pack as <data>/spool/stored-<net>-<H>.idx. {"bytes"}. No lock
//	POST /ingest?net=N&sha256=H&spooled=1  empty body: ingests the pack /spool staged; 404 "not spooled" without one.
//	                                 The already-ingested and /validate-kept-aside cases answer as /ingest does. A
//	                                 staged idx that passes checkIdx against the pack is loaded instead of running
//	                                 index-pack: the lock is held only to rename the pack and idx into objects/pack
//	                                 and record them. {"ingested","bytes","idx": "used","index_ms": 0,"lock_ms",
//	                                 "midx_ms","lock_wait_ms","lock_excl_wait_ms"} (midx_ms as /ingest's; both
//	                                 waits the writer's section's);
//	                                 otherwise /ingest's index-pack and its answer (409, 422) plus "idx": "none" or
//	                                 "rejected" (with "idxError") and "lock_ms", the time the network's lock was
//	                                 held. The spooled files are deleted when done, except on 409, so the same call
//	                                 works again once the bases are here
//	GET  /idx?net=N&sha256=H         the .idx of the pack /validate kept aside under H, as bytes; 404 when there is
//	                                 none. The archive's promotion stores it beside the promoted pack
//	POST /connected?net=N[&objects=1|tips]  git rev-list --quiet --all (--objects with objects=1; with objects=tips,
//	                                 every commit and then each ref tip's whole tree) under the lock shared:
//	                                 {"connected","ms","refs","repack_wait_ms","error" (only when not connected)}, 200
//	                                 either way.
//	                                 A rehydrate's backstop after it loaded packs without index-pack
//	PUT  /refs?net=N[&start=1][&done=1]  body: "<oid> <ref>" lines of the whole ref set, in pages: start=1 on the
//	                                 first page deletes every ref it does not list, done=1 on the last sets HEAD;
//	                                 neither is one page that is the whole set. Refs naming objects not here are
//	                                 skipped and counted ("skipped"), not fatal. [&head=R]: HEAD is R, the
//	                                 repository's default branch, even before R exists; without it, refs/heads/main
//	                                 when it exists, else the page's first ref
//	POST /refs?net=N[&head=R]        a catch-up's ref changes, the same lines, the zero oid a delete; head as PUT's.
//	                                 PUT and POST answer {"refs","skipped","repack","lock_wait_ms"}, the last the wait
//	                                 for the writer's section and refsLock, and for the lock alone when the set
//	                                 renames a ref between file and directory (0 for a POST of no changes, which
//	                                 takes no lock). One transaction, two for that rename (`applyRefs`)
//	GET  /refs?net=N                 every ref, the same lines
//	POST /promote?net=N              body: SHA-256s of ingested packs, one per line. Answers one complete (not thin)
//	                                 pack of every object those packs brought, named by its tree entry where there is one
//	                                 so pack-objects can group delta candidates by name
//	POST /gc?net=N&part=live|cruft   object GC's two packs over "root", "gen" and "drop" lines (gc.go)
//	POST /have?net=N                 body: SHA-256s, one per line. {"have": [...]}: those already ingested, so a
//	                                 resumed rehydrate skips them
//	GET  /info-refs?net=N            upload-pack's advertisement, in the protocol the git-protocol header asks for
//	POST /upload-pack?net=N          upload-pack --stateless-rpc, streamed. A stock fetch past stockMax running in
//	                                 the container answers 429 at once, with x-graft-stock: full, and so does one
//	                                 past its network's share, max(1, ceil(stockMax*netShare)), while another network
//	                                 started or was refused a stock fetch within stockShareWindow
//	POST /fsck?net=N                 git fsck --strict, refs, and object counts
//	POST /merge?net=N&base=B&head=H  the test merge of a pull request, in a quarantine: {"conflict": [paths]}, or
//	                                 {"merge": oid, "pack": base64} once the tree-diff check passed, the pack holding
//	                                 only the merge's new objects. Both answers carry "cpuMs", the CPU time of the
//	                                 merge's own git processes. The repository is not changed
//	POST /merge?net=N&base=B&heads=H1,H2..&ns=N1,N2..&method=merge|squash|rebase
//	                                 GitCacheShard::merge: each head in turn on the previous result, from B, by the
//	                                 method, each result deterministic and through the tree-diff check, in a
//	                                 quarantine. {"steps": [{"n","head","commit","pack","upToDate","verified"}],
//	                                 "conflict": {"index", "paths"} or null, "pack": every step's objects, "engine"};
//	                                 &fork=1 (either form): a head is a fork's, and each pack excludes only its base
//	GET  /archive?net=N&commit=C&prefix=P&format=tar.gz|zip  `git archive` of C
//	GET  /repos                      the LRU's view of the disk: {"disk": bytes the filesystem holds (or
//	                                 GRAFT_DISK_BYTES), "repos": [{"network","bytes","used","packBytes","fetched",
//	                                 "pushed","caughtUp"}]}, where used is the last request's time in ms, kept as
//	                                 <repo>/graft-used's mtime; packBytes the repository's packs; and fetched,
//	                                 pushed, and caughtUp the last client fetch (info-refs or upload-pack), client
//	                                 validate, and ingest or ref write, each in ms or 0 for none (`mark`)
//	POST /evict?net=N                deletes the repository; 409 while a request holds it, so a clone streaming
//	                                 from it is never cut
//	POST /predict?net=N              body {"base","head","against":[oid, <= 8],"wait_ms"?}: GitCacheShard::predict
//	                                 (predict.go), one verdict per against, clean, conflict with its files, or
//	                                 stale; at most PREDICT_CPU of the vCPUs in merge-trees at once. Nothing written
//	GET  /procs[?net=N]              {"procs": [{"pid","cmd","nice","cpu_s","rss_mb"}], "maint"}: every running git
//	                                 process, most CPU first, for the shard object's /status, and maintenance's hold
//	                                 (maint.go, `maintStats`); with net, also "packs":
//	                                 {"count","bytes","kept","kept_bytes"} of that network's repository
//	POST /maint/hold?net=N           moved load reached this shard: no repack, commit-graph or roll starts for
//	                                 yieldHold, and a running one stops, unless held maintDeferMax already (maint.go)
//	GET  /load                       {"cpu_p99","queue_depth"}: the last minute's p99 busy fraction of the
//	                                 container's vCPUs, one sample a second, and the client validates waiting or
//	                                 running. CPU excludes derived work (ingest, refs, repack, promotion packs, init,
//	                                 and derived validates): fanout steps k from it, and that work runs on every
//	                                 shard whatever k is
//
// The web app's read-only routes (ui.go), each under the network's lock shared, forwarded unchanged by the shard
// object (which may add wait, next, and repo; they are ignored). C, B, and H are full commit ids; a path P is
// slash-separated names, never starting with '-', holding no NUL and no "." or ".." name. A commit in an answer is a
// CommitSummary: {"sha","message","date" (committer, %cI),"author": {"login": null,"name","email","avatar_url": null}}.
// 404 when the commit, ref, or path does not exist, 400 for a malformed request.
//
//	GET  /ui/resolve?net=N&splat=S   S is "<ref or sha>/<path...>": the longest '/'-prefix that is a branch, then a
//	                                 tag, then a full or abbreviated (7+ hex) commit id; the rest is the path.
//	                                 {"ref","path","kind": "branch"|"tag"|"commit","sha" (tags peeled),"type":
//	                                 "dir"|"file"|null (no such path; "" is "dir"),"default_branch"}
//	GET  /ui/tree?net=N&commit=C&path=P  directory P ("" the root): {"latest": the newest commit touching P (C for
//	                                 the root),"count": commits touching P (at most 100000),"entries": [{"name",
//	                                 "path","type": "dir"|"file","commit": the newest commit touching it}]}, dirs
//	                                 first, then files, by name case-insensitively. One history walk of at most 5000
//	                                 commits; an entry it does not reach gets latest. Over 1000 entries, the first
//	                                 1000 and "truncated": true
//	GET  /ui/blame?net=N&commit=C&path=P  {"path","lines","ranges": [{"start","end" (1-based, inclusive),"commit"}],
//	                                 "oldest","newest" (the ranges' oldest and newest dates)}. 422 for a file over
//	                                 1 MiB or 20000 lines, binary, or a submodule
//	GET  /ui/diff?net=N&base=B&head=H  `git diff -M B...H`: {"files": [{"filename","previous_filename" (renamed or
//	                                 copied only),"status": "added"|"removed"|"modified"|"renamed"|"copied"|
//	                                 "changed" (mode or type only),"additions","deletions","changes","sha" (head's
//	                                 blob, the old one when removed),"patch" (from the first "@@"; none when binary
//	                                 or empty)}],"truncated"}. At most 3000 files and 5 MiB of patches: past either,
//	                                 later files lose their patch (or are dropped) and truncated is true. 422 when B
//	                                 and H share no history
//	GET  /ui/compare?net=N&base=B&head=H  {"merge_base": oid or null,"ahead_by": commits H has and B not,
//	                                 "behind_by": commits B has and H not}
//	GET  /ui/commits?net=N&base=B&head=H  a pull request's commits, `git rev-list --reverse --topo-order B..H`
//	                                 (oldest first): {"commits": [{"sha","raw": `git cat-file commit` of it, invalid
//	                                 UTF-8 replaced by U+FFFD}],"truncated"}, the first 250 and truncated true past
//	                                 them
//	GET  /ui/readme?net=N&commit=C&path=P  directory P's README, as GitHub picks it (README.md, .markdown, .rst,
//	                                 .txt, README, then the first other README.* by name, all case-insensitive):
//	                                 {"name","path","sha","size","text"}. 404 when there is none, 422 over 1 MiB or
//	                                 binary
//	GET  /ui/blob?net=N&commit=C&path=P  regular file P (not "", a symlink, or a directory): {"path","sha","size",
//	                                 "text"}. 404 when it is not a regular file, 422 over 1 MiB or binary
package main

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/rand"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
)

// The disk the repositories live on. GRAFT_DATA overrides it for the server's tests.
var data = envOr("GRAFT_DATA", "/data")

func envOr(k, d string) string {
	if v := os.Getenv(k); v != "" {
		return v
	}
	return d
}

var (
	netRe = regexp.MustCompile(`^[0-9]{1,19}$`)
	hexRe = regexp.MustCompile(`^[0-9a-f]{40}([0-9a-f]{24})?$`)
	sumRe = regexp.MustCompile(`^[0-9a-f]{64}$`)
	// Per network (decisions/DECISIONS.md, "`lock-split`"): `lock` keeps the repository there. Readers, validates and
	// the additive writers hold it shared; only the deleters (/evict, which never waits, a fresh /init, and a /refs
	// set that renames a ref between file and directory) hold it alone, so /evict never removes a repository under a
	// running request. `writer` makes the additive writers exclude one another, and `refsLock` makes a validate's
	// read of the refs see a whole /refs call or none of it. The order is always writer, lock, refsLock.
	locks, writers, refsLocks sync.Map
)

func lock(net string) *sync.RWMutex {
	m, _ := locks.LoadOrStore(net, &sync.RWMutex{})
	return m.(*sync.RWMutex)
}

func writer(net string) *sync.Mutex {
	m, _ := writers.LoadOrStore(net, &sync.Mutex{})
	return m.(*sync.Mutex)
}

func refsLock(net string) *sync.RWMutex {
	m, _ := refsLocks.LoadOrStore(net, &sync.RWMutex{})
	return m.(*sync.RWMutex)
}

// writeLock takes an additive writer's section, the network's writer lock and then its lock shared, and answers how
// long it waited for both and the release. A writer waits for other writers and the deleters, not for validates and
// readers: B0-34 mt5's catch-ups waited up to 88 s for the lock alone, behind validates in 173 of the monorepo's 200
// waits over 1 s, and behind slow stock clones on the others (`tests/am1/results/b034-mt5.md`).
func writeLock(net string) (int64, func()) {
	w0 := time.Now()
	wl, l := writer(net), lock(net)
	wl.Lock()
	l.RLock()
	return time.Since(w0).Milliseconds(), func() {
		l.RUnlock()
		wl.Unlock()
	}
}

// pauseAt runs at the points where lock-split's safety rests on an order: after each rename of moveIn, between
// /refs' transactions and its HEAD, between adopt's claim and its move, and after a validate's ref snapshot. Tests
// stall or interleave there (`TestValidateSerialEquivalence`).
var pauseAt = func(at, rp string) {}

func repo(net string) string { return filepath.Join(data, net+".git") }

func fail(w http.ResponseWriter, code int, format string, a ...any) {
	http.Error(w, fmt.Sprintf(format, a...), code)
}

func jsonOut(w http.ResponseWriter, v any) {
	w.Header().Set("content-type", "application/json")
	json.NewEncoder(w).Encode(v)
}

// ident is the identity every git command runs with, so git never derives one from the host. On Cloudflare Containers
// a `symbolic-ref HEAD` write took 5 s and 0 ms locally; with ident set and HEAD written only when it changes, PUT
// /refs took 11 ms there. Which of the two removed the wait is not isolated.
var ident = []string{"GIT_COMMITTER_NAME=graftyard-shard", "GIT_COMMITTER_EMAIL=shard@graftyard.invalid",
	"GIT_AUTHOR_NAME=graftyard-shard", "GIT_AUTHOR_EMAIL=shard@graftyard.invalid"}

const derivedEnv = "GRAFT_DERIVED=1"

// derived accounts CPU for work replicated on every shard separately from the network's load.
var derived struct {
	sync.Mutex
	procs map[int]int64 // pid -> µs already counted
	total int64
}

// cpuMeter sums the CPU time (user plus system) of the git processes one request runs: the test merge's charge
// against TEST_MERGE_BUDGET, which wall time overstates while other requests share the container's vCPUs.
type cpuMeter struct{ d time.Duration }

func (m *cpuMeter) add(c *exec.Cmd) {
	if m != nil && c.ProcessState != nil {
		m.d += c.ProcessState.UserTime() + c.ProcessState.SystemTime()
	}
}

func git(dir string, env []string, stdin io.Reader, args ...string) ([]byte, error) {
	return gitWithMeter(nil, dir, env, stdin, args...)
}

func (m *cpuMeter) git(dir string, env []string, stdin io.Reader, args ...string) ([]byte, error) {
	return gitWithMeter(m, dir, env, stdin, args...)
}

func gitWithMeter(m *cpuMeter, dir string, env []string, stdin io.Reader, args ...string) ([]byte, error) {
	return runGit(exec.Command("git", args...), m, dir, env, stdin, args...)
}

// gitLow runs git at the lowest CPU priority (`nice -n 19`, which execs git in the same process, so the derived
// accounting follows it), for derived work that must yield the vCPUs to catch-ups, validates, and reads: the repack
// and its commit-graph (LM-1 round 24c, where a post-rehydrate repack held all 4 vCPU of each shard for minutes).
func gitLow(dir string, env []string, args ...string) ([]byte, error) {
	return runGit(exec.Command("nice", append([]string{"-n", "19", "git"}, args...)...), nil, dir, env, nil, args...)
}

// gitLow on the meter, with stdin: the composed-miss chain's builds (compose.go, handleCompose).
func (m *cpuMeter) gitLow(dir string, env []string, stdin io.Reader, args ...string) ([]byte, error) {
	return runGit(exec.Command("nice", append([]string{"-n", "19", "git"}, args...)...), m, dir, env, stdin, args...)
}

func runGit(cmd *exec.Cmd, m *cpuMeter, dir string, env []string, stdin io.Reader, args ...string) ([]byte, error) {
	cmd.Dir = dir
	cmd.Env = append(append(os.Environ(), ident...), env...)
	cmd.Stdin = stdin
	var out, errb bytes.Buffer
	cmd.Stdout, cmd.Stderr = &out, &errb
	marked := false
	for _, e := range env {
		marked = marked || e == derivedEnv
	}
	if marked {
		if err := cmd.Start(); err != nil {
			return out.Bytes(), fmt.Errorf("git %s: %v: %s", args[0], err, strings.TrimSpace(errb.String()))
		}
		pid := cmd.Process.Pid
		derived.Lock()
		if derived.procs == nil {
			derived.procs = map[int]int64{}
		}
		derived.procs[pid] = 0
		derived.Unlock()
		err := cmd.Wait()
		m.add(cmd)
		derived.Lock()
		var usec int64
		if cmd.ProcessState != nil {
			usec = (cmd.ProcessState.UserTime() + cmd.ProcessState.SystemTime()).Microseconds()
		}
		if delta := usec - derived.procs[pid]; delta > 0 {
			derived.total += delta
		}
		delete(derived.procs, pid)
		derived.Unlock()
		if err != nil {
			return out.Bytes(), fmt.Errorf("git %s: %v: %s", args[0], err, strings.TrimSpace(errb.String()))
		}
	} else {
		err := cmd.Run()
		m.add(cmd)
		if err != nil {
			return out.Bytes(), fmt.Errorf("git %s: %v: %s", args[0], err, strings.TrimSpace(errb.String()))
		}
	}
	return out.Bytes(), nil
}

func ms(d time.Duration) float64 {
	return math.Round(float64(d.Microseconds())/10) / 100
}

func diskID() string {
	p := filepath.Join(data, "disk-id")
	if b, err := os.ReadFile(p); err == nil {
		return strings.TrimSpace(string(b))
	}
	b := make([]byte, 16)
	rand.Read(b)
	id := hex.EncodeToString(b)
	os.MkdirAll(data, 0o755)
	os.WriteFile(p, []byte(id), 0o644)
	return id
}

// netParam returns the network and its repository, or answers 400.
func netParam(w http.ResponseWriter, r *http.Request, mustExist bool) (string, string, bool) {
	net := r.URL.Query().Get("net")
	if !netRe.MatchString(net) {
		fail(w, 400, "bad net")
		return "", "", false
	}
	if _, err := os.Stat(repo(net)); mustExist && err != nil {
		fail(w, 404, "no repository for network %s", net)
		return "", "", false
	}
	touch(repo(net))
	return net, repo(net), true
}

// refnsParam returns the fork whose view a request serves (`refns=<fork id>`), "" for the root's, or answers 400.
// A fork's refs live in the network's repository under git's namespace layout, refs/namespaces/<fork id>/refs/...,
// with its HEAD at refs/namespaces/<fork id>/HEAD. Not `ns`, which /merge uses for issue numbers.
func refnsParam(w http.ResponseWriter, r *http.Request) (string, bool) {
	q := r.URL.Query()
	if q.Has("refns") && !netRe.MatchString(q.Get("refns")) {
		fail(w, 400, "bad refns")
		return "", false
	}
	return q.Get("refns"), true
}

// forksParam returns the forks of the network (`forks=<id>,<id>`), whose namespaces a root request hides, or answers
// 400. A network with no fork sends none, and a root ref under refs/namespaces/ is then the root's like any other.
func forksParam(w http.ResponseWriter, r *http.Request) ([]string, bool) {
	q := r.URL.Query()
	if !q.Has("forks") {
		return nil, true
	}
	ids := strings.Split(q.Get("forks"), ",")
	for _, id := range ids {
		if !netRe.MatchString(id) {
			fail(w, 400, "bad forks")
			return nil, false
		}
	}
	return ids, true
}

// inForks reports whether ref sits in one of the forks' namespaces, refs/namespaces/<fork id>/.
func inForks(ref string, forks []string) bool {
	for _, f := range forks {
		if strings.HasPrefix(ref, "refs/namespaces/"+f+"/") {
			return true
		}
	}
	return false
}

// touch records a request on the repository for the LRU, as the mtime of <repo>/graft-used.
func touch(rp string) { mark(rp, "used") }

// The kinds of request /repos reports the last time of, for the daily `shard stats` line that measures the working
// set (decisions/OPEN-QUESTIONS.md, G1): a client's fetch, a client's push, and a catch-up's write.
const (
	markFetch   = "fetch"
	markPush    = "push"
	markCatchUp = "catchup"
)

// mark records a request of one kind on the repository as the mtime of <repo>/graft-<kind>; nothing for a
// repository not on disk.
func mark(rp, kind string) {
	if _, err := os.Stat(rp); err != nil {
		return
	}
	p := filepath.Join(rp, "graft-"+kind)
	now := time.Now()
	if err := os.Chtimes(p, now, now); err != nil {
		os.WriteFile(p, nil, 0o644)
	}
}

// marked is the time of the repository's last request of one kind in ms, 0 for none.
func marked(rp, kind string) int64 {
	if fi, err := os.Stat(filepath.Join(rp, "graft-"+kind)); err == nil {
		return fi.ModTime().UnixMilli()
	}
	return 0
}

func dirBytes(d string) int64 {
	var n int64
	filepath.WalkDir(d, func(_ string, e os.DirEntry, err error) error {
		if err == nil && !e.IsDir() {
			if fi, err := e.Info(); err == nil {
				n += fi.Size()
			}
		}
		return nil
	})
	return n
}

func diskBytes() int64 {
	if v := os.Getenv("GRAFT_DISK_BYTES"); v != "" {
		var n int64
		if _, err := fmt.Sscan(v, &n); err == nil {
			return n
		}
	}
	var st syscall.Statfs_t
	if err := syscall.Statfs(data, &st); err != nil {
		return 0
	}
	return int64(st.Blocks) * int64(st.Bsize)
}

func handleRepos(w http.ResponseWriter, r *http.Request) {
	dirs, _ := filepath.Glob(filepath.Join(data, "*.git"))
	repos := []map[string]any{}
	for _, d := range dirs {
		net := strings.TrimSuffix(filepath.Base(d), ".git")
		if !netRe.MatchString(net) {
			continue
		}
		used := int64(0)
		if fi, err := os.Stat(filepath.Join(d, "graft-used")); err == nil {
			used = fi.ModTime().UnixMilli()
		} else if fi, err := os.Stat(d); err == nil {
			used = fi.ModTime().UnixMilli()
		}
		repos = append(repos, map[string]any{"network": net, "bytes": dirBytes(d), "used": used,
			"packBytes": dirBytes(filepath.Join(d, "objects", "pack")), "fetched": marked(d, markFetch),
			"pushed": marked(d, markPush), "caughtUp": marked(d, markCatchUp)})
	}
	jsonOut(w, map[string]any{"disk": diskBytes(), "repos": repos})
}

func handleEvict(w http.ResponseWriter, r *http.Request) {
	if lifeboat {
		fail(w, 409, "a lifeboat evicts nothing")
		return
	}
	net := r.URL.Query().Get("net")
	if !netRe.MatchString(net) {
		fail(w, 400, "bad net")
		return
	}
	l := lock(net)
	if !l.TryLock() {
		fail(w, 409, "network %s is in use", net)
		return
	}
	defer l.Unlock()
	// A repack holds no network lock (startRepack), so evict also refuses while one runs.
	if !repacking.TryLock() {
		fail(w, 409, "network %s is in use", net)
		return
	}
	defer repacking.Unlock()
	rp := repo(net)
	// A multi-pack-index write runs in the background too (midxAfterIngest).
	if m := midxOf(rp); !m.mu.TryLock() {
		fail(w, 409, "network %s is in use", net)
		return
	} else {
		defer m.mu.Unlock()
	}
	freed := dirBytes(rp) + dirBytes(composeDir(net))
	os.RemoveAll(composeDir(net))
	folds.Delete(net)
	if err := os.RemoveAll(rp); err != nil {
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"evicted": net, "bytes": freed})
}

// spool writes the body to a temporary file, hashing it on the way, and returns the file, its SHA-256, and its size.
func spool(dir string, body io.Reader) (string, string, int64, error) {
	os.MkdirAll(dir, 0o755)
	f, err := os.CreateTemp(dir, "in-*.pack")
	if err != nil {
		return "", "", 0, err
	}
	defer f.Close()
	h := sha256.New()
	n, err := io.CopyBuffer(io.MultiWriter(f, h), body, make([]byte, 1<<20))
	if err != nil {
		os.Remove(f.Name())
		return "", "", 0, err
	}
	return f.Name(), hex.EncodeToString(h.Sum(nil)), n, nil
}

var packLine = regexp.MustCompile(`(?m)^(?:pack|keep)\t([0-9a-f]+)$`)

// indexPack runs index-pack --strict --fix-thin on the spooled file into objDir/pack and returns the pack name.
func indexPack(dir string, env []string, file string) (string, error) {
	f, err := os.Open(file)
	if err != nil {
		return "", err
	}
	defer f.Close()
	out, err := git(dir, env, f, "index-pack", "--strict", "--fix-thin", "--stdin")
	if err != nil {
		// A failed index-pack leaves its tmp_pack_* in the object directory; a thin pack retried after its bases
		// arrive would otherwise leave one per attempt.
		objDir := filepath.Join(dir, "objects")
		for _, e := range env {
			if v, ok := strings.CutPrefix(e, "GIT_OBJECT_DIRECTORY="); ok {
				objDir = v
			}
		}
		tmps, _ := filepath.Glob(filepath.Join(objDir, "pack", "tmp_*"))
		for _, t := range tmps {
			os.Remove(t)
		}
		return "", err
	}
	m := packLine.FindSubmatch(out)
	if m == nil {
		return "", fmt.Errorf("index-pack printed %q", out)
	}
	return string(m[1]), nil
}

// idxObjects lists the object ids of an .idx with git show-index, which reads both hash formats.
func idxObjects(idx string, env []string) ([]string, error) {
	f, err := os.Open(idx)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	out, err := git(data, env, f, "show-index")
	if err != nil {
		return nil, err
	}
	var objs []string
	for _, l := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		if f := strings.Fields(l); len(f) >= 2 {
			objs = append(objs, f[1])
		}
	}
	return objs, nil
}

// record keeps, per ingested pack (by the SHA-256 of the bytes as sent), the objects it brought, for /promote, and
// its name on disk, for /roll. index-pack --fix-thin appends bases after the sent pack's trailer: sent is the length
// as sent, so entries before sent-20 are its own. Zero or less keeps the whole index, for an aside directory written
// by an older release.
func record(r, sum, packName string, objDir string, sent int64) error {
	entries, err := idxEntries(filepath.Join(objDir, "pack", "pack-"+packName+".idx"), []string{derivedEnv})
	if err != nil {
		return err
	}
	var objs []string
	for _, e := range entries {
		if sent <= 0 || e.offset < sent-20 {
			objs = append(objs, e.oid)
		}
	}
	sort.Strings(objs)
	os.MkdirAll(filepath.Join(r, "graft"), 0o755)
	tmp := filepath.Join(r, "graft", sum+".tmp")
	if err := os.WriteFile(tmp, []byte(strings.Join(objs, "\n")+"\n"), 0o644); err != nil {
		return err
	}
	if err := os.Rename(tmp, filepath.Join(r, "graft", sum+".objs")); err != nil {
		return err
	}
	tmp = filepath.Join(r, "graft", sum+".name.tmp")
	if err := os.WriteFile(tmp, []byte(packName), 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, filepath.Join(r, "graft", sum+".name"))
}

func unresolved(err error) bool {
	s := err.Error()
	return strings.Contains(s, "unresolved delta") || strings.Contains(s, "missing") ||
		strings.Contains(s, "did not receive expected object")
}

// missingBase is whether a validate stopped on an object the disk does not hold, as git 2.56 words it: index-pack
// --fix-thin's "pack has N unresolved deltas", --strict's "did not receive expected object", and the connectivity
// walk's "bad object", "bad tree object", "missing <type> object" and "Could not read". Narrower than unresolved:
// anything else, such as a truncated pack's "early EOF" or an fsck error, stays the pack's refusal.
func missingBase(err error) bool {
	s := err.Error()
	for _, m := range []string{"unresolved delta", "did not receive expected object", "bad object", "bad tree object",
		"missing blob object", "missing tree object", "missing commit object", "Could not read"} {
		if strings.Contains(s, m) {
			return true
		}
	}
	return false
}

// errBehind: the disk's refs are older than an update's detail needs (`behind`).
var errBehind = errors.New("the disk's refs are behind this push")

// behind is whether a disk=1 validate's detail would read refs older than the push: an update's old tip is not the
// disk's ref (zero for none), or a commit its new tip reaches that no disk ref reaches is not in the push's own pack
// (`have`), as when a catch-up ingested a page's packs and has not applied its refs. Either way the shard catches up
// and asks again (`hold`), so the new commits and the merge base never come from refs a commit the push builds on
// has passed.
func behind(rp string, env []string, snap refSnap, us []update, have map[string]bool) (bool, error) {
	for _, u := range us {
		if zero(u.New) {
			continue
		}
		if c := snap.refs[u.Ref]; c != u.Old && !(c == "" && zero(u.Old)) {
			return true, nil
		}
		out, err := git(rp, env, strings.NewReader(u.New+"\n"+snap.not()), "rev-list", "--stdin")
		if err != nil {
			return false, err
		}
		for _, c := range strings.Fields(string(out)) {
			if !have[c] {
				return true, nil
			}
		}
	}
	return false, nil
}

// refSnap is one read of a repository's refs, every ref and HEAD (what `--all` names), taken once per validate. A
// validate runs several git processes that each read refs (connectivity, behind, details), and a /refs call can land
// between them; reading them all from one snapshot taken under refsLock makes the validate's answer the one it would
// give run alone at the snapshot's moment, while objects only grow under it (decisions/DECISIONS.md, "`lock-split`").
type refSnap struct {
	refs map[string]string
	tail string // rev-list's stdin after the tips: "--not" and every ref's oid once
}

// snapshot reads the refs of net's repository under refsLock. With refns (a fork's id) it reads only that fork's
// namespace, refs/namespaces/<refns>/, its HEAD included, and keeps each ref under its name stripped of the prefix,
// so a fork's validate compares the edge's un-namespaced update lines with the fork's own refs and HEAD, as
// GIT_NAMESPACE shows them to its upload-pack.
func snapshot(net, rp, refns string, forks []string, env []string) (refSnap, error) {
	args := []string{"for-each-ref", "--include-root-refs", "--format=%(objectname) %(refname)"}
	prefix := ""
	if refns != "" {
		prefix = "refs/namespaces/" + refns + "/"
		args = []string{"for-each-ref", "--format=%(objectname) %(refname)", prefix}
	}
	rl := refsLock(net)
	rl.RLock()
	out, err := git(rp, env, nil, args...)
	rl.RUnlock()
	if err != nil {
		return refSnap{}, err
	}
	s := refSnap{refs: map[string]string{}}
	var b strings.Builder
	b.WriteString("--not\n")
	seen := map[string]bool{}
	for _, l := range strings.Split(string(out), "\n") {
		f := strings.Fields(l)
		if len(f) == 2 && prefix != "" {
			if !strings.HasPrefix(f[1], prefix) {
				continue
			}
			f[1] = strings.TrimPrefix(f[1], prefix)
		}
		// A root push's tips and commits are its own: a fork's refs neither count as its refs nor cut what it brings.
		if len(f) == 2 && prefix == "" && inForks(f[1], forks) {
			continue
		}
		if len(f) == 2 && (f[1] == "HEAD" || strings.HasPrefix(f[1], "refs/")) {
			s.refs[f[1]] = f[0]
			if !seen[f[0]] {
				seen[f[0]] = true
				b.WriteString(f[0] + "\n")
			}
		}
	}
	s.tail = b.String()
	return s, nil
}

// not is rev-list's stdin tail that excludes everything the snapshot's refs reach, as `--not --all` does for the
// refs as they are when git reads them.
func (s refSnap) not() string { return s.tail }

// cmpErr is err, or other when err is nil.
func cmpErr(err, other error) error {
	if err != nil {
		return err
	}
	return other
}

// heldRe names a request a disk=1 validate kept for its retry after a catch-up (`held=<id>`).
var heldRe = regexp.MustCompile(`^held-[0-9]+$`)

// heldHead is what a kept request needs besides its pack: the tips, the detail's updates, and the pack's SHA-256 and
// size as spooled.
type heldHead struct {
	Tips    []string `json:"tips"`
	Updates []update `json:"updates"`
	Sum     string   `json:"sum"`
	N       int64    `json:"n"`
	Base    string   `json:"base,omitempty"`
}

var heldSeq atomic.Int64

// heldDir is where a kept request lives: under the data disk, not the repository, so a network the disk does not
// hold yet keeps one too.
func heldDir(id string) string { return filepath.Join(data, "held", id) }

// hold keeps a disk=1 validate's request under heldDir, its spooled pack moved in, and answers 409
// {"missingBase": true, "held": "held-<n>"}: the shard catches up and asks again with held=, because the body
// streamed once. A kept request no retry claimed within the hour a commit may take is dropped here.
func hold(w http.ResponseWriter, file string, h heldHead, why error) {
	old, _ := filepath.Glob(heldDir("held-*"))
	for _, d := range old {
		if st, err := os.Stat(d); err == nil && time.Since(st.ModTime()) > time.Hour {
			os.RemoveAll(d)
		}
	}
	id := fmt.Sprintf("held-%d%03d", time.Now().UnixNano(), heldSeq.Add(1)%1000)
	hd := heldDir(id)
	err := os.MkdirAll(hd, 0o755)
	if err == nil && h.N > 0 {
		err = os.Rename(file, filepath.Join(hd, "pack"))
	}
	if err == nil {
		b, _ := json.Marshal(h)
		err = os.WriteFile(filepath.Join(hd, "head.json"), b, 0o644)
	}
	if err != nil {
		os.RemoveAll(hd)
		fail(w, 500, "%v", err)
		return
	}
	w.Header().Set("content-type", "application/json")
	w.WriteHeader(http.StatusConflict)
	json.NewEncoder(w).Encode(map[string]any{"missingBase": true, "held": id, "why": why.Error()})
}

func handleInit(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, false)
	if !ok {
		return
	}
	l := lock(net)
	l.Lock()
	defer l.Unlock()
	if r.URL.Query().Get("fresh") == "1" {
		repacking.Lock() // a repack holds no network lock (startRepack), nor does a midx write (midxAfterIngest)
		m := midxOf(rp)
		m.mu.Lock()
		os.RemoveAll(rp)
		os.RemoveAll(composeDir(net))
		m.mu.Unlock()
		repacking.Unlock()
		folds.Delete(net)
	}
	if _, err := os.Stat(rp); err == nil {
		jsonOut(w, map[string]any{"created": false})
		return
	}
	if _, err := git(data, []string{derivedEnv}, nil, "-c", "init.defaultBranch=main", "init", "-q", "--bare", "--ref-format=reftable", rp); err != nil {
		fail(w, 500, "%v", err)
		return
	}
	// Shards serve wants by tip; GC never runs here, the repository is rebuilt instead.
	git(rp, []string{derivedEnv}, nil, "config", "gc.auto", "0")
	git(rp, []string{derivedEnv}, nil, "config", "uploadpack.allowFilter", "true")
	// As github.com advertises over v0 (research/wire-census.md#43), and partial clones' lazy fetches need them.
	git(rp, []string{derivedEnv}, nil, "config", "uploadpack.allowTipSHA1InWant", "true")
	git(rp, []string{derivedEnv}, nil, "config", "uploadpack.allowReachableSHA1InWant", "true")
	if lifeboat {
		git(rp, []string{derivedEnv}, nil, "config", "core.fsync", "committed")
		git(rp, []string{derivedEnv}, nil, "config", "core.fsyncMethod", "fsync")
	}
	jsonOut(w, map[string]any{"created": true})
}

const agentQueuePerSlot = 8

// netShare: the fraction of the validate slots, and of the stock fetch slots, one network may hold while another
// network wants them too [guess] (design/DESIGN.md, "Failure modes", git caches, noisy-tenant: "Per-network CPU
// caps"). A home shard's container serves many networks, and without it one network took every validate slot and both
// stock slots and starved the rest. A network alone still takes every slot.
const netShare = 0.5

var (
	validateSlots        = min(16, max(4, 2*runtime.NumCPU()))
	agentValidateWait    = 2 * time.Second
	validateAdmission    = newValidateGate(validateSlots)
	errValidateQueueFull = errors.New("validate queue full")
)

// validateWaiter is granted by closing ready. granted and started are protected by validateGate.mu so a waiter whose
// deadline races with a grant can tell whether it owns a slot.
type validateWaiter struct {
	ready   chan struct{}
	net     string
	granted bool
	started time.Time
}

// validateGate admits the index-pack work in two FIFO lanes. A free slot goes to the oldest human waiter whose
// network is under its cap (`capLocked`), else to the oldest agent waiter under its cap; with none, it stays free.
type validateGate struct {
	mu         sync.Mutex
	slots      int
	running    int
	netRunning map[string]int // running validates per network
	queued     map[string]int // waiters per network, both lanes
	humans     []*validateWaiter
	agents     []*validateWaiter
	average    float64
}

func newValidateGate(slots int) *validateGate {
	return &validateGate{slots: slots, netRunning: map[string]int{}, queued: map[string]int{}, average: 0.5}
}

// capLocked is how many validates net may run: max(1, ceil(slots*netShare)) while a waiter of another network is
// queued, every slot otherwise.
func (g *validateGate) capLocked(net string) int {
	if len(g.humans)+len(g.agents) > g.queued[net] {
		return max(1, int(math.Ceil(float64(g.slots)*netShare)))
	}
	return g.slots
}

// eligibleLocked is the index of the oldest waiter in lane whose network is under its cap, or -1.
func (g *validateGate) eligibleLocked(lane []*validateWaiter) int {
	for i, w := range lane {
		if g.netRunning[w.net] < g.capLocked(w.net) {
			return i
		}
	}
	return -1
}

// grantLocked hands free slots to eligible waiters, humans first, until no slot is free or no waiter is eligible. It
// runs after every change to the running counts or the queues, since each can raise or lower a network's cap.
func (g *validateGate) grantLocked() {
	for g.running < g.slots {
		lane := &g.humans
		i := g.eligibleLocked(g.humans)
		if i < 0 {
			lane, i = &g.agents, g.eligibleLocked(g.agents)
		}
		if i < 0 {
			return
		}
		w := (*lane)[i]
		*lane = append((*lane)[:i], (*lane)[i+1:]...)
		g.dequeueLocked(w.net)
		g.running++
		g.netRunning[w.net]++
		w.granted = true
		w.started = time.Now()
		close(w.ready)
	}
}

func (g *validateGate) dequeueLocked(net string) {
	if g.queued[net]--; g.queued[net] == 0 {
		delete(g.queued, net)
	}
}

// acquire returns a release function for a granted slot. Agents use wait as their deadline; humans have no deadline.
// An agent that would queue is refused at once when the queue is past agentQueuePerSlot a slot, or when the agents
// already queued would take longer than wait to drain at the gate's measured run time (`slot-bound`): on B0-33 h1A a
// full pool shard held 1,306 agent validates its whole 2 s and then refused them, and the pushes reached the next site
// with too little of their bound left to commit. A refusal includes a positive Retry-After value. Context
// cancellation is not a queue-full refusal.
func (g *validateGate) acquire(ctx context.Context, net string, agent bool, wait time.Duration) (func(), int, error) {
	g.mu.Lock()
	if g.running < g.slots && g.netRunning[net] < g.capLocked(net) {
		g.running++
		g.netRunning[net]++
		started := time.Now()
		g.mu.Unlock()
		return func() { g.release(net, started) }, 0, nil
	}
	if agent && (len(g.agents) >= agentQueuePerSlot*g.slots || g.drainLocked(len(g.agents)) > wait) {
		retry := g.retryAfterLocked()
		g.mu.Unlock()
		return nil, retry, errValidateQueueFull
	}
	w := &validateWaiter{ready: make(chan struct{}), net: net}
	if agent {
		g.agents = append(g.agents, w)
	} else {
		g.humans = append(g.humans, w)
	}
	g.queued[net]++
	g.mu.Unlock()

	var timer *time.Timer
	var deadline <-chan time.Time
	if agent {
		timer = time.NewTimer(wait)
		deadline = timer.C
	}
	finish := func(err error) (func(), int, error) {
		if timer != nil {
			timer.Stop()
		}
		g.mu.Lock()
		defer g.mu.Unlock()
		if w.granted {
			// The grant won the race with the deadline or cancellation. Use it; the returned release will
			// put it back even if the caller's context has since ended.
			return func() { g.release(net, w.started) }, 0, nil
		}
		lane := &g.humans
		if agent {
			lane = &g.agents
		}
		for i, queued := range *lane {
			if queued == w {
				*lane = append((*lane)[:i], (*lane)[i+1:]...)
				break
			}
		}
		g.dequeueLocked(net)
		// A waiter gone can lift another network's cap. With netShare at 0.5 no slot is free while anyone waits (two
		// capped networks fill every slot), so this grants only with a smaller share.
		g.grantLocked()
		if agent && err == errValidateQueueFull {
			return nil, g.retryAfterLocked(), errValidateQueueFull
		}
		return nil, 0, err
	}

	select {
	case <-w.ready:
		if timer != nil {
			timer.Stop()
		}
		return func() { g.release(net, w.started) }, 0, nil
	case <-ctx.Done():
		return finish(ctx.Err())
	case <-deadline:
		return finish(errValidateQueueFull)
	}
}

func (g *validateGate) release(net string, started time.Time) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.average += 0.1 * (time.Since(started).Seconds() - g.average)
	g.running--
	if g.netRunning[net]--; g.netRunning[net] == 0 {
		delete(g.netRunning, net)
	}
	g.grantLocked()
}

// drainLocked estimates how long the gate takes to grant the agents already queued, ahead of one more: each slot
// frees once per average run, so ahead/slots runs. It counts no human and no running validate's time left, so it is
// low when humans queue too, which only ever admits an agent the deadline then refuses.
func (g *validateGate) drainLocked(ahead int) time.Duration {
	return time.Duration(float64(ahead) / float64(g.slots) * g.average * float64(time.Second))
}

// agentWait is an agent validate's slot wait: the edge's slot_ms (what is left of the push's bound less what the
// validate and its commit need after the slot), never above agentValidateWait; agentValidateWait without one.
func agentWait(slotMs string) time.Duration {
	ms, err := strconv.Atoi(slotMs)
	if err != nil || ms < 0 {
		return agentValidateWait
	}
	return min(agentValidateWait, time.Duration(ms)*time.Millisecond)
}

// retryAfterLocked estimates the wait for one more agent, including the queued agents already ahead of it.
func (g *validateGate) retryAfterLocked() int {
	n := int(math.Ceil(float64(len(g.agents)+1) / float64(g.slots) * g.average))
	return min(60, max(1, n))
}

func handleValidate(w http.ResponseWriter, r *http.Request) {
	query := r.URL.Query()
	// A disk=1 validate on a network this disk does not hold is a missing base too (`hold`).
	net, rp, ok := netParam(w, r, query.Get("disk") != "1")
	if !ok {
		return
	}
	// refns=<fork id>: validated against that fork's refs (`snapshot`); the update lines keep un-namespaced names.
	// forks=: a root push's snapshot leaves those forks' refs out.
	refns, ok := refnsParam(w, r)
	if !ok {
		return
	}
	forks, ok := forksParam(w, r)
	if !ok {
		return
	}
	agent := query.Get("class") == "agent"
	derivedValidate := query.Get("derived") == "1"
	var validateEnv []string
	if derivedValidate {
		validateEnv = []string{derivedEnv}
	} else {
		mark(rp, markPush)
		validating.Add(1) // waiting for admission or running: the queue
		defer validating.Add(-1)
	}
	// disk=1: checked against this disk as it stands, with no catch-up first. A missing base, or refs older than the
	// detail needs, answers 409 missingBase with the request kept (`hold`); held=<id> asks for that request again once
	// the shard caught up, when every failure is the pack's again (design/DESIGN.md, Shape, "Git cache shards").
	disk := query.Get("disk") == "1"
	heldID := query.Get("held")
	if heldID != "" && !heldRe.MatchString(heldID) {
		fail(w, 400, "bad held")
		return
	}
	release, retryAfter, err := validateAdmission.acquire(r.Context(), net, agent, agentWait(query.Get("slot_ms")))
	if err != nil {
		if err == errValidateQueueFull {
			w.Header().Set("Retry-After", strconv.Itoa(retryAfter))
			fail(w, http.StatusTooManyRequests, "validate queue full; retry after %d s", retryAfter)
		}
		return
	}
	defer release()

	var tips []string
	var updates []update
	var file, sum string
	var n int64
	base := query.Get("basehead")
	if base != "" && !headRe.MatchString(base) {
		fail(w, 400, "bad basehead")
		return
	}
	if heldID != "" {
		hd := heldDir(heldID)
		defer os.RemoveAll(hd)
		var h heldHead
		b, err := os.ReadFile(filepath.Join(hd, "head.json"))
		if err == nil {
			err = json.Unmarshal(b, &h)
		}
		if err != nil {
			// Gone with a restart or the hour's sweep: this shard's state, not the pack's (`validate_status`).
			fail(w, 503, "no held request %s", heldID)
			return
		}
		tips, updates, sum, n, file, base = h.Tips, h.Updates, h.Sum, h.N, filepath.Join(hd, "pack"), h.Base
	} else {
		if t := query.Get("tips"); t != "" {
			tips = strings.Split(t, ",")
		}
		// headsum and packsum: the SHA-256 of the body's tips and detail and of its pack, as the edge sent them. A
		// body that does not match came through changed, which is no answer about the pack: 502, so the shard answers
		// 503 and the edge tries again elsewhere. On B0-32 m3fpc1 and m3fr13, 4 pushes' detail regions held pack
		// bytes and were refused "bad update line" (decisions/OPEN-QUESTIONS.md, G35).
		headSum := sha256.New()
		changed := func(what, got, want string, first []byte) bool {
			if want == "" || got == want {
				return false
			}
			fail(w, 502, "validate: body changed in transit: %s sha256 %s, sent %s, began %x", what, got, want, first)
			return true
		}
		if k := query.Get("tipsn"); k != "" {
			var n int64
			if _, err := fmt.Sscan(k, &n); err != nil || n < 0 || n > 64<<20 {
				fail(w, 400, "bad tipsn")
				return
			}
			head := make([]byte, n)
			if _, err := io.ReadFull(r.Body, head); err != nil {
				fail(w, 400, "body shorter than tipsn")
				return
			}
			headSum.Write(head)
			tips = append(tips, strings.Fields(string(head))...)
		}
		// detailn: the next K bytes are "<new> <old> <ref>" lines, the updates /validate reports detail for.
		if k := query.Get("detailn"); k != "" {
			var n int64
			if _, err := fmt.Sscan(k, &n); err != nil || n < 0 || n > 64<<20 {
				fail(w, 400, "bad detailn")
				return
			}
			head := make([]byte, n)
			if _, err := io.ReadFull(r.Body, head); err != nil {
				fail(w, 400, "body shorter than detailn")
				return
			}
			headSum.Write(head)
			if changed("head", hex.EncodeToString(headSum.Sum(nil)), query.Get("headsum"), head[:min(len(head), 16)]) {
				return
			}
			us, err := parseUpdates(string(head))
			if err != nil {
				fail(w, 400, "%v", err)
				return
			}
			updates = us
		}
		if query.Get("detailn") == "" && changed("head", hex.EncodeToString(headSum.Sum(nil)), query.Get("headsum"), nil) {
			return
		}
		for _, t := range tips {
			if !hexRe.MatchString(t) {
				fail(w, 400, "bad tip %q", t)
				return
			}
		}
		// The pack is spooled before the network's lock: a body streamed from the edge can take seconds, and while a
		// validate held the lock shared through it, a waiting writer (a catch-up's /ingest) held every new ls-refs and
		// validate behind it (LM-1 round 6: the home shard's ls-refs walls rose from 2.7 to 12 s within a minute at
		// 0.65 vCPU; `TestValidateBodyHoldsNoLock`).
		var err error
		if file, sum, n, err = spool(filepath.Join(data, "spool"), r.Body); err != nil {
			fail(w, 500, "%v", err)
			return
		}
		defer os.Remove(file)
		if changed("pack", sum, query.Get("packsum"), nil) {
			return
		}
	}
	// A disk=1 failure on an object the disk lacks keeps the request for the shard's retry; any other is the pack's.
	refuse := func(what string, err error) {
		if disk && (err == errBehind || missingBase(err)) {
			hold(w, file, heldHead{tips, updates, sum, n, base}, err)
			return
		}
		fail(w, 422, "%s: %v", what, err)
	}
	// Shared: a validate writes only its own quarantine and reads the repository's objects and refs, so validates of
	// one network run side by side with each other and with the additive writers (ingest, refs), and only the
	// deleters (init, evict), which take the lock alone, wait for them. Its refs come from one snapshot (`refSnap`);
	// objects only grow under it, each pack whole, since moveIn renames the index last. The one shared write,
	// setting the quarantine aside under the pack's SHA-256, takes `aside` (finishValidate).
	l := lock(net)
	w0 := time.Now()
	l.RLock()
	lockWaitMs := time.Since(w0).Milliseconds()
	defer l.RUnlock()
	if _, err := os.Stat(rp); err != nil {
		if disk {
			hold(w, file, heldHead{tips, updates, sum, n, base}, errBehind)
		} else {
			fail(w, 404, "no repository for network %s", net)
		}
		return
	}
	snap, err := snapshot(net, rp, refns, forks, validateEnv)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	pauseAt("validate-snapshot", rp)
	sweepValidated(rp)
	q, err := os.MkdirTemp(filepath.Join(rp, "graft"), "incoming-")
	if err != nil {
		os.MkdirAll(filepath.Join(rp, "graft"), 0o755)
		if q, err = os.MkdirTemp(filepath.Join(rp, "graft"), "incoming-"); err != nil {
			fail(w, 500, "%v", err)
			return
		}
	}
	keep := false
	defer func() {
		if !keep {
			os.RemoveAll(q)
		}
	}()
	if n == 0 && len(updates) > 0 {
		// A REST ref write or a push of deletes by an agent: detail only, read from the repository's own objects.
		w1 := time.Now()
		if disk {
			if b, err := behind(rp, validateEnv, snap, updates, nil); err != nil || b {
				refuse("detail", cmpErr(err, errBehind))
				return
			}
		}
		d, err := details(rp, validateEnv, snap, updates, base)
		if err != nil {
			refuse("detail", err)
			return
		}
		jsonOut(w, map[string]any{"detail": d, "lock_wait_ms": lockWaitMs, "index_ms": 0,
			"walk_ms": time.Since(w1).Milliseconds()})
		return
	}
	if n == 0 {
		fail(w, 400, "empty pack")
		return
	}
	// Connectivity is checked against the repository's own objects only, which hold just the committed packs.
	env := []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + filepath.Join(rp, "objects")}
	env = append(env, validateEnv...)
	os.MkdirAll(filepath.Join(q, "pack"), 0o755)
	i0 := time.Now()
	name, err := indexPack(rp, env, file)
	if err != nil {
		refuse("index-pack", err)
		return
	}
	w1 := time.Now()
	indexMs := w1.Sub(i0).Milliseconds()
	if len(tips) > 0 {
		// Tips on stdin: a push may name 10,000 of them.
		in := strings.Join(tips, "\n") + "\n"
		if _, err := git(rp, env, strings.NewReader(in+snap.not()), "rev-list", "--objects", "--quiet", "--stdin"); err != nil {
			refuse("connectivity", err)
			return
		}
	}
	objs, err := idxObjects(filepath.Join(q, "pack", "pack-"+name+".idx"), validateEnv)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	trailer := ""
	if f, err := os.Open(file); err == nil {
		f.Seek(-20, io.SeekEnd)
		t := make([]byte, 20)
		io.ReadFull(f, t)
		f.Close()
		trailer = hex.EncodeToString(t)
	}
	// Detail reads the quarantine, so it runs before the pack is set aside.
	out := map[string]any{"checksum": sum, "bytes": n, "objects": len(objs), "trailer": trailer,
		"lock_wait_ms": lockWaitMs, "index_ms": indexMs}
	if len(updates) > 0 {
		if disk {
			have := map[string]bool{}
			for _, o := range objs {
				have[o] = true
			}
			if b, err := behind(rp, env, snap, updates, have); err != nil || b {
				refuse("detail", cmpErr(err, errBehind))
				return
			}
		}
		d, err := details(rp, env, snap, updates, base)
		if err != nil {
			refuse("detail", err)
			return
		}
		out["detail"] = d
	}
	// Kept aside under the pack's SHA-256 until /ingest names it. The sent length lets adopt leave the bases
	// --fix-thin appended out of the pack's object list.
	if err := os.WriteFile(filepath.Join(q, "bytes"), []byte(strconv.FormatInt(n, 10)), 0o644); err != nil {
		fail(w, 500, "%v", err)
		return
	}
	out["walk_ms"] = time.Since(w1).Milliseconds()
	if err := finishValidate(net, rp, q, sum); err != nil {
		fail(w, 500, "%v", err)
		return
	}
	keep = true
	jsonOut(w, out)
}

// aside serializes, per network, the one write two validates share: replacing graft/validated-<sum>. Two pushes of
// the same pack bytes validate to the same name, and a rename onto a directory another validate just put there fails.
var aside sync.Map

// finishValidate sets quarantine q aside as graft/validated-<sum>, replacing an earlier one of the same bytes.
func finishValidate(net, rp, q, sum string) error {
	m, _ := aside.LoadOrStore(net, &sync.Mutex{})
	mu := m.(*sync.Mutex)
	mu.Lock()
	defer mu.Unlock()
	dst := filepath.Join(rp, "graft", "validated-"+sum)
	discard(rp, dst)
	return os.Rename(q, dst)
}

// discard removes an aside the way adopt claims one, by renaming it first: os.RemoveAll unlinks a directory's files
// through a handle that follows a rename, so removing the aside in place could delete the files of a pack adopt just
// claimed and is moving in. Only one rename of `validated-<sum>` wins.
func discard(rp, dir string) {
	gone := filepath.Join(rp, "graft", fmt.Sprintf("discard-%d", adoptSeq.Add(1)))
	if os.Rename(dir, gone) == nil {
		os.RemoveAll(gone)
	}
}

// validating counts the validates waiting or running on this container, for /load's queue depth.
var validating atomic.Int64

// cpuSamples holds the container's busy fraction of its vCPUs, one sample a second for the last minute, for /load.
var cpuSamples struct {
	sync.Mutex
	last []float64
}

// cgroupCPU reads the container's cgroup v2 CPU time in µs and its vCPU quota (cpu.max), or the machine's CPUs when
// there is no quota.
func cgroupCPU() (usec int64, cpus float64, ok bool) {
	b, err := os.ReadFile("/sys/fs/cgroup/cpu.stat")
	if err != nil {
		return 0, 0, false
	}
	for _, l := range strings.Split(string(b), "\n") {
		if v, found := strings.CutPrefix(l, "usage_usec "); found {
			fmt.Sscan(v, &usec)
		}
	}
	cpus = float64(runtime.NumCPU())
	if m, err := os.ReadFile("/sys/fs/cgroup/cpu.max"); err == nil {
		var quota, period float64
		if f := strings.Fields(string(m)); len(f) == 2 && f[0] != "max" {
			fmt.Sscan(f[0], &quota)
			fmt.Sscan(f[1], &period)
			if quota > 0 && period > 0 {
				cpus = quota / period
			}
		}
	}
	return usec, cpus, true
}

// procCPU is one process's parent and its CPU in µs: its own (utime, stime) plus its waited-for children's (cutime,
// cstime), from /proc/<pid>/stat. A zombie still answers.
func procCPU(pid int) (ppid int, usec int64, ok bool) {
	b, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", pid))
	if err != nil {
		return 0, 0, false
	}
	end := bytes.LastIndexByte(b, ')')
	if end < 0 {
		return 0, 0, false
	}
	fields := strings.Fields(string(b[end+1:]))
	if len(fields) < 15 {
		return 0, 0, false
	}
	if _, err := fmt.Sscan(fields[1], &ppid); err != nil {
		return 0, 0, false
	}
	for _, field := range fields[11:15] { // utime, stime, cutime, cstime (fields 14-17).
		var ticks int64
		if _, err := fmt.Sscan(field, &ticks); err != nil {
			return 0, 0, false
		}
		usec += ticks * 10_000 // 100 clock ticks a second.
	}
	return ppid, usec, true
}

// sampleDerived adds the CPU of running derived git processes to the running total: each one's own and its reaped
// children's, plus every live descendant's own and reaped children's. A child's CPU reaches its parent's cutime only
// once it is waited for, so counting the parent alone left a running repack's `pack-objects` in /load's busy
// fraction, which read about 0.99 at the end of every rehydrate (tests/am1/results/hot-shards-2.md, A31). A reaped
// child's time moves into its parent's cutime as it leaves the live set, so the sum never counts it twice.
func sampleDerived() int64 {
	derived.Lock()
	defer derived.Unlock()
	if len(derived.procs) == 0 {
		return derived.total
	}
	kids := map[int][]int{}
	cpu := map[int]int64{}
	if ents, err := os.ReadDir("/proc"); err == nil {
		for _, e := range ents {
			var pid int
			if _, err := fmt.Sscan(e.Name(), &pid); err != nil {
				continue
			}
			if ppid, usec, ok := procCPU(pid); ok {
				kids[ppid] = append(kids[ppid], pid)
				cpu[pid] = usec
			}
		}
	}
	for root, counted := range derived.procs {
		own, ok := cpu[root]
		if !ok {
			continue // Exited: gitWithMeter counts the rest from its rusage.
		}
		usec := own
		for todo := append([]int{}, kids[root]...); len(todo) > 0; {
			p := todo[len(todo)-1]
			todo = append(todo[:len(todo)-1], kids[p]...)
			usec += cpu[p]
		}
		if usec > counted {
			derived.total += usec - counted
			derived.procs[root] = usec
		}
	}
	return derived.total
}

// sampleCPU appends one busy fraction a second, keeping the last 60.
func sampleCPU() {
	prev, _, ok := cgroupCPU()
	if !ok {
		return
	}
	derivedPrev := sampleDerived()
	at := time.Now()
	for range time.Tick(time.Second) {
		u, cpus, _ := cgroupCPU()
		derivedNow := sampleDerived()
		now := time.Now()
		busy := float64((u-prev)-(derivedNow-derivedPrev)) / (float64(now.Sub(at).Microseconds()) * cpus)
		if busy < 0 {
			busy = 0
		}
		prev, at, derivedPrev = u, now, derivedNow
		cpuSamples.Lock()
		cpuSamples.last = append(cpuSamples.last, busy)
		if len(cpuSamples.last) > 60 {
			cpuSamples.last = cpuSamples.last[len(cpuSamples.last)-60:]
		}
		cpuSamples.Unlock()
	}
}

// gitProc is one running git process, for /procs: what a shard spends its CPU and memory on.
type gitProc struct {
	Pid  int     `json:"pid"`
	Cmd  string  `json:"cmd"`
	Nice int     `json:"nice"`
	CPUs float64 `json:"cpu_s"` // its own CPU plus its reaped children's, since it started
	RSS  int64   `json:"rss_mb"`
}

// handleProcs lists every running git process with its command line (at most 160 bytes), nice value, CPU seconds and
// resident memory, read from /proc. B0-34's shards ran at 4 vCPU for minutes with no request in flight, and nothing on
// the container said which git process it was (tests/am1/results/lm1-memory.md, round 24c); the shard object's
// /status passes this list on.
func handleProcs(w http.ResponseWriter, r *http.Request) {
	out := []gitProc{}
	ents, _ := os.ReadDir("/proc")
	for _, e := range ents {
		var pid int
		if _, err := fmt.Sscan(e.Name(), &pid); err != nil {
			continue
		}
		cmd, err := os.ReadFile(fmt.Sprintf("/proc/%d/cmdline", pid))
		if err != nil || len(cmd) == 0 {
			continue
		}
		args := strings.Split(strings.TrimRight(string(cmd), "\x00"), "\x00")
		if filepath.Base(args[0]) != "git" && !strings.HasPrefix(filepath.Base(args[0]), "git-") {
			continue
		}
		_, usec, ok := procCPU(pid)
		if !ok {
			continue
		}
		p := gitProc{Pid: pid, Cmd: strings.Join(args, " "), CPUs: float64(usec) / 1e6}
		if len(p.Cmd) > 160 {
			p.Cmd = p.Cmd[:160]
		}
		if st, err := os.ReadFile(fmt.Sprintf("/proc/%d/stat", pid)); err == nil {
			if f := strings.Fields(string(st[bytes.LastIndexByte(st, ')')+1:])); len(f) > 16 {
				fmt.Sscan(f[16], &p.Nice) // field 19
			}
		}
		if st, err := os.ReadFile(fmt.Sprintf("/proc/%d/statm", pid)); err == nil {
			var size, res int64
			fmt.Sscan(string(st), &size, &res)
			p.RSS = res * int64(os.Getpagesize()) >> 20
		}
		out = append(out, p)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].CPUs > out[j].CPUs })
	res := map[string]any{"procs": out, "maint": maintStats()}
	// With net, the network's packs on this disk: how many, how many kept (`.keep`, the promotions a rehydrate loaded
	// through their stored .idx), and their bytes, so a run can check that a cold warm kept every promotion.
	if net := r.URL.Query().Get("net"); netRe.MatchString(net) {
		if _, err := os.Stat(repo(net)); err == nil {
			packs, _ := filepath.Glob(filepath.Join(repo(net), "objects", "pack", "pack-*.pack"))
			var n, kept int
			var bytes, keptBytes int64
			for _, f := range packs {
				st, err := os.Stat(f)
				if err != nil {
					continue
				}
				n++
				bytes += st.Size()
				if _, err := os.Stat(strings.TrimSuffix(f, ".pack") + ".keep"); err == nil {
					kept++
					keptBytes += st.Size()
				}
			}
			res["packs"] = map[string]any{"count": n, "bytes": bytes, "kept": kept, "kept_bytes": keptBytes}
		}
	}
	jsonOut(w, res)
}

// handleLoad answers the container's NetworkLoad (design/DESIGN.md, Shape, `NetworkLoad`): cpu_p99, the 99th
// percentile of the last minute's one-second busy fractions of its vCPUs, and queue_depth, the client validates waiting
// or running now. CPU excludes derived work (ingest, refs, repack, promotion packs, init, and derived validates), because
// fanout steps k from it and that work runs on every shard whatever k is. A pool shard's container serves one network,
// so its load is the network's on this shard; a home shard's serves many, and its load is theirs together.
func handleLoad(w http.ResponseWriter, r *http.Request) {
	cpuSamples.Lock()
	s := append([]float64{}, cpuSamples.last...)
	cpuSamples.Unlock()
	sort.Float64s(s)
	p99 := 0.0
	if len(s) > 0 {
		p99 = s[min(len(s)-1, len(s)*99/100)]
	}
	jsonOut(w, map[string]any{"cpu_p99": min(p99, 1), "queue_depth": validating.Load(), "samples": len(s)})
}

// update is one ref update of a detail request: its new and old tips (all zeros for a create or a delete) and name.
type update struct{ New, Old, Ref string }

// refDetail is what /validate reports of one update for the agent layer (design/DESIGN.md, Shape, ProtectedHits,
// ChangedPaths, Provenance): the raw new commits, newest first (headers whole, bodies cut to their last MESSAGE_MAX
// bytes, at most COMMITS_MAX), every path the new tip changes against its merge base with HEAD or against the old
// tip, whether the update is a fast-forward, and for refs/notes/ai the changed note entries.
type refDetail struct {
	Ref       string      `json:"ref"`
	Commits   []commitObj `json:"commits"`
	More      bool        `json:"more"`
	Paths     []string    `json:"paths"`
	FF        bool        `json:"ff"`
	Notes     []noteEntry `json:"notes,omitempty"`
	MergeBase string      `json:"merge_base,omitempty"`
}

type commitObj struct {
	Oid string `json:"oid"`
	Raw []byte `json:"raw"`
}

type noteEntry struct {
	Path string `json:"path"`
	Blob bool   `json:"blob"`
	Oid  string `json:"oid"`
}

const (
	commitsMax = 1000    // [guess]: new commits read per update
	messageMax = 1 << 20 // MESSAGE_SCAN_MAX: the bytes of a message the trailer parser reads
)

func zero(oid string) bool { return strings.Trim(oid, "0") == "" }

// parseUpdates reads a detail request's head: one "<new> <old> <ref>" line per update.
func parseUpdates(head string) ([]update, error) {
	var us []update
	for _, l := range strings.Split(head, "\n") {
		f := strings.Fields(l)
		if len(f) == 0 {
			continue
		}
		if len(f) != 3 || !hexRe.MatchString(f[0]) || !hexRe.MatchString(f[1]) || !strings.HasPrefix(f[2], "refs/") {
			return nil, fmt.Errorf("bad update line %q", l)
		}
		us = append(us, update{f[0], f[1], f[2]})
	}
	return us, nil
}

// details reads each update's commits and paths. base, when set, is the ref whose tip the merge base is taken with
// instead of the snapshot's HEAD: a workspace fork's frozen HEAD never matters, its base's default branch does
// (fork-mode). A base ref the disk does not hold leaves no merge base, as a missing HEAD does.
func details(rp string, env []string, snap refSnap, us []update, base string) ([]refDetail, error) {
	emptyTree, err := git(rp, env, strings.NewReader(""), "hash-object", "-t", "tree", "--stdin")
	if err != nil {
		return nil, err
	}
	empty := strings.TrimSpace(string(emptyTree))
	var head []byte
	if base != "" {
		head, _ = git(rp, env, nil, "rev-parse", "--verify", "-q", base+"^{commit}")
	} else if h := snap.refs["HEAD"]; h != "" {
		head, _ = git(rp, env, nil, "rev-parse", "--verify", "-q", h+"^{commit}")
	}
	var out []refDetail
	for _, u := range us {
		if zero(u.New) {
			continue
		}
		d := refDetail{Ref: u.Ref, Paths: []string{}, Commits: []commitObj{}}
		// The new commits: reachable from the new tip and from no ref the repository holds.
		list, err := git(rp, env, strings.NewReader(u.New+"\n"+snap.not()), "rev-list", fmt.Sprintf("--max-count=%d", commitsMax+1), "--stdin")
		if err != nil {
			return nil, err
		}
		oids := strings.Fields(string(list))
		if len(oids) > commitsMax {
			oids, d.More = oids[:commitsMax], true
		}
		if len(oids) > 0 {
			raw, err := git(rp, env, strings.NewReader(strings.Join(oids, "\n")+"\n"), "cat-file", "--batch")
			if err != nil {
				return nil, err
			}
			for i, obj := range splitBatch(raw) {
				if i < len(oids) {
					d.Commits = append(d.Commits, commitObj{Oid: oids[i], Raw: obj})
				}
			}
		}
		// The paths: the union of the diffs against the merge base with HEAD and against the old tip.
		bases := []string{}
		if h := strings.TrimSpace(string(head)); h != "" {
			if mb, err := git(rp, env, nil, "merge-base", h, u.New); err == nil {
				d.MergeBase = strings.TrimSpace(string(mb))
				bases = append(bases, d.MergeBase)
			}
		}
		if !zero(u.Old) {
			bases = append(bases, u.Old)
			_, err := git(rp, env, nil, "merge-base", "--is-ancestor", u.Old, u.New)
			d.FF = err == nil
		}
		if len(bases) == 0 {
			bases = append(bases, empty)
		}
		seen := map[string]bool{}
		for _, b := range bases {
			m, err := changes(rp, env, b, u.New, nil)
			if err != nil {
				return nil, err
			}
			for p, entry := range m {
				if !seen[p] {
					seen[p] = true
					d.Paths = append(d.Paths, p)
				}
				if u.Ref == "refs/notes/ai" && b == bases[len(bases)-1] {
					f := strings.Fields(entry)
					if len(f) == 2 && !zero(f[1]) {
						d.Notes = append(d.Notes, noteEntry{Path: p, Blob: strings.HasPrefix(f[0], "100"), Oid: f[1]})
					}
				}
			}
		}
		sort.Strings(d.Paths)
		out = append(out, d)
	}
	return out, nil
}

// splitBatch cuts `git cat-file --batch` output into raw objects, each cut to its header and the last messageMax
// bytes of its message.
func splitBatch(raw []byte) [][]byte {
	var objs [][]byte
	for len(raw) > 0 {
		nl := bytes.IndexByte(raw, '\n')
		if nl < 0 {
			break
		}
		f := strings.Fields(string(raw[:nl]))
		if len(f) != 3 {
			break
		}
		var size int
		fmt.Sscan(f[2], &size)
		start := nl + 1
		if start+size > len(raw) {
			break
		}
		obj := raw[start : start+size]
		if i := bytes.Index(obj, []byte("\n\n")); i >= 0 && len(obj)-(i+2) > messageMax {
			obj = append(append([]byte{}, obj[:i+2]...), obj[len(obj)-messageMax:]...)
		}
		objs = append(objs, obj)
		raw = raw[start+size:]
		if len(raw) > 0 && raw[0] == '\n' {
			raw = raw[1:]
		}
	}
	return objs
}

// sweepValidated deletes validated packs no commit named within the hour a commit may take (PACK_COMMIT_WINDOW).
func sweepValidated(rp string) {
	dirs, _ := filepath.Glob(filepath.Join(rp, "graft", "validated-*"))
	inc, _ := filepath.Glob(filepath.Join(rp, "graft", "incoming-*"))
	for _, d := range dirs {
		if st, err := os.Stat(d); err == nil && time.Since(st.ModTime()) > time.Hour {
			discard(rp, d)
		}
	}
	// A claim or a discard a restart cut off.
	left, _ := filepath.Glob(filepath.Join(rp, "graft", "adopting-*"))
	gone, _ := filepath.Glob(filepath.Join(rp, "graft", "discard-*"))
	for _, d := range append(append(inc, left...), gone...) {
		if st, err := os.Stat(d); err == nil && time.Since(st.ModTime()) > time.Hour {
			os.RemoveAll(d)
		}
	}
}

// adopt moves a pack /validate kept aside under sum into the repository: pack, then rev, then index, as receive-pack
// migrates a quarantine. It also answers the sent length validate saved, or zero for an older aside without it, and
// false when there is no pack. It first claims the aside by renaming it to a name of its own: validates run beside it
// (`lock-split`), and one may sweep an hour-old aside (sweepValidated) or replace it with the same bytes
// (finishValidate) while adopt moves its files. Either the validate got there first and adopt finds no aside, so the
// caller indexes the pack instead, or adopt owns the files it moves.
func adopt(rp, sum string) (name string, sent int64, ok bool, err error) {
	src := filepath.Join(rp, "graft", "validated-"+sum)
	claimed := filepath.Join(rp, "graft", fmt.Sprintf("adopting-%s-%d", sum, adoptSeq.Add(1)))
	now := time.Now()
	os.Chtimes(src, now, now) // the sweep's hour for the claim starts now
	if err := os.Rename(src, claimed); err != nil {
		return "", 0, false, nil
	}
	src = claimed
	defer os.RemoveAll(src)
	pauseAt("adopt-claimed", rp)
	idx, _ := filepath.Glob(filepath.Join(src, "pack", "pack-*.idx"))
	if len(idx) != 1 {
		return "", 0, false, nil
	}
	name = strings.TrimSuffix(strings.TrimPrefix(filepath.Base(idx[0]), "pack-"), ".idx")
	if _, err := os.Stat(filepath.Join(src, "pack", "pack-"+name+".pack")); err != nil {
		return "", 0, false, nil
	}
	if b, err := os.ReadFile(filepath.Join(src, "bytes")); err == nil {
		sent, _ = strconv.ParseInt(strings.TrimSpace(string(b)), 10, 64)
	}
	if err := moveIn(src, rp, name); err != nil {
		return "", sent, true, err
	}
	return name, sent, true, nil
}

var adoptSeq atomic.Int64

// moveIn moves pack name from quarantine q into the repository: pack, then rev, then index, as receive-pack migrates
// a quarantine. A validate or reader runs beside it (the caller holds the writer's section, `writeLock`, not the lock
// alone), and each rename is atomic: git adds a pack from its index only once the pack file is there, and computes a
// missing reverse index, so it sees no pack or the whole pack in any order (decisions/DECISIONS.md, "`lock-split`").
func moveIn(q, rp, name string) error {
	for _, ext := range []string{".pack", ".rev", ".idx"} {
		from := filepath.Join(q, "pack", "pack-"+name+ext)
		if _, err := os.Stat(from); err == nil {
			if err := os.Rename(from, filepath.Join(rp, "objects", "pack", "pack-"+name+ext)); err != nil {
				return err
			}
			pauseAt("movein"+ext, rp)
		}
	}
	return nil
}

func handleIngest(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	mark(rp, markCatchUp)
	want := r.URL.Query().Get("sha256")
	if !sumRe.MatchString(want) {
		fail(w, 400, "bad sha256")
		return
	}
	spooled := r.URL.Query().Get("spooled") == "1"
	rescue := r.URL.Query().Get("rescue") == "1"
	if _, err := os.Stat(filepath.Join(rp, "graft", want+".objs")); err == nil {
		io.Copy(io.Discard, r.Body)
		if spooled {
			removeStored(net, want)
		}
		jsonOut(w, map[string]any{"ingested": false})
		return
	}
	adoptWaitMs, unlock := writeLock(net)
	if name, sent, ok, err := adopt(rp, want); ok {
		if err == nil {
			err = record(rp, want, name, filepath.Join(rp, "objects"), sent)
		}
		unlock()
		io.Copy(io.Discard, r.Body)
		if spooled {
			removeStored(net, want)
		}
		if err != nil {
			fail(w, 500, "%v", err)
			return
		}
		jsonOut(w, map[string]any{"ingested": true, "adopted": true, "lock_wait_ms": adoptWaitMs})
		return
	}
	unlock()
	if spooled {
		ingestSpooled(w, net, rp, want, adoptWaitMs, rescue)
		return
	}
	// The spool's time is the body's read, from a bucket when a catch-up streams a stored pack here; index_ms is
	// index-pack's: the shard reports both per catch-up, to tell a slow fetch from a slow unpack or index.
	t0 := time.Now()
	file, sum, n, err := spool(filepath.Join(data, "spool"), r.Body)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.Remove(file)
	spoolMs := time.Since(t0).Milliseconds()
	if sum != want {
		fail(w, 422, "checksum %s, want %s", sum, want)
		return
	}
	indexMs, lockMs, midxMs, waitMs, exclWaitMs, code, err := indexIngest(net, rp, file, sum, rescue)
	if err != nil {
		fail(w, code, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"ingested": true, "bytes": n, "spool_ms": spoolMs, "index_ms": indexMs, "lock_ms": lockMs,
		"midx_ms": midxMs, "lock_wait_ms": adoptWaitMs + waitMs, "lock_excl_wait_ms": adoptWaitMs + exclWaitMs})
}

// indexIngest is /ingest's tail: index-pack --strict --fix-thin of file into a quarantine with the repository's objects
// as its alternate, under the network's lock shared, as /validate indexes; then, in the writer's section
// (`writeLock`), the pack moved in, its objects recorded under sum, and counted toward the multi-pack-index. Readers and
// validates of the network run through both: with all of it under the lock alone, B0-34 m41's catch-ups held the lock
// 5.5 to 13.5 s for packs of 0.1 to 2.3 MB, and every ls-refs, upload-pack and validate queued behind them
// (`TestIngestIndexesOutsideTheLock`). It answers index-pack's time (to the end of the section, as /ingest always
// reported it), how long it held the writer's section, the background multi-pack-index writes that ended since the
// last answer (`midxMs`), how long it waited for the lock shared and for the section, summed, and for the section
// alone, or the status to
// answer and the error: 409 when a thin pack's bases or a named object are not here yet, 422 for another index-pack
// failure. A failed index leaves no quarantine.
func indexIngest(net, rp, file, sum string, rescue bool) (indexMs, lockMs, midx, waitMs, exclWaitMs int64, code int, err error) {
	t0 := time.Now()
	st, err := os.Stat(file)
	if err != nil {
		return 0, 0, 0, 0, 0, 500, err
	}
	l := lock(net)
	w0 := time.Now()
	l.RLock()
	sharedWaitMs := time.Since(w0).Milliseconds()
	var q, name string
	var linked []string
	sent := st.Size()
	if rescue {
		q, name, linked, err = indexRescued(net, rp, file)
		// The whole index and the linked objects' pack are recorded: what the rescue completed was not on this disk.
		sent = 0
	} else {
		q, name, err = indexQuarantined(rp, file)
	}
	l.RUnlock()
	if err != nil {
		if unresolved(err) && rescue {
			return 0, 0, 0, 0, 0, 424, err
		}
		if unresolved(err) {
			return 0, 0, 0, 0, 0, 409, err
		}
		return 0, 0, 0, 0, 0, 422, err
	}
	defer os.RemoveAll(q)
	exclWaitMs, unlock := writeLock(net)
	t1 := time.Now()
	defer func() {
		lockMs = time.Since(t1).Milliseconds()
		unlock()
	}()
	if rescue {
		others, _ := filepath.Glob(filepath.Join(q, "pack", "pack-*.idx"))
		for _, o := range others {
			if n := strings.TrimSuffix(strings.TrimPrefix(filepath.Base(o), "pack-"), ".idx"); n != name {
				if err := moveIn(q, rp, n); err != nil {
					return 0, 0, 0, 0, 0, 500, err
				}
			}
		}
	}
	if err := moveIn(q, rp, name); err != nil {
		return 0, 0, 0, 0, 0, 500, err
	}
	if err := record(rp, sum, name, filepath.Join(rp, "objects"), sent); err != nil {
		return 0, 0, 0, 0, 0, 500, err
	}
	if len(linked) > 0 {
		b, _ := os.ReadFile(filepath.Join(rp, "graft", sum+".objs"))
		objs := append(strings.Fields(string(b)), linked...)
		sort.Strings(objs)
		if err := writeObjs(rp, sum, objs); err != nil {
			return 0, 0, 0, 0, 0, 500, err
		}
	}
	midxAfterIngest(net, rp)
	return time.Since(t0).Milliseconds(), 0, midxMs(rp), sharedWaitMs + exclWaitMs, exclWaitMs, 0, nil
}

// indexQuarantined indexes file into a new quarantine under the repository's graft directory (`incoming-*`, which
// sweepValidated clears after an hour), with the repository's objects as its alternate, and answers the quarantine and
// the pack's name. The caller holds the network's lock, shared is enough: it writes only the quarantine.
func indexQuarantined(rp, file string) (string, string, error) {
	return indexWith(rp, file, filepath.Join(rp, "objects"))
}

// indexWith is indexQuarantined with alternates as the quarantine's GIT_ALTERNATE_OBJECT_DIRECTORIES.
func indexWith(rp, file, alternates string) (string, string, error) {
	os.MkdirAll(filepath.Join(rp, "graft"), 0o755)
	q, err := os.MkdirTemp(filepath.Join(rp, "graft"), "incoming-")
	if err != nil {
		return "", "", err
	}
	os.MkdirAll(filepath.Join(q, "pack"), 0o755)
	env := []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + alternates, derivedEnv}
	name, err := indexPack(rp, env, file)
	if err != nil {
		os.RemoveAll(q)
		return "", "", err
	}
	return q, name, nil
}

// rescuePath is where /spool &rescue=1 stages stored pack sum of network net for an ingest's rescue (`indexRescued`).
func rescuePath(net, sum string) string {
	return filepath.Join(data, "spool", "rescue-"+net+"-"+sum+".pack")
}

// indexRescued is indexQuarantined for an ingest the shard sends again with &rescue=1, after it answered 409 and the
// shard staged the packs a network GC run may have taken the base from (decisions/DECISIONS.md, "`network-gc`"): the
// packs /spool &rescue=1 staged are indexed into a side directory outside the repository, named only in this call's
// GIT_ALTERNATE_OBJECT_DIRECTORIES and deleted before it returns, so no validate, read or later ingest ever sees it.
// index-pack --fix-thin completes the pack's deltas from it; the objects the pack's own objects reach that are on
// neither the disk nor in the pack (a commit's parent, a tree's unchanged blob: links, not deltas) go into a second
// pack in the same quarantine, built from the side directory and checked by the same index-pack --strict. A base in
// neither still fails as unresolved, which the caller answers 424, and the shard pages.
func indexRescued(net, rp, file string) (q, name string, linked []string, err error) {
	staged, _ := filepath.Glob(rescuePath(net, "*"))
	side, err := os.MkdirTemp(filepath.Join(data, "spool"), "side-")
	if err != nil {
		return "", "", nil, err
	}
	defer os.RemoveAll(side)
	os.MkdirAll(filepath.Join(side, "pack"), 0o755)
	own := filepath.Join(rp, "objects")
	for _, f := range staged {
		// A stored pack is complete or thin against the disk; one that indexes neither way adds nothing.
		indexPack(rp, []string{"GIT_OBJECT_DIRECTORY=" + side, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + own, derivedEnv}, f)
	}
	q, name, err = indexWith(rp, file, own+":"+side)
	if err != nil {
		return "", "", nil, err
	}
	pauseAt("rescue-side", rp)
	fail := func(err error) (string, string, []string, error) {
		os.RemoveAll(q)
		return "", "", nil, err
	}
	objs, err := idxObjects(filepath.Join(q, "pack", "pack-"+name+".idx"), []string{derivedEnv})
	if err != nil {
		return fail(err)
	}
	withSide := []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + own + ":" + side, derivedEnv}
	reach, err := git(rp, withSide, strings.NewReader(strings.Join(objs, "\n")+"\n"), "rev-list", "--objects",
		"--missing=print", "--stdin", "--not", "--all")
	if err != nil {
		return fail(err)
	}
	var ids []string
	for _, l := range strings.Split(strings.TrimSpace(string(reach)), "\n") {
		f := strings.Fields(l)
		switch {
		case len(f) == 0:
		case strings.HasPrefix(f[0], "?"):
			// Reached and in neither the disk nor the side directory: the defect the shard pages for.
			return fail(fmt.Errorf("object %s missing after the rescue", f[0][1:]))
		default:
			ids = append(ids, f[0])
		}
	}
	noSide := []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + own, derivedEnv}
	have, err := git(rp, noSide, strings.NewReader(strings.Join(ids, "\n")+"\n"), "cat-file", "--batch-check=%(objectname)")
	if err != nil {
		return fail(err)
	}
	var missing []string
	for _, l := range strings.Split(strings.TrimSpace(string(have)), "\n") {
		if oid, ok := strings.CutSuffix(l, " missing"); ok {
			missing = append(missing, oid)
		}
	}
	if len(missing) == 0 {
		return q, name, nil, nil
	}
	links, err := git(rp, withSide, strings.NewReader(strings.Join(missing, "\n")+"\n"), "pack-objects", "--stdout", "-q")
	if err != nil {
		return fail(err)
	}
	lf := filepath.Join(side, "links.pack")
	if err := os.WriteFile(lf, links, 0o644); err != nil {
		return fail(err)
	}
	if _, err := indexPack(rp, []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + own, derivedEnv}, lf); err != nil {
		return fail(err)
	}
	return q, name, missing, nil
}

// handleRescueDrop deletes the packs /spool &rescue=1 staged for network N, once the shard's rescue of a catch-up's
// packs ended; sweepStored deletes any a cut-off catch-up left within the hour.
func handleRescueDrop(w http.ResponseWriter, r *http.Request) {
	net, _, ok := netParam(w, r, false)
	if !ok {
		return
	}
	staged, _ := filepath.Glob(rescuePath(net, "*"))
	for _, f := range staged {
		os.Remove(f)
	}
	jsonOut(w, map[string]any{"dropped": len(staged)})
}

// storedPath is where /spool and /spool-idx stage stored pack sum of network net (ext ".pack" or ".idx") for
// /ingest &spooled=1.
func storedPath(net, sum, ext string) string {
	return filepath.Join(data, "spool", "stored-"+net+"-"+sum+ext)
}

func removeStored(net, sum string) {
	os.Remove(storedPath(net, sum, ".pack"))
	os.Remove(storedPath(net, sum, ".idx"))
}

// sweepStored deletes staged stored packs and indexes older than an hour: a catch-up cut off between its spools and
// their ingests leaves them.
func sweepStored() {
	old, _ := filepath.Glob(filepath.Join(data, "spool", "stored-*"))
	rescued, _ := filepath.Glob(filepath.Join(data, "spool", "rescue-*"))
	for _, f := range append(old, rescued...) {
		if st, err := os.Stat(f); err == nil && time.Since(st.ModTime()) > time.Hour {
			os.Remove(f)
		}
	}
}

// handleSpool stages a stored pack for /ingest &spooled=1. It holds no lock, so a catch-up fetches its next packs
// from the bucket while the network ingests the earlier ones in log order.
func handleSpool(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	want := r.URL.Query().Get("sha256")
	if !sumRe.MatchString(want) {
		fail(w, 400, "bad sha256")
		return
	}
	sweepStored()
	if _, err := os.Stat(filepath.Join(rp, "graft", want+".objs")); err == nil {
		io.Copy(io.Discard, r.Body)
		jsonOut(w, map[string]any{"have": true})
		return
	}
	t0 := time.Now()
	file, sum, n, err := spool(filepath.Join(data, "spool"), r.Body)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	if sum != want {
		os.Remove(file)
		// The shard tries the next site's bucket on a body starting "checksum".
		fail(w, 422, "checksum %s, want %s", sum, want)
		return
	}
	to := storedPath(net, want, ".pack")
	if r.URL.Query().Get("rescue") == "1" {
		to = rescuePath(net, want)
	}
	if err := os.Rename(file, to); err != nil {
		os.Remove(file)
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"bytes": n, "spool_ms": time.Since(t0).Milliseconds()})
}

// maxIdxBytes caps /spool-idx's body. An index is 28 bytes an object plus about 1 KiB, a few percent of its pack.
const maxIdxBytes = 64 << 20

// handleSpoolIdx stages the stored .idx of a pack beside it for /ingest &spooled=1, which checks it before use.
func handleSpoolIdx(w http.ResponseWriter, r *http.Request) {
	net, _, ok := netParam(w, r, true)
	if !ok {
		return
	}
	want := r.URL.Query().Get("sha256")
	if !sumRe.MatchString(want) {
		fail(w, 400, "bad sha256")
		return
	}
	b, err := io.ReadAll(io.LimitReader(r.Body, maxIdxBytes+1))
	if err != nil {
		fail(w, 400, "%v", err)
		return
	}
	if len(b) > maxIdxBytes {
		fail(w, 413, "idx over %d bytes", maxIdxBytes)
		return
	}
	dir := filepath.Join(data, "spool")
	os.MkdirAll(dir, 0o755)
	f, err := os.CreateTemp(dir, "in-*.idx")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	_, err = f.Write(b)
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	if err == nil {
		err = os.Rename(f.Name(), storedPath(net, want, ".idx"))
	}
	if err != nil {
		os.Remove(f.Name())
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"bytes": len(b)})
}

// checkIdx says why idx is not the pack index v2 of the pack whose first 12 bytes are packHead and last 20 bytes are
// packTrailer, or "" when it is: its own SHA-1 trailer holds, the pack checksum it carries is the pack's trailer, its
// object count is the pack header's, and its size fits that count. A promoted pack is not thin, so the index the
// promotion's own index-pack wrote describes these exact bytes; a stored one that passes is loaded without index-pack.
func checkIdx(idx, packHead, packTrailer []byte) string {
	const fixed = 8 + 256*4 + 40
	if len(idx) < fixed {
		return fmt.Sprintf("idx is %d bytes, shorter than the %d of an empty index", len(idx), fixed)
	}
	if string(idx[:4]) != "\377tOc" {
		return fmt.Sprintf("idx magic %x is not a version 2 index's", idx[:4])
	}
	if v := binary.BigEndian.Uint32(idx[4:8]); v != 2 {
		return fmt.Sprintf("idx version %d, want 2", v)
	}
	body, sum := idx[:len(idx)-20], idx[len(idx)-20:]
	if h := sha1.Sum(body); !bytes.Equal(h[:], sum) {
		return "idx checksum does not match its contents"
	}
	if len(packTrailer) != 20 {
		return fmt.Sprintf("pack trailer is %d bytes", len(packTrailer))
	}
	if !bytes.Equal(idx[len(idx)-40:len(idx)-20], packTrailer) {
		return fmt.Sprintf("idx is for pack %x, this pack is %x", idx[len(idx)-40:len(idx)-20], packTrailer)
	}
	if len(packHead) < 12 || string(packHead[:4]) != "PACK" {
		return "not a pack"
	}
	if v := binary.BigEndian.Uint32(packHead[4:8]); v != 2 && v != 3 {
		return fmt.Sprintf("pack version %d", v)
	}
	n := int64(binary.BigEndian.Uint32(idx[8+255*4:]))
	if packN := int64(binary.BigEndian.Uint32(packHead[8:12])); n != packN {
		return fmt.Sprintf("idx holds %d objects, the pack %d", n, packN)
	}
	if want := fixed + n*28; int64(len(idx)) < want || (int64(len(idx))-want)%8 != 0 {
		return fmt.Sprintf("idx is %d bytes, which %d objects do not fit", len(idx), n)
	}
	return ""
}

// stagedIdx checks the staged idx of a spooled pack against the pack and answers the pack's name (its trailer in
// hex) and "used", or "none" when no idx is staged, or "rejected" and why.
func stagedIdx(packFile, idxFile string) (name, state, why string) {
	idx, err := os.ReadFile(idxFile)
	if err != nil {
		return "", "none", ""
	}
	f, err := os.Open(packFile)
	if err != nil {
		return "", "rejected", err.Error()
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return "", "rejected", err.Error()
	}
	if st.Size() < 32 {
		return "", "rejected", fmt.Sprintf("pack is %d bytes", st.Size())
	}
	head, trailer := make([]byte, 12), make([]byte, 20)
	if _, err := f.ReadAt(head, 0); err != nil {
		return "", "rejected", err.Error()
	}
	if _, err := f.ReadAt(trailer, st.Size()-20); err != nil {
		return "", "rejected", err.Error()
	}
	if why := checkIdx(idx, head, trailer); why != "" {
		return "", "rejected", why
	}
	return hex.EncodeToString(trailer), "used", ""
}

// ingestSpooled is /ingest &spooled=1 once the pack is neither ingested nor kept aside by /validate: the pack /spool
// staged goes in with its staged idx when that passes checkIdx, holding the writer's section only for two renames and
// the record, and through index-pack otherwise. adoptWaitMs is /ingest's wait for the section before it looked for a
// pack to adopt, counted into both lock waits the answer reports.
func ingestSpooled(w http.ResponseWriter, net, rp, sum string, adoptWaitMs int64, rescue bool) {
	file, idxFile := storedPath(net, sum, ".pack"), storedPath(net, sum, ".idx")
	st, err := os.Stat(file)
	if err != nil {
		fail(w, 404, "not spooled")
		return
	}
	n := st.Size()
	name, state, why := stagedIdx(file, idxFile)
	if state != "used" || rescue {
		indexMs, lockMs, midxMs, waitMs, exclWaitMs, code, err := indexIngest(net, rp, file, sum, rescue)
		if code == 409 || code == 424 {
			// Kept, so the call sent again once the bases are here needs no second spool.
			fail(w, code, "%v", err)
			return
		}
		removeStored(net, sum)
		if err != nil {
			fail(w, code, "%v", err)
			return
		}
		out := map[string]any{"ingested": true, "bytes": n, "spool_ms": 0, "index_ms": indexMs, "idx": state,
			"lock_ms": lockMs, "midx_ms": midxMs, "lock_wait_ms": adoptWaitMs + waitMs,
			"lock_excl_wait_ms": adoptWaitMs + exclWaitMs}
		if why != "" {
			out["idxError"] = why
		}
		jsonOut(w, out)
		return
	}
	defer removeStored(net, sum)
	wait, unlock := writeLock(net)
	t0 := time.Now()
	waitMs := adoptWaitMs + wait
	err = func() error {
		dst := filepath.Join(rp, "objects", "pack", "pack-"+name)
		// Only a promotion stores an `.idx`, and its pack is complete and already delta-searched, so it is kept: the
		// geometric repack then rolls only the pushed tail (`unkeptPacks`), where rolling 8.6 GB of promotions held
		// every shard of B0-34 at 4 vCPU for minutes (tests/am1/results/lm1-memory.md, rounds 24c and 25). The
		// `.keep` goes first: the repack takes no network lock (startRepack), so one that lists the packs between the
		// index's rename and a later `.keep` rolls the promotion into a new pack and deletes it under the name record
		// writes (`TestSpooledPromotionIsKeptBeforeItIsVisible`).
		if err := os.WriteFile(dst+".keep", nil, 0o644); err != nil {
			return err
		}
		if _, err := os.Stat(dst + ".pack"); err != nil {
			// The pack before its index, as index-pack and a quarantine's migration order them: git finds a pack by
			// its index.
			if err := os.Rename(file, dst+".pack"); err != nil {
				os.Remove(dst + ".keep")
				return err
			}
			if err := os.Rename(idxFile, dst+".idx"); err != nil {
				os.Remove(dst + ".pack")
				os.Remove(dst + ".keep")
				return err
			}
			packVisible(rp)
		}
		if err := record(rp, sum, name, filepath.Join(rp, "objects"), n); err != nil {
			return err
		}
		midxAfterIngest(net, rp)
		return nil
	}()
	lockMs := time.Since(t0).Milliseconds()
	unlock()
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"ingested": true, "bytes": n, "idx": "used", "index_ms": 0, "lock_ms": lockMs,
		"midx_ms": midxMs(rp), "lock_wait_ms": waitMs, "lock_excl_wait_ms": waitMs})
}

// packVisible runs once a spooled promotion's index is renamed in, the moment git and a lock-free repack can see the
// pack; tests run a repack there.
var packVisible = func(rp string) {}

// handleIdx answers the .idx of the pack /validate kept aside under sha256, for the archive's promotion to store
// beside the promoted pack.
func handleIdx(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	want := r.URL.Query().Get("sha256")
	if !sumRe.MatchString(want) {
		fail(w, 400, "bad sha256")
		return
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	idx, _ := filepath.Glob(filepath.Join(rp, "graft", "validated-"+want, "pack", "pack-*.idx"))
	if len(idx) != 1 {
		fail(w, 404, "no validated pack %s", want)
		return
	}
	b, err := os.ReadFile(idx[0])
	if err != nil {
		fail(w, 404, "%v", err)
		return
	}
	w.Header().Set("content-type", "application/octet-stream")
	w.Write(b)
}

// handleConnected is a rehydrate's backstop after it loaded stored packs by their stored indexes, with no index-pack
// checking that each object's links are here: every ref's history (and with objects=1 every object it reaches)
// must be in the repository. With repack=1 it starts the repack the rehydrate's last /refs page left to it
// (`repack=0`) once its walk ends, passed or failed: started before the walk, the walk waited for the whole repack,
// 20 minutes and more of a 2.6 GB network, and the shard answered `warming` all that time (tests/am1/results/
// lm1-memory.md, round 21).
func handleConnected(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	out, err := connectedWalk(net, rp, r.URL.Query().Get("objects"))
	if r.URL.Query().Get("repack") == "1" {
		started := startRepack(net, rp)
		if out != nil {
			out["repack"] = started
		}
	}
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, out)
}

// connectedWalk is /connected's walk under the network's shared lock and the repack lock; an error is a ref listing
// that failed, not a missing object.
func connectedWalk(net, rp, objects string) (map[string]any, error) {
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	// A repack holds no network lock and deletes the packs it rolled up as it ends, so this waits for it, as /fsck
	// does, rather than answer false for a pack that moved.
	w0 := time.Now()
	repacking.Lock()
	defer repacking.Unlock()
	t0 := time.Now()
	refs, err := listRefs(rp, []string{derivedEnv})
	if err != nil {
		return nil, err
	}
	// objects=1 walks every object of every ref's history: about 4 s for git/git's 424,499 objects here, so minutes
	// for a network the size of linux. objects=tips walks every commit, then the whole tree at each ref's tip only.
	var argsets [][]string
	switch objects {
	case "1":
		argsets = [][]string{{"rev-list", "--quiet", "--all", "--objects"}}
	case "tips":
		argsets = [][]string{{"rev-list", "--quiet", "--all"}, {"rev-list", "--quiet", "--objects", "--no-walk", "--all"}}
	default:
		argsets = [][]string{{"rev-list", "--quiet", "--all"}}
	}
	for _, args := range argsets {
		if _, err = git(rp, []string{derivedEnv}, nil, args...); err != nil {
			break
		}
	}
	// repack_wait_ms: the wait for a running repack before the walk, which a rehydrate's backstop pays in full
	// (tests/am1/results/b034-mt24.md, "The home's rehydrate").
	out := map[string]any{"connected": err == nil, "refs": len(refs), "ms": time.Since(t0).Milliseconds(),
		"repack_wait_ms": t0.Sub(w0).Milliseconds()}
	if err != nil {
		out["error"] = err.Error()
	}
	return out, nil
}

// handleIngestBatch is /ingest for many packs in one call: a catch-up's or rehydrate's run of inline packs from one
// log page. Hosted, a rehydrate's tail cost 66 to 72 ms a pack, about 10 ms of it index-pack and most of the rest one
// object-to-container round trip per pack (tests/am1/results/hot-shards-2.md). The body is, per pack, a line
// "<sha256> <bytes>\n" and then the pack's bytes. The answer is {"results": [...]}, one per pack in order: "done"
// (ingested now or before) or "later" (/ingest's 409: a base or a named object is not here yet; the caller sends it
// again after the rest). A checksum mismatch, or a pack that fails on its own for another reason, answers 422 for the
// call; the packs before it stay ingested.
//
// The packs not already here go into one pack, ingested with one index-pack (ingestRun), and each pack's objects are
// recorded under its own SHA-256 for /promote, found by their offsets.
func handleIngestBatch(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	mark(rp, markCatchUp)
	os.MkdirAll(filepath.Join(data, "spool"), 0o755)
	dir, err := os.MkdirTemp(filepath.Join(data, "spool"), "batch-")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.RemoveAll(dir)
	var packs []batchPack
	br := bufio.NewReaderSize(r.Body, 1<<16)
	for i := 0; ; i++ {
		head, err := br.ReadString('\n')
		if err == io.EOF && head == "" {
			break
		}
		var p batchPack
		var size int64
		if _, err := fmt.Sscanf(head, "%64s %d\n", &p.sum, &size); err != nil || !sumRe.MatchString(p.sum) || size < 32 {
			fail(w, 400, "pack %d: bad header %q", i, head)
			return
		}
		file, sum, n, err := spool(dir, io.LimitReader(br, size))
		if err != nil || n != size {
			fail(w, 400, "pack %d: %d of %d bytes: %v", i, n, size, err)
			return
		}
		if sum != p.sum {
			fail(w, 422, "pack %d: checksum %s, want %s", i, sum, p.sum)
			return
		}
		p.file = file
		packs = append(packs, p)
	}
	results := make([]string, len(packs))
	var run []int
	lockWaitMs, unlock := writeLock(net)
	defer unlock()
	for i, p := range packs {
		if _, err := os.Stat(filepath.Join(rp, "graft", p.sum+".objs")); err == nil {
			results[i] = "done"
			continue
		}
		// A pack /validate kept aside moves in on its own, with no second index-pack.
		name, sent, adopted, err := adopt(rp, p.sum)
		if adopted {
			if err == nil {
				err = record(rp, p.sum, name, filepath.Join(rp, "objects"), sent)
			}
			if err != nil {
				fail(w, 500, "pack %d: %v", i, err)
				return
			}
			results[i] = "done"
			continue
		}
		run = append(run, i)
	}
	if err := ingestRun(net, rp, dir, packs, run, results); err != nil {
		fail(w, 422, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"results": results, "lock_wait_ms": lockWaitMs, "midx_ms": midxMs(rp)})
}

// handleIngestSpooledBatch is /ingest-batch for stored packs /spool staged (`catchup-lag`, decisions/DECISIONS.md): a
// catch-up behind a burst's staged packs called /ingest &spooled=1 once a pack, each its own index-pack, 48.5 ms a pack
// on B0-33 erDA's home shard against 27 to 33 on its pools (tests/am1/results/catchup-lag-design.md). Each pack goes in
// as /ingest-batch's do: already here, then a /validate aside moved in (adopt), then the rest as one run through
// ingestRun, under the writer's section. The run's packs are joined into one file in the spool directory, which holds
// no lock. A pack answered "later" stays staged for the call that sends it again; every other pack's staged file goes.
// A pack neither here, set aside nor staged refuses the call 404 before any pack moves.
func handleIngestSpooledBatch(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	mark(rp, markCatchUp)
	var packs []batchPack
	sc := bufio.NewScanner(r.Body)
	for sc.Scan() {
		sum := strings.TrimSpace(sc.Text())
		if !sumRe.MatchString(sum) {
			fail(w, 400, "bad sha256 %q", sum)
			return
		}
		packs = append(packs, batchPack{sum: sum, file: storedPath(net, sum, ".pack")})
	}
	if err := sc.Err(); err != nil || len(packs) == 0 {
		fail(w, 400, "no packs: %v", err)
		return
	}
	// A pack neither here, kept aside, nor staged refuses the call before any pack moves, so a refused call changes
	// nothing.
	for _, p := range packs {
		_, here := os.Stat(filepath.Join(rp, "graft", p.sum+".objs"))
		_, aside := os.Stat(filepath.Join(rp, "graft", "validated-"+p.sum))
		_, staged := os.Stat(p.file)
		if here != nil && aside != nil && staged != nil {
			fail(w, 404, "not spooled: %s", p.sum)
			return
		}
	}
	dir, err := os.MkdirTemp(filepath.Join(data, "spool"), "sbatch-")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.RemoveAll(dir)
	results := make([]string, len(packs))
	adopted := 0
	var indexMs int64
	var run []int
	lockWaitMs, unlock := writeLock(net)
	t1 := time.Now()
	err = func() error {
		for i, p := range packs {
			if _, err := os.Stat(filepath.Join(rp, "graft", p.sum+".objs")); err == nil {
				results[i] = "done"
				continue
			}
			name, sent, ok, err := adopt(rp, p.sum)
			if ok {
				if err == nil {
					err = record(rp, p.sum, name, filepath.Join(rp, "objects"), sent)
				}
				if err != nil {
					return fmt.Errorf("pack %d: %v", i, err)
				}
				results[i] = "done"
				adopted++
				continue
			}
			if _, err := os.Stat(p.file); err != nil {
				return errNotSpooled
			}
			run = append(run, i)
		}
		t0 := time.Now()
		defer func() { indexMs = time.Since(t0).Milliseconds() }()
		return ingestRun(net, rp, dir, packs, run, results)
	}()
	lockMs := time.Since(t1).Milliseconds()
	unlock()
	for i, p := range packs {
		if results[i] == "done" {
			removeStored(net, p.sum)
		}
	}
	switch {
	case errors.Is(err, errNotSpooled):
		fail(w, 404, "not spooled")
		return
	case err != nil:
		fail(w, 422, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"results": results, "adopted": adopted, "index_ms": indexMs,
		"lock_ms": lockMs, "lock_wait_ms": lockWaitMs, "lock_excl_wait_ms": lockWaitMs, "midx_ms": midxMs(rp)})
}

var errNotSpooled = errors.New("not spooled")

// One pack of an /ingest-batch call, spooled to file.
type batchPack struct{ sum, file string }

// ingestRun ingests packs[run...] in order, setting each one's result. All of them go into one pack, indexed once with
// index-pack --strict --fix-thin. When that fails, the run is split in two and each half ingested in turn, down to one
// pack, which is ingested as /ingest ingests it. Two packs of one run can carry the same object, which --strict refuses
// in one pack ("appears twice"): the split puts them in two packs, as one /ingest each would. A pack whose bases are
// in a later pack, or not here at all, splits the same way and ends "later" on its own. The caller holds the
// writer's section (`writeLock`).
func ingestRun(net, rp, dir string, packs []batchPack, run []int, results []string) error {
	if len(run) == 0 {
		return nil
	}
	if len(run) == 1 {
		p := packs[run[0]]
		st, err := os.Stat(p.file)
		if err != nil {
			return err
		}
		name, err := indexPack(rp, []string{derivedEnv}, p.file)
		if err != nil {
			if unresolved(err) {
				results[run[0]] = "later"
				return nil
			}
			return fmt.Errorf("pack %d (%s): %v", run[0], p.sum, err)
		}
		if err := record(rp, p.sum, name, filepath.Join(rp, "objects"), st.Size()); err != nil {
			return err
		}
		midxAfterIngest(net, rp)
		results[run[0]] = "done"
		return nil
	}
	files := make([]string, len(run))
	for k, i := range run {
		files[k] = packs[i].file
	}
	joined := filepath.Join(dir, fmt.Sprintf("joined-%d-%d.pack", run[0], len(run)))
	ends, err := concatPacks(joined, files)
	if err != nil {
		return err
	}
	name, err := indexPack(rp, []string{derivedEnv}, joined)
	os.Remove(joined)
	if err != nil {
		mid := len(run) / 2
		if err := ingestRun(net, rp, dir, packs, run[:mid], results); err != nil {
			return err
		}
		return ingestRun(net, rp, dir, packs, run[mid:], results)
	}
	// Each object by its offset: the k-th pack's entries end at ends[k]. Objects past the last end are thin bases
	// --fix-thin appended, which the repository already held; no pack of the run brought them.
	entries, err := idxEntries(filepath.Join(rp, "objects", "pack", "pack-"+name+".idx"), []string{derivedEnv})
	if err != nil {
		return err
	}
	objs := make([][]string, len(run))
	for _, e := range entries {
		k := sort.Search(len(ends), func(k int) bool { return e.offset < ends[k] })
		if k < len(run) {
			objs[k] = append(objs[k], e.oid)
		}
	}
	for k, i := range run {
		if err := writeObjs(rp, packs[i].sum, objs[k]); err != nil {
			return err
		}
		results[i] = "done"
	}
	midxAfterIngest(net, rp)
	return nil
}

// concatPacks writes one pack holding every entry of files, in order, and answers the offset each file's entries end
// at. An entry is copied as it is: an OFS_DELTA's offset is relative to its own entry, so it stays right, and a
// REF_DELTA names its base by id, which an earlier file of the run, or the repository, provides.
func concatPacks(out string, files []string) ([]int64, error) {
	f, err := os.Create(out)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	h := sha1.New()
	wr := bufio.NewWriterSize(io.MultiWriter(f, h), 1<<16)
	var count uint32
	for _, p := range files {
		hd, err := packHeader(p)
		if err != nil {
			return nil, err
		}
		count += hd
	}
	head := make([]byte, 12)
	copy(head, "PACK")
	binary.BigEndian.PutUint32(head[4:], 2)
	binary.BigEndian.PutUint32(head[8:], count)
	wr.Write(head)
	at := int64(12)
	ends := make([]int64, len(files))
	for k, p := range files {
		src, err := os.Open(p)
		if err != nil {
			return nil, err
		}
		st, _ := src.Stat()
		n, err := io.Copy(wr, io.NewSectionReader(src, 12, st.Size()-32))
		src.Close()
		if err != nil {
			return nil, err
		}
		at += n
		ends[k] = at
	}
	if err := wr.Flush(); err != nil {
		return nil, err
	}
	if _, err := f.Write(h.Sum(nil)); err != nil {
		return nil, err
	}
	return ends, f.Close()
}

// packHeader checks a pack file's header and answers its object count.
func packHeader(file string) (uint32, error) {
	f, err := os.Open(file)
	if err != nil {
		return 0, err
	}
	defer f.Close()
	b := make([]byte, 12)
	if _, err := io.ReadFull(f, b); err != nil || string(b[:4]) != "PACK" {
		return 0, fmt.Errorf("%s is not a pack", filepath.Base(file))
	}
	if v := binary.BigEndian.Uint32(b[4:]); v != 2 && v != 3 {
		return 0, fmt.Errorf("%s: pack version %d", filepath.Base(file), v)
	}
	return binary.BigEndian.Uint32(b[8:]), nil
}

type idxEntry struct {
	offset int64
	oid    string
}

// idxEntries lists an .idx's objects with their offsets, with git show-index.
func idxEntries(idx string, env []string) ([]idxEntry, error) {
	f, err := os.Open(idx)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	out, err := git(data, env, f, "show-index")
	if err != nil {
		return nil, err
	}
	var es []idxEntry
	for _, l := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		var e idxEntry
		if f := strings.Fields(l); len(f) >= 2 {
			if _, err := fmt.Sscan(f[0], &e.offset); err != nil {
				return nil, fmt.Errorf("show-index printed %q", l)
			}
			e.oid = f[1]
			es = append(es, e)
		}
	}
	return es, nil
}

// writeObjs records the objects a pack brought under its SHA-256, as record does.
func writeObjs(r, sum string, objs []string) error {
	os.MkdirAll(filepath.Join(r, "graft"), 0o755)
	tmp := filepath.Join(r, "graft", sum+".tmp")
	if err := os.WriteFile(tmp, []byte(strings.Join(objs, "\n")+"\n"), 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, filepath.Join(r, "graft", sum+".objs"))
}

// MIDX_EVERY: a rehydrate ingests thousands of packs and repacks only at its end (/refs), and each index-pack looked
// up every object it named in every pack: per-pack ingest grew linearly with the count, 10 s per 1,000 packs at 1,000
// to 42 s at 3,000, one CPU (tests/am1/results/hot-shards-2.md). A multi-pack-index over them, rewritten every
// midxEvery ingests, keeps it nearly flat: 9,000 packs in 96 s, the writes included [measured]. An incremental
// midx chain grew instead, 81 s per 1,000 at 7,000 [measured].
const midxEvery = 50

// midxState is one repository's multi-pack-index bookkeeping. n counts its ingests since the last write started and
// is touched only inside the writer's section (`writeLock`); mu is held for the whole background write; ms sums the
// writes that ended and were not yet reported. It starts over with the process.
type midxState struct {
	n  int
	mu sync.Mutex
	ms atomic.Int64
}

var midxes sync.Map

func midxOf(rp string) *midxState {
	v, _ := midxes.LoadOrStore(rp, &midxState{})
	return v.(*midxState)
}

// midxAfterIngest counts an ingest and, once midxEvery have gone in since the last write started, starts
// `git multi-pack-index write` in the background unless one runs for the repository (`midx-background`,
// decisions/DECISIONS.md). In the writer's section it held every other writer of the network, and B0-34 mt7's
// monorepo catch-ups ran 5 to 17.6 s with the time outside every timed step (tests/am1/results/b034-mt7.md). A trigger
// that finds a write running is skipped, not queued, and the count stays past midxEvery, so the next ingest tries
// again. git writes the file beside the old one and renames it in, so a reader sees the old index or the new one, and a
// pack ingested meanwhile is read from its own `.idx` until the next write. Evict and a fresh init, which delete the
// repository, and the repack, which writes its own and deletes packs, wait for the write (mu). The caller holds the
// writer's section, which guards n. Each ingest's answer reports midxMs, the writes that ended since the last answer.
func midxAfterIngest(net, rp string) {
	m := midxOf(rp)
	m.n++
	if m.n < midxEvery || !m.mu.TryLock() {
		return
	}
	m.n = 0
	go func() {
		defer m.mu.Unlock()
		t0 := time.Now()
		if _, err := git(rp, []string{derivedEnv}, nil, "multi-pack-index", "write"); err != nil {
			fmt.Fprintf(os.Stderr, "multi-pack-index %s: %v\n", net, err)
		}
		m.ms.Add(max(time.Since(t0).Milliseconds(), 1))
	}()
}

// midxMs answers the time of the repository's background multi-pack-index writes that ended since it last answered:
// an ingest's `midx_ms`, so a catch-up still reports what the writes cost, now beside its lock time, not in it.
func midxMs(rp string) int64 { return midxOf(rp).ms.Swap(0) }

// listRefs is every ref under refs/ that is not a symbolic ref. A fork's HEAD, refs/namespaces/<fork id>/HEAD, is a
// symbolic ref under refs/ that head= writes, as HEAD is: a PUT's start=1 must not delete it for not being in the
// page, since update-ref deletes through it (the fork's default branch with it) or refuses the page's update of that
// branch beside it, and GET lists it no more than it lists HEAD.
func listRefs(rp string, env []string) (map[string]string, error) {
	out, err := git(rp, env, nil, "for-each-ref", "--format=%(objectname) %(refname) %(symref)")
	if err != nil {
		return nil, err
	}
	refs := map[string]string{}
	for _, l := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		// A symbolic ref's line has a third field, its target.
		if f := strings.Fields(l); len(f) == 2 {
			refs[f[1]] = f[0]
		}
	}
	return refs, nil
}

// readRefLines reads "<oid> <ref>" lines; an all-zero oid is a delete ("" in the map). The zero oid is accepted only
// when zeroOK.
func readRefLines(r io.Reader, zeroOK bool) (map[string]string, []string, error) {
	want := map[string]string{}
	var order []string
	sc := bufio.NewScanner(r)
	sc.Buffer(make([]byte, 64*1024), 64*1024)
	for sc.Scan() {
		f := strings.Fields(sc.Text())
		if len(f) != 2 || !hexRe.MatchString(f[0]) || !strings.HasPrefix(f[1], "refs/") || strings.Contains(f[1], "..") {
			return nil, nil, fmt.Errorf("bad ref line %q", sc.Text())
		}
		oid := f[0]
		if strings.Trim(oid, "0") == "" {
			if !zeroOK {
				return nil, nil, fmt.Errorf("bad ref line %q", sc.Text())
			}
			oid = ""
		}
		if _, seen := want[f[1]]; !seen {
			order = append(order, f[1])
		}
		want[f[1]] = oid
	}
	return want, order, sc.Err()
}

// applyRefs runs the deletes and the updates as `update-ref --stdin --batch-updates`, so a ref that names an object
// the shard does not hold, or that conflicts with another name, is rejected alone and the rest apply. Answers how many
// updates were skipped. It is one transaction, which an upload-pack's advertisement, reading refs with no lock but
// the network's shared one, sees whole or not at all; only when the set moves a name between file and directory
// (refs/heads/a deleted, refs/heads/a/b created, `dirFile`), which one transaction refuses, the deletes commit first
// in a transaction of their own, and the caller then holds the network's lock alone.
func applyRefs(rp string, dels, ups []string) (int, error) {
	sets := [][]string{append(append([]string{}, dels...), ups...)}
	if dirFile(dels, ups) {
		sets = [][]string{dels, ups}
	}
	skipped := 0
	for i, lines := range sets {
		if len(lines) == 0 {
			continue
		}
		if i > 0 {
			pauseAt("refs-between", rp)
		}
		out, err := git(rp, []string{derivedEnv}, strings.NewReader(strings.Join(lines, "")), "update-ref", "--stdin", "--batch-updates")
		if err != nil {
			return skipped, err
		}
		skipped += strings.Count(string(out), "rejected ")
	}
	return skipped, nil
}

// dirFile is whether a deleted ref and an updated one are a file and a directory of the same name, which git refuses
// in one transaction ("'refs/heads/a' exists; cannot create 'refs/heads/a/b'").
func dirFile(dels, ups []string) bool {
	gone := map[string]bool{}
	for _, d := range dels {
		gone[strings.TrimSpace(strings.TrimPrefix(d, "delete "))] = true
	}
	for _, u := range ups {
		ref := strings.Fields(u)[1]
		for i := range len(ref) {
			if ref[i] == '/' && gone[ref[:i]] {
				return true
			}
		}
		for d := range gone {
			if strings.HasPrefix(d, ref+"/") {
				return true
			}
		}
	}
	return false
}

// headRe is a head= value: the root's default branch, or a fork's, refs/namespaces/<fork id>/refs/heads/<branch>,
// whose HEAD is refs/namespaces/<fork id>/HEAD (`refnsParam`).
var headRe = regexp.MustCompile(`^(refs/namespaces/[0-9]{1,19}/)?refs/heads/`)

// setHead points HEAD at head (handleRefs picks it), or a fork's namespace HEAD at a fork's head, and writes it only
// when it changes.
func setHead(rp, head string) {
	if head == "" {
		return
	}
	name := "HEAD"
	if m := headRe.FindStringSubmatch(head); m != nil && m[1] != "" {
		name = m[1] + "HEAD"
	}
	if cur, _ := git(rp, []string{derivedEnv}, nil, "symbolic-ref", name); strings.TrimSpace(string(cur)) != head {
		git(rp, []string{derivedEnv}, nil, "symbolic-ref", name, head)
	}
}

// handleRefs serves GET (every ref), PUT (a whole ref set, in pages: start=1 on the first page clears the refs, done=1
// on the last sets HEAD and may start a repack), and POST (a catch-up's ref changes, deletes as the zero oid). Refs
// naming objects the shard does not hold are skipped and counted, never fatal, so one bad ref leaves the others served.
// head=<ref> on a done=1 PUT or a POST points HEAD at the repository's default branch; without it a PUT keeps the
// old rule, refs/heads/main when it exists, else the first ref of the page.
func handleRefs(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	if r.Method != http.MethodGet {
		mark(rp, markCatchUp)
	}
	if r.Method == http.MethodGet {
		refs, err := listRefs(rp, []string{derivedEnv})
		if err != nil {
			fail(w, 500, "%v", err)
			return
		}
		// prefix=: only refs under it, as a fork's re-join lists its namespace (`catchup::join`, F159).
		prefix := r.URL.Query().Get("prefix")
		for ref, oid := range refs {
			if strings.HasPrefix(ref, prefix) {
				fmt.Fprintf(w, "%s %s\n", oid, ref)
			}
		}
		return
	}
	q := r.URL.Query()
	put := r.Method == http.MethodPut
	// A PUT with neither flag is the whole set in one body, as before.
	start, done := !put || q.Get("start") == "1" || (q.Get("start") == "" && q.Get("done") == ""),
		!put || q.Get("done") == "1" || (q.Get("start") == "" && q.Get("done") == "")
	// The body is read before the lock, which every upload and validate of the network waits on while it is held.
	want, order, err := readRefLines(r.Body, !put)
	if err != nil {
		fail(w, 400, "%v", err)
		return
	}
	if h := q.Get("head"); h != "" && (!headRe.MatchString(h) || strings.Contains(h, "..") || strings.ContainsAny(h, " \t\n")) {
		fail(w, 400, "bad head %q", h)
		return
	}
	// A change set with no changes only names HEAD: a catch-up over a Settings entry. HEAD is one reftable write,
	// atomic under git's own lock, so it takes no network lock, which would wait for every streaming upload-pack.
	if !put && len(order) == 0 {
		setHead(rp, q.Get("head"))
		jsonOut(w, map[string]any{"refs": 0, "skipped": 0, "repack": false, "lock_wait_ms": 0})
		return
	}
	// An additive writer (`writeLock`): validates and readers run on beside it. refsLock, alone, holds a validate's
	// ref snapshot off until the whole call, its HEAD included, has landed.
	w0 := time.Now()
	wl, l, rl := writer(net), lock(net), refsLock(net)
	wl.Lock()
	defer wl.Unlock()
	l.RLock()
	unlock := l.RUnlock
	defer func() { unlock() }()
	var dels, ups []string
	if put && start {
		have, err := listRefs(rp, []string{derivedEnv})
		if err != nil {
			fail(w, 500, "%v", err)
			return
		}
		for ref := range have {
			if _, ok := want[ref]; !ok {
				dels = append(dels, "delete "+ref+"\n")
			}
		}
		for _, ref := range order {
			if have[ref] != want[ref] {
				ups = append(ups, "update "+ref+" "+want[ref]+"\n")
			}
		}
	} else {
		for _, ref := range order {
			if want[ref] == "" {
				dels = append(dels, "delete "+ref+"\n")
			} else {
				ups = append(ups, "update "+ref+" "+want[ref]+"\n")
			}
		}
	}
	// A rename between file and directory commits in two transactions, and a reader with no snapshot must not see
	// the name gone between them, so that call alone holds the lock alone, as a deleter does. The writer lock it
	// keeps throughout means no other writer changes the refs it listed meanwhile.
	if dirFile(dels, ups) {
		l.RUnlock()
		l.Lock()
		unlock = l.Unlock
	}
	rl.Lock()
	defer rl.Unlock()
	lockWaitMs := time.Since(w0).Milliseconds()
	skipped, err := applyRefs(rp, dels, ups)
	if err != nil {
		fail(w, 422, "%v", err)
		return
	}
	repack := false
	// head=: the repository's default branch, which GHES's clone checks out, whether or not the branch exists yet
	// (G26), on a PUT's last page or any change set. A PUT that names none, from an older shard object, keeps the old
	// rule.
	if done {
		head := q.Get("head")
		if head == "" && put {
			if _, err := git(rp, []string{derivedEnv}, nil, "rev-parse", "-q", "--verify", "refs/heads/main"); err == nil {
				head = "refs/heads/main"
			} else if len(order) > 0 && want[order[0]] != "" {
				head = order[0]
			}
		}
		pauseAt("refs-head", rp)
		setHead(rp, head)
		// repack=0: a rehydrate that skipped covered packs runs /connected next, which waits for any repack, so it
		// asks /connected to start the repack after its walk instead (tests/am1/results/lm1-memory.md, round 21).
		if q.Get("repack") != "0" {
			repack = startRepack(net, rp)
		}
	}
	jsonOut(w, map[string]any{"refs": len(want), "skipped": skipped, "repack": repack, "lock_wait_ms": lockWaitMs})
}

// REPACK_AT: the pack count past which a catch-up starts a geometric repack [guess]. Every ingested pack stays its
// own pack, and a merge's git commands slowed as packs grew: 2.0 ms for `merge-tree` after a geometric repack against
// 8.7 ms over 751 packs, and the hosted shard merge from 492 to 672 ms p50 as each shard went from about 1,200 to
// 1,950 packs (tests/m2/results/m2-wp6.md, bm2-latency).
const repackAt = 50

// One repack per shard at a time (design/DESIGN.md, Failure modes, git caches): a container is one shard.
var repacking sync.Mutex

func packCount(rp string) int {
	p, _ := filepath.Glob(filepath.Join(rp, "objects", "pack", "pack-*.pack"))
	return len(p)
}

// unkeptPacks counts the packs a geometric repack may roll: those without a `.keep`. Kept promotions stay out of the
// count, or a shard holding more than repackAt of them would repack on every catch-up's /refs.
func unkeptPacks(rp string) int {
	p, _ := filepath.Glob(filepath.Join(rp, "objects", "pack", "pack-*.pack"))
	n := 0
	for _, f := range p {
		if _, err := os.Stat(strings.TrimSuffix(f, ".pack") + ".keep"); err != nil {
			n++
		}
	}
	return n
}

// startRepack runs `git repack -d --geometric=2` on the repository in the background when it holds more than repackAt
// packs and no repack runs on this shard, and says whether it started one. /refs is the last step of every catch-up
// and rehydrate, so this is the shard's repack after a catch-up. A geometric repack rolls whole packs into larger ones
// and keeps every object in them, reachable or not, so the objects /promote names stay, a pack ingested meanwhile is
// left alone, and a ref written meanwhile loses nothing. It takes no network lock: readers keep the packs they opened
// (unlinked files stay mapped) and git looks a missing pack's objects up again in the new one. Held alone, it stopped
// every upload, validate, and ingest of the network for its whole run, seconds once the packs reach 100 MB (LM-1
// round 7, `TestRepackHoldsNoNetworkLock`). Only evict and a fresh init, which delete the repository, wait for it.
func startRepack(net, rp string) bool {
	if unkeptPacks(rp) <= repackAt || !repacking.TryLock() {
		return false
	}
	// Held for moved load or client CPU (maint.go): none starts now, and the next /refs asks again.
	ctx, end, ok := maintBegin()
	if !ok {
		repacking.Unlock()
		return false
	}
	go func() {
		defer repacking.Unlock()
		completed := false
		defer func() { end(completed) }()
		// The repack writes its own multi-pack-index and deletes the packs it rolled: not beside a midx write, which
		// would fail on git's lock file or name a deleted pack (midxAfterIngest).
		m := midxOf(rp)
		m.mu.Lock()
		defer m.mu.Unlock()
		if _, err := os.Stat(rp); err != nil {
			return
		}
		if err := runRepack(ctx, rp); err != nil {
			fmt.Fprintf(os.Stderr, "repack %s: %v\n", net, err)
		}
		if ctx.Err() != nil {
			fmt.Fprintf(os.Stderr, "repack %s: stopped for moved load\n", net)
			return
		}
		// A commit-graph over every ref's history: validate's two `--not --all` walks read each ref's tip from the
		// packs without one, so their CPU grew with the refs, 7.8 to 14.9 ms a call, and the shard's CPU climbed
		// within every B0-29 run until it saturated a vCPU (tests/am1/results/hot-shards-3.md).
		if _, err := gitMaint(ctx, rp, []string{derivedEnv}, nil, "commit-graph", "write", "--reachable", "--split", "--no-progress"); err != nil {
			fmt.Fprintf(os.Stderr, "commit-graph %s: %v\n", net, err)
		}
		completed = ctx.Err() == nil
	}()
	return true
}

// runRepack is the repack itself; tests slow it down. It searches deltas with git's default window: each push's pack
// deltas only within itself, so without a search the objects of a file changed by many pushes stay whole, and a shard
// held 2.07 times the pushed bytes of real history and 13 times journey 9's (`tests/am1/results/hot-shards-3.md`,
// "--window=0 disk growth"). The search holds no lock (startRepack), so it no longer queues validates. It leaves kept
// packs (promotions) alone and writes a multi-pack-index over every pack, kept or not, so lookups stay one index
// however many promotions a shard holds. It runs at nice 19 on two of the four vCPU with the delta window's memory
// bounded per thread, so it takes what catch-ups, validates, and reads leave (LM-1 round 25). Each kept pack is also
// named with --keep-pack: the roll's `pack-objects --stdin-packs` walks history from the tail's commits for its
// name-hash hints and stops only at packs kept in core, not at a `.keep` on disk, so without it the walk read every
// promotion's trees, and 2.9 times their bytes stayed mapped (LM-1 round 27). ctx's end stops it (`gitMaint`).
var runRepack = func(ctx context.Context, rp string) error {
	args := []string{"-c", "pack.threads=2", "-c", "pack.windowMemory=256m", "repack", "-d", "-q", "--geometric=2", "--write-midx"}
	keeps, _ := filepath.Glob(filepath.Join(rp, "objects", "pack", "pack-*.keep"))
	for _, k := range keeps {
		args = append(args, "--keep-pack="+strings.TrimSuffix(filepath.Base(k), ".keep")+".pack")
	}
	_, err := gitMaint(ctx, rp, []string{derivedEnv}, nil, args...)
	return err
}

func handlePromote(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	// The pack is built under the network's shared lock and written after it is released. Its reader is the archive's
	// tee, which hands the bytes to the promotion's own validate, and that validate waits for a catch-up first, whose
	// /ingest takes the lock alone. Written under the lock, the pack stalled once the socket filled: the catch-up
	// waited on the lock, every validate and merge queued behind the waiting writer, and all of it held until the
	// validate gave up after PROMOTE_WAIT_S (B0-31 m3fr6: three 60 s stalls on the apac shard, 18 MergeQueue merges
	// answered `warming`; `tests/am1/results/promote-unlock.md`, `TestPromoteWritesItsPackOutsideTheLock`).
	l := lock(net)
	l.RLock()
	locked := true
	defer func() {
		if locked {
			l.RUnlock()
		}
	}()
	seen := map[string]bool{}
	var ids []string
	sc := bufio.NewScanner(r.Body)
	for sc.Scan() {
		sum := strings.TrimSpace(sc.Text())
		if !sumRe.MatchString(sum) {
			fail(w, 400, "bad sha256 %q", sum)
			return
		}
		b, err := os.ReadFile(filepath.Join(rp, "graft", sum+".objs"))
		if err != nil {
			fail(w, 409, "pack %s was not ingested here", sum)
			return
		}
		for _, o := range strings.Fields(string(b)) {
			if !seen[o] {
				seen[o] = true
				ids = append(ids, o)
			}
		}
	}
	names, err := objectNames(rp, ids)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	var oids bytes.Buffer
	for _, oid := range ids {
		oids.WriteString(oid)
		if name := names[oid]; name != "" {
			oids.WriteByte(' ')
			oids.WriteString(name)
		}
		oids.WriteByte('\n')
	}
	// Exactly these objects, deltas only within the pack, so it is complete. A tree entry's basename gives
	// pack-objects a name by which to group delta candidates.
	out, err := git(rp, []string{derivedEnv}, &oids, "pack-objects", "--stdout", "-q", "--delta-base-offset")
	l.RUnlock()
	locked = false
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	w.Header().Set("x-objects", fmt.Sprint(len(seen)))
	w.Write(out)
}

// handleRoll answers one complete pack of exactly the requested ingested packs, for the archive's roll of a chain's
// consumed promotions (decisions/DECISIONS.md, "`roll-up`"). It names every other pack as excluded, so pack-objects'
// name-hash walk stops at them, and holds the repack's slot for the whole build. The network lock covers only the
// pack listing: the repack holds no network lock, and readers keep files they already opened, so the build can run
// without blocking the network.
func handleRoll(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	seen := map[string]bool{}
	var sums []string
	sc := bufio.NewScanner(r.Body)
	for sc.Scan() {
		sum := strings.TrimSpace(sc.Text())
		if !sumRe.MatchString(sum) {
			fail(w, 400, "bad sha256 %q", sum)
			return
		}
		if !seen[sum] {
			seen[sum] = true
			sums = append(sums, sum)
		}
	}
	if err := sc.Err(); err != nil {
		fail(w, 400, "%v", err)
		return
	}
	if len(sums) < 2 {
		fail(w, 400, "a roll takes at least two packs")
		return
	}
	names := make([]string, len(sums))
	input := map[string]bool{}
	for i, sum := range sums {
		b, err := os.ReadFile(filepath.Join(rp, "graft", sum+".name"))
		if err != nil {
			fail(w, 409, "pack %s was not ingested here with its name", sum)
			return
		}
		names[i] = strings.TrimSpace(string(b))
		pack := "pack-" + names[i] + ".pack"
		if _, err := os.Stat(filepath.Join(rp, "objects", "pack", pack)); err != nil {
			fail(w, 409, "pack %s is not on disk here", sum)
			return
		}
		input[pack] = true
	}

	repacking.Lock()
	defer repacking.Unlock()
	// A roll's build is maintenance (maint.go): held, it answers 503 and the archive tries the next site's shard
	// (`promote_moves_on`); a hold that arrives during the build stops it the same way.
	ctx, end, ok := maintBegin()
	if !ok {
		fail(w, 503, "maint-held")
		return
	}
	defer end(false)
	l := lock(net)
	l.RLock()
	packs, err := filepath.Glob(filepath.Join(rp, "objects", "pack", "pack-*.pack"))
	var stdin bytes.Buffer
	for _, name := range names {
		fmt.Fprintf(&stdin, "pack-%s.pack\n", name)
	}
	for _, path := range packs {
		if pack := filepath.Base(path); !input[pack] {
			fmt.Fprintf(&stdin, "^%s\n", pack)
		}
	}
	l.RUnlock()
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	args := []string{"-c", "pack.threads=2", "-c", "pack.windowMemory=256m", "pack-objects", "--stdin-packs",
		"--stdout", "-q", "--delta-base-offset"}
	// runGit buffers stdout: a roll is at most ROLL_IN_MAX (2 GiB) in and about 0.4-0.5 of that out (DECISIONS roll-up).
	out, err := gitMaint(ctx, rp, []string{derivedEnv}, &stdin, args...)
	if ctx.Err() != nil {
		fail(w, 503, "maint-held")
		return
	}
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	w.Header().Set("content-type", "application/octet-stream")
	w.Write(out)
}

// objectNames names each id by the first tree entry that names it. Commits, tags, root trees, and blobs no tree in
// the set names stay unnamed. Each tree is read from cat-file's stream separately, not the output as a whole.
func objectNames(rp string, oids []string) (map[string]string, error) {
	names := map[string]string{}
	wanted := map[string]bool{}
	for _, oid := range oids {
		wanted[oid] = true
	}
	if len(oids) == 0 {
		return names, nil
	}
	in := strings.Join(oids, "\n") + "\n"
	out, err := git(rp, []string{derivedEnv}, strings.NewReader(in), "cat-file", "--batch-check=%(objectname) %(objecttype)")
	if err != nil {
		return nil, err
	}
	var trees []string
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		f := strings.Fields(line)
		if len(f) == 2 && f[1] == "tree" {
			trees = append(trees, f[0])
		}
	}
	if len(trees) == 0 {
		return names, nil
	}

	cmd := exec.Command("git", "cat-file", "--batch")
	cmd.Dir = rp
	cmd.Env = append(append(os.Environ(), ident...), derivedEnv)
	cmd.Stdin = strings.NewReader(strings.Join(trees, "\n") + "\n")
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	var errb bytes.Buffer
	cmd.Stderr = &errb
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	br := bufio.NewReader(stdout)
	hashBytes := len(oids[0]) / 2
	parseErr := func() error {
		for range trees {
			header, err := br.ReadString('\n')
			if err != nil {
				return err
			}
			f := strings.Fields(header)
			if len(f) != 3 || f[1] != "tree" {
				return fmt.Errorf("cat-file printed %q", header)
			}
			size, err := strconv.Atoi(f[2])
			if err != nil || size < 0 {
				return fmt.Errorf("cat-file printed %q", header)
			}
			raw := make([]byte, size)
			if _, err := io.ReadFull(br, raw); err != nil {
				return err
			}
			if nl, err := br.ReadByte(); err != nil || nl != '\n' {
				return fmt.Errorf("cat-file tree %s has no terminating newline", f[0])
			}
			for at := 0; at < len(raw); {
				rel := bytes.IndexByte(raw[at:], ' ')
				if rel < 0 {
					return fmt.Errorf("cat-file tree %s has a bad entry", f[0])
				}
				sp := at + rel
				rel = bytes.IndexByte(raw[sp+1:], 0)
				if rel < 0 {
					return fmt.Errorf("cat-file tree %s has a bad entry name", f[0])
				}
				nul := sp + 1 + rel
				if nul+1+hashBytes > len(raw) {
					return fmt.Errorf("cat-file tree %s has a short object id", f[0])
				}
				oid := hex.EncodeToString(raw[nul+1 : nul+1+hashBytes])
				if wanted[oid] && names[oid] == "" {
					names[oid] = strings.ReplaceAll(string(raw[sp+1:nul]), "\n", " ")
				}
				at = nul + 1 + hashBytes
			}
		}
		return nil
	}()
	if parseErr != nil {
		cmd.Process.Kill()
		cmd.Wait()
		return nil, parseErr
	}
	if err := cmd.Wait(); err != nil {
		return nil, fmt.Errorf("git cat-file: %v: %s", err, strings.TrimSpace(errb.String()))
	}
	return names, nil
}

// handleHave lists the named pack sums already ingested here, in the request's order.
func handleHave(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	have := []string{}
	sc := bufio.NewScanner(r.Body)
	for sc.Scan() {
		sum := strings.TrimSpace(sc.Text())
		if !sumRe.MatchString(sum) {
			fail(w, 400, "bad sha256 %q", sum)
			return
		}
		if _, err := os.Stat(filepath.Join(rp, "graft", sum+".objs")); err == nil {
			have = append(have, sum)
		}
	}
	if err := sc.Err(); err != nil {
		fail(w, 400, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"have": have})
}

func upload(w http.ResponseWriter, r *http.Request, advertise bool) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	// refns=<fork id>: the fork's view, served by stock upload-pack under GIT_NAMESPACE. forks=: the root's view hides
	// those forks' namespaces.
	refns, ok := refnsParam(w, r)
	if !ok {
		return
	}
	forks, ok := forksParam(w, r)
	if !ok {
		return
	}
	mark(rp, markFetch)
	// F182: the answer's length, SHA-256 and first write sizes as they left this process, one line at its end.
	al := newAnswerLog(net)
	defer al.end()
	w = al.response(w)
	// The client's Git-Protocol header, which the object forwards; git 2.26 and later ask for version 2.
	proto := r.Header.Get("git-protocol")
	// The body is read before the network's lock, as /validate's is.
	var body []byte
	if !advertise {
		in := io.Reader(r.Body)
		if r.Header.Get("content-encoding") == "gzip" {
			z, err := gzip.NewReader(r.Body)
			if err != nil {
				fail(w, 400, "%v", err)
				return
			}
			in = z
		}
		b, err := io.ReadAll(in)
		if err != nil {
			fail(w, 400, "%v", err)
			return
		}
		body = b
	}
	// compose=only&tail=1 (edge-compose): the chain's manifest and the want's own objects, not the composed pack, so the
	// edge streams the chain's packs from the warm bucket and only the tail leaves this container. A container on the
	// previous image ignores tail=1 and answers compose=only as before. A tail past tailMax goes on below, composed
	// whole and spooled, as compose=only.
	// A fork's request is never composed: the chain and its manifest are built from the root's refs, so it serves
	// stock, and compose=only answers 409 as a request that is not composable does.
	// A root call beside forks is not composed either: the chain checks a want against every ref tip on the disk, a
	// fork's among them, and the root's view must not serve a want only a fork's refs reach.
	if q := r.URL.Query(); !advertise && q.Get("compose") == "only" && (refns != "" || len(forks) > 0) {
		w.Header().Set("x-graft-compose", "stock: fork")
		w.WriteHeader(409)
		return
	}
	if q := r.URL.Query(); !advertise && q.Get("compose") == "only" && q.Get("tail") == "1" {
		want, tag, ok := composable(body)
		if !ok || !strings.Contains(proto, "version=2") {
			w.Header().Set("x-graft-compose", "stock: not composable")
			w.WriteHeader(409)
			return
		}
		c, why := composePlan(net, rp, want, tag)
		if c == nil {
			w.Header().Set("x-graft-compose", "stock: "+why)
			w.WriteHeader(409)
			return
		}
		if len(c.inc)-32 <= tailMax {
			b := manifestOf(net, want, c)
			c.close()
			w.Header().Set("content-type", "application/x-graft-compose-tail")
			w.Header().Set("content-length", strconv.Itoa(len(b)))
			w.Header().Set("x-graft-compose", "tail")
			w.Write(b)
			return
		}
		c.close()
	}
	l := lock(net)
	// A clone-cache fill (`spool=<key>`, one at a time per key): the whole answer also goes to a file, written to its
	// end after the client goes, which the shard object puts to the clone cache (compose.go, "the clone-cache fill").
	// A stock answer holds the network's lock shared only while its client reads, and at most stockHoldMax: a spooled
	// one goes on to its end after a cancel (B0-34's probe cancels after one byte), and holding the lock that long, 60
	// to 200 s for round 26's stock misses, held every ingest behind it, and every reader behind the waiting writer.
	// Unlocked, the rest of the answer risks only a deleter (an evict or a fresh init), which fails it and leaves no
	// spool entry.
	release := sync.OnceFunc(func() {})
	out := io.Writer(flushOnWrite{w})
	var done func(bool)
	spooled := false
	if id := r.URL.Query().Get("spool"); !advertise && spoolRe.MatchString(id) {
		var f *os.File
		if f, done = startSpool(id); f != nil {
			w.Header().Set("x-graft-spool", id)
			out = &tee{file: f, client: out, gone: func() { release() }}
			spooled = true
		}
	}
	ended := false
	if done != nil {
		defer func() { done(ended) }()
	}
	// A composed miss takes no network lock. A writer queued behind a stock upload-pack that streams for a minute
	// holds every later reader too, and round 26's composed misses got their first byte in batches, seconds to a
	// minute after they arrived (LM-1 round 26). It needs none: it reads objects and refs, which ingests and ref writes
	// only add to or move, and it opens the chain's packs before it sends, so an evict or a fold that lands meanwhile
	// sends it to stock in setup or leaves it reading files already open.
	only := r.URL.Query().Get("compose") == "only"
	if want, tag, ok := composable(body); !advertise && refns == "" && len(forks) == 0 && ok && strings.Contains(proto, "version=2") {
		w.Header().Set("content-type", "application/x-git-upload-pack-result")
		answered, why := composeMiss(w, out, net, rp, want, tag)
		if answered {
			ended = why == ""
			return
		}
		w.Header().Set("x-graft-compose", "stock: "+why)
	} else if only {
		w.Header().Set("x-graft-compose", "stock: not composable")
	}
	// compose=only: the shard object asks for the composed answer before it waits for a catch-up, and serves stock only
	// after one (workers/site/src/shard.rs, "/upload-pack"), so a stock answer still reads a caught-up disk.
	if only {
		w.WriteHeader(409)
		return
	}
	// A stock fetch takes one of the container's stockMax slots for as long as its process runs, a spooled one to the
	// end of its file; past them it is answered 429 at once and the shard object holds it in line (`stockLine`).
	// While another network wants them too, a network holds at most its share of them (`stockTake`).
	if !advertise && !lsRefs(body) {
		held, share, ok := stockTake(net)
		if !ok {
			w.Header().Del("x-graft-spool")
			w.Header().Set("x-graft-stock", "full")
			if held < 0 {
				fail(w, 429, "stock upload-packs full (%d running)", stockMax)
			} else {
				fail(w, 429, "stock upload-packs: network %s holds its share (%d of %d)", net, held, share)
			}
			return
		}
		defer stockGive(net)
	}
	l.RLock()
	release = sync.OnceFunc(l.RUnlock)
	defer func() { release() }()
	held := time.AfterFunc(stockHoldMax, func() { release() })
	defer held.Stop()
	var sessions []string
	if strings.Contains(proto, "version=2") {
		sessions = sessionPrefixes(body)
	}
	args := hideRefs(sessions)
	env := append(os.Environ(), "GIT_PROTOCOL="+proto)
	if refns != "" {
		// A fork: git advertises and serves only refs/namespaces/<refns>/, names stripped, and that namespace's HEAD.
		// hideRefs matches the stripped names, so a fork's host-owned refs stay hidden as the root's do.
		env = append(env, "GIT_NAMESPACE="+refns)
	} else {
		// The root never lists a fork's refs: each fork's namespace is hidden, and only those, so a root ref of its
		// own under refs/namespaces/ is listed as before. A network with no fork names none and runs exactly the
		// command it ran before forks: the GHES compatibility invariant for existing repositories.
		for _, f := range forks {
			args = append(args, "-c", "uploadpack.hideRefs="+namespaceRefs+f+"/")
		}
	}
	args = append(args, "upload-pack", "--stateless-rpc")
	if advertise {
		args = append(args, "--http-backend-info-refs")
	}
	args = append(args, rp)
	cmd := exec.Command("git", args...)
	cmd.Env = env
	// Its own process group, so a kill reaches pack-objects too: upload-pack's child holds the stderr pipe Wait reads,
	// and killed alone it went on spending CPU on a pack nobody would read.
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if !advertise {
		cmd.Stdin = bytes.NewReader(body)
	}
	stdout, _ := cmd.StdoutPipe()
	var errb bytes.Buffer
	cmd.Stderr = &errb
	if err := cmd.Start(); err != nil {
		fail(w, 500, "%v", err)
		return
	}
	kill := func() { syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	// A caller that goes away ends the answer at once, not at git's next write: while pack-objects counted or
	// compressed, the copy below sat reading the pipe with the lock held, past the client's cancel and up to
	// stockHoldMax (`TestCancelledCloneReleasesTheLock`, a CI flake on 2026-11-22 whenever pack-objects was slow to
	// write). A spooled answer goes on to its file's end and only gives the lock back, as `tee` does on a failed write.
	stop := context.AfterFunc(r.Context(), func() {
		if spooled {
			release()
		} else {
			kill()
		}
	})
	w.Header().Set("content-type", "application/x-git-upload-pack-result")
	if advertise {
		w.Header().Set("content-type", "application/x-git-upload-pack-advertisement")
		if !strings.Contains(proto, "version=2") {
			io.WriteString(w, "001e# service=git-upload-pack\n0000")
		}
	}
	if len(sessions) > 0 {
		// An ls-refs reply: small, so buffered and cut.
		b, _ := io.ReadAll(stdout)
		w.Write(lsRefsOnly(b, sessions))
	} else if _, err := io.CopyBuffer(out, stdout, make([]byte, 64<<10)); err != nil {
		// The caller went away mid-pack (B0-34's time-to-first-byte probe cancels after one byte). Nothing reads the
		// pipe again, so upload-pack blocked on it, `Wait` never returned, and the shared lock stalled the next /ingest
		// and every validate queued behind that writer, on all three shards of the network (LM-1 round 18c,
		// `TestCancelledCloneReleasesTheLock`). A spooled answer reaches here only when its file fails.
		kill()
	}
	stop()
	err := cmd.Wait()
	if err != nil {
		fmt.Fprintf(os.Stderr, "upload-pack: %v: %s\n", err, errb.String())
	}
	ended = err == nil
}

// stockHoldMax: how long a stock answer, ls-refs and advertisements included, may hold the network's lock shared
// [guess: upload-pack reads the refs and checks the wants before pack-objects starts, in well under a second for
// B0-34's networks; after that it reads objects only, which are content-addressed and which the lock-free repack
// already deletes and rewrites under it]. Past it the answer streams on unlocked, so a deleter (a fresh init, or a
// /refs set that renames between file and directory; /evict never waits) waits at most this long behind a client that
// reads slowly. B0-34 mt5's stock whole clones held it 36 to 119 s at the client's pace, and catch-ups waited up to
// 88 s behind them (`tests/am1/results/b034-mt5.md`, `TestSlowStockReaderReleasesTheLock`). A var for the tests.
var stockHoldMax = 10 * time.Second

// stockMax: stock upload-pack fetches one container runs at once [guess: linux's took 2.6 GB of RSS each, and B0-34
// m1b34's monorepo container ran up to 15 to 21 of them in 12 GiB, held the network's lock shared 20 to 99 s each,
// and queued every catch-up and validate behind them (tests/am1/results/b034-attr.md)]. The next B0-34 row's
// stock-process count per sample measures it. Composed answers, ls-refs and advertisements take no slot. A var for
// the tests.
var stockMax int64 = 2

// stockRunning: stock fetches running in this container, across every network, which share its memory.
var stockRunning atomic.Int64

// stockShareWindow: how long a network's stock fetch, started or refused, counts as that network wanting a stock slot
// [guess: a refused fetch comes back from the shard object's line within seconds]. While another network wanted one
// within it, a network holds at most max(1, ceil(stockMax*netShare)) slots (netShare); a network alone holds all
// stockMax. A var for the tests.
var stockShareWindow = 10 * time.Second

// stockNets: per network, the stock fetches it runs and when it last started or was refused one, under its mutex;
// wanted forgets a network stockShareWindow after its last.
var stockNets = struct {
	sync.Mutex
	running map[string]int64
	wanted  map[string]time.Time
}{running: map[string]int64{}, wanted: map[string]time.Time{}}

// stockTake takes a stock slot for net. Refused, it answers held -1 when every slot runs, or the slots net holds and
// its share when net holds its share while another network wanted a slot within stockShareWindow.
func stockTake(net string) (held, share int64, ok bool) {
	stockNets.Lock()
	defer stockNets.Unlock()
	now := time.Now()
	share = stockMax
	for n, t := range stockNets.wanted {
		if now.Sub(t) > stockShareWindow {
			delete(stockNets.wanted, n)
		} else if n != net {
			share = max(1, int64(math.Ceil(float64(stockMax)*netShare)))
		}
	}
	stockNets.wanted[net] = now
	if stockRunning.Load() >= stockMax {
		return -1, share, false
	}
	if held = stockNets.running[net]; held >= share {
		return held, share, false
	}
	stockRunning.Add(1)
	stockNets.running[net]++
	return held + 1, share, true
}

// stockGive puts back the slot stockTake gave net.
func stockGive(net string) {
	stockNets.Lock()
	defer stockNets.Unlock()
	stockRunning.Add(-1)
	if stockNets.running[net]--; stockNets.running[net] <= 0 {
		delete(stockNets.running, net)
	}
}

// lsRefs is whether a v2 request body is `command=ls-refs`, a short ref listing rather than a pack.
func lsRefs(body []byte) bool {
	return bytes.HasPrefix(body, []byte("0014command=ls-refs\n"))
}

// The host-owned refs (`crates/git` `agent::HOST_REFS`) and the session logs under them (`agent::SESSION_REFS`):
// never in a v0 or v1 advertisement, and listed by v2 `ls-refs` only when a `ref-prefix` begins with the session
// namespace and the ref begins with that `ref-prefix` (`design/DESIGN.md`, Shape, `SESSION_REFS`). Objects stay
// fetchable by id; hiding a ref changes only what is listed.
const hostRefs, sessionRefs = "refs/graftyard/", "refs/graftyard/sessions/"

// namespaceRefs holds each fork's refs, refs/namespaces/<fork id>/..., in the network's repository (`refnsParam`).
const namespaceRefs = "refs/namespaces/"

// hideRefs is the `-c` arguments upload-pack runs with: every host-owned ref hidden, and the session namespace
// unhidden when the request names a session prefix. git matches `hideRefs` at a path boundary while a v2 `ref-prefix`
// is a string prefix, so `lsRefsOnly` then cuts the listing to the refs that begin with one of those prefixes.
func hideRefs(sessions []string) []string {
	a := []string{"-c", "uploadpack.hideRefs=" + hostRefs}
	if len(sessions) > 0 {
		a = append(a, "-c", "uploadpack.hideRefs=!"+sessionRefs)
	}
	return a
}

// sessionPrefixes is the `ref-prefix` values that begin with the session namespace, when a v2 request body is
// `command=ls-refs`; otherwise none. A malformed body names none, and upload-pack refuses it.
func sessionPrefixes(b []byte) []string {
	ls := false
	var out []string
	for len(b) >= 4 {
		var n int
		if _, err := fmt.Sscanf(string(b[:4]), "%04x", &n); err != nil {
			return nil
		}
		if n < 4 {
			// flush, delim, or response-end
			b = b[4:]
			continue
		}
		if n > len(b) {
			return nil
		}
		line := strings.TrimSuffix(string(b[4:n]), "\n")
		b = b[n:]
		switch {
		case line == "command=ls-refs":
			ls = true
		case strings.HasPrefix(line, "command="):
			return nil
		case strings.HasPrefix(line, "ref-prefix "+sessionRefs):
			out = append(out, strings.TrimPrefix(line, "ref-prefix "))
		}
	}
	if !ls {
		return nil
	}
	return out
}

// lsRefsOnly drops from a v2 `ls-refs` reply every session ref that begins with none of `sessions`, so a sibling
// `ref-prefix refs/` in the same request lists no session ref. Each line is `<oid> <name>[ <attribute>...]`.
func lsRefsOnly(reply []byte, sessions []string) []byte {
	var out []byte
	for len(reply) >= 4 {
		var n int
		if _, err := fmt.Sscanf(string(reply[:4]), "%04x", &n); err != nil || n > len(reply) {
			return append(out, reply...)
		}
		n = max(n, 4)
		p := reply[:n]
		reply = reply[n:]
		if f := strings.Fields(string(p[4:])); len(f) >= 2 && strings.HasPrefix(f[1], sessionRefs) {
			kept := false
			for _, s := range sessions {
				kept = kept || strings.HasPrefix(f[1], s)
			}
			if !kept {
				continue
			}
		}
		out = append(out, p...)
	}
	return append(out, reply...)
}

// changes is `git diff-tree -r` from a to b: each changed path and its entry in b ("mode oid", all zeros if deleted).
func changes(rp string, env []string, a, b string, m *cpuMeter) (map[string]string, error) {
	out, err := m.git(rp, env, nil, "diff-tree", "-r", "-z", "--no-renames", "--raw", a, b)
	if err != nil {
		return nil, err
	}
	changed := map[string]string{}
	f := strings.Split(string(out), "\x00")
	for i := 0; i+1 < len(f); i += 2 {
		// ":<old mode> <new mode> <old oid> <new oid> <status>", then the path.
		h := strings.Fields(strings.TrimPrefix(f[i], ":"))
		if len(h) != 5 {
			return nil, fmt.Errorf("diff-tree printed %q", f[i])
		}
		changed[f[i+1]] = h[1] + " " + h[3]
	}
	return changed, nil
}

// treeDiffCheck is the merge engine's invariant (research/uptime.md, finding 19): what the merge changes against each
// parent is exactly what the other side changed since the merge base. A path the merge changes against base must be
// one head changed, with head's entry unless base changed it too, and the same the other way round.
func treeDiffCheck(rp string, env []string, base, head, merge string, m *cpuMeter) error {
	mb, err := m.git(rp, env, nil, "merge-base", base, head)
	if err != nil {
		return err
	}
	o := strings.TrimSpace(string(mb))
	for _, side := range [][2]string{{base, head}, {head, base}} {
		mine, other := side[0], side[1]
		got, err := changes(rp, env, mine, merge, m)
		if err != nil {
			return err
		}
		theirs, err := changes(rp, env, o, other, m)
		if err != nil {
			return err
		}
		ours, err := changes(rp, env, o, mine, m)
		if err != nil {
			return err
		}
		for p, e := range got {
			t, ok := theirs[p]
			if !ok {
				return fmt.Errorf("the merge changes %s against %s, which %s did not change", p, mine, other)
			}
			if _, both := ours[p]; !both && e != t {
				return fmt.Errorf("the merge's %s is not %s's", p, other)
			}
		}
	}
	return nil
}

// handleMerge is the test merge of GitCacheShard::merge: base and head of a pull request, merged with merge-tree into a
// quarantine. A conflict answers its paths. A clean merge is committed with commit-tree, deterministically (head's
// committer time, the shard's identity), passes the tree-diff check, and answers the merge commit and a pack of only
// its new objects, which the PrSync consumer commits in TestMerged. Nothing joins the repository here: the pack comes
// back to every shard through the chain's log.
func handleMerge(w http.ResponseWriter, r *http.Request) {
	if r.URL.Query().Get("method") != "" {
		handleMergeChain(w, r)
		return
	}
	var m cpuMeter
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	base, head := r.URL.Query().Get("base"), r.URL.Query().Get("head")
	if !hexRe.MatchString(base) || !hexRe.MatchString(head) {
		fail(w, 400, "bad base or head")
		return
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	os.MkdirAll(filepath.Join(rp, "graft"), 0o755)
	q, err := os.MkdirTemp(filepath.Join(rp, "graft"), "merge-")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.RemoveAll(q)
	env := []string{"GIT_OBJECT_DIRECTORY=" + q, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + filepath.Join(rp, "objects")}
	for _, c := range []string{base, head} {
		if _, err := m.git(rp, env, nil, "cat-file", "-e", c+"^{commit}"); err != nil {
			fail(w, 409, "commit %s is not here", c)
			return
		}
	}
	// merge-tree exits 1 on a conflict, with the tree and then the conflicted paths; `git` keeps no exit code.
	cmd := exec.Command("git", "merge-tree", "--write-tree", "--name-only", "-z", "--no-messages", base, head)
	cmd.Dir = rp
	cmd.Env = append(append(os.Environ(), ident...), env...)
	var errb bytes.Buffer
	cmd.Stderr = &errb
	out, err := cmd.Output()
	m.add(cmd)
	f := strings.Split(strings.TrimRight(string(out), "\x00"), "\x00")
	if err != nil {
		if cmd.ProcessState != nil && cmd.ProcessState.ExitCode() == 1 && len(f) > 1 {
			jsonOut(w, map[string]any{"conflict": f[1:], "cpuMs": ms(m.d)})
			return
		}
		fail(w, 422, "merge-tree: %v: %s", err, strings.TrimSpace(errb.String()))
		return
	}
	tree := f[0]
	ct, err := m.git(rp, env, nil, "log", "-1", "--format=%ct", head)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	date := "@" + strings.TrimSpace(string(ct)) + " +0000"
	cenv := append(env, "GIT_AUTHOR_DATE="+date, "GIT_COMMITTER_DATE="+date)
	msg := fmt.Sprintf("Merge %s into %s\n", head, base)
	mc, err := m.git(rp, cenv, strings.NewReader(msg), "commit-tree", tree, "-p", base, "-p", head)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	merge := strings.TrimSpace(string(mc))
	if err := treeDiffCheck(rp, env, base, head, merge, &m); err != nil {
		fail(w, 422, "tree-diff check: %v", err)
		return
	}
	// fork=1: head is a fork's (F282), whose objects only the fork's chain carries, so the pack holds every object the
	// merge reaches that base does not, and the base chain's log loads without the fork's (`forkMergeNot`).
	objs, err := m.git(rp, env, nil, append([]string{"rev-list", "--objects", merge, "--not"}, forkMergeNot(r, base, head)...)...)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	var ids bytes.Buffer
	for _, l := range strings.Split(strings.TrimSpace(string(objs)), "\n") {
		if f := strings.Fields(l); len(f) > 0 {
			ids.WriteString(f[0] + "\n")
		}
	}
	pack, err := m.git(rp, env, &ids, "pack-objects", "--stdout", "-q", "--delta-base-offset")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, map[string]any{"merge": merge, "pack": pack, "cpuMs": ms(m.d)})
}

// handleArchive answers `git archive` of one commit: ?net=&commit=&prefix=&format=tar.gz|zip (codeload-archives).
// The bytes depend only on the tree, the commit's time, the prefix, and the format, so a rebuild equals the
// ArchiveCache object it replaces.
func handleArchive(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	q := r.URL.Query()
	commit, prefix, format := q.Get("commit"), q.Get("prefix"), q.Get("format")
	if !hexRe.MatchString(commit) || (format != "tar.gz" && format != "zip") || strings.Contains(prefix, "..") {
		fail(w, 400, "bad archive request")
		return
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	out, err := git(rp, nil, nil, "archive", "--format="+format, "--prefix="+prefix, commit)
	if err != nil {
		fail(w, 404, "%v", err)
		return
	}
	w.Header().Set("content-type", "application/octet-stream")
	w.Write(out)
}

func handleFsck(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	// A repack holds no network lock (startRepack) and deletes the packs it rolled up as it ends, so fsck waits for it,
	// as evict does: just after a rehydrate's repack, site c's fsck answered ok false (`tests/am1/results/hot-shards-3.md`).
	repacking.Lock()
	defer repacking.Unlock()
	out, err := git(rp, nil, nil, "fsck", "--strict", "--no-progress", "--no-dangling")
	refs, _ := listRefs(rp, nil)
	count, _ := git(rp, nil, nil, "count-objects", "-v")
	res := map[string]any{"ok": err == nil, "out": string(out), "refs": refs, "count": string(count)}
	if err != nil {
		res["err"] = err.Error()
	}
	jsonOut(w, res)
}

func raiseOpenFileLimit() {
	var limit syscall.Rlimit
	if err := syscall.Getrlimit(syscall.RLIMIT_NOFILE, &limit); err != nil {
		fmt.Fprintf(os.Stderr, "get RLIMIT_NOFILE: %v\n", err)
		return
	}
	raised := syscall.Rlimit{Cur: 1 << 20, Max: 1 << 20}
	if err := syscall.Setrlimit(syscall.RLIMIT_NOFILE, &raised); err == nil {
		return
	}
	// An unprivileged process cannot raise Max; it can still raise Cur to the limit it already has.
	raised = syscall.Rlimit{Cur: limit.Max, Max: limit.Max}
	if err := syscall.Setrlimit(syscall.RLIMIT_NOFILE, &raised); err != nil {
		fmt.Fprintf(os.Stderr, "raise RLIMIT_NOFILE: %v\n", err)
	}
}

// The address the server listens on: the container's :8080, or GRAFT_LISTEN, which the lifeboat bundle's start.sh
// sets to a loopback address (`decisions/DECISIONS.md`, "`lifeboat-clone`").
var listen = envOr("GRAFT_LISTEN", ":8080")

// lifeboat is GRAFT_LIFEBOAT=1: the server runs on a lifeboat host beside graft-blob, not in a shard's container
// (`decisions/DECISIONS.md`, "`lifeboat-clone`"). Its disk is the host's own and is rebuilt only from the copy, so a
// repository commits its objects and refs with fsync, an answered /ingest is durable, and /evict refuses: nothing on
// the host would fill an evicted repository again before it is asked for.
var lifeboat = os.Getenv("GRAFT_LIFEBOAT") == "1"

func main() {
	raiseOpenFileLimit()
	go sampleCPU()
	if err := http.ListenAndServe(listen, mux()); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func mux() *http.ServeMux {
	m := http.NewServeMux()
	disk := diskID()
	version, _ := git(data, nil, nil, "version")
	// boot is new each time the server starts: a lifeboat's puller checks each repository with /connected after a
	// restart it did not see coming, before it serves it again (`lifeboat-clone`).
	bootB := make([]byte, 8)
	rand.Read(bootB)
	boot := hex.EncodeToString(bootB)
	m.HandleFunc("/health", func(w http.ResponseWriter, r *http.Request) {
		jsonOut(w, map[string]any{"disk": disk, "boot": boot, "git": strings.TrimSpace(string(version)),
			"region": os.Getenv("CLOUDFLARE_REGION"), "location": os.Getenv("CLOUDFLARE_LOCATION")})
	})
	m.HandleFunc("/init", handleInit)
	m.HandleFunc("/validate", handleValidate)
	m.HandleFunc("/ingest", handleIngest)
	m.HandleFunc("/ingest-batch", handleIngestBatch)
	m.HandleFunc("/ingest-spooled-batch", handleIngestSpooledBatch)
	m.HandleFunc("POST /spool", handleSpool)
	m.HandleFunc("POST /rescue-drop", handleRescueDrop)
	m.HandleFunc("PUT /spool-idx", handleSpoolIdx)
	m.HandleFunc("GET /idx", handleIdx)
	m.HandleFunc("POST /connected", handleConnected)
	m.HandleFunc("/refs", handleRefs)
	m.HandleFunc("/promote", handlePromote)
	m.HandleFunc("POST /roll", handleRoll)
	m.HandleFunc("POST /gc", handleGc)
	m.HandleFunc("/have", handleHave)
	m.HandleFunc("/info-refs", func(w http.ResponseWriter, r *http.Request) { upload(w, r, true) })
	m.HandleFunc("/upload-pack", func(w http.ResponseWriter, r *http.Request) { upload(w, r, false) })
	m.HandleFunc("POST /compose", handleCompose)
	m.HandleFunc("/compose-head", handleComposeHead)
	m.HandleFunc("/compose-file", handleComposeFile)
	m.HandleFunc("/spooled", handleSpooled)
	m.HandleFunc("/fsck", handleFsck)
	m.HandleFunc("/merge", handleMerge)
	m.HandleFunc("POST /predict", handlePredict)
	m.HandleFunc("/archive", handleArchive)
	m.HandleFunc("/repos", handleRepos)
	m.HandleFunc("/evict", handleEvict)
	m.HandleFunc("/load", handleLoad)
	m.HandleFunc("GET /procs", handleProcs)
	m.HandleFunc("POST /maint/hold", handleMaintHold)
	m.HandleFunc("GET /ui/resolve", handleUIResolve)
	m.HandleFunc("GET /ui/tree", handleUITree)
	m.HandleFunc("GET /ui/blame", handleUIBlame)
	m.HandleFunc("GET /ui/diff", handleUIDiff)
	m.HandleFunc("GET /ui/compare", handleUICompare)
	m.HandleFunc("GET /ui/commits", handleUICommits)
	m.HandleFunc("GET /ui/readme", handleUIReadme)
	m.HandleFunc("GET /ui/blob", handleUIBlob)
	m.HandleFunc("GET /ui/raw", handleUIRaw)
	m.HandleFunc("GET /ui/object", handleUIObject)
	m.HandleFunc("POST /objects", handleObjects)
	m.HandleFunc("POST /rules", handleRules)
	return m
}

// chainStep is one pull request merged onto the previous result.
type chainStep struct {
	N        string `json:"n"`
	Head     string `json:"head"`
	Commit   string `json:"commit"`
	Pack     []byte `json:"pack"`
	UpToDate bool   `json:"upToDate"`
	Verified string `json:"verified"`
}

// forkMergeNot is what a merge's pack excludes: base and head, or base alone when the request says fork=1. A fork's
// head is on the fork's chain only, so a merge pack thin against it left the base chain's log unloadable by a shard
// that loads the base before the fork, knows no fork, or outlives a deleted fork: every clone of row fb1's network
// answered "packs have bases no pack provides" (decisions/OPEN-QUESTIONS.md, F282).
func forkMergeNot(r *http.Request, base, head string) []string {
	if r.URL.Query().Get("fork") == "1" {
		return []string{base}
	}
	return []string{base, head}
}

// packOf packs the objects reachable from tip and not from any of not, with deltas only within the pack.
func packOf(rp string, env []string, tip string, not ...string) ([]byte, error) {
	objs, err := git(rp, env, nil, append([]string{"rev-list", "--objects", tip, "--not"}, not...)...)
	if err != nil {
		return nil, err
	}
	var ids bytes.Buffer
	for _, l := range strings.Split(strings.TrimSpace(string(objs)), "\n") {
		if f := strings.Fields(l); len(f) > 0 {
			ids.WriteString(f[0] + "\n")
		}
	}
	return git(rp, env, &ids, "pack-objects", "--stdout", "-q", "--delta-base-offset")
}

// mergeTree is merge-tree's tree of ours and theirs (with base as the merge base when given), or the conflicted paths.
func mergeTree(rp string, env []string, base, ours, theirs string) (string, []string, error) {
	args := []string{"merge-tree", "--write-tree", "--name-only", "-z", "--no-messages"}
	if base != "" {
		args = append(args, "--merge-base="+base)
	}
	cmd := exec.Command("git", append(args, ours, theirs)...)
	cmd.Dir = rp
	cmd.Env = append(append(os.Environ(), ident...), env...)
	var errb bytes.Buffer
	cmd.Stderr = &errb
	out, err := cmd.Output()
	f := strings.Split(strings.TrimRight(string(out), "\x00"), "\x00")
	if err != nil {
		if cmd.ProcessState != nil && cmd.ProcessState.ExitCode() == 1 && len(f) > 1 {
			return "", f[1:], nil
		}
		return "", nil, fmt.Errorf("merge-tree: %v: %s", err, strings.TrimSpace(errb.String()))
	}
	return f[0], nil, nil
}

// mergeOne merges head onto cur by method. Every commit it writes is deterministic: the committer is the shard's
// identity at head's committer time, so the same inputs give the same commit on every shard and every retry.
func mergeOne(rp string, env []string, cur, head, n, method string) (string, []string, error) {
	tree, conflict, err := mergeTree(rp, env, "", cur, head)
	if err != nil || conflict != nil {
		return "", conflict, err
	}
	ct, err := git(rp, env, nil, "log", "-1", "--format=%ct", head)
	if err != nil {
		return "", nil, err
	}
	date := "@" + strings.TrimSpace(string(ct)) + " +0000"
	cenv := append(append([]string{}, env...), "GIT_AUTHOR_DATE="+date, "GIT_COMMITTER_DATE="+date)
	switch method {
	case "merge":
		msg := fmt.Sprintf("Merge pull request #%s\n", n)
		out, err := git(rp, cenv, strings.NewReader(msg), "commit-tree", tree, "-p", cur, "-p", head)
		return strings.TrimSpace(string(out)), nil, err
	case "squash":
		subj, err := git(rp, env, nil, "log", "-1", "--format=%s", head)
		if err != nil {
			return "", nil, err
		}
		msg := fmt.Sprintf("%s (#%s)\n", strings.TrimSpace(string(subj)), n)
		out, err := git(rp, cenv, strings.NewReader(msg), "commit-tree", tree, "-p", cur)
		return strings.TrimSpace(string(out)), nil, err
	case "rebase":
		// Each of head's own commits replayed onto cur with merge-tree against its parent, keeping its author and
		// message. A merge commit among them is refused, as GitHub refuses to rebase one.
		list, err := git(rp, env, nil, "rev-list", "--reverse", "--topo-order", "--parents", head, "--not", cur)
		if err != nil {
			return "", nil, err
		}
		at := cur
		for _, l := range strings.Split(strings.TrimSpace(string(list)), "\n") {
			f := strings.Fields(l)
			if len(f) == 0 {
				continue
			}
			if len(f) != 2 {
				return "", nil, fmt.Errorf("rebase: %s is a merge commit", f[0])
			}
			c, parent := f[0], f[1]
			t, conflict, err := mergeTree(rp, env, parent, at, c)
			if err != nil || conflict != nil {
				return "", conflict, err
			}
			who, err := git(rp, env, nil, "log", "-1", "--format=%an%x00%ae%x00%ad", "--date=raw", c)
			if err != nil {
				return "", nil, err
			}
			a := strings.SplitN(strings.TrimSpace(string(who)), "\x00", 3)
			if len(a) != 3 {
				return "", nil, fmt.Errorf("rebase: author of %s", c)
			}
			msg, err := git(rp, env, nil, "log", "-1", "--format=%B", c)
			if err != nil {
				return "", nil, err
			}
			renv := append(append([]string{}, env...), "GIT_AUTHOR_NAME="+a[0], "GIT_AUTHOR_EMAIL="+a[1],
				"GIT_AUTHOR_DATE="+a[2], "GIT_COMMITTER_DATE="+date)
			out, err := git(rp, renv, bytes.NewReader(msg), "commit-tree", t, "-p", at)
			if err != nil {
				return "", nil, err
			}
			at = strings.TrimSpace(string(out))
		}
		return at, nil, nil
	}
	return "", nil, fmt.Errorf("unknown merge method %q", method)
}

// handleMergeChain is GitCacheShard::merge for a real merge and a merge-queue group: each head in turn, from base.
// The tree-diff check runs on every result against its two inputs. Nothing joins the repository: the packs come
// back to every shard through the chain's log.
func handleMergeChain(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	q := r.URL.Query()
	base, method := q.Get("base"), q.Get("method")
	heads, ns := strings.Split(q.Get("heads"), ","), strings.Split(q.Get("ns"), ",")
	if !hexRe.MatchString(base) || len(heads) != len(ns) || len(heads) > 64 {
		fail(w, 400, "bad base, heads, or ns")
		return
	}
	for i, h := range heads {
		if !hexRe.MatchString(h) || ns[i] == "" || strings.Trim(ns[i], "0123456789") != "" {
			fail(w, 400, "bad head %q or n %q", h, ns[i])
			return
		}
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	os.MkdirAll(filepath.Join(rp, "graft"), 0o755)
	qd, err := os.MkdirTemp(filepath.Join(rp, "graft"), "merge-")
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	defer os.RemoveAll(qd)
	env := []string{"GIT_OBJECT_DIRECTORY=" + qd, "GIT_ALTERNATE_OBJECT_DIRECTORIES=" + filepath.Join(rp, "objects")}
	for _, c := range append([]string{base}, heads...) {
		if _, err := git(rp, env, nil, "cat-file", "-e", c+"^{commit}"); err != nil {
			fail(w, 409, "commit %s is not here", c)
			return
		}
	}
	steps := []chainStep{}
	var conflict any
	cur := base
	for i, h := range heads {
		c, paths, err := mergeOne(rp, env, cur, h, ns[i], method)
		if err != nil {
			fail(w, 422, "%s #%s: %v", method, ns[i], err)
			return
		}
		if paths != nil {
			conflict = map[string]any{"index": i, "paths": paths}
			break
		}
		if err := treeDiffCheck(rp, env, cur, h, c, nil); err != nil {
			fail(w, 422, "tree-diff check of #%s: %v", ns[i], err)
			return
		}
		diff, err := git(rp, env, nil, "diff-tree", "-r", "-z", "--no-renames", "--raw", cur, c)
		if err != nil {
			fail(w, 500, "%v", err)
			return
		}
		_, ancErr := git(rp, env, nil, "merge-base", "--is-ancestor", cur, h)
		pack, err := packOf(rp, env, c, forkMergeNot(r, cur, h)...)
		if err != nil {
			fail(w, 500, "%v", err)
			return
		}
		sum := sha256.Sum256(diff)
		steps = append(steps, chainStep{N: ns[i], Head: h, Commit: c, Pack: pack, UpToDate: ancErr == nil,
			Verified: hex.EncodeToString(sum[:])})
		cur = c
	}
	var all []byte
	if len(steps) > 0 {
		not := append([]string{base}, heads[:len(steps)]...)
		if r.URL.Query().Get("fork") == "1" {
			not = []string{base}
		}
		if all, err = packOf(rp, env, cur, not...); err != nil {
			fail(w, 500, "%v", err)
			return
		}
	}
	version, _ := git(rp, nil, nil, "version")
	jsonOut(w, map[string]any{"steps": steps, "conflict": conflict, "pack": all,
		"engine": strings.TrimSpace(string(version))})
}
