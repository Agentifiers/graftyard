//! `graftyard evaluation bundle` (`design/DESIGN.md`, "Deployment modes": workerd on customer hardware "is supported
//! only for evaluation, under the `evaluation` flag like `Solo`"; F250). One workerd config, starting from
//! `lifeboat-bundle`'s (`decisions/DECISIONS.md`): the site build as the one writable `Solo` site, the edge build as
//! the only public socket, and the pump (`workers/evaluation/pump.mjs`) for the Cron Trigger and the queue workerd
//! lacks; beside workerd, `graft-blob` holds every bucket over R2's binding protocol and `shard-server` serves the git
//! cache shards on loopback, both started by `start.sh`. No Workflows script and no `graft-ops`: the install has one
//! site, so nothing moves a member, and `LeaveEvaluation` is for a Cloudflare-hosted install.
//!
//! The bundle refuses a genesis the install's anchor does not accept, one without the signed `evaluation` flag, and one
//! whose sites are not exactly site 0 or whose system records are not each `Solo` on site 0.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use graftyard_release::{Genesis, accept_genesis};
use graftyard_types::{PlacementName, SiteId};

use crate::config::{InstallToml, Res, hex};
use crate::lifeboat::{capnp, loopback, pin_state, relative, sh, workerd_version, write_secret};

/// What an evaluation install's genesis must say before it runs on workerd: the signed `evaluation` flag, one site,
/// site 0, and every system chain `Solo` on it.
pub fn check(g: &Genesis) -> Res<()> {
    if !g.evaluation {
        return Err("the genesis has no evaluation flag: workerd on customer hardware runs evaluation installs only \
                    (graftyard init --evaluation)"
            .into());
    }
    let sites: Vec<SiteId> = g.sites.iter().map(|s| s.id).collect();
    if sites != [SiteId(0)] {
        return Err(format!("the genesis names sites {sites:?}: an evaluation bundle runs site 0 alone"));
    }
    for (chain, r) in &g.placements {
        if r.name != PlacementName::Solo || r.sites.as_slice() != [SiteId(0)] {
            return Err(format!("{chain:?} is {:?} on {:?}, not Solo on site 0", r.name, r.sites));
        }
    }
    Ok(())
}

pub struct BundleArgs<'a> {
    /// The signed genesis, which the edge binds (`GRAFTYARD_GENESIS_SIGNED`) and `graftyard install` posts.
    pub genesis: &'a Path,
    /// The release's `site/`, `edge/` and `evaluation/` builds: the site and edge from `worker-build --release`,
    /// `evaluation/` holding `pump.mjs` and `egress.mjs`.
    pub builds: &'a Path,
    /// The edge's public listen address, such as `*:8080`.
    pub listen: &'a str,
    /// The pump's loopback socket, which `start.sh` calls to arm the first tick.
    pub pump: &'a str,
    /// `graft-blob`'s loopback address and root.
    pub blob: &'a str,
    pub blob_root: &'a Path,
    /// The `shard-server` binary, its loopback address, and its repositories.
    pub shard: &'a Path,
    pub shard_listen: &'a str,
    pub shard_data: &'a Path,
    /// The release's pinned workerd binary.
    pub workerd: &'a str,
    /// Where workerd keeps the Durable Objects: fresh for each workerd version.
    pub state: &'a Path,
    /// The formats the edge sends, `FORMATS_ENABLED`.
    pub formats: &'a str,
    pub out: &'a Path,
}

/// The fewest open files `start.sh` starts with: each `Member` keeps a SQLite file open [guess, as `lifeboat-bundle`'s
/// floor].
const OPEN_FILES: u64 = 65_536;

