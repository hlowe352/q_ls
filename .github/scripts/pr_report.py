"""Write the PR report comment: coverage and test changes against main.

Usage: pr_report.py BASE_DIR HEAD_DIR DIFF_COVER_JSON OUT_MD

BASE_DIR and HEAD_DIR each hold `cov.json` (`cargo llvm-cov report --json
--summary-only`) and `junit.xml` (`cargo llvm-cov nextest --profile ci`).
DIFF_COVER_JSON is diff-cover's JSON report for the head's lcov. Writes the
Markdown comment to OUT_MD, and prints a `::warning` per run of uncovered
changed lines, which GitHub shows inline in the PR diff.
"""

import json
import sys
import xml.etree.ElementTree as ET
from collections import defaultdict
from pathlib import Path


def crate_lines(cov_json):
    """Covered and total lines per crate directory, plus "total"."""
    data = json.loads(Path(cov_json).read_text())["data"][0]
    lines = defaultdict(lambda: [0, 0])
    for file in data["files"]:
        parts = Path(file["filename"]).parts
        if "crates" not in parts:
            continue
        # The last `crates`, in case the checkout's own path has one.
        crate = parts[max(i for i, part in enumerate(parts) if part == "crates") + 1]
        summary = file["summary"]["lines"]
        lines[crate][0] += summary["covered"]
        lines[crate][1] += summary["count"]
    total = data["totals"]["lines"]
    lines["total"] = [total["covered"], total["count"]]
    return lines


def tests(junit_xml):
    """Every test as `binary test::path`, mapped to whether it failed."""
    root = ET.parse(junit_xml).getroot()
    return {
        f"{suite.get('name')} {case.get('name')}": any(
            case.find(tag) is not None for tag in ("failure", "error")
        )
        for suite in root.iter("testsuite")
        for case in suite.iter("testcase")
    }


def bullets(names):
    return "\n".join(f"- `{name}`" for name in names)


def percent(covered, count):
    return 100 * covered / count if count else None


def runs(lines):
    """Consecutive line numbers as (first, last) pairs."""
    out = []
    for line in sorted(lines):
        if out and line == out[-1][1] + 1:
            out[-1][1] = line
        else:
            out.append([line, line])
    return out


def coverage_section(base_dir, head_dir, diff_cover):
    base = crate_lines(base_dir / "cov.json")
    head = crate_lines(head_dir / "cov.json")
    rows = ["| | main | PR | change |", "|---|---:|---:|---:|"]
    for crate in sorted(set(base) | set(head), key=lambda c: (c == "total", c)):
        b = percent(*base[crate]) if crate in base else None
        h = percent(*head[crate]) if crate in head else None
        cells = [f"{v:.2f}%" if v is not None else "–" for v in (b, h)]
        change = f"{h - b:+.2f}" if b is not None and h is not None else "–"
        name = f"**{crate}**" if crate == "total" else f"`{crate}`"
        rows.append(f"| {name} | {cells[0]} | {cells[1]} | {change} |")

    report = json.loads(Path(diff_cover).read_text())
    changed = report["total_num_lines"]
    if not changed:
        diff = "No changed lines are coverable."
    else:
        missing = report["total_num_violations"]
        diff = (
            f"Changed lines: **{report['total_percent_covered']}%** covered "
            f"({changed - missing} of {changed})."
        )
        uncovered = [
            f"- `{path}`: "
            + ", ".join(str(a) if a == b else f"{a}–{b}" for a, b in runs(stats["violation_lines"]))
            for path, stats in sorted(report["src_stats"].items())
            if stats["violation_lines"]
        ]
        if uncovered:
            diff += "\n\nUncovered changed lines:\n" + "\n".join(uncovered)
    return "\n\n".join(["### Coverage (lines)", "\n".join(rows), diff])


def tests_section(base_dir, head_dir):
    base = tests(base_dir / "junit.xml")
    head = tests(head_dir / "junit.xml")
    added, removed = sorted(head.keys() - base), sorted(base.keys() - head)
    parts = ["### Tests", f"{len(base)} → {len(head)} (+{len(added)}, −{len(removed)})"]
    failing = sorted(name for name, failed in head.items() if failed)
    if failing:
        # Shown, not folded: a failure matters more than the counts.
        new = [name for name in failing if not base.get(name)]
        old = [name for name in failing if base.get(name)]
        lines = [f"> [!CAUTION]\n> {len(failing)} failing on this PR"]
        lines += [f"> - `{name}`" for name in new]
        lines += [f"> - `{name}` (also fails on main)" for name in old]
        parts.append("\n".join(lines))
    fixed = sorted(name for name, failed in base.items() if failed and head.get(name) is False)
    for title, names in (("Added", added), ("Removed", removed), ("Fixed: failing on main, passing here", fixed)):
        if names:
            parts.append(f"<details><summary>{title} ({len(names)})</summary>\n\n{bullets(names)}\n\n</details>")
    return "\n\n".join(parts)


def annotate(diff_cover):
    report = json.loads(Path(diff_cover).read_text())
    for path, stats in sorted(report["src_stats"].items()):
        for first, last in runs(stats["violation_lines"]):
            span = f"line={first},endLine={last}"
            print(f"::warning file={path},{span},title=Not covered::No test runs this changed line")


def main():
    base_dir, head_dir, diff_cover, out = sys.argv[1:]
    base_dir, head_dir = Path(base_dir), Path(head_dir)
    body = "\n\n".join(
        [
            "## Coverage and tests against main",
            coverage_section(base_dir, head_dir, diff_cover),
            tests_section(base_dir, head_dir),
            "<sub>From `cargo llvm-cov nextest` on main and on this PR. CI has no q, so the q oracle tests pass without checking anything.</sub>",
        ]
    )
    Path(out).write_text(body + "\n")
    annotate(diff_cover)


if __name__ == "__main__":
    main()
