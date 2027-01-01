#!/usr/bin/env python3
"""Combine picker frame, session microbenchmark, and web turn timing results."""

import argparse
import json
import runpy
import time
from collections import defaultdict
from pathlib import Path
from statistics import median

SCALING = runpy.run_path(str(Path(__file__).with_name("hexu-ui-scale-report.py")))
FRAME_CASES = ("frame.mention", "frame.partial", "frame.split_empty")
SESSION_CASES = {
    "empty_at": "empty mention",
    "partial": "partial mention",
    "no_match": "mention without matches",
    "explicit_all": "explicit all-sessions request",
}
VARIANTS = ("baseline", "candidate")


def frame_cases(raw):
    cases = {case: [] for case in FRAME_CASES}
    for step in raw["steps"]:
        if step["case"] in cases:
            cases[step["case"]].append(step)
    if missing := [case for case, steps in cases.items() if not steps]:
        raise ValueError(f"Missing frame cases: {', '.join(missing)}")
    return cases


def session_cases(sizes):
    cases = {workload: [] for workload in SESSION_CASES}
    for size in sizes:
        common = {"n": size["size"], "unit": "agents"}
        if size["status"] != "M":
            for steps in cases.values():
                steps.append(common | {"skipped": size["reason"]})
            continue
        for sample in size["workloads"]:
            elapsed = sample["elapsed_ns"]
            steps = cases[sample["workload"]]
            steps.append(common | sample | {
                "samples": len(elapsed),
                "ops": sample["operations"],
                "wall_us": median(elapsed) / sample["operations"] / 1_000,
                "allocs": sample["allocations_per_op"],
                "alloc_bytes": sample["allocated_bytes_per_op"],
            })
    return {f"Synthetic session microbenchmark · {SESSION_CASES[key]}": steps for key, steps in cases.items()}


def read_web(path, short):
    with path.open() as source:
        metadata = json.loads(next(source))
        groups = defaultdict(list)
        for line in source:
            if line.strip():
                sample = json.loads(line)
                groups[sample["variant"], sample["headRows"], sample["tailRows"]].append(sample)
    if short:
        with short.open() as source:
            extra = json.loads(next(source))
            if any(metadata[k] != extra[k] for k in ("revision", "node", "heads", "runs")):
                raise ValueError("Incompatible web runs")
            metadata["short"] = extra
            for line in source:
                sample = json.loads(line)
                key = sample["variant"], sample["headRows"], sample["tailRows"]
                groups[key].append(sample)
    cases = {variant: {} for variant in VARIANTS}
    for (variant, head, tail), samples in sorted(groups.items()):
        # Report the longest run at each size and retain the shorter samples separately.
        iterations = max(s["iterations"] for s in samples)
        shorter = [s for s in samples if s["iterations"] != iterations]
        samples = [s for s in samples if s["iterations"] == iterations]
        if len(samples) != metadata["runs"]:
            raise ValueError(f"Incomplete web run at {tail} tail rows and {head} head rows")
        case = f"Synthetic web turn timing · {head} head {'row' if head == 1 else 'rows'}"
        cases[variant].setdefault(case, []).append({
            "n": tail,
            "unit": "tail rows",
            "samples": len(samples),
            "ops": samples[0]["iterations"],
            "wall_us": median(s["elapsedMs"] * 1_000 / s["iterations"] for s in samples),
            "cpu_us": median(s["cpuUs"] / s["iterations"] for s in samples),
            "peak_rss_bytes": median(s["maxRssKiB"] * 1_024 for s in samples),
            "sample_results": samples,
            "shorter_runs": shorter,
        })
    if not all(cases.values()):
        raise ValueError("Web timing needs both baseline and candidate samples")
    return metadata, cases


def build_report(before, after, session, web, revision, short):
    frames = dict(zip(VARIANTS, (before, after)))
    web_metadata, web_cases = read_web(web, short)
    return {
        "title": "Picker frames, session matching, and web turn timing",
        "date": time.strftime("%Y-%m-%d"),
        "memory_bytes": session["host"]["memory_bytes"],
        "sources": {
            "frames": {
                variant: {key: value for key, value in raw.items() if key != "steps"}
                for variant, raw in frames.items()
            },
            "session": {key: value for key, value in session.items() if key != "results"} | {
                "revisions": {
                    variant: {key: value for key, value in result.items() if key != "sizes"}
                    for variant, result in session["results"].items()
                },
            },
            "web": web_metadata,
        },
        "runs": [
            {
                "label": variant.capitalize(),
                "revision": revision if variant == "candidate" else session["results"]["baseline"]["revision"][:8],
                "cpu": frames[variant]["cpu"],
                "profile": frames[variant]["profile"],
                "cases": (
                    frame_cases(frames[variant])
                    | session_cases(session["results"][variant]["sizes"])
                    | web_cases[variant]
                ),
            }
            for variant in VARIANTS
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", required=True, type=Path, help="baseline picker frame benchmark JSON")
    parser.add_argument("--after", required=True, type=Path, help="candidate picker frame benchmark JSON")
    parser.add_argument("--session", required=True, type=Path, help="session matching benchmark JSON")
    parser.add_argument("--web", required=True, type=Path, help="web turn timing benchmark JSONL")
    parser.add_argument("--web-short", type=Path, help="longer repeats on short web histories")
    parser.add_argument("--intermediate", type=Path, help="frame results after the first optimization")
    parser.add_argument("--intermediate-revision", default="")
    parser.add_argument("--revision", default="", help="candidate source revision")
    args = parser.parse_args()
    before, after, session = (json.loads(path.read_text()) for path in (args.before, args.after, args.session))
    report = build_report(before, after, session, args.web, args.revision, args.web_short)
    if args.intermediate:
        middle = json.loads(args.intermediate.read_text())
        report["runs"].insert(1, {
            "label": "Bounded pickers",
            "revision": args.intermediate_revision,
            "cpu": middle["cpu"],
            "profile": middle["profile"],
            "cases": frame_cases(middle),
        })
    docs = SCALING["ROOT"] / "docs" / "performance" / "benchmarks"
    (docs / "hexu-ui-pickers.json").write_text(json.dumps(report, separators=(",", ":")).replace('{"n"', '\n{"n"') + "\n")
    (docs / "hexu-ui-pickers.html").write_text(SCALING["page"](report, measured_only=True))
    print("wrote docs/performance/benchmarks/hexu-ui-pickers.json and docs/performance/benchmarks/hexu-ui-pickers.html")


if __name__ == "__main__":
    main()
