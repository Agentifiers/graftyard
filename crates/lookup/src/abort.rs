//! What a terminated Wasm instance does next (F276, `decisions/DECISIONS.md`, "`abort-at-entry`").
//!
//! An error that leaves the module through an export, such as a JS error thrown by an import without `catch`,
//! terminates the instance (wasm-bindgen's `__instance_terminated`) and calls the registered abort handler. worker
//! 0.8.7's handler calls `schedule_reinit`, and the glue then makes the new instance inside the next export call of any
//! kind. When that call is an old instance's `Delay` timer or promise continuation, it runs the old closure pointers
//! against the new memory, traps, and the loop goes on: graft-m7w4's trapping member (`tests/m7/results/f276-bed.md`).
//!
//! `install` replaces that handler with `on_abort`, which never reinitializes inside a call. It logs one line and sets
//! the shim's `criticalError`. Until the next entry (a request, an alarm, or a Durable Object's construction, each
//! through the shim's proxy), every export call answers "Module terminated" without entering the module. At that entry
//! the shim makes the new instance and builds each Durable Object again from its storage, so old wrappers throw "from
//! previous WASM instance" before they reach Wasm instead of trapping. This relies on worker 0.8.7's shim
//! (`criticalError`, then a new instance at the next entry); `tests/edgeboot/run.sh` fails if that stops.

use wasm_bindgen::prelude::wasm_bindgen;

/// Registers `on_abort` as this instance's abort handler. Every entry of a script that runs this crate calls it: the
/// first call into a new instance runs worker's start function, which registers worker's handler again.
pub fn install() {
    wasm_bindgen::handler::set_on_abort(on_abort);
}

// One import and nothing else: the handler runs in a terminated instance, so it passes no string and calls no
// `catch` import, either of which would call back into the module. A body that logged with `console_error!` and set
// the flag through `Reflect` never took effect in local workerd (`tests/m7/results/f276-bed.md`).
#[wasm_bindgen(inline_js = "export function graftyard_instance_terminated() {
  console.error('instance terminated: the next entry makes a new instance and rebuilds every object');
  globalThis.__worker_init_state.criticalError = true;
}")]
extern "C" {
    fn graftyard_instance_terminated();
}

/// The abort handler: wasm-bindgen calls it once the terminated flag is set, so no export call re-enters the module.
fn on_abort() {
    graftyard_instance_terminated();
}
