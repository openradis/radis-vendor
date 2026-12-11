"""Use the official request and response models with a recording client."""
import json
import unittest
from pathlib import Path

from alibabacloud_cdn20180510 import models
from refresh import refresh_group


class Client:
    def __init__(self, ids="task-one,task-two"):
        self.calls = []
        self.ids = ids

    def refresh_object_cache_by_cache_tag(self, request):
        self.calls.append(request.to_map())
        body = models.RefreshObjectCacheByCacheTagResponseBody(request_id="request", refresh_task_id=self.ids)
        return models.RefreshObjectCacheByCacheTagResponse(body=body)


class RefreshTest(unittest.TestCase):
    def test_projected_key_matches_vectors_and_every_task_id_survives(self):
        cases = Path(__file__).resolve().parents[2] / "crates/radis-vendor-core/test-vectors/provider-key-v1.json"
        for case in json.loads(cases.read_text())["cases"]:
            if case["origin"] != "https://shop.example":
                continue
            client = Client()
            result = refresh_group(client, case["origin"], {"origin":case["origin"],"tags":[case["group"]]})
            self.assertEqual(client.calls,[{"DomainName":"shop.example","CacheTag":case["key"],"Force":False}])
            self.assertEqual(result["task_ids"],["task-one","task-two"])

    def test_invalid_requests_do_not_reach_the_client(self):
        client = Client()
        origin = "https://shop.example"
        for event in ({"origin":origin}, {"origin":origin,"tags":[]}, {"origin":origin,"tags":["a","b"]},
                      {"origin":"https://other.example","tags":["one"]}):
            with self.assertRaises(ValueError):
                refresh_group(client, origin, event)
        self.assertEqual(client.calls,[])
        with self.assertRaises(ValueError):
            refresh_group(Client(""), origin, {"origin":origin,"tags":["one"]})


if __name__ == "__main__":
    unittest.main()
