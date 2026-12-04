//! Managed cells (`design/DESIGN.md`, Shape, "Managed cells"; `decisions/DECISIONS.md`, "`front-cells`"): which cell
//! a request on the front edge belongs to. Pure: the front edge reads the owner's `Placement` row and the installation
//! row itself, and asks this module what to read and which cell the answer names.
//!
//! A request names its cell by an owner login (`/repos/{o}/...`, git, LFS, raw, codeload, uploads, `/users/{o}`,
//! `/orgs/{o}`), by a repository id (`/repositories/{id}/...`, the form every `link` header writes, and LFS transfer
//! URLs), by an account id (`/user/{id}`), by an installation id (`/app/installations/{id}/...`), or by its caller
//! (`/user`, `/installation/...`, GraphQL). Every other path (`/meta`, `/rate_limit`, OAuth, the front's own install
//! operations) is the front's own.

use graftyard_types::{DbId, PlacementRecord, SiteTable};
use serde::Deserialize;

use crate::Endpoint;

/// What a request's cell is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKey<'p> {
    /// The owner's login: its `Names` login row, then its `Placement` row.
    Login(&'p str),
    /// A repository id: its cell bits.
    Repo(i64),
    /// An account id: its cell bits, or its `Placement` row when they are the front's own.
    Account(i64),
    /// An installation id: its cell bits, or its owner's `Placement` row when they are the front's own.
    Installation(i64),
    /// The caller's own account or installation, from its credential.
    Caller,
}

/// The repository-scoped prefix of the agent API, whose routes name their owner as REST's do.
const AGENTS_REPOS: &str = "/api/graftyard/v1/repos/";

/// The cell key of a request the front edge took apart: its endpoint on the install's host, and its full path for the
/// agent API, which is not an endpoint. `None` for a request the front serves itself.
pub fn cell_key<'p>(endpoint: Option<Endpoint<'p>>, path: &'p str) -> Option<CellKey<'p>> {
    if let Some(rest) = path.strip_prefix(AGENTS_REPOS) {
        return rest.split('/').next().filter(|o| !o.is_empty()).map(CellKey::Login);
    }
    // The rest of `/api/graftyard/` is the install's own (its `Release` entries, tokens, export), which the bare host
    // would otherwise read as repository `api/graftyard`, and so are the web app's assets.
    if path.starts_with("/api/graftyard/") || path.starts_with("/assets/") {
        return None;
    }
    match endpoint? {
        Endpoint::Rest(p) | Endpoint::Uploads(p) => rest_key(p),
        Endpoint::Graphql => Some(CellKey::Caller),
        Endpoint::Repo { owner, .. }
        | Endpoint::Lfs { owner, .. }
        | Endpoint::Raw { owner, .. }
        | Endpoint::Codeload { owner, .. } => login(owner),
        Endpoint::Objects(p) => p.split('/').next()?.parse().ok().map(CellKey::Repo),
        Endpoint::Status | Endpoint::OAuth(_) | Endpoint::Web(_) => None,
    }
}

/// An owner's login key. No login starts with `_`, so `/_t/ui/`, `/_bed/`, `/_services/` and the like are the
/// install's own paths, not an owner's.
fn login(owner: &str) -> Option<CellKey<'_>> {
    (!owner.is_empty() && !owner.starts_with('_')).then_some(CellKey::Login(owner))
}

fn rest_key(p: &str) -> Option<CellKey<'_>> {
    let segs: Vec<&str> = p.trim_end_matches('/').split('/').skip(1).collect();
    match segs.as_slice() {
        ["repos", owner, ..] | ["users", owner, ..] | ["orgs", owner, ..] => login(owner),
        ["repositories", id, ..] => id.parse().ok().map(CellKey::Repo),
        ["user", id] if id.bytes().all(|b| b.is_ascii_digit()) => id.parse().ok().map(CellKey::Account),
        ["user", ..] | ["installation", ..] => Some(CellKey::Caller),
        ["app", "installations", id, ..] => id.parse().ok().map(CellKey::Installation),
        _ => None,
    }
}

/// One cell the front routes to: its cell bits, the account its sites are in (the front's `GRAFTYARD_SITES` lists
/// them as `Https` sites of that account), and the host of its edge Worker. With the cell's trust anchor (`install`,
/// `customer_key`, as the cell's own scripts carry them) and its edge's script name (`script`), the front also reads
/// the cell's `Release` view and pins the cell's edge while its `Pointers.edge` is `Some`; without them it reads no
/// view and pins nothing.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Cell {
    pub cell: u8,
    pub account: String,
    pub host: String,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub install: Option<String>,
    #[serde(default)]
    pub customer_key: Option<String>,
}

/// The front edge's cells (`GRAFTYARD_CELLS`) and its own cell bits (`GRAFTYARD_CELL`), the bits the front's `Ids`
/// group leases with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cells {
    pub own: u8,
    pub cells: Vec<Cell>,
}

impl Cells {
    /// The cell an id's bits name, or `None` when no cell has them: the front's own bits (route by the owner's
    /// `Placement`, `front_id`) or an unknown cell's.
    pub fn by_id(&self, id: i64) -> Option<&Cell> {
        let bits = DbId(id).cell();
        self.cells.iter().find(|c| c.cell == bits)
    }

    /// Whether an id's cell bits are the front's own, so its `Placement` names its cell.
    pub fn front_id(&self, id: i64) -> bool {
        DbId(id).cell() == self.own
    }

