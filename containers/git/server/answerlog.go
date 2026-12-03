package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"hash"
	"io"
	"net/http"
	"os"
	"time"
)

// answerLog is F182's record of one upload-pack answer as it left this process (`decisions/OPEN-QUESTIONS.md`, F182):
// its length, SHA-256, and the sizes of its first writes, logged as one JSON line on stderr when the answer ends.
// graft-sshd logs the same three for what it relayed and `SshOutbound` for what the edge gave it, so a changed answer
// names its hop: equal digests up to a hop, different after it. The edge passes no id down, so a line is matched to
// its request by network and time (`at`, unix ms when the answer started) within the shard object's invocation, and
// by digest when nothing changed.
type answerLog struct {
	net    string
	start  time.Time
	h      hash.Hash
	n      int64
	writes []int
	status int
	logged bool
}

// answerWrites: how many write sizes a line keeps. B0-24a's clone ls-refs answers left upload-pack in three reads
// (HEAD's line, then 16 refs a write); a repeated chunk shows in the first few.
const answerWrites = 16

func newAnswerLog(net string) *answerLog {
	return &answerLog{net: net, start: time.Now(), h: sha256.New(), status: 200}
}

func (a *answerLog) add(p []byte) {
	a.h.Write(p)
	a.n += int64(len(p))
	if len(a.writes) < answerWrites {
		a.writes = append(a.writes, len(p))
	}
}

// response wraps the handler's ResponseWriter: every byte of the answer, the stock copy's, the spool tee's, the
// composed miss's and the ls-refs reply's, goes through it, and only the bytes the server took are counted.
func (a *answerLog) response(w http.ResponseWriter) http.ResponseWriter { return &answerResponse{w, a} }

type answerResponse struct {
	http.ResponseWriter
	a *answerLog
}

func (r *answerResponse) Write(p []byte) (int, error) {
	n, err := r.ResponseWriter.Write(p)
	r.a.add(p[:n])
	return n, err
}

func (r *answerResponse) WriteHeader(code int) {
	r.a.status = code
	r.ResponseWriter.WriteHeader(code)
}

// Unwrap lets http.NewResponseController reach the server's writer for its deadlines and flushes.
func (r *answerResponse) Unwrap() http.ResponseWriter { return r.ResponseWriter }

// Flush keeps the wrapped writer an http.Flusher, which the composed miss asserts.
func (r *answerResponse) Flush() {
	if f, ok := r.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}

// line is the answer's log line: `{"answer":"shard","net","at","status","bytes","sha256","writes","ms"}`.
func (a *answerLog) line() string {
	b, _ := json.Marshal(map[string]any{
		"answer": "shard", "net": a.net, "at": a.start.UnixMilli(), "status": a.status, "bytes": a.n,
		"sha256": hex.EncodeToString(a.h.Sum(nil)), "writes": a.writes, "ms": time.Since(a.start).Milliseconds(),
	})
	return string(b)
}

// answerOut is where the lines go: stderr, which Workers Logs keeps per container. A var for the tests.
var answerOut io.Writer = os.Stderr

// end logs the line once; an answer that wrote nothing and was not a 200 (a 409 compose refusal, a 429) logs none.
func (a *answerLog) end() {
	if a.logged || (a.n == 0 && a.status != 200) {
		return
	}
	a.logged = true
	fmt.Fprintln(answerOut, a.line())
}
