# F276 in a local bed (2026-12-04): what loops the trapping member, and what the bed does not show

The lead asked two questions about F276 (`decisions/OPEN-QUESTIONS.md`), at $0, before any hosted repro:

- (a) What replaces site a's member's Wasm instance at about 422 MB, with no load and no memory pressure?
- (b) Why do the old instance's `Delay` and promise closures still run into the new one?

The bed is `tests/f276bed/` (`run.sh`, `glue.mjs`, `ab.sh`). It uses the site's and the edge's own builds (test-faults,
origin/main `4d783748`, wasm-bindgen 0.2.130, worker 0.8.7) as tests/coldwrite's three site scripts and one edge in
`wrangler dev`, with a real owner, PAT and repository. A git advertisement makes `repo:65536` through the edge, with its
owner. `seedrows.mjs` then puts 150,000 comment rows of 1,800 bytes on each member, BF-62's seed: 451 MB per member,
with equal digests on all three. The last pair of trials ran on a second bed that `run.sh` built from scratch.

**Results:**
- (b) is answered and reproduced in the bed, and a glue-level fix stops it there.
- (a) is not reproduced. At 451 MB and idle, nothing in the bed threw. What started the hosted member's first instance
  is still unmeasured.

## (b): how the loop works

Every export in the generated glue (`index.js`) runs `o()` before it enters wasm, and `s(e)` after any error that is not
a wasm-bindgen catch:

1. An error that leaves wasm through an export (`s`) sets `__instance_terminated` and calls the abort handler. worker
   0.8.7's `on_abort` calls `schedule_reinit()`.
2. The next export call of any kind runs `o()`, which sees the flag and calls `G()`. `G()` makes a new
   `WebAssembly.Instance` and returns, and the call then goes on into the new instance with the arguments it was given.
   No "Reinitializing" line is logged on this path. The shim logs that line only for a `WebAssembly.RuntimeError` it
   sees (`_e`).
3. The calls that reach `o()` after the reset come from the old instance:
   - a `setTimeout` a `worker::Delay` armed (its poll closure);
   - a promise continuation (`js_sys::futures::queue::Queue`'s closure).

   Each carries the old instance's closure pointers. `q()`'s guard throws "Cannot invoke closure from previous WASM
   instance" only when the wrapper was made after the reset. A wrapper made before it passes `o()`, resets nothing,
   and runs the old pointers against the new memory: `memory access out of bounds`, `null function` or `unreachable`.
4. Each of those is a new error through an export. Step 1 runs again, the shim sees the `RuntimeError` and logs
   "Reinitializing", and the loop goes on.

`G()` cancels nothing. The timers and continuations are JS objects in the same isolate, and `Delay` clears its timeout
only on `Drop`, which a reset never runs. This is (b) [measured, bed log below; code read, the glue and
`worker-0.8.7/src/delay.rs`].

## Reproducing the hosted signature

`glue.mjs INJECT=getTime` makes `Date.getTime` throw once in site 0's isolate. That is an import without `catch`, the
way `worker::Date::now` binds it, so its error goes through wasm with no panic and no log line, as on graft-m7w4.
`ab.sh` then drives the group with 1 to 12 parallel loops, each a git advertisement and each member's `/status`
every 1 to 3 s. Each trial ran 12 to 40 s on the 451 MB bed, and each count covers only that trial's log lines:

| Glue | Trials | Trials with a trap (`out of bounds`, `null function`) | Trials with "previous WASM instance" | New instances per trial | Group led after, where read |
| --- | --- | --- | --- | --- | --- |
| worker-build's | 8 | 5 (1 to 3 traps each) | 4 (6, 10, 10 and 10) | 2 in 5 of 8, else 1 | 5 of 5 |
| `FIX=1` | 7 | 0 | 0 | 1 in 7 of 7 | 4 of 4 |

On worker-build's glue the first new instance came from `o()` (stack `G ← o ← Ee`), and then, in the same trial:
- a stale `Delay` closure trapped: `RuntimeError: null function` in `Delay::poll::{closure#0}`, or `memory access out
  of bounds`;
- a second instance followed;
- "Cannot invoke closure from previous WASM instance" came from wrappers made after the reset.

This matches the hosted trace at 02:42:55 to 02:42:56:
1. "names no release seq" (a new instance) on `/status`;
2. "previous WASM instance" 70 ms later;
3. `memory access out of bounds` on `/entries` 0.7 s after that.

An injected `setTimeout` error, which `Delay::poll` unwraps, gives the panic path instead:
1. "Rust panic … delay.rs:59";
2. `unreachable`;
3. a new instance from `o()`;
4. `memory access out of bounds` in the new instance;
5. "Reinitializing" and a third instance.

Hosted logged no panic, so the hosted trigger was an error without a panic, like the `getTime` case.

`FIX=1` rewrites `o()`: once it has made the new instance, it throws instead of letting the call go on. The call that
found the old instance gone fails alone, and no old pointer runs against the new memory. Six of the seven `FIX=1`
trials also bumped the shim's `instanceId` on every new instance, so its proxy rebuilds the `Member` instead of
leaving the old one's handle (hosted logged "Invalid stale object from previous Wasm instance" on `/read` from 02:43,
which this would explain [inference]). In seven of seven trials the fix left one instance, no trap and no stale call.

