"""Annotate each failing test on the line that panicked.

Usage: annotate_failures.py JUNIT_XML

nextest's JUnit names no file, so this reads the panic location
(`panicked at crates/x/tests/y.rs:5:5`) from each failure and prints an
`::error` workflow command, which GitHub shows on that line of the PR diff.
"""

import re
import sys
import xml.etree.ElementTree as ET

PANIC = re.compile(r"panicked at ([^\s:]+):(\d+):(\d+)")


def escape(text, prop=False):
    """Escape a workflow command's message, or (`prop`) a property value."""
    text = text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return text.replace(":", "%3A").replace(",", "%2C") if prop else text


def main():
    for suite in ET.parse(sys.argv[1]).getroot().iter("testsuite"):
        for case in suite.iter("testcase"):
            failure = case.find("failure")
            if failure is None:
                continue
            text = failure.text or failure.get("message", "")
            title = escape(f"{suite.get('name')} {case.get('name')}", prop=True)
            found = PANIC.search(text)
            where = (
                f" file={found[1]},line={found[2]},col={found[3]}," if found else " "
            )
            print(f"::error{where}title={title}::{escape(text.strip())}")


if __name__ == "__main__":
    main()
