package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"log"
	"time"
)

// relay is F182's view of one upload-pack answer at graft-sshd (`decisions/OPEN-QUESTIONS.md`, F182): the bytes the
// edge gave it, copied on to the channel as they come, with their length, SHA-256 and first body read sizes, and a
// check of protocol v2's framing. The shard's container logs the same length and digest for what it sent
// (`containers/git/server/answerlog.go`), so a changed answer names its hop. A break is logged with its offset and
// the bytes around it, which the client's git never shows past a few.
type relay struct {
	sum   [32]byte
	n     int64
	reads []int
	check answerCheck
	// hist holds the stream's bytes from histFrom on: the last relayWindow*4 while nothing broke, then from
	// relayWindow before the break until relayWindow after it.
	hist     []byte
	histFrom int64
}

// relayReads: how many body read sizes a line keeps. relayWindow: how many bytes a break shows on each side.
const (
	relayReads  = 16
	relayWindow = 192
)

// copyAnswer copies body to ch for a v2 command `cmd` (`fetch`, `ls-refs`) and returns what it saw, with the copy's
// error. The check never changes what is copied.
func copyAnswer(ch io.Writer, body io.Reader, cmd string) (relay, error) {
	r := relay{check: answerCheck{cmd: cmd, section: cmd == "fetch"}}
	h := sha256.New()
	buf := make([]byte, 32<<10)
	var err error
	for {
		n, rerr := body.Read(buf)
		if n > 0 {
			p := buf[:n]
			if len(r.reads) < relayReads {
				r.reads = append(r.reads, n)
			}
			r.check.feed(p)
			r.keep(p)
			h.Write(p)
			r.n += int64(n)
			if _, werr := ch.Write(p); werr != nil {
				err = werr
				break
			}
		}
		if rerr != nil {
			if rerr != io.EOF {
				err = rerr
			}
			break
		}
	}
	copy(r.sum[:], h.Sum(nil))
	if err == nil {
		r.check.end()
	}
	return r, err
}

// keep adds p to the history the window is cut from.
func (r *relay) keep(p []byte) {
	r.hist = append(r.hist, p...)
	if r.check.broke == "" {
		if over := len(r.hist) - 4*relayWindow; over > 0 {
			r.hist = r.hist[over:]
			r.histFrom += int64(over)
		}
		return
	}
	if lo := r.check.at - relayWindow; lo > r.histFrom {
		if cut := int(min(lo-r.histFrom, int64(len(r.hist)))); cut > 0 {
			r.hist = r.hist[cut:]
			r.histFrom += int64(cut)
		}
	}
	if hi := r.check.at + relayWindow - r.histFrom; int64(len(r.hist)) > hi {
		r.hist = r.hist[:hi]
	}
}

// line is the relay's log line: `{"answer":"sshd","path","cmd","status","bytes","sha256","reads","ms"}`, with
// `"broke"`, `"at"` (the break's offset), `"from"` (the window's) and `"hex"` (the window) when the check failed.
func (r relay) line(path string, status int, took time.Duration) string {
	v := map[string]any{"answer": "sshd", "path": path, "cmd": r.check.cmd, "status": status, "bytes": r.n,
		"sha256": hex.EncodeToString(r.sum[:]), "reads": r.reads, "ms": took.Milliseconds()}
	if r.check.broke != "" {
		v["broke"], v["at"], v["from"], v["hex"] = r.check.broke, r.check.at, r.histFrom, hex.EncodeToString(r.hist)
	}
	b, _ := json.Marshal(v)
	return string(b)
}

func (r relay) log(path string, status int, took time.Duration) {
	log.Print(r.line(path, status, took))
}

// answerCheck reads a v2 answer as it streams and notes its first break (`gitprotocol-v2`, "ls-refs", "fetch";
// `gitprotocol-common`, pkt-line): a length that is not four hex digits or is 3; for `ls-refs`, a line that is not
// `<oid> ` or `unborn `; for `fetch`, a section that does not start with a section name, or, after `packfile`, a
// side-band packet whose band is not 1, 2 or 3; an answer that ends mid-packet or without its final flush.
type answerCheck struct {
	cmd     string
	section bool // the next packet starts a fetch section
	inPack  bool
	pos     int64 // the stream offset read so far
	start   int64 // where the current packet started
	head    [4]byte
	got     int // header bytes read, 0 to 4
	left    int // payload bytes left in the current packet
	payload []byte
	checked bool // the current packet's content was checked
	flushed bool
	broke   string
	at      int64
}

// checkHead: how much of a payload the checks read.
const checkHead = 41

func (c *answerCheck) fail(why string, at int64) {
	if c.broke == "" {
		c.broke, c.at = why, at
	}
}

func (c *answerCheck) feed(p []byte) {
	for i := 0; i < len(p) && c.broke == ""; {
		if c.left > 0 {
			take := min(c.left, len(p)-i)
			if need := checkHead - len(c.payload); need > 0 && !c.checked {
				c.payload = append(c.payload, p[i:i+min(take, need)]...)
			}
			i += take
			c.pos += int64(take)
			c.left -= take
			if !c.checked && (c.left == 0 || len(c.payload) == checkHead) {
				c.content()
			}
			continue
		}
		c.head[c.got] = p[i]
		c.got++
		i++
		c.pos++
		if c.got < 4 {
			continue
		}
		c.got = 0
		c.start = c.pos - 4
		n, ok := hexLen(c.head)
		if !ok || n == 3 {
			c.fail("pkt-line length", c.start)
			return
		}
		c.payload, c.checked = c.payload[:0], false
		c.flushed = n == 0
		if n == 1 && c.cmd == "fetch" {
			c.section = true
		}
		if n >= 4 {
			c.left = n - 4
			if c.left == 0 {
				c.content()
			}
		}
	}
}

// content checks the current packet once its first checkHead bytes, or all of it, are in; once per packet.
func (c *answerCheck) content() {
	c.checked = true
	p := c.payload
	switch {
	case c.cmd == "ls-refs":
		if !(len(p) >= 41 && isHex(p[:40]) && p[40] == ' ') && !hasPrefix(p, "unborn ") {
			c.fail("ls-refs line", c.start)
		}
	case c.cmd == "fetch" && c.section:
		c.section = false
		ok := false
		for _, s := range []string{"acknowledgments\n", "shallow-info\n", "wanted-refs\n", "packfile-uris\n", "packfile\n"} {
			ok = ok || string(p) == s
		}
		if !ok {
			c.fail("fetch section", c.start)
		}
		c.inPack = string(p) == "packfile\n"
	case c.inPack:
		if len(p) == 0 || p[0] < 1 || p[0] > 3 {
			c.fail("side-band band", c.start)
		}
	}
}

// end checks how the answer stopped: inside a packet, or after a packet that was not a flush.
func (c *answerCheck) end() {
	switch {
	case c.left > 0 || c.got > 0:
		c.fail("cut mid-packet", c.pos)
	case !c.flushed:
		c.fail("no final flush", c.pos)
	}
}

func hexLen(h [4]byte) (int, bool) {
	if !isHex(h[:]) {
		return 0, false
	}
	n := 0
	for _, c := range h {
		d := int(c - '0')
		if c >= 'a' {
			d = int(c-'a') + 10
		}
		n = n<<4 | d
	}
	return n, true
}

func isHex(b []byte) bool {
	for _, c := range b {
		if !(c >= '0' && c <= '9' || c >= 'a' && c <= 'f') {
			return false
		}
	}
	return true
}

func hasPrefix(b []byte, s string) bool { return len(b) >= len(s) && string(b[:len(s)]) == s }
