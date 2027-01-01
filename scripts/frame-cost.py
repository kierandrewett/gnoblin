#!/usr/bin/env python3
"""Measure what drawing frames costs the compositor and the devkit, per scenario and renderer, and compare two runs.

    scripts/frame-cost.py measure [--renderers software gles vulkan] [--scenarios NAME ...] [--seconds 8] [--profile P] [--out FILE]
    scripts/frame-cost.py devkit  [--renderers software gles vulkan] [--scenarios NAME ...] [--seconds 8] [--profile P] [--out FILE]
    scripts/frame-cost.py compare BEFORE.jsonl AFTER.jsonl

`measure` runs the ignored `frame_cost` test of `crates/gnoblin-bin/tests/modular/frame_cost.rs` once per renderer (its header
says what each scenario does and how the numbers are read) and prints the result as a Markdown table. `devkit` does the same
for the devkit's path, `crates/gnoblin-devkit/tests/frame_cost.rs`: it starts a headless Sway as the devkit's host, and each
row holds the devkit's CPU and the session's. `--out` appends one JSON line per scenario and renderer, which `compare` reads:
it prints the table of a change, CPU milliseconds and damaged pixels per frame before and after. The session needs the staged
libraries of the profile under test, `release` unless `--profile` or `GNOBLIN_FRAME_COST_PROFILE` names another
(`cargo xtask stage --release`); `just frame-cost` does both.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RENDERERS = ("software", "gles", "vulkan")
SESSION_PREFIX = "frame-cost "
DEVKIT_PREFIX = "frame-cost-devkit "

# Where each renderer's rows are appended as soon as it has finished, and the renderers whose run failed.
OUT: list[Path] = []
FAILED: list[str] = []


def run_test(command: list[str], env: dict[str, str], prefix: str, renderer: str) -> list[dict]:
    print(f"frame-cost: {renderer}", file=sys.stderr)
    run = subprocess.run(command, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, check=False)
    rows = []
    for line in run.stdout.splitlines():
        # The test harness may print its own "test name ... " before the line, on the same one.
        at = line.find(prefix)
        if at >= 0:
            rows.append(json.loads(line[at + len(prefix) :]))
        else:
            print(line, file=sys.stderr)
    if run.returncode != 0 or not rows:
        print(f"frame-cost: the {renderer} run failed (exit {run.returncode}, {len(rows)} measured)", file=sys.stderr)
        FAILED.append(renderer)
    for path in OUT:
        with open(path, "a", encoding="utf-8") as out:
            out.writelines(json.dumps(row) + "\n" for row in rows)
    return rows


def environment(renderer: str, scenarios: list[str], seconds: int) -> dict[str, str]:
    return {
        **os.environ,
        "GNOBLIN_FRAME_COST_RENDERER": renderer,
        "GNOBLIN_FRAME_COST_SECONDS": str(seconds),
        "GNOBLIN_FRAME_COST_SCENARIOS": ",".join(scenarios),
    }


def measure(renderers: list[str], scenarios: list[str], seconds: int, profile: str) -> list[dict]:
    command = [
        "cargo",
        "test",
        "--profile",
        profile,
        "--locked",
        "-p",
        "gnoblin-bin",
        "--test",
        "modular",
        "frame_cost",
    ]
    command += ["--", "--ignored", "--nocapture", "--test-threads=1"]
    rows: list[dict] = []
    for renderer in renderers:
        rows += run_test(command, environment(renderer, scenarios, seconds), SESSION_PREFIX, renderer)
    return rows


def devkit(renderers: list[str], scenarios: list[str], seconds: int, profile: str) -> list[dict]:
    """Runs the devkit's test against a headless Sway, which this starts the way real-host-conformance.sh does."""
    runtime = tempfile.mkdtemp(prefix="frame-cost-host-")
    os.chmod(runtime, 0o700)
    host = {
        **os.environ,
        "XDG_RUNTIME_DIR": runtime,
        "WLR_BACKENDS": "headless",
        "WLR_LIBINPUT_NO_DEVICES": "1",
        "WLR_RENDERER": "pixman",
    }
    log = open(Path(runtime) / "host.log", "w", encoding="utf-8")
    sway = subprocess.Popen(["sway", "--unsupported-gpu"], env=host, stdout=log, stderr=log)
    try:
        socket = Path(runtime) / "wayland-1"
        for _ in range(100):
            if socket.exists():
                break
            if sway.poll() is not None:
                sys.exit(f"frame-cost: sway exited:\n{(Path(runtime) / 'host.log').read_text()}")
            time.sleep(0.1)
        else:
            sys.exit("frame-cost: sway never made its socket")
        command = [
            "cargo",
            "test",
            "--profile",
            profile,
            "--locked",
            "--manifest-path",
            "crates/gnoblin-devkit/Cargo.toml",
        ]
        command += ["--target-dir", os.environ.get("CARGO_TARGET_DIR", "target"), "--test", "frame_cost"]
        command += ["--", "--ignored", "--nocapture", "--test-threads=1"]
        rows: list[dict] = []
        for renderer in renderers:
            env = environment(renderer, scenarios, seconds)
            env |= {"XDG_RUNTIME_DIR": runtime, "GNOBLIN_HOST_SOCKET": "wayland-1"}
            env["SWAYSOCK"] = glob.glob(f"{runtime}/sway-ipc.*.sock")[0]
            rows += run_test(command, env, DEVKIT_PREFIX, renderer)
        return rows
    finally:
        sway.terminate()
        sway.wait()
        log.close()


