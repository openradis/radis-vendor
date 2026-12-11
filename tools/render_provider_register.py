#!/usr/bin/env python3
"""Render the reviewed provider board and, when supplied, the static website."""
import argparse
import hashlib
import json
import os.path
import re
import sys
import tomllib
from html import escape
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BOARD = ROOT / "docs/providers/README.md"
PUBLIC = "https://github.com/openradis/radis-vendor/blob/main/"
IMPLEMENTATIONS = {
    "bundled": "Bundled adapter", "foundation": "Foundation",
    "external": "External example", "investigated": "Investigated",
    "connector": "Bundled connector",
}
REVIEW_TYPES = {
    "attempt": "Staging attempt", "api": "API acknowledgment",
    "sampled": "Sampled cache behavior", "outside": "Outside reproduction",
}


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def source_file(relative):
    path = ROOT / relative
    if not re.fullmatch(r"[A-Za-z0-9_./-]+", relative) or not path.resolve().is_relative_to(ROOT):
        raise ValueError(f"expected a repository-relative path: {relative}")
    if Path(relative).is_absolute() or ".." in Path(relative).parts or not path.is_file():
        raise ValueError(f"missing or invalid source: {relative}")
    return path


def load_register():
    records = read_json(ROOT / "docs/providers/register.json")
    ids = set()
    features = []
    briefs = set()
    for row in records:
        key = row["id"]
        if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", key) or key in ids:
            raise ValueError(f"invalid or duplicate provider anchor: {key}")
        ids.add(key)
        if row["implementation"] not in IMPLEMENTATIONS:
            raise ValueError(f"{key}: unknown implementation state")
        for field in ("product", "operation", "evidence", "next"):
            if not isinstance(row[field], str) or not row[field].strip():
                raise ValueError(f"{key}: missing {field}")
        path = source_file(row["source"])
        if path.parent == BOARD.parent:
            briefs.add(path)
        if row["implementation"] in ("bundled", "connector"):
            features.append(row["feature"])
        elif "feature" in row:
            raise ValueError(f"{key}: only a bundled target has a Cargo feature")
    manifest = tomllib.loads((ROOT / "crates/radis-vendor/Cargo.toml").read_text())
    if sorted(features) != sorted(manifest["features"]["all"]):
        raise ValueError("bundled targets differ from the bridge's all feature")
    if briefs != set(BOARD.parent.glob("*.md")) - {BOARD}:
        raise ValueError("the register must cover each provider brief")
    return records


def reviewed_reports(row):
    # Only explicit entries in the reviewed register are eligible for display.
    # A newly submitted JSON file cannot promote itself into either publication.
    if not isinstance(row["reviewed_reports"], list):
        raise ValueError(f"{row['product']}: reviewed_reports must be an array")
    result = []
    seen = set()
    for review in row["reviewed_reports"]:
        relative = review["file"]
        if relative in seen:
            raise ValueError(f"{relative}: listed twice for the same product")
        seen.add(relative)
        if not re.fullmatch(r"verification/reports/[a-z0-9-]+\.json", relative):
            raise ValueError(f"expected a versioned staging report: {relative}")
        report = read_json(source_file(relative))
        if report["product"] != row["product"] or report["environment"] != "authorized-provider-staging":
            raise ValueError(f"{relative}: wrong product or environment for provider evidence")
        if not review["reviewer"].strip() or not report["scope"].strip():
            raise ValueError(f"{relative}: name the reviewer and the scope")
        outcome = report["result"]
        basis = review["basis"]
        if outcome not in {"observed", "failed", "inconclusive"} or basis not in REVIEW_TYPES:
            raise ValueError(f"{relative}: unknown result or review basis")
        if basis == "api" and not (report["operation"].get("acknowledgment") or "").strip():
            raise ValueError(f"{relative}: missing API acknowledgment")
        if basis == "sampled" and outcome != "observed":
            raise ValueError(f"{relative}: a sampled result needs observations")
        if basis == "outside" and not (report.get("prior_report") or "").strip():
            raise ValueError(f"{relative}: link the earlier report for an outside reproduction")
        label = f"{REVIEW_TYPES[basis]} ({outcome}), {report['date_utc'][:10]}. {report['scope']}"
        result.append((label, relative))
    return result