pub fn bundle(config: &Path, a: BundleArgs<'_>) -> Res<()> {
    let t = InstallToml::load(config)?;
    let bytes = fs::read(a.genesis).map_err(|e| format!("{}: {e}", a.genesis.display()))?;
    let g = accept_genesis(&t.anchor()?, &bytes).map_err(|e| format!("refused ({}): {e}", e.variant()))?;
    check(&g)?;
    for (flag, addr) in [("--pump", a.pump), ("--blob", a.blob), ("--shard-listen", a.shard_listen)] {
        if !loopback(addr) {
            return Err(format!("{flag} {addr}: listens on a loopback address only"));
        }
    }
    for b in ["site/index.js", "site/index_bg.wasm", "edge/index.js", "edge/index_bg.wasm", "evaluation/pump.mjs"] {
        if !a.builds.join(b).exists() {
            return Err(format!("{} is missing", a.builds.join(b).display()));
        }
    }
    if !a.shard.exists() {
        return Err(format!("{}: no shard-server", a.shard.display()));
    }
    for d in [a.state, a.blob_root, a.shard_data] {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let version = workerd_version(a.workerd)?;
    pin_state(a.state, &version)?;

    let base = a.out.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let embed = |p: &Path| relative(base, p).map(|r| format!("embed {}", capnp(&r)));
    let text = |name: &str, v: &str| format!("    (name = {}, text = {}),\n", capnp(name), capnp(v));
    let sites = serde_json::to_string(&g.sites).map_err(|e| e.to_string())?;
    let anchor = text("GRAFTYARD_INSTALL", &t.install) + &text("GRAFTYARD_CUSTOMER_KEY", &t.customer_key);
    let common = text("GRAFTYARD_SITES", &sites) + &anchor + &text("GRAFTYARD_GENESIS_SIGNED", &hex(&bytes));
    let wasm = |b: &str| -> Res<String> {
        let d = a.builds.join(b);
        Ok(format!(
            "  modules = [\n    (name = \"index.js\", esModule = {}),\n    (name = \"index_bg.wasm\", wasm = {}),\n  ],\n",
            embed(&d.join("index.js"))?,
            embed(&d.join("index_bg.wasm"))?
        ))
    };
    let js = |f: &str| -> Res<String> {
        Ok(format!(
            "  modules = [ (name = {}, esModule = {}) ],\n",
            capnp(f),
            embed(&a.builds.join("evaluation").join(f))?
        ))
    };
    let compat = "  compatibilityDate = \"2026-10-01\",\n";
    let classes = [
        ("MEMBER", "Member"),
        ("REGISTRY", "Registry"),
        ("SHARD", "GitShard"),
        ("HOOKSEQ", "HookSequencer"),
        ("SEARCH", "SearchShard"),
        ("INBOX", "Inbox"),
        ("LOGRELAY", "LogRelay"),
        ("BROKER", "RunnerBroker"),
        ("RATE", "RateCounter"),
    ];
    let unique = &t.install.to_lowercase();
    let own: String =
        classes.iter().map(|(b, c)| format!("    (name = \"{b}_0\", durableObjectNamespace = \"{c}\"),\n")).collect();
    let theirs: String = classes
        .iter()
        .map(|(b, c)| {
            format!("    (name = \"{b}_0\", durableObjectNamespace = (serviceName = \"site\", className = \"{c}\")),\n")
        })
        .collect();
    let namespaces: String = classes
        .iter()
        .map(|(_, c)| {
            format!("    (className = \"{c}\", uniqueKey = {}, enableSql = true),\n", capnp(&format!("{unique}-{c}")))
        })
        .collect();
    let shard_origin = format!("http://{}", a.shard_listen);
    let config = format!(
        r#"# Written by `graftyard evaluation bundle`: an evaluation install on workerd, site 0 alone (F250). Start it with
# start.sh beside it.
using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "edge", worker = .edge),
    (name = "site", worker = .site),
    (name = "pump", worker = .pump),
    (name = "egress", worker = .egress),
    (name = "bucket0", external = (address = {blob}, http = (injectRequestHeaders = [(name = "x-graft-bucket", value = "site-0")]))),
    (name = "shard", external = (address = {shard}, http = ())),
    (name = "state", disk = (path = {state}, writable = true)),
    (name = "internet", network = (allow = ["public"], tlsOptions = (trustBrowserCas = true))),
  ],
  sockets = [
    (name = "edge", address = {listen}, http = (), service = "edge"),
    (name = "pump", address = {pump}, http = (), service = "pump"),
  ],
);
const site :Workerd.Worker = (
{site_modules}{compat}  bindings = [
    (name = "SITE_ID", text = "0"),
{common}    (name = "SHARD_URL", text = {shard_origin}),
    (name = "SHARD_INSTANCE", text = "lite"),
    (name = "BUCKET_0", r2Bucket = "bucket0"),
    (name = "PRSYNC", queue = "pump"),
    (name = "SITE", service = "site"),
{own}  ],
  durableObjectNamespaces = [
{namespaces}  ],
  durableObjectStorage = (localDisk = "state"),
  globalOutbound = "egress",
);
const edge :Workerd.Worker = (
{edge_modules}{compat}  bindings = [
{common}    (name = "HOST", text = {host}),
    (name = "PLAN", text = "pro"),
    (name = "SSH_OPTION", text = "off"),
    (name = "FORMATS_ENABLED", text = {formats}),
    (name = "BUCKET_0", r2Bucket = "bucket0"),
{theirs}  ],
);
const pump :Workerd.Worker = (
{pump_modules}{compat}  compatibilityFlags = ["service_binding_extra_handlers"],
  bindings = [
    (name = "SITE", service = "site"),
    (name = "PUMP", durableObjectNamespace = "Pump"),
  ],
  durableObjectNamespaces = [ (className = "Pump", uniqueKey = {pump_key}) ],
  durableObjectStorage = (localDisk = "state"),
);
const egress :Workerd.Worker = (
{egress_modules}{compat}  bindings = [
    (name = "SHARD_ORIGIN", text = {shard_origin}),
    (name = "SHARD", service = "shard"),
  ],
);
"#,
        blob = capnp(a.blob),
        shard = capnp(a.shard_listen),
        state = capnp(&canonical(a.state)?),
        listen = capnp(a.listen),
        pump = capnp(a.pump),
        site_modules = wasm("site")?,
        edge_modules = wasm("edge")?,
        pump_modules = js("pump.mjs")?,
        egress_modules = js("egress.mjs")?,
        shard_origin = capnp(&shard_origin),
        host = capnp(&t.zone),
        formats = capnp(a.formats),
        pump_key = capnp(&format!("{unique}-pump")),
    );
    write_secret(a.out, &config)?;
    let name = a.out.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or("--out names no file")?;
    let start = base.join("start.sh");
    let script = start_script(&StartArgs {
        config: &name,
        state: &canonical(a.state)?,
        workerd: a.workerd,
        version: &version,
        blob: a.blob,
        blob_bin: &sibling("graft-blob")?,
        blob_root: &canonical(a.blob_root)?,
        shard: &canonical(a.shard)?,
        shard_listen: a.shard_listen,
        shard_data: &canonical(a.shard_data)?,
        pump: a.pump,
    });
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o700)
        .open(&start)
        .and_then(|mut f| f.write_all(script.as_bytes()))
        .map_err(|e| format!("{}: {e}", start.display()))?;
    println!(
        "wrote {} (0600) and {}: an evaluation install on {version}, site 0 alone, no region-loss guarantee and no \
         SLO. Start it with start.sh, then `graftyard install --genesis {} --edge http://<listen>`",
        a.out.display(),
        start.display(),
        a.genesis.display()
    );
    Ok(())
}

