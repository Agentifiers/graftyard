# connbed: a shard object's container calls end with their caller

connbed runs F315's leak in local workerd at $0 (`decisions/OPEN-QUESTIONS.md`, F315; `decisions/DECISIONS.md`,
"`container-calls-end`").

```
bash tests/connbed/run.sh                          # build the site, serve, drive, stop
B=<dir> bash tests/connbed/run.sh                  # reuse the build in <dir>/site
OLD=<site build dir> B=<dir> bash tests/connbed/run.sh   # serve another build with no enable_request_signal
```

Run it from the repository root. It needs `worker-build`, `python3`, and `tests/m0`'s wrangler.

- One site script of the site's own build with `test-faults` serves its `GitShard` objects from `hold.py` through
  the `SHARD_URL` seam (`tests/capbed/README.md`). `hold.py` holds every call 30 s and counts those whose connection
  is still open.
- `front.mjs` sends N (20) calls to one shard object's `/load`, one container call each, and gives each up after
  GIVEUP ms (1,500): round `abort=0` leaves its stub fetch running, round `abort=1` aborts it, as the edge's
  `shard_call` does.
- Pass: with `abort=1` no held container call is open 2 s after its caller gave up. `OLD` serves the given build with
  no flag and only reports, for the before reading.