    /// The cell an owner's `Placement` row names: the cell whose account holds the record's home site in the front's
    /// table. `None` for a record on the front's own sites or on a site the table does not hold.
    pub fn by_record(&self, sites: &SiteTable, record: &PlacementRecord) -> Option<&Cell> {
        let home = sites.get(record.home)?;
        self.cells.iter().find(|c| c.account == home.account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;
    use graftyard_types::{PlacementName, Region, Site, SiteId, SiteLink};
    use smallvec::smallvec;

    fn key(path: &str) -> Option<CellKey<'_>> {
        let h = Host::new("front.example", false).unwrap();
        cell_key(h.endpoint("front.example", path), path)
    }

    #[test]
    fn a_path_names_its_owner_its_id_or_its_caller() {
        // The owner, never the repository's name.
        assert_eq!(key("/api/v3/repos/o1/r9/labels"), Some(CellKey::Login("o1")));
        assert_eq!(key("/o1/r9.git/info/refs"), Some(CellKey::Login("o1")));
        assert_eq!(key("/o1/r9.git/info/lfs/objects/batch"), Some(CellKey::Login("o1")));
        assert_eq!(key("/api/uploads/repos/o1/r9/releases/1/assets"), Some(CellKey::Login("o1")));
        assert_eq!(key("/api/v3/users/o2"), Some(CellKey::Login("o2")));
        assert_eq!(key("/api/v3/orgs/o3/repos"), Some(CellKey::Login("o3")));
        assert_eq!(key("/api/graftyard/v1/repos/o4/r/tasks"), Some(CellKey::Login("o4")));
        // A `link` header's form and an LFS transfer name the repository by id.
        assert_eq!(key("/api/v3/repositories/35184372154369/labels"), Some(CellKey::Repo(35184372154369)));
        assert_eq!(key("/_lfs/35184372154369/ab"), Some(CellKey::Repo(35184372154369)));
        // `/user/{id}` is an account by id; `/user` and `/user/repos` are the caller's.
        assert_eq!(key("/api/v3/user/196608"), Some(CellKey::Account(196608)));
        assert_eq!(key("/api/v3/user"), Some(CellKey::Caller));
        assert_eq!(key("/api/v3/user/repos"), Some(CellKey::Caller));
        assert_eq!(key("/api/v3/installation/repositories"), Some(CellKey::Caller));
        assert_eq!(key("/api/graphql"), Some(CellKey::Caller));
        assert_eq!(key("/api/v3/app/installations/77/access_tokens"), Some(CellKey::Installation(77)));
        // The front's own.
        for own in [
            "/api/v3/meta",
            "/api/v3/rate_limit",
            "/api/v3",
            "/login/oauth/access_token",
            "/status",
            "/api/graftyard/v1/release/entries",
            "/api/v3/repositories/x/labels",
            "/api/v3/app",
            "/assets/a.js",
            "/_t/ui/user",
        ] {
            assert_eq!(key(own), None, "{own}");
        }
    }

    fn site(id: u8, account: &str) -> Site {
        Site {
            id: SiteId(id),
            script: format!("s{id}"),
            account: account.into(),
            region: Region::Enam,
            jurisdiction: None,
            bucket: String::new(),
            release: None,
            link: SiteLink::Binding { member_class: "Member".into() },
            spare: false,
        }
    }

    fn record(sites: [u8; 3], home: u8) -> PlacementRecord {
        PlacementRecord {
            name: PlacementName::Tri,
            sites: smallvec![SiteId(sites[0]), SiteId(sites[1]), SiteId(sites[2])],
            home: SiteId(home),
            generation: 1,
            moving_from: None,
            at: graftyard_types::Timestamp(1),
        }
    }

    #[test]
    fn an_id_routes_by_its_bits_unless_they_are_the_fronts_and_a_record_by_its_home() {
        let cell = |n: u8, a: &str| Cell {
            cell: n,
            account: a.into(),
            host: format!("cell{n}.example"),
            script: None,
            install: None,
            customer_key: None,
        };
        let cells = Cells { own: 4, cells: vec![cell(1, "acct-c1"), cell(2, "acct-c2")] };
        let id = |c: u8| DbId::pack(c, 7, 3).unwrap().0;
        assert_eq!(cells.by_id(id(2)).map(|c| c.cell), Some(2));
        assert_eq!(cells.by_id(id(1)).map(|c| c.cell), Some(1));
        // The front's own bits name no cell: the owner's `Placement` does.
        assert_eq!(cells.by_id(id(4)), None);
        assert!(cells.front_id(id(4)) && !cells.front_id(id(2)));
        // Bits of no known cell.
        assert_eq!(cells.by_id(id(9)), None);
        let table = SiteTable(vec![
            site(0, "acct-front"),
            site(1, "acct-front"),
            site(2, "acct-front"),
            site(3, "acct-c1"),
            site(4, "acct-c1"),
            site(5, "acct-c1"),
            site(6, "acct-c2"),
            site(7, "acct-c2"),
            site(8, "acct-c2"),
        ]);
        assert_eq!(cells.by_record(&table, &record([6, 7, 8], 7)).map(|c| c.cell), Some(2));
        assert_eq!(cells.by_record(&table, &record([3, 4, 5], 3)).map(|c| c.cell), Some(1));
        assert_eq!(cells.by_record(&table, &record([0, 1, 2], 0)), None);
        assert_eq!(cells.by_record(&table, &record([9, 10, 11], 9)), None);
    }
}