fn canonical(p: &Path) -> Res<String> {
    Ok(fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()))?.display().to_string())
}

/// `graft-blob` beside this binary, as a release ships them.
fn sibling(name: &str) -> Res<String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let p = me.with_file_name(name);
    if !p.exists() {
        return Err(format!("{}: no {name} beside graftyard", p.display()));
    }
    Ok(p.display().to_string())
}

struct StartArgs<'a> {
    config: &'a str,
    state: &'a str,
    workerd: &'a str,
    version: &'a str,
    blob: &'a str,
    blob_bin: &'a str,
    blob_root: &'a str,
    shard: &'a str,
    shard_listen: &'a str,
    shard_data: &'a str,
    pump: &'a str,
}

/// `start.sh`: refuses a workerd other than the pinned one and a state another version wrote, raises the open-file
/// limit, starts `graft-blob` and `shard-server` on loopback, then workerd (`--experimental`, for the pump's
/// `service_binding_extra_handlers`), calls the pump once so its alarm runs, and stops the others when any exits, so
/// the host's supervisor restarts all three.
fn start_script(a: &StartArgs<'_>) -> String {
    format!(
        r#"#!/bin/bash
# Written by `graftyard evaluation bundle`: graft-blob, shard-server and workerd for an evaluation install.
cd "$(dirname "$0")" || exit 1
wd=${{WORKERD:-{workerd}}}
pin={version}
have=$("$wd" --version 2>/dev/null)
if [ "$have" != "$pin" ]; then
  echo "evaluation: $wd is ${{have:-no workerd}}, not the bundle's pinned $pin" >&2
  exit 1
fi
held=$(cat {state}/WORKERD_VERSION 2>/dev/null)
if [ "$held" != "$pin" ]; then
  echo "evaluation: the state directory holds ${{held:-an unknown workerd}}'s objects, not $pin's" >&2
  exit 1
fi
ulimit -n "$(ulimit -Hn)" 2>/dev/null
have=$(ulimit -n)
if [ "$have" != unlimited ] && [ "$have" -lt {files} ]; then
  echo "evaluation: the open-file limit is $have, under {files}: raise the hard limit and start again" >&2
  exit 1
fi
{blob_bin} --root {blob_root} --listen {blob} &
bp=$!
GRAFT_DATA={shard_data} GRAFT_LISTEN={shard_listen} {shard} &
sp=$!
"$wd" serve {config} --experimental &
wp=$!
trap 'kill $bp $sp $wp 2>/dev/null' EXIT INT TERM
for _ in $(seq 60); do curl -s -m 2 -o /dev/null http://{pump}/status && break; sleep 0.5; done
wait -n $bp $sp $wp
"#,
        workerd = sh(a.workerd),
        version = sh(a.version),
        state = sh(a.state),
        files = OPEN_FILES,
        blob_bin = sh(a.blob_bin),
        blob_root = sh(a.blob_root),
        blob = sh(a.blob),
        shard_data = sh(a.shard_data),
        shard_listen = sh(a.shard_listen),
        shard = sh(a.shard),
        config = sh(a.config),
        pump = a.pump,
    )
}

