#!/usr/bin/python3 -I
"""Compare the license in the spec with the licenses of the crates in the build.

licenses.py LICENSE LOG
"""

import re
import sys


def parts(expression):
    """Each part of an `AND`, as the set of its choices."""
    # An `AND` inside brackets does not occur in the licenses of crates.
    choices = (part.strip("() ") for part in re.split(r"\s+AND\s+", expression))
    return {frozenset(re.split(r"\s+OR\s+", choice)) for choice in choices}


def text(licenses):
    return ", ".join(sorted(" OR ".join(sorted(choice)) for choice in licenses)) or "nothing"


with open(sys.argv[2], encoding="utf-8") as log:
    summary = re.search(r"### BEGIN LICENSE SUMMARY ###(.*?)###\s+END", log.read(), re.S)[1]
found = set().union(*(parts(line) for line in re.findall(r"^# (.+)$", summary, re.M)))
listed = parts(sys.argv[1])
if found != listed:
    sys.exit(f"The license in the spec lacks {text(found - listed)}, and has too much: {text(listed - found)}")
