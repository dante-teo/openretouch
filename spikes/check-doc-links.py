#!/usr/bin/env python3
"""Check repository-relative Markdown links and heading anchors."""

from pathlib import Path
import re
import sys
import os
import subprocess
from urllib.parse import unquote, urlsplit


ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "https://github.com/dante-teo/openretouch/blob/main/"
LINK = re.compile(r"!?\[[^\]\n]+\]\(([^\s)]+)\)")
HEADING = re.compile(r"^#{1,6}\s+(.+?)\s*#*\s*$")


def prose(path):
    fence = None
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        marker = re.match(r"^\s*(`{3,}|~{3,})", line)
        if marker:
            token = marker[1]
            if fence is None:
                fence = token
            elif token[0] == fence[0] and len(token) >= len(fence):
                fence = None
        elif fence is None:
            yield number, line


def anchors(path):
    found = set()
    for _, line in prose(path):
        if match := HEADING.match(line):
            slug = re.sub(r"[^\w -]", "", match[1].lower()).replace(" ", "-")
            anchor = slug
            suffix = 0
            while anchor in found:
                suffix += 1
                anchor = f"{slug}-{suffix}"
            found.add(anchor)
    return found


def main():
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "*.md"], cwd=ROOT
    )
    documents = [ROOT / os.fsdecode(name) for name in files.split(b"\0") if name]
    failures = []
    for document in sorted(path for path in documents if path.is_file()):
        for number, line in prose(document):
            for match in LINK.finditer(line):
                href = match[1].strip("<>")
                target = urlsplit(href.removeprefix(REPOSITORY))
                if target.scheme or target.netloc:
                    continue
                base = ROOT if href.startswith(REPOSITORY) else document.parent
                path = base / unquote(target.path) if target.path else document
                if not path.exists() or (target.fragment and path.suffix == ".md"
                                         and unquote(target.fragment) not in anchors(path)):
                    failures.append(f"{document.relative_to(ROOT)}:{number}: {match[1]}")
    for failure in failures:
        print(failure, file=sys.stderr)
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
