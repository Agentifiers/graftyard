//! The vault's and `graft-runners`' status as `graft-ops` reads it (`decisions/DECISIONS.md`, "`status-pull`"; the
//! lead's ruling (d) on M7-WP12's remainder). Each Worker lives in an account the install's pager cannot reach, so
//! each answers a token-gated `GET /status` with the JSON below, and the install's `graft-ops` reads both on its
//! minute cron and pages through its own pager (`pager-from-ae`). A status that cannot be read, or that is stale, pages
//! as a lag would, so a stopped Worker or a broken token is seen the way a heartbeat would show it. Pure: the Workers
//! hosts make the calls.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The header a status read carries: `Authorization: Bearer <STATUS_TOKEN>`.
pub const AUTHORIZATION: &str = "authorization";
/// A vault that trails the feed this far, with feed pages left unread, pages [guess], as the vault's own log line
/// alarms (`graftyard_vault::LAG_ALARM_MS`).
pub const VAULT_LAG_ALARM_MS: u64 = 5 * 60_000;
/// A vault status older than this pages as stale: ten of its minute crons [guess].
pub const VAULT_STALE_MS: u64 = 10 * 60_000;
/// A `graft-runners` status older than this pages as stale: four of its 5-minute sweeps [guess].
pub const RUNNERS_STALE_MS: u64 = 20 * 60_000;
/// How often one `graft-ops` isolate repeats a page whose cause lasts (unread, stale, lag, a failed pass, a vCPU
/// stop) [guess], as the account vCPU page repeats.
pub const REPEAT_MS: u64 = 60 * 60_000;

/// Whether a status request's `Authorization` header carries `want` as its bearer token, compared in constant time.
/// An empty `want` admits nothing.
pub fn token_ok(want: &str, header: Option<&str>) -> bool {
    let got = header.and_then(|h| h.strip_prefix("Bearer ")).unwrap_or("");
    !want.is_empty() && got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

/// What the vault's last invocation saw (`workers/vault`, `status`), written to its unlocked `state/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultStatus {
    /// When the invocation ended, ms since the epoch.
    pub at: u64,
    /// How far the newest stored feed object trails `at`, by its minute; `None` before the first. Kept for the
    /// operator, never paged: an install that commits nothing writes no feed object, so this grows on an idle install.
    pub lag_ms: Option<u64>,
    /// How far the vault trailed the feed in this invocation: the largest `lag_ms` of a pass that stopped at its page
    /// bound with feed pages left unread; `None` when every pass read the feed to its end. This is what pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind_ms: Option<u64>,
    /// Copies the install could no longer serve, and repository rows that did not decode, since the vault began, as
    /// the invocation's last pass that ran read them: 0 when its first pass failed (the error says why), which pages
    /// nothing new, since a total pages once.
    pub missed: u64,
    pub undecoded: u64,
    /// The pass's error, when one stopped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What `graft-runners`' passes saw (`workers/runners`, the `RunnerBox` named `status`): the last pass, and the newest
/// pass that skipped starts at `RUNNER_VCPU_STOP_PCT`, which the object keeps when a later pass skipped none, so a
/// webhook pass's stop is not hidden by the sweep after it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnersStatus {
    /// When the last pass ended, ms since the epoch.
    pub at: u64,
    /// The last pass's errors (a failed demand read, register, start, delete or destroy).
    pub errors: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<VcpuStop>,
}

/// A pass that skipped starts: when, how many, and the runner account's hosted vCPU against its limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcpuStop {
    pub at: u64,
    pub skipped: u32,
    pub used_vcpu: u32,
    pub account_vcpu: u32,
}

/// One page a status read raises: its key, its line, and whether it repeats every `REPEAT_MS` while its cause lasts
/// (`false`: once per isolate, for a count that only grows).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    pub key: String,
    pub line: String,
    pub repeat: bool,
}

fn alarm(key: impl Into<String>, line: String, repeat: bool) -> Alarm {
    Alarm { key: key.into(), line, repeat }
}

