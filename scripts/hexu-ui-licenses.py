#!/usr/bin/env python3
"""Prints the licenses of the crates, icons and prices that hexu-ui contains, and those in the arguments."""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAME = re.compile(r"(.*licen[sc]e|copying|notice|(.*-)?ofl)(?!.*\.(rs|py|json)$)", re.IGNORECASE)


def texts(folder: Path) -> list[Path]:
    return sorted(path for path in folder.iterdir() if path.is_file() and NAME.match(path.name))


def main() -> None:
    command = ["cargo", "metadata", "--locked", "--format-version", "1"]
    system = "pc-windows-msvc" if sys.platform == "win32" else "unknown-linux-gnu"
    command += ["--filter-platform", f"x86_64-{system}"]
    packages = json.loads(
        subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout
    )["packages"]
    seen: dict[str, str] = {}

    def show(path: Path, owner: str) -> None:
        text = path.read_text(encoding="utf-8", errors="replace").strip()
        if text in seen:
            print(f"{path.name}: same text as {seen[text]}\n")
            return
        seen[text] = f"{owner} {path.name}"
        print(f"{path.name}:\n\n{text}\n")

    for package in sorted(packages, key=lambda package: (package["name"], package["version"])):
        folder = Path(package["manifest_path"]).parent
        if folder == ROOT:
            continue
        owner = f"{package['name']} {package['version']}"
        print(
            f"{'=' * 80}\n{owner} ({package['license'] or 'see below'}) {package['repository'] or ''}\n"
        )
        # Workspace crates often keep licenses at the workspace root.
        files = texts(folder) or [path for parent in folder.parents[:2] for path in texts(parent)]
        files += [path for fonts in [folder / "fonts"] if fonts.is_dir() for path in texts(fonts)]
        for path in files:
            show(path, owner)
        if not files:
            print("The package has no license file.\n")
    assets = ROOT / "assets"
    folders = [folder for name in ("fonts", "icons/*", "prices", "spelling") for folder in assets.glob(name)]
    for path in sorted(path for folder in folders if folder.is_dir() for path in texts(folder)):
        owner = path.parent.relative_to(assets)
        print(f"{'=' * 80}\n{owner}\n")
        show(path, str(owner))
    for path in map(Path, sys.argv[1:]):
        owner = path.parent.name
        print(f"{'=' * 80}\n{owner}\n")
        show(path, owner)


main()
