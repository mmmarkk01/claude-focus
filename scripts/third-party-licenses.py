#!/usr/bin/env python3
"""Collect the licenses of everything that is compiled into a release binary.

Usage: third-party-licenses.py <arch> <outdir>
  <arch>    x86_64 | aarch64
  <outdir>  where the two files are written:
              THIRD-PARTY-LICENSES            the crates and musl
              THIRD-PARTY-LICENSES-RUST.html  the Rust standard library, as
                                              Rust itself ships it

package-release.sh puts both in the tarball. Fails when a crate comes without a
license text, so that a release can't leave one out.
"""

import json
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
ARCHES = ("x86_64", "aarch64")
LICENSE_NAMES = ("license", "licence", "copying", "copyright", "notice", "unlicense")
RULE = "=" * 78


def output(*cmd):
    return subprocess.run(
        cmd, cwd=REPO, check=True, stdout=subprocess.PIPE, encoding="utf-8"
    ).stdout


def linked_crates(target):
    """The crates in the binary: no build scripts, macros or test dependencies."""
    tree = output(
        "cargo", "tree", "--locked", "--target", target,
        "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}",
    )
    # "name v1.2.3", and more behind it for a crate that was listed before.
    linked = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    metadata = json.loads(
        output(
            "cargo", "metadata", "--locked", "--format-version", "1",
            "--filter-platform", target,
        )
    )
    ours = set(metadata["workspace_members"])
    crates = [
        p
        for p in metadata["packages"]
        if (p["name"], f"v{p['version']}") in linked and p["id"] not in ours
    ]
    if len(crates) != len(linked) - len(ours):
        sys.exit("third-party-licenses: cargo tree and cargo metadata list different crates")
    return sorted(crates, key=lambda p: (p["name"], p["version"]))


def license_files(crate):
    folder = Path(crate["manifest_path"]).parent
    files = {f for f in folder.iterdir() if f.is_file() and f.name.lower().startswith(LICENSE_NAMES)}
    if crate["license_file"]:
        files.add(folder / crate["license_file"])
    if not files:
        sys.exit(f"third-party-licenses: {crate['name']} {crate['version']} has no license text in {folder}")
    return sorted(files)


def main():
    if len(sys.argv) != 3 or sys.argv[1] not in ARCHES:
        sys.exit(__doc__.split("\n\n")[1])
    target = f"{sys.argv[1]}-unknown-linux-musl"
    outdir = Path(sys.argv[2])

    rust = Path(output("rustc", "--print", "sysroot").strip()) / "share/doc/rust/COPYRIGHT-library.html"
    if not rust.is_file():
        sys.exit(f"third-party-licenses: this Rust toolchain has no {rust}")

    components = []
    # The same text once, below the names of all that use it.
    users_of = {}
    for crate in linked_crates(target):
        name = f"{crate['name']} {crate['version']}"
        components.append((name, crate["license"] or "see below"))
        for file in license_files(crate):
            text = file.read_text(encoding="utf-8").strip("\r\n")
            users_of.setdefault(text, []).append(f"{name} ({file.name})")
    # Part of every static binary, but not a crate, and not in Rust's own file.
    components.append(("musl (C library)", "MIT"))
    musl = (REPO / "licenses/musl.txt").read_text(encoding="utf-8").strip("\r\n")
    users_of.setdefault(musl, []).append("musl (COPYRIGHT)")

    width = max(len(name) for name, _ in components)
    lines = [
        "The claude-focus program contains the software listed here, and the Rust",
        "standard library, whose licenses are in THIRD-PARTY-LICENSES-RUST.html.",
        "claude-focus itself has the MIT license, in LICENSE.",
        "",
        *(f"  {name:<{width}}  {spdx}" for name, spdx in components),
    ]
    for text, users in users_of.items():
        lines += ["", RULE, *users, RULE, "", text]

    outdir.mkdir(parents=True, exist_ok=True)
    (outdir / "THIRD-PARTY-LICENSES").write_text("\n".join(lines) + "\n", encoding="utf-8")
    shutil.copyfile(rust, outdir / "THIRD-PARTY-LICENSES-RUST.html")


if __name__ == "__main__":
    main()