#[cfg(test)]
mod tests {
    use graftyard_release::{ReleaseEntry, SignedEntry};
    use graftyard_types::{PlacementName, SiteId, SystemChain};

    use super::check;
    use crate::config::InstallToml;
    use crate::genesis::sign;
    use crate::genesis::tests::{install_toml, key_file, make_genesis, scratch};

    /// The genesis an install of `sites` sites signs, with or without the flag.
    fn genesis(sites: usize, evaluation: bool) -> graftyard_release::Genesis {
        let dir = scratch();
        let config = install_toml(&dir, &[7; 32]);
        let mut t = InstallToml::load(&config).unwrap();
        t.evaluation = evaluation;
        t.sites.truncate(sites);
        t.save(&config).unwrap();
        let unsigned = make_genesis(&dir, &config, "genesis.unsigned");
        let signed = dir.join("genesis.signed");
        sign(&unsigned, &signed, &key_file(&dir, "customer.key", &[7; 32], false), None).unwrap();
        let e = SignedEntry::decode(&std::fs::read(&signed).unwrap()).unwrap();
        let ReleaseEntry::Genesis(g) = e.body else { panic!("not a genesis") };
        *g
    }

    /// An evaluation install's genesis on site 0 passes; without the flag, with a second site, or with any system
    /// record not `Solo` on site 0 it is refused, naming what to fix.
    #[test]
    fn the_bundle_takes_only_a_flagged_genesis_on_site_0_alone() {
        let g = genesis(1, true);
        check(&g).unwrap();
        let e = check(&genesis(3, false)).unwrap_err();
        assert!(e.contains("no evaluation flag"), "{e}");
        let mut two = g.clone();
        two.sites.push(genesis(3, false).sites[1].clone());
        assert!(check(&two).unwrap_err().contains("site 0 alone"));
        let mut moved = g.clone();
        moved.sites[0].id = SiteId(1);
        assert!(check(&moved).unwrap_err().contains("site 0 alone"));
        for c in [SystemChain::Release, SystemChain::Names, SystemChain::Tokens, SystemChain::Ids] {
            let mut tri = g.clone();
            let r = &mut tri.placements.iter_mut().find(|(x, _)| *x == c).unwrap().1;
            r.name = PlacementName::Tri;
            assert!(check(&tri).unwrap_err().contains(&format!("{c:?} is Tri")), "{c:?}");
            let mut elsewhere = g.clone();
            elsewhere.placements.iter_mut().find(|(x, _)| *x == c).unwrap().1.sites[0] = SiteId(1);
            assert!(check(&elsewhere).unwrap_err().contains("not Solo on site 0"), "{c:?}");
        }
    }
}