def markdown(value):
    return re.sub(r"([\\|\[\]*_`])", r"\\\1", escape(value, quote=False)).replace("\n", " ")


def render_register(records):
    header = ["Infrastructure", "Implementation and local evidence", "Provider-account evidence", "Next contribution"]
    md = ["| " + " | ".join(header) + " |", "| --- | --- | --- | --- |"]
    rows = []
    destinations = []
    named_product_reports = 0
    reported_products = set()
    for row in records:
        name = row["product"]
        kind = row["implementation"]
        state = IMPLEMENTATIONS[kind]
        path = row["source"]
        reviews = reviewed_reports(row)
        if reviews and kind != "connector":
            named_product_reports += len(reviews)
            reported_products.add(name)
        pending = {"connector": "Depends on the receiver", "investigated": "No purge experiment"}.get(kind, "Awaiting operator")
        md_reports = [f"[{markdown(label)}]({os.path.relpath(ROOT / f, BOARD.parent)})" for label, f in reviews]
        web_reports = [f'<a href="{PUBLIC}{f}">{escape(label)}</a>' for label, f in reviews]
        md.append("| " + " | ".join([
            f"[{markdown(name)}]({os.path.relpath(ROOT / path, BOARD.parent)}) — {markdown(row['operation'])}",
            f"{state}. {markdown(row['evidence'])}", " / ".join(md_reports) or pending, markdown(row["next"]),
        ]) + " |")
        key = row["id"]
        link_label = {"bundled": "Adapter source", "connector": "Receiver quickstart"}.get(kind, "Technical brief")
        destinations.append(f'<li><a href="#{key}">{escape(name)}</a></li>')
        local = f'<strong>{state}</strong><br>{escape(row["evidence"])}'
        live = "<br>".join(web_reports) or pending
        task = (f'{escape(row["next"])} <a href="{PUBLIC}{path}" '
                f'aria-label="{link_label} for {escape(name)}">{link_label}</a>.')
        cells = "".join(
            f'<td role="cell"><span class="mobile-field" aria-hidden="true">{label}</span>{value}</td>'
            for label, value in zip(header[1:], (local, live, task))
        )
        rows.append(
            f'<tr id="{key}" role="row"><th scope="row" role="rowheader">'
            f'<a class="provider-anchor" href="#{key}">{escape(name)}</a>'
            f'<span>{escape(row["operation"])}</span></th>{cells}</tr>'
        )
    bundled = sum(row["implementation"] == "bundled" for row in records)
    packages = sum(row["implementation"] in ("external", "foundation") for row in records)
    report_noun = "report" if named_product_reports == 1 else "reports"
    product_noun = "product" if len(reported_products) == 1 else "products"
    tally = (f"The register lists {named_product_reports} reviewed staging {report_noun} "
             f"across {len(reported_products)} distinct provider {product_noun}.")
    html = [f"<p>The bridge bundles {bundled} CDN adapters. Contribution packages cover {packages} additional providers. {tally}</p>",
            '<details class="provider-index"><summary>Jump to a provider</summary><ul>',
            *destinations, '</ul></details>',
            '<div class="table-scroll" role="region" aria-label="Provider register" tabindex="0">',
            '<table class="provider-register" role="table"><caption>Integration paths, evidence and work an operator can contribute</caption>',
            '<thead role="rowgroup"><tr role="row">' + "".join(f'<th scope="col" role="columnheader">{h}</th>' for h in header) + '</tr></thead><tbody role="rowgroup">',
            *rows, '</tbody></table></div>']
    return "\n".join([tally, "", *md]), "\n".join(html)


