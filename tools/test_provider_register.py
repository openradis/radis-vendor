#!/usr/bin/env python3
"""Exercise the boundary between submitted, reviewed and locally observed reports."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import render_provider_register as register


class ProviderReports(unittest.TestCase):
    def test_listing_requires_review_of_a_report_for_this_product_and_environment(self):
        sample = register.read_json(register.ROOT / "verification/local-report.json")
        with tempfile.TemporaryDirectory() as directory, patch.object(register, "ROOT", Path(directory)):
            root = Path(directory)
            relative = "verification/reports/example.json"
            path = root / relative
            path.parent.mkdir(parents=True)
            product = {"product": "Example CDN", "reviewed_reports": []}
            report = {**sample, "product": product["product"], "environment": "authorized-provider-staging",
                      "result": "inconclusive", "scope": "one staging hostname"}
            path.write_text(json.dumps(report))
            self.assertEqual(register.reviewed_reports(product), [])

            review = {"file": relative, "basis": "attempt", "reviewer": "Example reviewer"}
            product["reviewed_reports"].append(review)
            label, target = register.reviewed_reports(product)[0]
            self.assertIn("inconclusive", label)
            self.assertIn(report["scope"], label)
            self.assertEqual(target, relative)
            for change in [{"environment": "local"}, {"product": "Different CDN"}]:
                with self.subTest(change=change):
                    path.write_text(json.dumps({**report, **change}))
                    with self.assertRaisesRegex(ValueError, "product or environment"):
                        register.reviewed_reports(product)
            path.write_text(json.dumps(report))
            for change, error in [({"reviewer": ""}, "reviewer"), ({"basis": "sampled"}, "observations"),
                                  ({"basis": "outside"}, "earlier report")]:
                with self.subTest(change=change):
                    product["reviewed_reports"] = [{**review, **change}]
                    with self.assertRaisesRegex(ValueError, error):
                        register.reviewed_reports(product)

    def test_report_total_and_product_total_use_different_units(self):
        rows = {row["id"]: row for row in register.load_register()}
        reports = [("Staging attempt (inconclusive)", f"verification/reports/run-{i}.json") for i in range(10)]
        # Substitute already reviewed records. Intake and scope checks are exercised above.
        with patch.object(register, "reviewed_reports", side_effect=lambda row: row["reviewed_reports"]):
            for first, second, expected in [
                (0, 0, "0 reviewed staging reports across 0 distinct provider products"),
                (1, 0, "1 reviewed staging report across 1 distinct provider product."),
                (10, 0, "10 reviewed staging reports across 1 distinct provider product."),
                (10, 1, "11 reviewed staging reports across 2 distinct provider products"),
            ]:
                with self.subTest(first=first, second=second):
                    products = [
                        {**rows["aws-cloudfront"], "reviewed_reports": reports[:first]},
                        {**rows["cloudflare"], "reviewed_reports": reports[:second]},
                        {**rows["custom-http"], "reviewed_reports": reports[:1]},
                    ]
                    for view in register.render_register(products):
                        self.assertIn(expected, view)

    def test_generated_board_detects_changed_source_or_hand_edit(self):
        records = register.load_register()
        original, _ = register.render_register(records)
        changed, _ = register.render_register([{**records[0], "next": "Check a second origin."}, *records[1:]])
        self.assertNotEqual(original, changed)
        with tempfile.TemporaryDirectory() as directory:
            board = Path(directory) / "board.md"
            board.write_text(register.BOARD.read_text())
            with self.assertRaisesRegex(ValueError, "generated content differs"):
                register.project(board, {"provider-register": changed}, write=False)
            register.project(board, {"provider-register": changed}, write=True)
            register.project(board, {"provider-register": changed}, write=False)


if __name__ == "__main__":
    unittest.main()