def share(row: dict) -> str:
    return f"{row['damage_px_per_frame']:.0f} ({100 * row['damage_px_per_frame'] / row['output_px']:.1f} %)"


def table(rows: list[dict]) -> str:
    lines = [
        "| Scenario | Renderer | Frames | CPU ms/frame | CPU % of a core | Damage px/frame (of the output) |",
        "| -------- | -------- | -----: | -----------: | --------------: | ------------------------------: |",
    ]
    devkit_lines = [
        "| Scenario | Renderer | Frames | Devkit ms/frame | Devkit % | Session ms/frame | Session % | Damage px/frame |",
        "| -------- | -------- | -----: | --------------: | -------: | ---------------: | --------: | --------------: |",
    ]
    for row in rows:
        if "devkit_cpu_ms_per_frame" in row:
            devkit_lines.append(
                f"| {row['scenario']} | {row['renderer']} | {row['frames']} | {row['devkit_cpu_ms_per_frame']:.2f} "
                f"| {row['devkit_cpu_percent']:.1f} | {row['compositor_cpu_ms_per_frame']:.2f} "
                f"| {row['compositor_cpu_percent']:.1f} | {share(row)} |"
            )
        else:
            lines.append(
                f"| {row['scenario']} | {row['renderer']} | {row['frames']} | {row['cpu_ms_per_frame']:.2f} "
                f"| {row['cpu_percent']:.1f} | {share(row)} |"
            )
    tables = [lines] if len(lines) > 2 else []
    tables += [devkit_lines] if len(devkit_lines) > 2 else []
    return "\n\n".join("\n".join(t) for t in tables)


def read(path: str) -> dict[tuple[str, str], dict]:
    """The rows of a file by scenario and renderer; of repeated runs, the one with the median CPU per frame."""
    groups: dict[tuple[str, str], list[dict]] = {}
    for line in Path(path).read_text().splitlines():
        if line.strip():
            row = json.loads(line)
            groups.setdefault((row["scenario"], row["renderer"]), []).append(row)
    cost = lambda row: row.get("cpu_ms_per_frame", row.get("devkit_cpu_ms_per_frame", 0.0))  # noqa: E731
    return {key: sorted(rows, key=cost)[len(rows) // 2] for key, rows in groups.items()}


def compare(before: dict[tuple[str, str], dict], after: dict[tuple[str, str], dict]) -> str:
    lines = [
        "| Scenario | Renderer | CPU ms/frame before | after | CPU % before | after | Damage px/frame before | after |",
        "| -------- | -------- | ------------------: | ----: | -----------: | ----: | ---------------------: | ----: |",
    ]
    devkit_lines = [
        "| Scenario | Renderer | Devkit ms/frame before | after | Session ms/frame before | after | Damage px/frame before | after |",
        "| -------- | -------- | ---------------------: | ----: | ----------------------: | ----: | ---------------------: | ----: |",
    ]
    for key in sorted(before.keys() & after.keys()):
        old, new = before[key], after[key]
        if "devkit_cpu_ms_per_frame" in old:
            devkit_lines.append(
                f"| {key[0]} | {key[1]} | {old['devkit_cpu_ms_per_frame']:.2f} | {new['devkit_cpu_ms_per_frame']:.2f} "
                f"| {old['compositor_cpu_ms_per_frame']:.2f} | {new['compositor_cpu_ms_per_frame']:.2f} "
                f"| {old['damage_px_per_frame']:.0f} | {new['damage_px_per_frame']:.0f} |"
            )
        else:
            lines.append(
                f"| {key[0]} | {key[1]} | {old['cpu_ms_per_frame']:.2f} | {new['cpu_ms_per_frame']:.2f} "
                f"| {old['cpu_percent']:.1f} | {new['cpu_percent']:.1f} "
                f"| {old['damage_px_per_frame']:.0f} | {new['damage_px_per_frame']:.0f} |"
            )
    tables = [lines] if len(lines) > 2 else []
    tables += [devkit_lines] if len(devkit_lines) > 2 else []
    return "\n\n".join("\n".join(t) for t in tables)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, text in (("measure", "run the session's scenarios"), ("devkit", "run the devkit's scenarios")):
        run = commands.add_parser(name, help=text)
        run.add_argument("--renderers", nargs="+", choices=RENDERERS, default=list(RENDERERS))
        run.add_argument("--scenarios", nargs="*", default=[], help="scenario names; all when none")
        run.add_argument("--seconds", type=int, default=8, help="the length of each measured span")
        run.add_argument(
            "--profile",
            default=os.environ.get("GNOBLIN_FRAME_COST_PROFILE", "release"),
            help="the cargo profile under test, which must be built and staged (default: release)",
        )
        run.add_argument("--out", help="a file to append one JSON line per scenario and renderer to")
    diff = commands.add_parser("compare", help="the table of a change")
    diff.add_argument("before")
    diff.add_argument("after")
    args = parser.parse_args()
    if args.command == "compare":
        print(compare(read(args.before), read(args.after)))
        return
    if args.out:
        OUT.append(Path(args.out))
    rows = (measure if args.command == "measure" else devkit)(
        args.renderers, args.scenarios, args.seconds, args.profile
    )
    print(table(rows))
    if FAILED:
        sys.exit(f"frame-cost: no figures for {', '.join(FAILED)}")


if __name__ == "__main__":
    main()
