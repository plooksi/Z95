#!/usr/bin/env python3
"""Slim a raw `cargo about generate --format json` listing into the compact
assets/licenses.json embedded by src/licenses.rs.

cargo-about's raw JSON repeats full crate metadata (including absolute local
paths) for every license entry; the app only needs, per dependency, its name,
version, authors, license expression, repository and the license text(s) that
apply to it. License texts are de-duplicated by (id, text).

Usage:
    cargo about generate --format json -o licenses.raw.json --locked
    python tools/slim_licenses.py licenses.raw.json assets/licenses.json
"""

import json
import sys


def main() -> None:
    src = sys.argv[1] if len(sys.argv) > 1 else "licenses.raw.json"
    dst = sys.argv[2] if len(sys.argv) > 2 else "assets/licenses.json"

    with open(src, encoding="utf-8") as f:
        raw = json.load(f)

    # Unique license texts, in first-seen order.
    licenses = []
    index_by_key = {}
    # "name version" -> [indices into licenses]
    crate_licenses = {}
    for entry in raw["licenses"]:
        key = (entry["id"], entry["text"])
        if key not in index_by_key:
            index_by_key[key] = len(licenses)
            licenses.append(
                {"id": entry["id"], "name": entry["name"], "text": entry["text"]}
            )
        idx = index_by_key[key]
        for used in entry.get("used_by", []):
            crate = used["crate"]
            crate_key = f"{crate['name']} {crate['version']}"
            indices = crate_licenses.setdefault(crate_key, [])
            if idx not in indices:
                indices.append(idx)

    crates = []
    for item in raw["crates"]:
        pkg = item["package"]
        if pkg["name"] == "z95":
            continue  # the root crate itself, not a dependency
        key = f"{pkg['name']} {pkg['version']}"
        crates.append(
            {
                "name": pkg["name"],
                "version": pkg["version"],
                "authors": ", ".join(pkg.get("authors") or []),
                "license": pkg.get("license") or item.get("license") or "",
                "repository": pkg.get("repository") or "",
                "licenses": crate_licenses.get(key, []),
            }
        )
    crates.sort(key=lambda c: (c["name"].lower(), c["version"]))

    out = {
        "generated_by": (
            "cargo about generate --format json, slimmed by tools/slim_licenses.py; "
            "see about.toml"
        ),
        "crates": crates,
        "licenses": licenses,
    }
    with open(dst, "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, separators=(",", ":"))
        f.write("\n")

    print(f"wrote {dst}: {len(crates)} crates, {len(licenses)} license texts")


if __name__ == "__main__":
    main()
