"""Turn CI's test and coverage results into annotations and a PR comment.

ci_report.py failures JUNIT_XML
    Print an `::error` for each failing test, on the line that panicked.
    nextest's JUnit names no file, so the place comes from the panic message
    (`panicked at crates/x/tests/y.rs:5:5`).

ci_report.py pr BASE_DIR HEAD_DIR DIFF_COVER_JSON OUT_MD
    Write the PR comment comparing main (BASE_DIR, main's latest coverage
    artifact) with the PR (HEAD_DIR), each holding `cov.json` (`cargo
    llvm-cov report --json --summary-only`) and `junit.xml`, main's also
    `sha`, the commit measured, and print a `::warning` on each run of
    changed lines no test covers (from diff-cover's JSON report).
"""

import json
import re
import sys
import xml.etree.ElementTree as ET
from collections import defaultdict
from pathlib import Path

PANIC = re.compile(r"panicked at ([^\s:]+):(\d+):(\d+)")


def tests(junit_xml):
    """Every test as `binary test::path`, mapped to its failure text, or None."""
    out = {}
    for suite in ET.parse(junit_xml).getroot().iter("testsuite"):
        for case in suite.iter("testcase"):
            failure = case.find("failure")
            if failure is None:
                failure = case.find("error")
            name = f"{suite.get('name')} {case.get('name')}"
            out[name] = None if failure is None else failure.text or failure.get("message", "")
    return out


def message(text):
    """Escape a workflow command's message."""
    return text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def prop(text):
    """Escape a workflow command's property value."""
    return message(text).replace(":", "%3A").replace(",", "%2C")


def failures(junit_xml):
    for name, text in tests(junit_xml).items():
        if text is None:
            continue
        props = [f"title={prop(name)}"]
        if found := PANIC.search(text):
            props = [f"file={found[1]}", f"line={found[2]}", f"col={found[3]}", *props]
        print(f"::error {','.join(props)}::{message(text.strip())}")


def crate_lines(cov_json):
    """Covered and total lines per crate, and for the workspace."""
    data = json.loads(Path(cov_json).read_text())["data"][0]
    per_crate = defaultdict(lambda: [0, 0])
    for file in data["files"]:
        _, found, rest = file["filename"].rpartition("/crates/")
        if found:
            lines, crate = file["summary"]["lines"], per_crate[rest.split("/", 1)[0]]
            crate[0] += lines["covered"]
            crate[1] += lines["count"]
    total = data["totals"]["lines"]
    return per_crate, (total["covered"], total["count"])


def percent(covered, count):
    return 100 * covered / count if count else None


def fmt(pct):
    return "–" if pct is None else f"{pct:.2f}%"


def runs(lines):
    """Consecutive line numbers as [first, last] pairs."""
    out = []
    for line in sorted(lines):
        if out and line == out[-1][1] + 1:
            out[-1][1] = line
        else:
            out.append([line, line])
    return out


def coverage_section(base_dir, head_dir, report, uncovered):
    (base, base_total), (head, head_total) = (crate_lines(d / "cov.json") for d in (base_dir, head_dir))
    rows = ["| | main | PR | change |", "|---|---:|---:|---:|"]
    crates = [(f"`{c}`", base.get(c), head.get(c)) for c in sorted(base.keys() | head.keys())]
    for name, b, h in [*crates, ("**total**", base_total, head_total)]:
        b, h = (percent(*side) if side else None for side in (b, h))
        change = "–" if b is None or h is None else f"{h - b:+.2f}"
        rows.append(f"| {name} | {fmt(b)} | {fmt(h)} | {change} |")

    changed, missing = report["total_num_lines"], report["total_num_violations"]
    if not changed:
        diff = "No changed lines are coverable."
    else:
        diff = (
            f"Changed lines: **{report['total_percent_covered']}%** covered "
            f"({changed - missing} of {changed})."
        )
    if uncovered:
        diff += "\n\nUncovered changed lines:\n" + "\n".join(
            f"- `{path}`: " + ", ".join(str(a) if a == b else f"{a}–{b}" for a, b in spans)
            for path, spans in uncovered.items()
        )
    return "\n\n".join(["### Coverage (lines)", "\n".join(rows), diff])


def tests_section(base_dir, head_dir):
    base, head = tests(base_dir / "junit.xml"), tests(head_dir / "junit.xml")
    added, removed = sorted(head.keys() - base), sorted(base.keys() - head)
    parts = ["### Tests", f"{len(base)} → {len(head)} (+{len(added)}, −{len(removed)})"]
    if failing := sorted(name for name, text in head.items() if text is not None):
        # Shown, not folded: a failure matters more than the counts.
        parts.append(
            f"> [!CAUTION]\n> {len(failing)} failing on this PR\n"
            + "\n".join(
                f"> - `{name}`" + (" (also fails on main)" if base.get(name) is not None else "")
                for name in failing
            )
        )
    passing = {name for name, text in head.items() if text is None}
    fixed = sorted(name for name, text in base.items() if text is not None and name in passing)
    for title, names in (("Added", added), ("Removed", removed), ("Fixed: failing on main, passing here", fixed)):
        if names:
            items = "\n".join(f"- `{name}`" for name in names)
            parts.append(f"<details><summary>{title} ({len(names)})</summary>\n\n{items}\n\n</details>")
    return "\n\n".join(parts)


def sha(run_dir):
    """The short commit a coverage run measured."""
    return f"`{(run_dir / 'sha').read_text().strip()[:8]}`"


def pr(base_dir, head_dir, diff_cover, out):
    base_dir, head_dir = Path(base_dir), Path(head_dir)
    report = json.loads(Path(diff_cover).read_text())
    uncovered = {
        path: runs(stats["violation_lines"])
        for path, stats in sorted(report["src_stats"].items())
        if stats["violation_lines"]
    }
    body = "\n\n".join(
        [
            "## Coverage and tests against main",
            coverage_section(base_dir, head_dir, report, uncovered),
            tests_section(base_dir, head_dir),
            f"<sub>From `cargo llvm-cov nextest`, on main at {sha(base_dir)} (its latest "
            "coverage) and on this PR. Changed lines are this PR's own.</sub>",
        ]
    )
    Path(out).write_text(body + "\n")
    for path, spans in uncovered.items():
        for first, last in spans:
            print(f"::warning file={path},line={first},endLine={last},title=Not covered::No test runs this changed line")


if __name__ == "__main__":
    {"failures": failures, "pr": pr}[sys.argv[1]](*sys.argv[2:])
