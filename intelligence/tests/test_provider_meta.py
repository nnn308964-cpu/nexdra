"""Provider continuation data (Gemini thought signatures) must survive the wire protocol both ways, unchanged."""
import unittest

from nexdra_intel.service import _message, response_json
from nexdra_intel.types import Response, ToolCall, Usage


class ProviderMeta(unittest.TestCase):
    def test_a_signature_returned_by_the_model_goes_out_in_the_response_json_and_comes_back_in_the_next_request(self):
        meta = {"gemini": {"thought_signature": "opaque-sig==", "id": "g-1"}}
        r = Response(model="m", text="", tool_calls=(ToolCall("gem_1", "shell", {"command": "ls"}, meta),), usage=Usage(1, 1, 0), finish_reason="tool_calls", provider="gemini")
        wire = response_json(r, "gemini/m")["tool_calls"][0]
        self.assertEqual(wire["provider_meta"], meta)
        # the host stores the call with its metadata and sends the assistant message back
        back = _message({"role": "assistant", "content": "", "tool_calls": [wire]})
        self.assertEqual(back.tool_calls[0].meta, meta)
        self.assertEqual(back.tool_calls[0].id, "gem_1")

    def test_calls_without_metadata_look_exactly_as_before(self):
        r = Response(model="m", text="", tool_calls=(ToolCall("c1", "read", {}),), usage=Usage(1, 1, 0), finish_reason="tool_calls", provider="x")
        self.assertEqual(response_json(r, "x/m")["tool_calls"][0], {"id": "c1", "name": "read", "arguments": {}})
        self.assertIsNone(_message({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "name": "read", "arguments": {}}]}).tool_calls[0].meta)

    def test_metadata_that_is_not_an_object_is_ignored_not_trusted(self):
        m = _message({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "name": "read", "arguments": {}, "provider_meta": "x"}]})
        self.assertIsNone(m.tool_calls[0].meta)


if __name__ == "__main__":
    unittest.main()
