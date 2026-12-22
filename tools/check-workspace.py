"""Check version 1 crate boundaries from design 03, sections 7 and 9."""

import json
import subprocess
from pathlib import Path

ALLOWED = {
    "tuskdb-contracts": set(),
    "tuskdb-common": set(),
    "tuskdb-store": {"tuskdb-common"},
    "tuskdb-blob": {"tuskdb-common"},
    "tuskdb": {"tuskdb-contracts"},
    "tuskdb-files": {"tuskdb-contracts", "tuskdb"},
    "tuskdb-fuse": {"tuskdb-contracts", "tuskdb", "tuskdb-files"},
    "tuskdb-core": {
        "tuskdb-common", "tuskdb-store", "tuskdb-blob", "tuskdb-contracts", "tuskdb",
    },
    "tuskdb-server": {
        "tuskdb-core", "tuskdb-common", "tuskdb-store", "tuskdb-blob",
        "tuskdb-contracts", "tuskdb", "tuskdb-files",
    },
    "tuskdb-sim": {"tuskdb-core", "tuskdb-store", "tuskdb-blob"},
}


def main() -> None:
    # Inspect declarations, including optional, renamed and target-specific edges.
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--no-deps", "--locked"],
        cwd=Path(__file__).resolve().parents[1],
    ))
    packages = {p["name"]: p for p in metadata["packages"]}
    errors = []
    for name in packages.keys() ^ ALLOWED.keys():
        errors.append(f"{name} must be in both the workspace and the dependency rules")
    for name, package in packages.items():
        for dep in package["dependencies"]:
            target = dep["name"]
            if target in packages and target not in ALLOWED.get(name, set()):
                errors.append(f"forbidden dependency {name} -> {target}")
            if target in {"tuskdb-store", "tuskdb-blob"} and name != "tuskdb-server":
                allowed = {"memory"} if name == "tuskdb-sim" else set()
                if set(dep["features"]) - allowed:
                    errors.append(f"{name} cannot select that {target} provider")
    if errors:
        raise SystemExit("\n".join(sorted(errors)))


if __name__ == "__main__":
    main()
