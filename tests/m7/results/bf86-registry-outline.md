# M7-WP14: BF-86's container registry (design outline and estimate, 2026-12-05)

BF-86's registry clause is "`docker push` and `pull` of a 500 MB image", passing when "the image round-trips byte for
byte" and failing on "a corrupted image" (`build/BUILD-PLAN.md`, M7-WP14). `design/SHARED.md`'s surface row is
`packages-container`, T1: "OCI distribution over blob-store blobs, manifests by digest, tags as conditional records
added at T1 [inference]". Nothing of it is built: no `/v2/` route, no package event, no registry key. This is the
outline the lead asked for before taking the whole surface. Nothing here is decided until the lead rules.

## Shape (proposed)

**Wire.** The OCI Distribution Spec v1.1 subset `docker` and `podman` use, served by the edge under `HOST/v2/`:
`GET /v2/` (the auth check), blob `HEAD`/`GET`, the upload session (`POST /v2/<name>/blobs/uploads/`, `PATCH` chunks,
`PUT ?digest=` to finish, plus the monolithic `POST ?digest=` form), cross-repository `mount`, manifest
`HEAD`/`GET`/`PUT` by tag or digest, `GET /v2/<name>/tags/list`, and `DELETE` of a manifest by digest. GHES serves
its registry on a `containers.` subdomain or `HOST/v2/`; the edge already owns `HOST`, so `/v2/` needs only a reserved
path, not a new hostname or certificate. `_registry` is already in SHARED's reserved names; `v2` must join it.

**Auth.** Docker's token flow: `GET /v2/` answers 401 with `WWW-Authenticate: Bearer realm="https://HOST/v2/token"`,
and `/v2/token` exchanges basic credentials (a PAT with `read:packages`/`write:packages`, or `GITHUB_TOKEN` in a job)
for a short bearer the edge mints and checks statelessly, as `ghs_` is checked. Scope mapping reuses the classic
scopes `crates/identity/src/tokens.rs` already lists (`read:packages`, `write:packages`, `write:packages` implying
`read:packages`); M7-WP16 enforces them. An image named `o/img` is owned by account `o`;
its visibility and write access follow a linked repository when `org.opencontainers.image.source` names one, else
the owner's default (GHES's rule) [doc to cite at design time].

**Storage.** Layer and config blobs are content-addressed by their OCI `sha256` digest, which is the same SHA-256 the
blob store already keys by. They go under a new key `R2Key::PackageBlob { owner, digest }`, placed exactly as
`BlobStore::place` places LFS objects: create-only puts of the same bytes to the owner's placement's content sites,
durable at two sites in two regions, each copy SHA-256-checked on read. That reuses `DurableBlob` as the only path to
a committed reference, so a manifest can never commit naming a blob fewer than two buckets hold.

**Uploads over 100 MB.** A 500 MB image has layers over the Pro plan's 100 MB request body (`research/cloudflare.md`,
Workers). Docker sends large layers as `PATCH` chunks, each its own request, so each chunk is one R2 multipart part
(the v4 artifacts path already does this: `workers/edge/src/twirp.rs`, `comp=block`), and the closing `PUT ?digest=`
completes the multipart upload after hashing the parts in order. The hash runs across requests, so the upload session
keeps a resumable SHA-256 state between chunks: in the session record, or by rehashing the parts at the close
(simpler, one extra read of the layer; the design picks one with a measurement). A monolithic push over 100 MB is
refused with Docker's `BLOB_UPLOAD_INVALID` and a message naming chunked upload; `docker push` chunks by default.

**State.** Manifests and tags are the only committed state. A package is a record on the **owner's** chain (an
account or org group), not a repository chain, since an image may have no repository: `PackageEvent::Manifest
{ name, digest, media_type, blobs: Vec<BlobRef>, subject }` and `PackageEvent::Tag { name, tag, expect, digest }`,
where `Tag` is a conditional update (`expect`) so two pushes racing one tag cannot both win. `decide` refuses a
manifest naming a blob without a `DurableBlob` or a referenced manifest it does not hold. This needs a new event
family or new variants on the owner group's event enum, and a format version from the lead.

**Reads.** Manifests and tag lists are read from the owner group's fold through the read gate, as repository reads
are, with the same follower-read path. Blob `GET` streams from the first bucket whose copy matches, never through
the isolate's memory (the stored-pack read's pattern).

**Deletion and GC.** `DELETE` of a manifest commits a delete; a blob no manifest of the owner names is deleted from the
buckets by the sweeper after `RESTORE_WINDOW`, the blob GC rule M7-WP12 built for LFS objects and release assets
(`gc::blob_deletable`), applied to the package table. No new deleter.

**Failure modes.** No new failure domain: the edge, the owner group and the pack buckets, all with rows already. One
new failure class row under pack buckets for an abandoned multipart upload (R2 aborts after its lifecycle rule; the
sweeper already aborts orphan multipart uploads after a day, `sweep.rs`).

## Open questions for the lead

1. The owner chain carries packages (proposed), or each package gets its own group. One owner with thousands of tags
   puts them in one fold; GHES-scale registries are per-owner, so the owner chain is the natural home [inference].
2. Formats: a new owner-group format version (and the edge's `FORMATS_ENABLED` for it before any push).
3. Whether BF-86's 500 MB image runs on a Pro test install (chunked layers under 100 MB each) or needs Business.

## Estimate

All $0 until the hosted clause.

| Part | Size |
| --- | --- |
| Design: SHARED's `packages-container` paragraph, DESIGN rows, DECISIONS `container-registry`, the format ask | 1 day |
| Owner-chain events, `decide`, fold tables, replay test, fold corpus and wire tags | 1 to 1.5 days |
| Edge `/v2/` routes, token flow, upload sessions over R2 multipart, manifest and tag handlers | 2 to 3 days |
| Conformance: the OCI distribution-spec conformance suite's push and pull workflows against local workerd, plus a `docker push`/`pull` of a 500 MB image in a local bed (`tests/regbed/`) | 1 to 1.5 days |
| Sweeper's package-blob rule and plants | 0.5 day |
| **Total** | **about 6 to 7.5 days of thread time** |

Hosted: one edge day and one site day on graft-m2b, a 500 MB push and pull and a byte compare, about $0.30 to $0.50
(R2 Class A writes for about 100 multipart parts per copy and 1 GB of storage for an hour; no containers), stop $2.

I can take the whole surface on this outline. If the lead prefers it split, the design and the owner-chain half
(about 2.5 days) is the natural first piece, with the edge routes after the format is assigned.
