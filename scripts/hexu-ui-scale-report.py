#!/usr/bin/env python3
"""Measures how hexu-ui scales and draws the results.

    scripts/hexu-ui-scale-report.py                                 draws docs/performance/benchmarks/hexu-ui-perf.html from docs/performance/benchmarks/hexu-ui-perf.json
    scripts/hexu-ui-scale-report.py --run Original=old Now=new      measures these binaries first, about 100 s for each

Build a binary with `cargo build --profile bench-fast --features bench` in native/hexu-ui. Sizes that were not measured are
projected if the model predicts the largest measured size from smaller ones, and are otherwise left out with the reason.
Use --output-stem NAME to save or redraw a measured-only report under docs/performance/benchmarks/NAME.{json,html}.
"""

import argparse
import html
import json
import math
import os
import re
import subprocess
import tempfile
import time
from itertools import groupby
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "docs/performance/benchmarks/hexu-ui-perf.json"
PAGE = ROOT / "docs/performance/benchmarks/hexu-ui-perf.html"
SIZES = [10**k for k in range(12)]
# Concurrent cases balanced for similar duration.
GROUPS = [
    "sort,message", "update", "history.load,stream.after", "stream.prose,stream.code", "stream.table,ui",
    "frame.hover,frame.long", "frame.scroll,frame.sidebar", "frame.board,compose", "palette", "find",
]
TITLES = {
    "sort.agents": "Sort the agents",
    "sort.workspaces": "Sort the workspaces",
    "sort.sidebar": "Rebuild the sidebar's tree",
    "message.agent": "Read an agent update from the daemon",
    "update.agent": "Show an agent update",
    "update.workspace": "Show a workspace update",
    "history.load": "Load a history, per row",
    "stream.after_history": "Stream text after a history",
    "stream.prose": "Stream into a long text",
    "stream.code": "Stream into a long code block",
    "stream.table": "Stream into a long table",
    "ui.galley": "Look up a laid out label",
    "frame.hover": "Frame of a chat, pointer moves",
    "frame.long_turn": "Frame of a chat with one long turn",
    "frame.scroll": "Frame of a chat that scrolls",
    "frame.sidebar": "Frame with a long sidebar",
    "frame.mention": "Frame with the mention picker open",
    "frame.partial": "Frame with a partial agent-name match",
    "frame.split_empty": "Frame with the split picker open and no query",
    "frame.board": "Frame of the task board",
    "compose.type": "Type a character into a message",
    "palette.idle": "Frame of the open palette",
    "palette.type": "Type a character into the palette",
    "find.type": "Type a character into Find",
    "find.idle": "Frame with Find open",
}
METRICS = {
    "instructions": ("Instructions", "per operation, user space"),
    "allocs": ("Allocations", "per operation"),
    "peak_extra_bytes": ("Extra memory", "most bytes the case held beyond its input"),
}
MEASURED_METRICS = METRICS | {
    "cpu_us": ("CPU time", "in microseconds per operation"),
    "wall_us": ("Elapsed time", "in microseconds per operation"),
    "cycles": ("CPU cycles", "per operation"),
    "cache_misses": ("Cache misses", "per operation"),
    "branch_misses": ("Branch misses", "per operation"),
    "alloc_bytes": ("Allocated bytes", "per operation"),
    "peak_rss_bytes": ("Peak process RSS", "in bytes, including setup and runtime"),
    "throughput": ("Throughput", "in operations per second, from median elapsed time"),
    "speedup": ("Elapsed-time speedup", "as a multiple of the first run at the same size"),
}
KEPT = [
    "n", "unit", "ops", "samples", "instructions", "instructions_range", "cycles", "cache_misses", "branch_misses", "cpu_us",
    "cpu_us_range", "wall_us", "allocs", "alloc_bytes", "peak_extra_bytes", "input_bytes", "skipped",
]