/// The vault's pages from one read at `now`: unread, stale, trailing the feed past `VAULT_LAG_ALARM_MS` with pages
/// left unread, a failed pass, and each new total of missed copies or undecodable rows. A healthy or idle vault pages
/// nothing; a vault that stops passing pages as stale.
pub fn vault_alarms(read: Result<VaultStatus, String>, now: u64) -> Vec<Alarm> {
    let s = match read {
        Ok(s) => s,
        Err(e) => return vec![alarm("vault unread", format!("PAGE graft-ops: vault status unread: {e}"), true)],
    };
    let age = now.saturating_sub(s.at);
    if age > VAULT_STALE_MS {
        return vec![alarm(
            "vault stale",
            format!("PAGE graft-ops: vault status is {} s old: no vault invocation finished since", age / 1000),
            true,
        )];
    }
    let mut out = Vec::new();
    if let Some(l) = s.behind_ms.filter(|l| *l > VAULT_LAG_ALARM_MS) {
        let line = format!("PAGE graft-ops: the vault trails the feed by {} s with feed pages left unread", l / 1000);
        out.push(alarm("vault lag", line, true));
    }
    if let Some(e) = &s.error {
        out.push(alarm("vault error", format!("PAGE graft-ops: the vault's last pass failed: {e}"), true));
    }
    if s.missed > 0 {
        out.push(alarm(
            format!("vault missed {}", s.missed),
            format!("PAGE graft-ops: the vault missed {} copies", s.missed),
            false,
        ));
    }
    if s.undecoded > 0 {
        let line = format!("PAGE graft-ops: the vault could not decode {} repository rows", s.undecoded);
        out.push(alarm(format!("vault undecoded {}", s.undecoded), line, false));
    }
    out
}

/// `graft-runners`' pages from one read at `now`: unread, stale, and starts stopped at the account's vCPU by a pass
/// within the last `RUNNERS_STALE_MS`.
pub fn runners_alarms(read: Result<RunnersStatus, String>, now: u64) -> Vec<Alarm> {
    let s = match read {
        Ok(s) => s,
        Err(e) => return vec![alarm("runners unread", format!("PAGE graft-ops: runners status unread: {e}"), true)],
    };
    let age = now.saturating_sub(s.at);
    if age > RUNNERS_STALE_MS {
        let line = format!("PAGE graft-ops: graft-runners status is {} s old: no pass finished since", age / 1000);
        return vec![alarm("runners stale", line, true)];
    }
    match s.stop.filter(|x| now.saturating_sub(x.at) <= RUNNERS_STALE_MS) {
        Some(x) => {
            let line = format!(
                "PAGE graft-ops: graft-runners skipped {} starts at {} of {} runner-account vCPU",
                x.skipped, x.used_vcpu, x.account_vcpu
            );
            vec![alarm("runners vcpu", line, true)]
        }
        None => Vec::new(),
    }
}

