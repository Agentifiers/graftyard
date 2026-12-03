package main

import (
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

// M7-WP11's merge rules (`crates/git/src/merge.rs`, `RuleFacts`): what the code-owner and signature rules read of a
// pull request that only git can see.
//
//   - Owners: the base's CODEOWNERS (the first of `.github/CODEOWNERS`, `CODEOWNERS`, `docs/CODEOWNERS` that exists, as
//     GHES reads it) matched against every path the pull request changes (base...head). Each changed path takes the
//     last line whose pattern matches it, as GHES's rule does, and the answer is those lines' owners, once per line. A
//     pattern is a gitignore pattern, so `git check-ignore --no-index` decides whether one line matches a path.
//   - Signed: every commit base..head carries a signature `git verify-commit` accepts against the keys the caller
//     passed for that commit's committer address, and only those: GPG keys in a fresh keyring, SSH keys as allowed
//     signers for that address, and S/MIME certificates in a fresh gpgsm keybox trusted as roots.
//
// Nothing joins the repository.

type rulesReq struct {
	Base string `json:"base"`
	Head string `json:"head"`
	// Keys by committer address, lowercased: what the edge read of the verified accounts' GPG keys (armored), SSH keys
	// (`ssh-ed25519 AAAA...`), and S/MIME certificates (PEM).
	Keys map[string]signerKeys `json:"keys"`
}

type signerKeys struct {
	Gpg   []string `json:"gpg"`
	Ssh   []string `json:"ssh"`
	Smime []string `json:"smime"`
}

type ownedLine struct {
	Pattern string   `json:"pattern"`
	Owners  []string `json:"owners"`
}

type rulesOut struct {
	Owners []ownedLine `json:"owners"`
	Signed bool        `json:"signed"`
	// The first commit that is not signed by a key of its committer, for the reply's diagnostics.
	Unsigned string `json:"unsigned,omitempty"`
	// The committer addresses of base..head, lowercased, once each, in commit order: whose keys the caller passes on
	// a second call when the first passed none.
	Committers []string `json:"committers"`
}

// codeownersFiles is GHES's search order: the first that exists on the base is the one in force.
var codeownersFiles = []string{".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"}

func handleRules(w http.ResponseWriter, r *http.Request) {
	net, rp, ok := netParam(w, r, true)
	if !ok {
		return
	}
	var req rulesReq
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4<<20)).Decode(&req); err != nil {
		fail(w, 400, "bad body: %v", err)
		return
	}
	if !hexRe.MatchString(req.Base) || !hexRe.MatchString(req.Head) {
		fail(w, 400, "bad base or head")
		return
	}
	l := lock(net)
	l.RLock()
	defer l.RUnlock()
	for _, c := range []string{req.Base, req.Head} {
		if _, err := git(rp, nil, nil, "cat-file", "-e", c+"^{commit}"); err != nil {
			// The shard's catch-up cue (`graftyard_git::ui_missing`), as /ui/object answers it.
			fail(w, 404, "no commit %s", c)
			return
		}
	}
	owners, err := codeOwners(rp, req.Base, req.Head)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	unsigned, committers, err := firstUnsigned(rp, req.Base, req.Head, req.Keys)
	if err != nil {
		fail(w, 500, "%v", err)
		return
	}
	jsonOut(w, rulesOut{Owners: owners, Signed: unsigned == "", Unsigned: unsigned, Committers: committers})
}

