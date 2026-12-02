import json
import os
import unittest

from nexdra_intel.protocol_v2 import MAX_ARGS, parse_inbound

GOLDEN = os.path.join(os.path.dirname(__file__), "..", "..", "runtime", "request_manager", "tests", "fixtures", "protocol_v2.golden.json")


class GoldenAgreement(unittest.TestCase):
    def test_every_golden_case_agrees_with_the_rust_parser(self):
        cases = json.load(open(GOLDEN))["cases"]
        self.assertGreaterEqual(len(cases), 15)
        for c in cases:
            if c.get("error"):
                with self.assertRaises(ValueError, msg=c["line"]):
                    parse_inbound(c["line"])
            else:
                self.assertEqual(parse_inbound(c["line"]), c["ok"], c["line"])

    def test_limits(self):
        many = json.dumps({"v": 2, "type": "request", "id": "ureq_1", "args": ["a"] * (MAX_ARGS + 1)})
        with self.assertRaises(ValueError):
            parse_inbound(many)
        # booleans are not numbers
        with self.assertRaises(ValueError):
            parse_inbound('{"v":2,"type":"approval_response","request_id":"ureq_1","id":true,"approve":true}')


if __name__ == "__main__":
    unittest.main()
