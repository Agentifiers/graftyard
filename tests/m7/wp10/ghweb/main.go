// ghweb: gh's OAuth web application flow on its own, for BF-82 (`tests/m7/wp10/bf82.spec.mjs`). gh tries the device
// flow first and uses the web flow only when the host refuses `/login/device/code`, so on a host that offers both, gh
// cannot be made to run the web flow. This runs cli/oauth's WebAppFlow, the library gh calls, with gh's client id and
// secret and gh's Enterprise callback `http://localhost/` (cli/cli `internal/authflow/flow.go`), opens $BROWSER with
// the authorize URL, waits for the loopback redirect, exchanges the code, and prints `LOGIN=<login>` from `GET
// /api/v3/user` with the new token. The token is never printed.
//
//	ghweb https://<host>
package main

import (
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"os/exec"

	"github.com/cli/oauth"
)

func main() {
	host, err := oauth.NewGitHubHost(os.Args[1])
	if err != nil {
		panic(err)
	}
	flow := &oauth.Flow{
		Host:         host,
		ClientID:     "178c6fc778ccc68e1d6a",
		ClientSecret: "public-client", // a first-party client is public: the edge ignores its secret (SHARED, OAuth)
		CallbackURI:  "http://localhost/",
		Scopes:       []string{"repo", "read:org", "gist"},
		BrowseURL:    func(u string) error { return exec.Command(os.Getenv("BROWSER"), u).Run() },
	}
	tok, err := flow.WebAppFlow()
	if err != nil {
		fmt.Fprintln(os.Stderr, "web flow:", err)
		os.Exit(1)
	}
	req, _ := http.NewRequest("GET", os.Args[1]+"/api/v3/user", nil)
	req.Header.Set("Authorization", "token "+tok.Token)
	r, err := http.DefaultClient.Do(req)
	if err != nil {
		panic(err)
	}
	var u struct{ Login string }
	_ = json.NewDecoder(r.Body).Decode(&u)
	fmt.Printf("LOGIN=%s\n", u.Login)
}
