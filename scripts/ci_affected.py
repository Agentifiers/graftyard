#!/usr/bin/env python3
"""Print the cargo `-p` flags for the workspace packages a change can affect, for CI's Rust test jobs.

Usage: python3 scripts/ci_affected.py BEFORE_SHA [--doc]

With --doc, only the affected packages that have a library target, the ones `cargo test --doc` can run.

Reads the changed paths from `git diff --name-only BEFORE_SHA HEAD`. A package is affected when a changed path is
inside its directory, or is a file outside it that its code or tests read (EXTERNAL below), or when it depends,
normally, at build time, or for its tests, on an affected package. Prints `--workspace` when the whole workspace has to
run: the Cargo workspace files, rustfmt.toml or the CI workflow changed, or BEFORE_SHA cannot be diffed. Prints nothing
when no package is affected.
"""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EVERYTHING = {"Cargo.toml", "Cargo.lock", "rustfmt.toml", ".github/workflows/ci.yml", "scripts/ci_affected.py"}
# Paths outside every package's directory that a package's build or tests read, by prefix (`include_str!` and files
# a test opens through CARGO_MANIFEST_DIR). A package's `#[path]` modules from another package need no entry while it
# depends on that package, as each one here does. A new outside reader belongs here and in ci.yml's `rust` filter.
EXTERNAL = {
	"web/src/api/persisted.json": {"graftyard-edge"},
	"tests/am1/rest/": {"graftyard-identity"},
	"tests/m4/wp3/workflows/": {"graftyard-actions"},
}


def run(*args):
	return subprocess.run(args, cwd=ROOT, capture_output=True, text=True, check=True).stdout


def main(before, doc):
	packages = json.loads(run("cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"))["packages"]
	libs = {p["name"] for p in packages if any(k in ("lib", "rlib") for t in p["targets"] for k in t["kind"])}
	try:
		changed = run("git", "diff", "--name-only", before, "HEAD").split()
	except subprocess.CalledProcessError:
		changed = ["Cargo.toml"]
	if EVERYTHING & set(changed):
		return "--workspace"
	dirs = {p["name"]: Path(p["manifest_path"]).parent.relative_to(ROOT).as_posix() + "/" for p in packages}
	dependents = {name: set() for name in dirs}
	for p in packages:
		for d in p["dependencies"]:
			if d["name"] in dirs:
				dependents[d["name"]].add(p["name"])
	hit = set()
	for path in changed:
		owner = max((n for n, d in dirs.items() if path.startswith(d)), key=lambda n: len(dirs[n]), default=None)
		if owner:
			hit.add(owner)
	todo = list(hit)
	while todo:
		for n in dependents[todo.pop()] - hit:
			hit.add(n)
			todo.append(n)
	# Only the reader's own build or tests open these, so they do not reach its dependents.
	for path in changed:
		for prefix, readers in EXTERNAL.items():
			if path.startswith(prefix):
				hit |= readers
	if hit == set(dirs):
		return "--workspace"
	if doc:
		hit &= libs
	return " ".join(f"-p {n}" for n in sorted(hit))


if __name__ == "__main__":
	print(main(sys.argv[1], "--doc" in sys.argv[2:]))
