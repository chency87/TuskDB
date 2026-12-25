"""Check version 1 crate boundaries from design 03, sections 7 and 9."""

import json
import subprocess
from pathlib import Path

ALLOWED = {
    "tuskdb-contracts": set(),
    "tuskdb-common": set(),
    "tuskdb-security": {"tuskdb-common"},
    "tuskdb-store": {"tuskdb-common", "tuskdb-security"},
    "tuskdb-blob": {"tuskdb-common", "tuskdb-security"},
    "tuskdb-files": {"tuskdb-contracts", "tuskdb-common"},
    "tuskdb-core": {
        "tuskdb-common", "tuskdb-security", "tuskdb-store", "tuskdb-blob",
        "tuskdb-contracts",
    },
    "tuskdb-sim": {
        "tuskdb-common", "tuskdb-security", "tuskdb-core", "tuskdb-store", "tuskdb-blob",
        "tuskdb-contracts", "tuskdb-files",
    },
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
        # Forwarded features may select a provider even on an optional or renamed dependency.
        forwarded = {}
        for features in package["features"].values():
            for feature in features:
                alias, separator, flag = feature.partition("/")
                if separator:
                    forwarded.setdefault(alias.removesuffix("?"), set()).add(flag)
        for dep in package["dependencies"]:
            target = dep["name"]
            if target in packages and target not in ALLOWED.get(name, set()):
                errors.append(f"forbidden dependency {name} -> {target}")
            # Only a composition root chooses databases and blob backends.
            if target in {"tuskdb-store", "tuskdb-blob"} and name != "tuskdb-sim":
                flags = set(dep["features"]) | forwarded.get(dep["rename"] or target, set())
                if dep["uses_default_features"] and packages[target]["features"].get("default"):
                    flags.add("default")
                if flags:
                    errors.append(f"{name} cannot select that {target} provider")
    if errors:
        raise SystemExit("\n".join(sorted(errors)))


if __name__ == "__main__":
    main()