def render_observation():
    directory = ROOT / "verification"
    report = read_json(directory / "local-report.json")
    scenario = read_json(directory / "scenario.json")
    if (report["environment"] != "local" or report["result"] != "observed"
            or report["scenario"] != scenario["id"]
            or set(report["routes"]) != {entry["path"] for entry in scenario["routes"]}):
        raise ValueError("expected the local reference result for the recorded routes")
    html = [f'<details id="reference-observation"><summary>Local reference observation · {escape(report["date_utc"][:10])}</summary>',
            f'<p>{escape(report["runner"])} ran the {escape(report["product"])} with {escape(report["scope"])}. '
            f'The recorded response was {escape(report["operation"]["acknowledgment"])}.</p>',
            '<div class="table-scroll" role="region" aria-label="Recorded reference reads" tabindex="0">',
            '<table><caption>Response bodies and origin reads before and after the edit</caption>',
            '<thead><tr><th scope="col">Route</th><th scope="col">Warm body</th><th scope="col">Next body</th>'
            '<th scope="col">Origin reads</th></tr></thead><tbody>']
    for entry in scenario["routes"]:
        path = entry["path"]
        route = report["routes"][path]
        before, after = route["warm"], route["after"]
        control = " (control)" if entry["group"] != scenario["mutation"] else ""
        html.append(f'<tr><th scope="row"><code>{escape(path)}</code>{control}</th>'
                    f'<td>{escape(before["body"])}</td><td>{escape(after["body"])}</td>'
                    f'<td>{before["origin_count"]} → {after["origin_count"]}</td></tr>')
    html.extend(['</tbody></table></div>', f'<p><strong>Recovery.</strong> {escape(report["recovery"])}</p>',
                 f'<p>{escape(" ".join(report["limitations"]))} '
                 f'<a href="{PUBLIC}verification/local-report.json">Read the timestamped report and build identifier.</a></p></details>'])
    return "\n".join(html)


def project(path, blocks, write):
    original = path.read_text(encoding="utf-8")
    updated = original
    for label, content in blocks.items():
        pattern = rf"^<!-- BEGIN {label}(?: sha256=[a-f0-9]{{64}})? -->\n.*?^<!-- END {label} -->$"
        digest = hashlib.sha256(content.encode("utf-8")).hexdigest()
        block = f"<!-- BEGIN {label} sha256={digest} -->\n{content}\n<!-- END {label} -->"
        updated, count = re.subn(pattern, lambda _: block, updated, flags=re.M | re.S)
        if count != 1:
            raise ValueError(f"{path}: expected one {label} block")
    if updated != original:
        if not write:
            raise ValueError(f"{path}: generated content differs from the reviewed sources")
        path.write_text(updated, encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", type=Path, help="also check the static website checkout")
    parser.add_argument("--validate-reports", action="store_true",
                        help="validate retained report files against the JSON schema (needs jsonschema)")
    parser.add_argument("--write", action="store_true", help="update the generated sections")
    args = parser.parse_args()
    if args.validate_reports:
        try:
            from jsonschema import Draft202012Validator
        except ImportError:
            parser.error("--validate-reports needs the Python jsonschema package")
        directory = ROOT / "verification"
        validator = Draft202012Validator(read_json(directory / "report-schema.json"),
                                         format_checker=Draft202012Validator.FORMAT_CHECKER)
        for path in [directory / "local-report.json", *sorted((directory / "reports").glob("*.json"))]:
            for error in validator.iter_errors(read_json(path)):
                raise ValueError(f"{path.name} {error.json_path}: {error.message}")
    md, html = render_register(load_register())
    project(BOARD, {"provider-register": md}, args.write)
    if args.site:
        project(args.site / "providers.html", {"provider-register": html, "reference-observation": render_observation()}, args.write)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError) as error:
        sys.exit(f"provider register: {error}")