def measure(label, binary, groups):
    """Runs the groups in parallel, each in a home of its own."""
    began, jobs, cases = time.time(), [], {}
    with tempfile.TemporaryDirectory(prefix="hexu-ui-scale-") as scratch:
        for i, group in enumerate(groups):
            home = Path(scratch) / str(i)
            home.mkdir()
            env = {k: v for k, v in os.environ.items() if not k.startswith(("PASEO", "HEXU"))}
            env |= {"HOME": str(home)} | {f"XDG_{kind}_HOME": str(home / kind) for kind in ("CONFIG", "STATE", "CACHE", "DATA")}
            with open(home / "out.json", "w") as out:
                jobs.append((group, home, subprocess.Popen([binary, "--bench-scale", group], env=env, stdout=out)))
        for group, home, job in jobs:
            try:
                code = job.wait(timeout=max(1, 300 - (time.time() - began)))
            except subprocess.TimeoutExpired:
                for _, _, other in jobs:
                    other.kill()
                raise SystemExit(f"{label}: {group} took more than five minutes")
            if code:
                raise SystemExit(f"{label}: {group} ended with exit code {code}")
            report = json.loads((home / "out.json").read_text())
            for step in report["steps"]:
                cases.setdefault(step["case"], []).append({k: step[k] for k in KEPT if k in step})
    print(f"{label}: {sum(map(len, cases.values()))} steps in {time.time() - began:.0f} s")
    return {"label": label, "cpu": report["cpu"], "profile": report["profile"], "cases": cases}


def line_through(a, b):
    """y = c + k n"""
    k = (b[1] - a[1]) / (b[0] - a[0])
    return lambda n: a[1] - k * a[0] + k * n


def power_through(a, b):
    """y = c n^p"""
    p = math.log(b[1] / a[1]) / math.log(b[0] / a[0])
    return lambda n: a[1] * (n / a[0]) ** p


def project(points):
    """A model that predicts the last point from the two before it within 15 %, moved up to the last two, or None."""
    if len(points) < 3 or min(y for _, y in points[-3:]) <= 0:
        return None
    (a, b, last), found = points[-3:], None
    for name, through in (("linear", line_through), ("power", power_through)):
        error = abs(through(a, b)(last[0]) / last[1] - 1)
        if error <= 0.15 and (found is None or error < found[1]):
            found = name, error, through(b, last)
    return found


def series(steps, metric, memory):
    """A row for each size: (n, "M" | "P" | "N/A", value, note)."""
    measured = [(s["n"], s[metric]) for s in steps if metric in s]
    by_size = dict(measured)
    model = project(measured)
    fits = [s for s in steps if s.get("input_bytes")]
    per_item = max((s["input_bytes"] / s["n"] for s in fits[-1:]), default=0)
    if per_item and len(fits) > 1:
        # Without the part that does not grow.
        per_item = max(0, (fits[-1]["input_bytes"] - fits[-2]["input_bytes"]) / (fits[-1]["n"] - fits[-2]["n"]))
    rows = []
    for n in SIZES:
        if n in by_size:
            step = next(s for s in steps if s["n"] == n)
            rows.append((n, "M", by_size[n], f"{step['samples']} samples"))
        elif measured and n < measured[0][0]:
            rows.append((n, "N/A", None, f"The case starts at {short(measured[0][0])}"))
        elif per_item * n > memory:
            rows.append((n, "N/A", None, f"The input alone would take {short(per_item * n)}B of memory"))
        elif model is None:
            rows.append((n, "N/A", None, "No model predicted the last measured size"))
        else:
            name, error, value = model
            rows.append((n, "P", max(value(n), 0), f"{name} model, {error:.0%} off at {short(measured[-1][0])}"))
    return rows


def measured_series(steps, metric):
    by_size = {s["n"]: s for s in steps}
    rows = []
    for n in SIZES:
        step = by_size.get(n)
        if step is None:
            rows.append((n, "N/A", None, "No benchmark step recorded at this size"))
        elif step.get(metric) is not None:
            rows.append((n, "M", step[metric], f"{step['samples']} samples"))
        else:
            reason = step.get("skipped") or {
                "throughput": "Positive elapsed time required",
                "speedup": "Positive elapsed times required for this run and the first run",
                "cycles": "CPU cycle counter unavailable",
                "cache_misses": "Cache miss counter unavailable",
                "branch_misses": "Branch miss counter unavailable",
            }.get(metric, "Metric unavailable in this sample")
            rows.append((n, "N/A", None, reason))
    return rows


def add_elapsed_metrics(runs, cases):
    for case in cases:
        reference = {s["n"]: s.get("wall_us") for s in runs[0]["cases"].get(case, [])}
        for run in runs:
            for step in run["cases"].get(case, []):
                elapsed = step.get("wall_us")
                baseline = reference.get(step["n"])
                if elapsed is not None and elapsed > 0:
                    step["throughput"] = 1e6 / elapsed
                    if baseline is not None and baseline > 0:
                        step["speedup"] = baseline / elapsed


def short(x):
    if x is None:
        return ""
    for unit in ["", "K", "M", "G", "T", "P", "E"]:
        if abs(x) < 999.5:
            return f"{x:.3g}{unit}"
        x /= 1000
    return f"{x:.3g}Z"


W, H, LEFT, RIGHT, TOP, BOTTOM = 400, 220, 44, 10, 10, 26


