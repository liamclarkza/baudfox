#!/usr/bin/env python3
"""Writes the licences of every library that is built into Baudfox on this system to the file given."""

import json
import re
import subprocess
import sys
from pathlib import Path


def run(*command):
    return subprocess.run(command, check=True, capture_output=True, encoding="utf-8").stdout


def main(output):
    host = re.search(r"^host: (.+)$", run("rustc", "-vV"), re.M).group(1)
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", host))
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}

    # What is needed only to build or to test is not handed out.
    own = set(metadata["workspace_members"])
    found, waiting = set(), list(own)
    while waiting:
        package = waiting.pop()
        if package in found:
            continue
        found.add(package)
        for dependency in nodes[package]["deps"]:
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                waiting.append(dependency["pkg"])

    libraries, texts = [], {}
    for package in sorted((packages[id] for id in found - own), key=lambda it: (it["name"], it["version"])):
        name = f"{package['name']} {package['version']}"
        libraries.append(f"{name}: {package['license'] or 'see below'}, {package['repository'] or 'crates.io'}")
        folder = Path(package["manifest_path"]).parent
        for file in sorted(folder.iterdir()):
            if file.is_file() and re.match(r"(licen[cs]e|copying|copyright|notice|unlicense)", file.name, re.I):
                text = file.read_text(encoding="utf-8", errors="replace").strip()
                texts.setdefault(text, []).append(name)

    with open(output, "w", encoding="utf-8", newline="\n") as out:
        out.write("Baudfox contains the libraries below. Their source is at the addresses given and on crates.io.\n\n")
        out.write("\n".join(libraries) + "\n")
        for text, names in texts.items():
            out.write(f"\n{'=' * 80}\n{', '.join(names)}\n{'=' * 80}\n\n{text}\n")


if __name__ == "__main__":
    main(sys.argv[1])
