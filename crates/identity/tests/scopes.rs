//! Tokens 0x11.6 (M7-WP16; `decisions/DECISIONS.md`, "`classic-scopes`"): a classic token stored with the scopes it
//! was asked for. The format adds no refusal to `TokensCmd::decide` (the edge checks scopes before it reads or
//! commits), so this checks the stored set on every member and after a rebuild from the log, a set stored before the
//! format that keeps `repo`, a member of the release before that cannot apply a named set, and what `ScopeSet` grants.

mod common;

use common::{A, SITES};
use graftyard_identity::{
    OpaqueToken, ScopeSet, TOKENS_FORMAT, TOKENS_FORMAT_V2, TOKENS_FORMAT_V3, TOKENS_FORMAT_V4, TOKENS_FORMAT_V5,
    TOKENS_FORMAT_V6, TokenFields, TokenKind, TokensCmd, TokensFold, TokensOp, TokensRead, draw_secret_on,
};
use graftyard_raft::{CallError, Command, Fold};

use common::world::{FreshLeader, OPS, World};

/// A token on `shard`, as the edge draws a pair's second token onto its first's.
fn token(seed: u64, kind: TokenKind, shard: graftyard_types::TokenShard) -> OpaqueToken {
    let mut x = 0x2545_f491_4f6c_dd1du64 ^ seed;
    let mut r = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    OpaqueToken::new(kind, draw_secret_on(&mut r, shard, 200_000).expect("lands").0).unwrap()
}

fn store(t: &OpaqueToken, scopes: ScopeSet) -> TokensCmd {
    let op = TokensOp::StoreWith {
        hash: t.hash(),
        kind: t.kind(),
        account: common::acct(0, 2, 7),
        scopes,
        expires: None,
        fields: TokenFields::default(),
    };
    TokensCmd { cred: OPS, op }
}

#[test]
fn a_named_set_is_format_6_and_every_member_and_a_rebuild_keep_it() {
    let shard = graftyard_types::TokenShard(7);
    let (old, new) = (token(0, TokenKind::Pat, shard), token(1, TokenKind::Pat, shard));
    let asked = ScopeSet::parse(["read:org"]);
    assert_eq!(store(&old, ScopeSet(1)).format(), TOKENS_FORMAT_V2, "a set stored as before keeps its format");
    assert_eq!(store(&new, asked).format(), TOKENS_FORMAT_V6);
    let mut w = World::default();
    w.tokens_cmd(store(&old, ScopeSet(1))).unwrap();
    w.tokens_cmd(store(&new, asked)).unwrap();
    let check = |f: &TokensFold, how: &str| {
        assert_eq!(f.token(&new.hash()).map(|r| r.scopes), Some(asked), "{how}: the named set");
        assert_eq!(f.token(&old.hash()).map(|r| r.scopes), Some(ScopeSet(1)), "{how}: the set from before");
    };
    let g = w.tokens(new.shard());
    check(&g.fresh_leader(), "the leader");
    for s in SITES {
        g.crash(s);
        g.restart(s);
    }
    g.elect_after_promises(A);
    check(&g.fresh_leader(), "after every member restored");
    let mut rebuilt = TokensFold::new(new.shard());
    for ev in g.committed_events(A) {
        rebuilt.apply(&ev);
    }
    check(&rebuilt, "the fold rebuilt from the log");
    // A member of the release before reads no 0x11.6, so a named set waits for `FormatsEnable`.
    let mut before: common::Group<TokensCmd> = common::Group::reading(
        graftyard_types::ChainId::Tokens(new.shard()),
        vec![TOKENS_FORMAT, TOKENS_FORMAT_V2, TOKENS_FORMAT_V3, TOKENS_FORMAT_V4, TOKENS_FORMAT_V5],
        TokensFold::new(new.shard()),
    );
    before.elect(A);
    let other = token(2, TokenKind::OAuth, shard);
    assert!(matches!(before.commit(A, 1, store(&other, asked)), Err(CallError::Unsupported(_))));
}

/// What each set grants, against GHES 3.22's scope page: the includes, the normalized names, and the accepted list.
#[test]
fn a_named_set_grants_its_scopes_and_what_they_include_and_nothing_else() {
    let legacy = ScopeSet(1);
    assert!(
        legacy.allows(&["delete_repo"]) && legacy.allows(&["admin:org"]),
        "a set from before is limited by nothing"
    );
    assert_eq!(legacy.header(), "repo");
    let read_org = ScopeSet::parse(["read:org"]);
    assert!(read_org.allows(&["read:org"]) && !read_org.allows(&["admin:org"]) && !read_org.allows(&["repo"]));
    let admin = ScopeSet::parse(["admin:org admin:public_key"]);
    assert!(admin.allows(&["read:org"]) && admin.allows(&["write:public_key"]) && admin.allows(&["read:public_key"]));
    assert!(!admin.allows(&["public_repo"]));
    let repo = ScopeSet::parse(["repo"]);
    assert!(repo.allows(&["public_repo"]) && !repo.allows(&["delete_repo"]) && !repo.allows(&["workflow"]));
    assert!(!ScopeSet::parse(["public_repo"]).allows(&["repo"]), "an include never grants its parent");
    let empty = ScopeSet::parse([]);
    assert!(empty.named() && !empty.allows(&["read:user"]) && empty.allows(&[]));
    assert_eq!(empty.header(), "");
    // Names as GitHub stores them: an included scope is left out, unknown names are dropped, sorted.
    assert_eq!(
        ScopeSet::parse(["user,read:user", "gist", "nonsense", "repo:status repo"]).header(),
        "gist, repo, user"
    );
    assert_eq!(ScopeSet::accepted(&["read:org"]), "admin:org, read:org, write:org");
    assert_eq!(ScopeSet::accepted(&["public_repo", "repo"]), "public_repo, repo");
    assert!(ScopeSet::parse(ScopeSet::NAMES).0 < 1 << 53, "a JSON seed or reply carries every set exactly");
}