def chart(case, rows_by_label, unit, measured_only):
    values = [y for rows in rows_by_label.values() for _, _, y, _ in rows if y is not None and y > 0]
    low = math.floor(math.log10(min(values, default=1)))
    high = math.ceil(math.log10(max(values, default=1)))
    high = max(high, low + 1)
    x_at = lambda n: LEFT + math.log10(n) / 11 * (W - LEFT - RIGHT)
    y_at = lambda y: TOP + (high - math.log10(max(y, 10.0**low))) / (high - low) * (H - TOP - BOTTOM)
    step = max(1, math.ceil((high - low) / 5))
    out = [f'<svg viewBox="0 0 {W} {H}" role="img" aria-label="{html.escape(TITLES.get(case, case))}">']
    for e in range(low, high + 1, step):
        out.append(f'<path class="grid" d="M{LEFT} {y_at(10.0**e):.1f}H{W - RIGHT}"/>')
        out.append(f'<text x="{LEFT - 6}" y="{y_at(10.0**e) + 3.5:.1f}" text-anchor="end">{short(10.0**e)}</text>')
    for n in SIZES[::3] + SIZES[-1:]:
        out.append(f'<text x="{x_at(n):.1f}" y="{H - 8}" text-anchor="{"end" if n == SIZES[-1] else "middle"}">{short(n)}</text>')
    out.append('<path class="cross" d=""/>')
    for i, rows in enumerate(rows_by_label.values()):
        known = [(x_at(n), y_at(y), status) for n, status, y, _ in rows if y is not None]
        measured = [(x, y) for x, y, status in known if status == "M"]
        projected = measured[-1:] + [(x, y) for x, y, status in known if status == "P"]
        if measured_only:
            lines = [
                ([(x_at(n), y_at(y)) for n, _, y, _ in segment if y is not None], "measured")
                for status, segment in groupby(rows, key=lambda row: row[1]) if status == "M"
            ]
        else:
            lines = [(projected, "projected"), (measured, "measured")]
        for points, kind in lines:
            if len(points) > 1:
                path = "L".join(f"{x:.1f} {y:.1f}" for x, y in points)
                out.append(f'<path class="s{i} {kind}" d="M{path}"/>')
        out += [f'<circle class="s{i}" cx="{x:.1f}" cy="{y:.1f}" r="4"/>' for x, y in measured]
    out.append("</svg>")
    tips = [[short(n), [[status, short(y), note] for status, y, note in (rows[k][1:] for rows in rows_by_label.values())]] for k, n in enumerate(SIZES)]
    data = html.escape(json.dumps({"unit": unit, "tips": tips}, separators=(",", ":")))
    return f'<div class="plot" data-plot="{data}">{"".join(out)}</div>'


def headline(case, metric, runs):
    """What changed at the largest size that the first and the last run share."""
    first, last = (dict((s["n"], s) for s in run["cases"].get(case, []) if s.get(metric) is not None) for run in (runs[0], runs[-1]))
    shared = sorted(set(first) & set(last))
    if not shared:
        return ""
    n = shared[-1]
    before, after = first[n][metric], last[n][metric]
    if before == 0 or after == 0 or metric in ("throughput", "speedup"):
        return f"{short(before)} → {short(after)} at {short(n)} {first[n]['unit']}"
    change = f"{before / after:.1f}× less" if before > after * 1.05 else f"{after / before:.2f}× as much" if after > before * 1.05 else "the same within 5 %"
    return f"{short(before)} → {short(after)} at {short(n)} {first[n]['unit']}, {change}"


