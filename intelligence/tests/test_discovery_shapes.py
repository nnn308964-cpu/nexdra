"""Model listing must work with the response shapes real providers use, not only the documented OpenAI one."""
import unittest
from unittest import mock

from nexdra_intel import http
from nexdra_intel.providers.anthropic import AnthropicProvider
from nexdra_intel.providers.openai_compat import OpenAICompatProvider


def compat():
    return OpenAICompatProvider("p", "http://127.0.0.1:1/v1")


class ListShapes(unittest.TestCase):
    def ids(self, payload):
        with mock.patch.object(http, "request_json", return_value=payload):
            return [m.model_id for m in compat().list_models()]

    def test_openai_shape(self):
        self.assertEqual(self.ids({"data": [{"id": "a"}, {"id": "b"}]}), ["a", "b"])

    def test_models_key_and_name_or_model_as_the_id(self):
        self.assertEqual(self.ids({"models": [{"name": "llama3"}, {"model": "qwen"}]}), ["llama3", "qwen"])

    def test_plain_strings(self):
        self.assertEqual(self.ids({"data": ["x", "y"]}), ["x", "y"])

    def test_a_bare_array_is_accepted_by_the_http_layer_when_asked(self):
        class R:
            def read(self, n):
                return b'[{"id": "t1"}, {"id": "t2"}]'

            def close(self):
                pass
        with mock.patch.object(http, "_open", return_value=R()):
            obj = http.request_json("GET", "http://x/models", {}, None, 5.0, "p", list_ok=True)
        self.assertEqual([m["id"] for m in obj["data"]], ["t1", "t2"])
        with mock.patch.object(http, "_open", return_value=R()):
            with self.assertRaises(Exception):
                http.request_json("GET", "http://x/models", {}, None, 5.0, "p")  # strict by default

    def test_a_response_with_no_list_is_still_reported_as_bad(self):
        with mock.patch.object(http, "request_json", return_value={"error": "x"}):
            with self.assertRaises(Exception):
                compat().list_models()


class AnthropicPaging(unittest.TestCase):
    def test_every_page_is_followed(self):
        pages = [
            {"data": [{"id": "m1"}, {"id": "m2"}], "has_more": True, "last_id": "m2"},
            {"data": [{"id": "m3"}], "has_more": False, "last_id": "m3"},
        ]
        urls = []

        def fake(method, url, *a, **k):
            urls.append(url)
            return pages[len(urls) - 1]
        p = AnthropicProvider("a", "https://api.anthropic.com", "ANTHROPIC_API_KEY")
        with mock.patch.object(http, "request_json", side_effect=fake):
            ids = [m.model_id for m in p.list_models()]
        self.assertEqual(ids, ["m1", "m2", "m3"])
        self.assertIn("limit=1000", urls[0])
        self.assertIn("after_id=m2", urls[1])


if __name__ == "__main__":
    unittest.main()
