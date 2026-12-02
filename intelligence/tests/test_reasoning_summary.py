"""A reasoning summary is carried only when a provider supplies one; absent otherwise, never invented, on both the streamed
and the buffered path."""
import unittest

from nexdra_intel.providers.scripted import ScriptedProvider
from nexdra_intel.service import response_json
from nexdra_intel.types import Message, Request, Response, Usage


def req():
    return Request(model="m", messages=(Message("user", "hi"),))


class ReasoningSummary(unittest.TestCase):
    def test_streamed_path_carries_the_provider_summary(self):
        p = ScriptedProvider(script=[Response(model="m", text="a b", usage=Usage(5, 2), reasoning_summary="Checked the file first.")])
        r = p.generate_streamed(req())
        self.assertEqual(r.reasoning_summary, "Checked the file first.")
        self.assertEqual(response_json(r, "p/m")["reasoning_summary"], "Checked the file first.")

    def test_provider_without_a_summary_has_none_and_no_key(self):
        p = ScriptedProvider(script=[Response(model="m", text="a b", usage=Usage(5, 2))])
        r = p.generate_streamed(req())
        self.assertIsNone(r.reasoning_summary)
        self.assertNotIn("reasoning_summary", response_json(r, "p/m"))

    def test_buffered_path_and_length_cap(self):
        r = Response(model="m", text="x", reasoning_summary="s" * 5000)
        self.assertEqual(len(response_json(r, "p/m")["reasoning_summary"]), 600)


if __name__ == "__main__":
    unittest.main()
