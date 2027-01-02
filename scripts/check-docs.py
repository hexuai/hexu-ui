#!/usr/bin/env python3
"""Zero-dependency documentation verification for Hexu repositories.

Checks tracked Markdown files (excluding vendored and externally mirrored paths) for:
1. Valid relative Markdown links (file existence and heading anchors for .md files).
2. No line-number fragments (#L123) in Markdown links.
3. Zero typographic em dashes (U+2014) and en dashes (U+2013).
4. Zero personal local home-directory paths.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import unicodedata
from pathlib import Path
from urllib.parse import unquote

SKIP_PREFIXES = (
    "vendor/",
    "deps/",
    "node_modules/",
    "target/",
    "plugins/manager/",
    "bundled-plugins/manager/",
)

FENCE_RE = re.compile(r"^([ \t]*)(`{3,}|~{3,}).*?\n[\s\S]*?^\1\2[ \t]*$", re.MULTILINE)
LINK_RE = re.compile(r"\]\((?:<([^>]+)>|([^\s)]+))\)")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$", re.MULTILINE)
HTML_ANCHOR_RE = re.compile(r"""<a\s+[^>]*(?:id|name)=["']([^"']+)["']""", re.IGNORECASE)
LINE_FRAGMENT_RE = re.compile(r"#L\d+(?:-L?\d+)?$", re.IGNORECASE)
SCHEME_RE = re.compile(r"^(?:[a-z][a-z0-9+.-]*:|//)", re.IGNORECASE)

EM_DASH = "\u2014"
EN_DASH = "\u2013"
FORBIDDEN_HOME = "/" + "home" + "/" + "maci"


def strip_fenced_code(markdown: str) -> str:
    return FENCE_RE.sub("", markdown)


def slugify_heading(raw: str) -> str:
    # Strip inline markdown link syntax [text](url) -> text and inline code backticks
    text = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", raw)
    text = text.replace("`", "")
    text = text.strip().lower()
    out = []
    for ch in text:
        cat = unicodedata.category(ch)
        if cat[0] in ("L", "N") or ch in (" ", "_", "-"):
            out.append(ch)
    return "".join(out).replace(" ", "-")


def collect_anchors(md_path: Path) -> set[str]:
    text = strip_fenced_code(md_path.read_text(encoding="utf-8", errors="replace"))
    anchors: set[str] = set()
    counts: dict[str, int] = {}
    for match in HEADING_RE.finditer(text):
        base = slugify_heading(match.group(2))
        if not base:
            continue
        idx = counts.get(base, 0)
        counts[base] = idx + 1
        anchors.add(base if idx == 0 else f"{base}-{idx}")
    for match in HTML_ANCHOR_RE.finditer(text):
        anchors.add(match.group(1))
    return anchors


def list_markdown_files(repo_root: Path, explicit: list[str]) -> list[Path]:
    if explicit:
        return [Path(p).resolve() for p in explicit]
    res = subprocess.run(
        ["git", "ls-files", "-z", "*.md"],
        cwd=repo_root,
        check=True,
        capture_output=True,
    )
    files: list[Path] = []
    for raw in res.stdout.decode("utf-8").split("\0"):
        if not raw:
            continue
        norm = raw.replace("\\", "/")
        if any(norm.startswith(prefix) for prefix in SKIP_PREFIXES):
            continue
        p = repo_root / norm
        if p.is_file():
            files.append(p)
    return sorted(files)


def main(argv: list[str]) -> int:
    repo_root = Path(
        subprocess.run(
            ["git", "rev-parse", "--show-toplevel"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
    )
    files = list_markdown_files(repo_root, argv)
    anchor_cache: dict[Path, set[str]] = {}
    errors: list[str] = []

    for md_file in files:
        rel = md_file.relative_to(repo_root).as_posix()
        raw = md_file.read_text(encoding="utf-8", errors="replace")

        for lineno, line in enumerate(raw.splitlines(), 1):
            if EM_DASH in line:
                errors.append(f"{rel}:{lineno}: contains disallowed em dash (U+2014)")
            if EN_DASH in line:
                errors.append(f"{rel}:{lineno}: contains disallowed en dash (U+2013)")
            if FORBIDDEN_HOME in line:
                errors.append(f"{rel}:{lineno}: contains personal home path")

        clean = strip_fenced_code(raw)
        for match in LINK_RE.finditer(clean):
            target = (match.group(1) or match.group(2) or "").strip()
            if not target:
                continue
            if LINE_FRAGMENT_RE.search(target):
                errors.append(f"{rel}: line-number link disallowed in standing docs: {target}")
            if SCHEME_RE.match(target):
                continue
            path_part, _, fragment = target.partition("#")
            dest = (md_file.parent / unquote(path_part)).resolve() if path_part else md_file.resolve()
            if not dest.exists():
                errors.append(f"{rel}: broken relative link target: {target}")
                continue
            if fragment and dest.is_file() and dest.suffix.lower() == ".md":
                anchors = anchor_cache.get(dest)
                if anchors is None:
                    anchors = collect_anchors(dest)
                    anchor_cache[dest] = anchors
                frag = unquote(fragment)
                if frag not in anchors:
                    errors.append(f"{rel}: missing heading anchor #{frag} in {target}")

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        print(f"Documentation check failed with {len(errors)} issue(s) across {len(files)} file(s).", file=sys.stderr)
        return 1

    print(f"Documentation check passed across {len(files)} Markdown file(s).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