// codeOwners is the lines of the base's CODEOWNERS that own a path base...head changes, in file order, once each.
func codeOwners(rp, base, head string) ([]ownedLine, error) {
	var text []byte
	for _, f := range codeownersFiles {
		if b, err := git(rp, nil, nil, "cat-file", "blob", base+":"+f); err == nil {
			text = b
			break
		}
	}
	out := []ownedLine{}
	if text == nil {
		return out, nil
	}
	// Each rule line as a gitignore pattern, by line number; a line with no owner still matches, and owns nothing.
	type line struct {
		pattern string
		owners  []string
	}
	var lines []line
	for _, raw := range strings.Split(string(text), "\n") {
		s := strings.TrimSpace(raw)
		if i := strings.Index(s, " #"); i >= 0 {
			s = strings.TrimSpace(s[:i])
		}
		if s == "" || strings.HasPrefix(s, "#") {
			continue
		}
		f := strings.Fields(s)
		// gitignore's negation and escapes have no CODEOWNERS meaning; such a line is skipped, as GHES reports it
		// as an error.
		if strings.HasPrefix(f[0], "!") || strings.HasPrefix(f[0], "[") {
			continue
		}
		lines = append(lines, line{pattern: f[0], owners: f[1:]})
	}
	if len(lines) == 0 {
		return out, nil
	}
	changed, err := git(rp, nil, nil, "diff", "--name-only", "-z", "--no-renames", base+"..."+head)
	if err != nil {
		return nil, err
	}
	paths := strings.Split(strings.TrimRight(string(changed), "\x00"), "\x00")
	if len(paths) == 1 && paths[0] == "" {
		return out, nil
	}
	tmp, err := os.MkdirTemp("", "codeowners-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(tmp)
	// --no-index in an empty repository, one pattern at a time: in one excludes file a directory pattern hides every
	// later line from the paths under it (gitignore does not look inside an excluded directory), and CODEOWNERS takes
	// the last line that matches each path on its own.
	empty := filepath.Join(tmp, "repo")
	if _, err := git(tmp, nil, nil, "init", "-q", empty); err != nil {
		return nil, err
	}
	pf := filepath.Join(tmp, "pattern")
	last := map[string]int{}
	for n, ln := range lines {
		if err := os.WriteFile(pf, []byte(ln.pattern+"\n"), 0o600); err != nil {
			return nil, err
		}
		res, err := gitAllowExit(empty, []string{"-c", "core.excludesFile=" + pf}, strings.Join(paths, "\x00"),
			"check-ignore", "--no-index", "-z", "--stdin")
		if err != nil {
			return nil, err
		}
		for _, p := range strings.Split(string(res), "\x00") {
			if p != "" {
				last[p] = n + 1
			}
		}
	}
	seen := map[int]bool{}
	for _, n := range last {
		seen[n] = true
	}
	for n := 1; n <= len(lines); n++ {
		if seen[n] && len(lines[n-1].owners) > 0 {
			out = append(out, ownedLine{Pattern: lines[n-1].pattern, Owners: lines[n-1].owners})
		}
	}
	return out, nil
}

// gitAllowExit runs git with leading options before the subcommand, feeding stdin. Exit status 1 is check-ignore's
// "no path matched", not a failure.
func gitAllowExit(dir string, opts []string, stdin string, args ...string) ([]byte, error) {
	cmd := exec.Command("git", append(opts, args...)...)
	cmd.Dir = dir
	cmd.Stdin = strings.NewReader(stdin)
	out, err := cmd.Output()
	if e, ok := err.(*exec.ExitError); ok && e.ExitCode() == 1 {
		return out, nil
	}
	return out, err
}

// firstUnsigned is the first commit base..head that is not signed by a key passed for its committer's address, or
// "" when every one is, and every committer address of base..head.
func firstUnsigned(rp, base, head string, keys map[string]signerKeys) (string, []string, error) {
	list, err := git(rp, nil, nil, "rev-list", "--format=%H %ce", "--no-commit-header", head, "--not", base)
	if err != nil {
		return "", nil, err
	}
	tmp, err := os.MkdirTemp("", "signers-")
	if err != nil {
		return "", nil, err
	}
	defer os.RemoveAll(tmp)
	envs := map[string][]string{}
	committers := []string{}
	unsigned := ""
	for _, l := range strings.Split(strings.TrimSpace(string(list)), "\n") {
		if l == "" {
			continue
		}
		c, email, _ := strings.Cut(l, " ")
		email = strings.ToLower(email)
		env, ok := envs[email]
		if !ok {
			committers = append(committers, email)
			env, err = signerEnv(filepath.Join(tmp, fmt.Sprintf("s%d", len(envs))), email, keys[email])
			if err != nil {
				return "", nil, err
			}
			envs[email] = env
		}
		if unsigned != "" {
			continue
		}
		if env == nil {
			unsigned = c
		} else if _, err := git(rp, env[1:], nil, "-c", env[0], "verify-commit", c); err != nil {
			unsigned = c
		}
	}
	return unsigned, committers, nil
}

// signerEnv builds a GPG home and an SSH allowed-signers file holding only `email`'s keys, and answers the git
// config and environment `verify-commit` runs with, or nil when the address has no key at all.
func signerEnv(dir, email string, k signerKeys) ([]string, error) {
	if len(k.Gpg)+len(k.Ssh)+len(k.Smime) == 0 {
		return nil, nil
	}
	gnupg := filepath.Join(dir, "gnupg")
	if err := os.MkdirAll(gnupg, 0o700); err != nil {
		return nil, err
	}
	run := func(stdin string, name string, args ...string) error {
		cmd := exec.Command(name, args...)
		cmd.Env = append(os.Environ(), "GNUPGHOME="+gnupg)
		cmd.Stdin = strings.NewReader(stdin)
		if out, err := cmd.CombinedOutput(); err != nil {
			return fmt.Errorf("%s %v: %v: %s", name, args, err, out)
		}
		return nil
	}
	for _, a := range k.Gpg {
		if err := run(a, "gpg", "--batch", "--quiet", "--import"); err != nil {
			return nil, err
		}
	}
	for _, c := range k.Smime {
		if err := run(c, "gpgsm", "--batch", "--quiet", "--disable-crl-checks", "--import"); err != nil {
			return nil, err
		}
		// The certificate is the signer's own: trust it as a root, so verification does not look past it.
		fpr, err := smimeFingerprint(gnupg)
		if err != nil {
			return nil, err
		}
		f, err := os.OpenFile(filepath.Join(gnupg, "trustlist.txt"), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
		if err != nil {
			return nil, err
		}
		fmt.Fprintf(f, "%s S relax\n", fpr)
		f.Close()
	}
	if len(k.Smime) > 0 {
		os.WriteFile(filepath.Join(gnupg, "gpgsm.conf"), []byte("disable-crl-checks\n"), 0o600)
	}
	allowed := filepath.Join(dir, "allowed")
	var b strings.Builder
	for _, s := range k.Ssh {
		fmt.Fprintf(&b, "%s namespaces=\"git\" %s\n", email, strings.TrimSpace(s))
	}
	if err := os.WriteFile(allowed, []byte(b.String()), 0o600); err != nil {
		return nil, err
	}
	// The first element is the one `-c` git takes; the rest is the environment.
	return []string{"gpg.ssh.allowedSignersFile=" + allowed, "GNUPGHOME=" + gnupg}, nil
}

// smimeFingerprint is the fingerprint of the last certificate in the keybox, the one just imported.
func smimeFingerprint(gnupg string) (string, error) {
	cmd := exec.Command("gpgsm", "--batch", "--with-colons", "--with-fingerprint", "--list-keys")
	cmd.Env = append(os.Environ(), "GNUPGHOME="+gnupg)
	out, err := cmd.Output()
	if err != nil {
		return "", err
	}
	var last string
	for _, l := range strings.Split(string(out), "\n") {
		f := strings.Split(l, ":")
		if len(f) > 9 && f[0] == "fpr" {
			last = f[9]
		}
	}
	if last == "" {
		return "", fmt.Errorf("no S/MIME certificate imported")
	}
	return last, nil
}
