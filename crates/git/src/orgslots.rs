//! Per-org concurrency caps in the controller (`design/AGENT-LAYER.md`, "Failure modes", controller noisy-tenant;
//! `build/BUILD-PLAN.md`, AM3-WP6 and LF-19's "3 tasks for an org capped at 2"), pure. `graft-controller` keeps one
//! `OrgSlots` Durable Object per org, named by the base owner's login in lower case, and this is the ledger it stores.
//!
//! - **Leases.** At most `cap` tasks hold a lease at once. A `TaskBox` asks before each Sandbox start that follows no
//!   running one (its first start, and a resume after a hold or a pause), renews at every `HEARTBEAT` while it runs,
//!   and releases its lease when its task is final, held, or paused.
//! - **Order.** An ask that finds no room waits in line, first come, first served by the time of its first ask; a
//!   refused ask leaves the task queued, and its box asks again at its next alarm. A slot is granted only to an asker
//!   with fewer waiters ahead of it than free slots, so a later ask never overtakes an earlier one. A task that holds
//!   a lease keeps it on renew whatever the line.
//! - **Expiry.** A lease not renewed for `LEASE_TTL`, and a waiter that has not asked again for as long, is dropped at
//!   the next ask, so a lost `TaskBox` cannot hold a slot, or a place in line, for ever.
//! - **Caps.** From the controller variable `ORG_CONCURRENCY`, `{"default": n, "<org login>": n}` (`org_cap`). No
//!   variable, or no entry for the org and no `default`, is no cap: every ask is granted.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::taskbox::HEARTBEAT;

/// How long a lease or a place in line lasts without a renewal [guess]: three missed heartbeats, so one slow alarm
/// does not drop a running task's lease, and a lost box frees its slot within about 90 s.
pub const LEASE_TTL: Duration = Duration::from_secs(3 * HEARTBEAT.as_secs());

/// One org's ledger, as its object stores it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgSlots {
    /// The tasks holding a slot, and when each last asked (ms).
    pub held: Vec<(Box<str>, u64)>,
    /// The tasks waiting, in order of their first ask: the task, its first ask, and its last (ms).
    pub waiting: Vec<(Box<str>, u64, u64)>,
}

/// The answer to an ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Slot {
    Granted,
    /// No room: `ahead` waiters asked first.
    Wait {
        ahead: usize,
    },
}

impl OrgSlots {
    /// Drops every lease and waiter not renewed within `LEASE_TTL` of `now`.
    pub fn expire(&mut self, now: u64) {
        let live = |at: u64| now.saturating_sub(at) < LEASE_TTL.as_millis() as u64;
        self.held.retain(|(_, at)| live(*at));
        self.waiting.retain(|(_, _, at)| live(*at));
    }

    /// `task` asks for a slot at `now` under `cap` (`None`: no cap), or renews the one it holds.
    pub fn ask(&mut self, task: &str, cap: Option<u32>, now: u64) -> Slot {
        self.expire(now);
        if let Some(l) = self.held.iter_mut().find(|(t, _)| **t == *task) {
            l.1 = now;
            return Slot::Granted;
        }
        let at = match self.waiting.iter().position(|(t, ..)| **t == *task) {
            Some(i) => {
                self.waiting[i].2 = now;
                i
            }
            None => {
                self.waiting.push((task.into(), now, now));
                self.waiting.len() - 1
            }
        };
        let free = cap.map_or(usize::MAX, |c| (c as usize).saturating_sub(self.held.len()));
        if at < free {
            self.waiting.remove(at);
            self.held.push((task.into(), now));
            Slot::Granted
        } else {
            Slot::Wait { ahead: at }
        }
    }

    /// A running `task` renews its lease at `now`. It holds one afterwards whatever the cap: its Sandbox already runs,
    /// and a ledger that lost the lease (an expiry after slow alarms, or a reset object) learns of it again, so new
    /// asks see it counted.
    pub fn renew(&mut self, task: &str, now: u64) {
        self.expire(now);
        self.waiting.retain(|(t, ..)| **t != *task);
        match self.held.iter_mut().find(|(t, _)| **t == *task) {
            Some(l) => l.1 = now,
            None => self.held.push((task.into(), now)),
        }
    }

    /// `task` gives up its slot or its place in line.
    pub fn release(&mut self, task: &str) {
        self.held.retain(|(t, _)| **t != *task);
        self.waiting.retain(|(t, ..)| **t != *task);
    }
}

/// The cap of `org` under `ORG_CONCURRENCY` (`config`, `None` when the variable is not set): the org's own entry,
/// matched without case, else `default`, else none. Every value must be a whole number of at least 1; anything else
/// is refused with the reason.
pub fn org_cap(config: Option<&str>, org: &str) -> Result<Option<u32>, String> {
    let Some(config) = config else { return Ok(None) };
    let v: serde_json::Value = serde_json::from_str(config).map_err(|e| format!("ORG_CONCURRENCY is not JSON: {e}"))?;
    let map = v.as_object().ok_or("ORG_CONCURRENCY is not a JSON object")?;
    let mut caps = map.iter().map(|(k, v)| match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
        Some(n) if n >= 1 => Ok((k.as_str(), n)),
        _ => Err(format!("ORG_CONCURRENCY's {k:?} is not a whole number of at least 1")),
    });
    let caps: Vec<(&str, u32)> = caps.by_ref().collect::<Result<_, _>>()?;
    let own = caps.iter().find(|(k, _)| *k != "default" && k.eq_ignore_ascii_case(org));
    Ok(own.or_else(|| caps.iter().find(|(k, _)| *k == "default")).map(|(_, n)| *n))
}