/// Whether `a` pages now, given the isolate's `paged` times by key: a repeating alarm every `REPEAT_MS`, any other
/// once. Records the page; at `ONCE_MAX` keys it forgets them all, as `pager::Once` does.
pub fn due(paged: &mut BTreeMap<String, u64>, a: &Alarm, now: u64) -> bool {
    let go = match paged.get(&a.key) {
        None => true,
        Some(at) => a.repeat && now.saturating_sub(*at) >= REPEAT_MS,
    };
    if go {
        if paged.len() >= crate::pager::ONCE_MAX {
            paged.clear();
        }
        paged.insert(a.key.clone(), now);
    }
    go
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000_000;

    fn vault(at: u64) -> VaultStatus {
        VaultStatus { at, lag_ms: Some(30_000), behind_ms: None, missed: 0, undecoded: 0, error: None }
    }

    fn keys(a: &[Alarm]) -> Vec<&str> {
        a.iter().map(|a| a.key.as_str()).collect()
    }

    #[test]
    fn only_the_status_token_as_a_bearer_reads() {
        assert!(token_ok("s3cret", Some("Bearer s3cret")));
        for bad in [None, Some("s3cret"), Some("Bearer s3cre"), Some("Bearer s3cret "), Some("bearer s3cret")] {
            assert!(!token_ok("s3cret", bad), "{bad:?}");
        }
        assert!(!token_ok("", Some("Bearer ")), "an unset token admits nothing");
    }

    #[test]
    fn a_healthy_vault_pages_nothing_and_each_fault_its_own_key() {
        assert!(vault_alarms(Ok(vault(NOW - 60_000)), NOW).is_empty());
        let unread = vault_alarms(Err("HTTP 401".into()), NOW);
        assert_eq!(unread[0].line, "PAGE graft-ops: vault status unread: HTTP 401");
        assert_eq!(keys(&vault_alarms(Ok(vault(NOW - VAULT_STALE_MS - 1)), NOW)), ["vault stale"]);
        assert!(vault_alarms(Ok(vault(NOW - VAULT_STALE_MS)), NOW).is_empty(), "at the bound is not stale");
        let behind = VaultStatus { lag_ms: Some(40_000), behind_ms: Some(VAULT_LAG_ALARM_MS + 1), ..vault(NOW) };
        assert_eq!(keys(&vault_alarms(Ok(behind), NOW)), ["vault lag"], "trailing the feed pages, however it ended");
        let at_bound = VaultStatus { behind_ms: Some(VAULT_LAG_ALARM_MS), ..vault(NOW) };
        assert!(vault_alarms(Ok(at_bound), NOW).is_empty());
        let counts = VaultStatus { missed: 6, undecoded: 1, error: Some("401".into()), ..vault(NOW) };
        assert_eq!(keys(&vault_alarms(Ok(counts), NOW)), ["vault error", "vault missed 6", "vault undecoded 1"]);
    }

    /// An install that committed nothing for 30 minutes: its newest feed object is 30 minutes old, and the vault's
    /// passes read the feed to its end every minute. Nothing pages, on any read, however long it stays idle.
    #[test]
    fn an_idle_install_pages_nothing() {
        let mut paged = BTreeMap::new();
        for minute in 0..120 {
            let now = NOW + minute * 60_000;
            let idle = VaultStatus { lag_ms: Some(30 * 60_000 + minute * 60_000), ..vault(now - 20_000) };
            for a in vault_alarms(Ok(idle), now) {
                assert!(!due(&mut paged, &a, now), "minute {minute} paged {}", a.line);
            }
        }
        assert!(paged.is_empty());
    }

    #[test]
    fn runners_page_on_a_recent_vcpu_stop_unread_or_stale() {
        let s = RunnersStatus { at: NOW - 60_000, errors: 2, stop: None };
        assert!(runners_alarms(Ok(s.clone()), NOW).is_empty(), "errors alone do not page");
        let stop = VcpuStop { at: NOW - 3 * 60_000, skipped: 5, used_vcpu: 28, account_vcpu: 40 };
        let later = RunnersStatus { stop: Some(stop), ..s.clone() };
        assert_eq!(
            runners_alarms(Ok(later.clone()), NOW)[0].line,
            "PAGE graft-ops: graft-runners skipped 5 starts at 28 of 40 runner-account vCPU"
        );
        let old = RunnersStatus { stop: Some(VcpuStop { at: NOW - RUNNERS_STALE_MS - 1, ..stop }), ..later };
        assert!(runners_alarms(Ok(old), NOW).is_empty(), "a stop past the window has cleared");
        assert_eq!(
            keys(&runners_alarms(Ok(RunnersStatus { at: NOW - RUNNERS_STALE_MS - 1, ..s }), NOW)),
            ["runners stale"]
        );
        assert_eq!(keys(&runners_alarms(Err("no answer".into()), NOW)), ["runners unread"]);
    }

    #[test]
    fn a_lasting_cause_repeats_hourly_and_a_count_pages_once_per_total() {
        let mut paged = BTreeMap::new();
        let unread = &vault_alarms(Err("x".into()), NOW)[0];
        assert!(due(&mut paged, unread, NOW));
        assert!(!due(&mut paged, unread, NOW + REPEAT_MS - 1));
        assert!(due(&mut paged, unread, NOW + REPEAT_MS));
        let six = &vault_alarms(Ok(VaultStatus { missed: 6, ..vault(NOW) }), NOW)[0];
        assert!(due(&mut paged, six, NOW));
        assert!(!due(&mut paged, six, NOW + 10 * REPEAT_MS), "the same total never pages again");
        let seven = &vault_alarms(Ok(VaultStatus { missed: 7, ..vault(NOW) }), NOW)[0];
        assert!(due(&mut paged, seven, NOW), "a new total pages");
    }
}
