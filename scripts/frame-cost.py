#!/usr/bin/env python3
"""Measure what drawing frames costs the compositor, per scenario and renderer, and compare two runs.

    scripts/frame-cost.py measure [--renderers software gles vulkan] [--scenarios NAME ...] [--seconds 8] [--out FILE]
    scripts/frame-cost.py compare BEFORE.jsonl AFTER.jsonl

`measure` runs the ignored `frame_cost` test of `crates/gnoblin-bin/tests/modular/frame_cost.rs` once per renderer (its header
says what each scenario does and how the numbers are read) and prints the result as a Markdown table. `--out` appends one JSON
line per scenario and renderer, which `compare` reads: it prints the table of a change, CPU milliseconds and damaged pixels
per frame before and after. The session needs the staged libraries (`cargo xtask stage`); `just frame-cost` does both.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RENDERERS = ("software", "gles", "vulkan")
PREFIX = "frame-cost "


def measure(renderers: list[str], scenarios: list[str], seconds: int) -> list[dict]:
    rows: list[dict] = []
    for renderer in renderers:
        env = {
            **os.environ,
            "GNOBLIN_FRAME_COST_RENDERER": renderer,
            "GNOBLIN_FRAME_COST_SECONDS": str(seconds),
            "GNOBLIN_FRAME_COST_SCENARIOS": ",".join(scenarios),
        }
        command = [
            "cargo",
            "test",
            "--release",
            "--locked",
            "-p",
            "gnoblin-bin",
            "--test",
            "modular",
            "frame_cost",
            "--",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        print(f"frame-cost: {renderer}", file=sys.stderr)
        run = subprocess.run(command, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, check=False)
        found = 0
        for line in run.stdout.splitlines():
            if line.startswith(PREFIX):
                rows.append(json.loads(line[len(PREFIX) :]))
                found += 1
            else:
                print(line, file=sys.stderr)
        if run.returncode != 0 or found == 0:
            sys.exit(f"frame-cost: the {renderer} run failed (exit {run.returncode}, {found} scenarios measured)")
    return rows


def share(row: dict) -> str:
    return f"{row['damage_px_per_frame']:.0f} ({100 * row['damage_px_per_frame'] / row['output_px']:.1f} %)"


def table(rows: list[dict]) -> str:
    lines = [
        "| Scenario | Renderer | Frames | CPU ms/frame | CPU % of a core | Damage px/frame (of the output) |",
        "| -------- | -------- | -----: | -----------: | --------------: | ------------------------------: |",
    ]
    for row in rows:
        lines.append(
            f"| {row['scenario']} | {row['renderer']} | {row['frames']} | {row['cpu_ms_per_frame']:.2f} "
            f"| {row['cpu_percent']:.1f} | {share(row)} |"
        )
    return "\n".join(lines)


def read(path: str) -> dict[tuple[str, str], dict]:
    rows = [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()]
    return {(row["scenario"], row["renderer"]): row for row in rows}


def compare(before: dict[tuple[str, str], dict], after: dict[tuple[str, str], dict]) -> str:
    lines = [
        "| Scenario | Renderer | CPU ms/frame before | after | CPU % before | after | Damage px/frame before | after |",
        "| -------- | -------- | ------------------: | ----: | -----------: | ----: | ---------------------: | ----: |",
    ]
    for key in sorted(before.keys() & after.keys()):
        old, new = before[key], after[key]
        lines.append(
            f"| {key[0]} | {key[1]} | {old['cpu_ms_per_frame']:.2f} | {new['cpu_ms_per_frame']:.2f} "
            f"| {old['cpu_percent']:.1f} | {new['cpu_percent']:.1f} "
            f"| {old['damage_px_per_frame']:.0f} | {new['damage_px_per_frame']:.0f} |"
        )
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("measure", help="run the scenarios")
    run.add_argument("--renderers", nargs="+", choices=RENDERERS, default=list(RENDERERS))
    run.add_argument("--scenarios", nargs="*", default=[], help="scenario names; all when none")
    run.add_argument("--seconds", type=int, default=8, help="the length of each measured span")
    run.add_argument("--out", help="a file to append one JSON line per scenario and renderer to")
    diff = commands.add_parser("compare", help="the table of a change")
    diff.add_argument("before")
    diff.add_argument("after")
    args = parser.parse_args()
    if args.command == "measure":
        rows = measure(args.renderers, args.scenarios, args.seconds)
        if args.out:
            with open(args.out, "a", encoding="utf-8") as out:
                out.writelines(json.dumps(row) + "\n" for row in rows)
        print(table(rows))
    else:
        print(compare(read(args.before), read(args.after)))


if __name__ == "__main__":
    main()