def page(report, measured_only=False):
    runs, memory = report["runs"], report["memory_bytes"]
    labels = [run["label"] for run in runs]
    cases = list(dict.fromkeys(case for run in runs for case in run["cases"]))
    metrics = MEASURED_METRICS if measured_only else METRICS
    if measured_only:
        add_elapsed_metrics(runs, cases)
        available = {
            key for run in runs for steps in run["cases"].values()
            for step in steps for key, value in step.items() if value is not None
        }
        metrics = {key: label for key, label in metrics.items() if key in available}
    inputs, sections = [], []
    for k, (metric, (name, about)) in enumerate(metrics.items()):
        inputs.append(f'<input type="radio" name="metric" id="m{k}"{" checked" if k == 0 else ""}><label for="m{k}">{name}</label>')
        cards = []
        for case in cases:
            if measured_only:
                by_label = {run["label"]: measured_series(run["cases"].get(case, []), metric) for run in runs}
                if not any(status == "M" for rows in by_label.values() for _, status, _, _ in rows):
                    continue
            else:
                by_label = {run["label"]: series(run["cases"].get(case, []), metric, memory) for run in runs}
                by_label = {label: rows for label, rows in by_label.items() if any(y for _, _, y, _ in rows)}
                if len(by_label) < len(runs):
                    continue
            unit = next(s["unit"] for run in runs for s in run["cases"].get(case, []))
            rows = "".join(
                f"<tr><td>{short(n)}</td>" + "".join(f"<td>{status}</td><td>{short(y)}</td><td class=note>{html.escape(note)}</td>" for _, status, y, note in (r[i] for r in by_label.values())) + "</tr>"
                for i, n in enumerate(SIZES)
            )
            head = "".join(f"<th colspan=3>{html.escape(label)}</th>" for label in by_label)
            cards.append(
                f'<article><h2>{html.escape(TITLES.get(case, case))}</h2><p>{html.escape(headline(case, metric, runs))}</p>{chart(case, by_label, unit, measured_only)}'
                f'<details><summary>Table by number of {html.escape(unit)}</summary><div class=scroll><table><tr><th>Size</th>{head}</tr>{rows}</table></div></details></article>'
            )
        contents = "".join(cards)
        if not contents:
            contents = "<p>No measurements are available for this metric.</p>"
        sections.append(f'<section id="s{k}"><p class="about">{name} {about}.</p><div class="cards">{contents}</div></section>')
    legend = "".join(f'<span><i class="s{i}"></i>{html.escape(label)}</span>' for i, label in enumerate(labels))
    revisions = ", ".join(f'{html.escape(run["label"])} is {html.escape(run["revision"])}' for run in runs if run.get("revision"))
    shows = "".join(f"#m{k}:checked~#s{k}{{display:block}}#m{k}:checked+label{{background:var(--chosen);color:var(--text)}}" for k in range(len(metrics)))
    colors = "".join(f".s{i}{{--c:var(--series-{i + 1})}}" for i in range(len(runs)))
    explanation = "A dot is a measured size (M). A gap is unavailable (N/A), with the reason in the table."
    projection_legend = ""
    if not measured_only:
        explanation = ("A dot is a measured size (M). A dotted line is a projection (P) of a model that predicted the "
                       "largest measured size to within 15 %. A size without either is not available (N/A), with the reason in the table.")
        projection_legend = '<span><i class="dash"></i>Projected</span>'
    title = html.escape(report.get("title", "How hexu-ui scales"))
    return f"""<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>{title}</title>
<style>
:root{{color-scheme:light dark;--page:light-dark(#f6f6f6,#111);--surface:light-dark(#fff,#191919);--text:light-dark(#191919,#efefef);--quiet:light-dark(#666,#9c9c9c);--line:light-dark(#e6e6e6,#2c2c2c);--chosen:light-dark(#e2e2e2,#333);--series-1:light-dark(#f47230,#e76624);--series-2:light-dark(#257de0,#338ced);--series-3:light-dark(#00b894,#00a888)}}
body{{margin:0 auto;max-width:1320px;padding:24px;background:var(--page);color:var(--text);font:14px/1.5 system-ui,sans-serif}}
h1{{font-size:22px;margin:0 0 4px}}h2{{font-size:14px;margin:0}}p{{margin:0;color:var(--quiet)}}.about{{margin:12px 0}}
.intro{{max-width:80ch;margin-bottom:16px}}
.legend{{display:flex;flex-wrap:wrap;gap:16px;margin:0 0 12px}}.legend i{{display:inline-block;width:16px;height:2px;margin-right:6px;vertical-align:middle;background:var(--c)}}.legend .dash{{background:repeating-linear-gradient(90deg,var(--quiet) 0 4px,transparent 4px 7px)}}
input[name=metric]{{position:absolute;opacity:0}}input[name=metric]+label{{display:inline-block;padding:4px 12px;border-radius:6px;color:var(--quiet);cursor:pointer}}input[name=metric]:focus-visible+label{{outline:2px solid var(--series-2)}}
section{{display:none}}{shows}{colors}
.cards{{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,380px),1fr));gap:12px}}
article{{background:var(--surface);border-radius:8px;padding:14px;min-width:0}}article>p{{font-size:12px}}
.plot{{position:relative;margin-top:8px}}svg{{display:block;width:100%;height:auto}}
svg text{{fill:var(--quiet);font-size:10px;font-variant-numeric:tabular-nums}}.grid{{stroke:var(--line);stroke-width:1}}.cross{{stroke:var(--quiet);stroke-width:1}}
path.measured,path.projected{{fill:none;stroke:var(--c);stroke-width:2;stroke-linejoin:round;stroke-linecap:round}}path.projected{{stroke-dasharray:2 5}}circle{{fill:var(--c);stroke:var(--surface);stroke-width:2}}
.tip{{position:absolute;top:0;z-index:1;pointer-events:none;background:var(--surface);border:1px solid var(--line);border-radius:6px;padding:6px 10px;font-size:12px;white-space:nowrap;box-shadow:0 2px 8px #0003}}.tip b{{margin-right:6px}}.tip i{{display:inline-block;width:12px;height:2px;margin-right:6px;vertical-align:middle;background:var(--c)}}.tip span{{color:var(--quiet)}}
details{{margin-top:6px;font-size:12px}}summary{{cursor:pointer;color:var(--quiet)}}.scroll{{overflow-x:auto}}table{{border-collapse:collapse;font-variant-numeric:tabular-nums}}td,th{{padding:2px 8px 2px 0;text-align:left;white-space:nowrap}}.note{{color:var(--quiet)}}
</style>
<h1>{title}</h1>
<p class="intro">The cost of {len(cases)} operations for inputs from 1 to 100 billion items. {explanation} {revisions}. {html.escape(runs[-1]["cpu"])}, {html.escape(report["date"])}.</p>
<div class="legend">{legend}{projection_legend}</div>
{"".join(inputs)}
{"".join(sections)}
<script>
const labels = {json.dumps(labels).replace("<", "\\u003c")};
for (const plot of document.querySelectorAll(".plot")) {{
  const {{ unit, tips }} = JSON.parse(plot.dataset.plot), svg = plot.firstChild, cross = svg.querySelector(".cross");
  const left = {LEFT}, wide = {W - LEFT - RIGHT};
  let tip;
  const hide = () => {{ tip?.remove(); tip = undefined; cross.setAttribute("d", ""); }};
  const show = (k) => {{
    const at = Math.max(0, Math.min(tips.length - 1, k));
    if (!tip) {{ tip = document.createElement("div"); tip.className = "tip"; plot.append(tip); }}
    const [size, rows] = tips[at], x = left + at / (tips.length - 1) * wide;
    cross.setAttribute("d", `M${{x}} {TOP}V{H - BOTTOM}`);
    tip.replaceChildren(document.createTextNode(`${{size}} ${{unit}}`), ...rows.map(([status, value, note], i) => {{
      const row = document.createElement("div"), key = document.createElement("i"), strong = document.createElement("b"), about = document.createElement("span");
      key.className = `s${{i}}`; strong.textContent = value || "N/A"; about.textContent = `${{labels[i]}}, ${{status === "P" ? "projected" : status === "M" ? "measured" : note}}`;
      row.append(key, strong, about); return row;
    }}));
    const right = at >= tips.length / 2, share = x / {W} * 100;
    tip.style.left = right ? "" : `calc(${{share}}% + 10px)`; tip.style.right = right ? `calc(${{100 - share}}% + 10px)` : "";
  }};
  svg.addEventListener("pointermove", (e) => {{ const box = svg.getBoundingClientRect(); show(Math.round(((e.clientX - box.left) / box.width * {W} - left) / wide * (tips.length - 1))); }});
  svg.addEventListener("pointerleave", hide);
}}
</script>
</html>
"""


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--run", nargs="+", metavar="LABEL[@REVISION]=BINARY", default=[], help="measure these binaries, the one to compare with first")
    ap.add_argument("--cases", nargs="+", default=GROUPS, help="benchmark groups, each a comma-separated list of case prefixes")
    ap.add_argument("--output-stem", metavar="NAME", help="save or redraw a measured-only report as docs/performance/benchmarks/NAME.{json,html}")
    args = ap.parse_args()
    data, output = DATA, PAGE
    if args.output_stem is not None:
        if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", args.output_stem):
            ap.error("--output-stem must be a filename stem")
        data = DATA.with_name(f"{args.output_stem}.json")
        output = PAGE.with_name(f"{args.output_stem}.html")
    if args.run:
        runs = []
        for spec in args.run:
            label, _, binary = spec.partition("=")
            label, _, revision = label.partition("@")
            runs.append(measure(label, binary, args.cases) | {"revision": revision})
        memory = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
        report = {"date": time.strftime("%Y-%m-%d"), "memory_bytes": memory, "runs": runs}
        data.write_text(json.dumps(report, separators=(",", ":")).replace('{"n"', '\n{"n"') + "\n")
    output.write_text(page(json.loads(data.read_text()), measured_only=args.output_stem is not None))
    print(f"wrote {output.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