The evidence for the fix is what did not happen: no trap, no stale call, no second instance. The refusal's own error
line never appeared in the log, so the bed does not show which call it refused. workerd most likely drops it as an
unhandled rejection of a timer or promise callback [inference].

The rewrite is a test of the cause, not a fix to ship: worker-build writes this glue. The fix that ships is below
("The fix"), and the rewrite is kept as its control.

## The fix

`graftyard_lookup::abort` (`decisions/DECISIONS.md`, "`abort-at-entry`") replaces worker's abort handler at every
entry of the site and edge scripts: each `#[event]` and each site Durable Object's `new`. The handler calls one inline JS
import. That import logs "instance terminated: the next entry makes a new instance and rebuilds every object" and sets the
shim's `__worker_init_state.criticalError`. The handler never reinitializes inside a call. Until the next entry, every
export call answers "Module terminated" without entering Wasm. At the next entry the shim logs "Reinitializing Wasm
application", makes the new instance, and rebuilds every Durable Object from storage. Old timers and continuations then
throw "from previous WASM instance" in JS, before they reach Wasm.

**What did not work:**
- `ctx.abort` from the handler. The module belongs to the isolate, not the object, so it gives no new instance. A
  handler that only logged left the isolate terminated: 272 "Module terminated" answers, 36 of them 5xx. Another
  object's `state.abort` from the handler throws "Cannot perform I/O on behalf of a different Durable Object".
- A handler that logged with `console_error!` and set the flag through `Reflect` never took effect: worker's reinit
  ran instead.

**Edgeboot (test builds)** checks the edge's own wasm. `/_bed/terminate` throws through Wasm, and the check requires
the next three requests to answer 200, with one handler line, one reinit and no "Module terminated". The run gave
"terminate: 500, then 200 200 200; handler lines 1, reinits 1, Module terminated 0". Without the handler it gave
500 500 500. Product edgeboot passes with 0 traps.

**Under load:** `load.mjs` sends BF-62's mix: issue comments, issue opens, the repository, issue 1, `git/ref/heads/main`,
and git advertisements. It keeps 24 calls in flight for 20 s on the 451 MB bed, and site 0's `getTime` throws once at
6 s (`trials.sh`, `INJECT=getTime`). The site build is the fix's (`f276-abort`, with F275's narrow reads):

| Trial | 5xx after the throw | New instances | Handler lines | "Module terminated" | Traps | Stale object |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 0 of 90 | 1 | 1 | 1 | 0 | 0 |
| 2 | 0 of 107 | 1 | 1 | 0 | 0 | 0 |
| 3 | 0 of 114 | 1 | 1 | 0 | 0 | 0 |
| 4 | 0 of 98 | 1 | 1 | 0 | 0 | 0 |
| 5 | 0 of 104 | 1 | 1 | 0 | 0 | 0 |
| 6 | 0 of 131 | 1 | 1 | 0 | 0 | 0 |
| 7 | 0 of 107 | 1 | 1 | 0 | 0 | 0 |
| 8 | 0 of 143 | 1 | 1 | 0 | 0 | 0 |

Notes on the table:
- Traps covers `out of bounds`, `null function` and `unreachable`.
- Each trial also logged 12 to 17 "previous WASM instance" errors. Those are the old wrappers refused in JS, which is
  the intended path.
- The git/ref answers are 404 because the bed repository has no `main`.

An earlier run of the same 8 trials, counted before the per-call columns existed, matched this table except in one
trial. That trial gave 3 5xx of 38 calls, each a 503 "every member asked shed the read: overloaded", and 6 "Invalid
stale object" lines. So the window between the throw and the next entry is 0 to 1 "Module terminated" answers per trial
here, and once a few shed reads. It is not a loop.

**Control:** the old build (origin/main `4d783748`) with the `FIX=1` glue, under the same load, ran 4 trials. Each
had 1 new instance, no trap, no stale object and no "previous WASM instance". It gave 8 to 10 5xx per trial, all from
`git/ref/heads/main`: 503 "the repository is too large for this edge's tier read". That is F275, which this build
predates, and the same 503s came before the throw. The old build with worker's glue made its first new instance from
`o()` inside a call, as above.

## (a): not reproduced

- With no load, the 451 MB members logged no error, trap or new instance through the seed, the release and several
  idle minutes.
- Alarms ran the snapshot, hookseq and insights steps, up to 6.7 s for one alarm, all `ok`.
- The hosted member's events before 02:42:29 and in the 80 s before 02:42:55 were all `ok` too: `bench_seed` calls of 2.3 to 3 s each,
  alarms, and `/raft` (Workers Logs, `graft-m7w4-site-a`).
- So whatever threw first on graft-m7w4 is a platform answer the bed does not give. The candidates are an import
  without `catch` (a SQL cursor step, `getTime`, a `Headers` read) or a CPU or storage limit. The hosted logs record
  only "names no release seq" at the new instance.

Finding which one needs a hosted trace that logs each `s()` error with its stack. That is the bed's `glue.mjs`
without `INJECT` on a test-faults site. It would be one hosted row, and needs the lead's GO under the $3 stop. With
the reset fix in place (above), that error fails the calls until the next entry instead of looping the member, so the
question no longer blocks BF-62.

## Also in the bed

All three members went follower after `seedrows.mjs`'s `release`, and stayed so until the next request reached the
edge: a git advertisement put site 0 back in the lead within 2 s. The group has no heartbeat traffic of its own when
idle. This did not trap, and it is not F276.
