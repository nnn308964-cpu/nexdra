"""Property/fuzz tests with a deterministic generator (stdlib only). Not coverage-guided fuzzing.
NEXDRA_FUZZ_SEED reproduces a failure; NEXDRA_FUZZ_ITERS scales the work."""
import json
import os
import random
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "protocols", "sdk", "python"))
from nexdra_protocol import ProtocolError, decode, encode  # noqa: E402

SEED = int(os.environ.get("NEXDRA_FUZZ_SEED", "20240607"))
ITERS = int(os.environ.get("NEXDRA_FUZZ_ITERS", "20000"))
VALID = [
    {"type": "request", "id": "1", "method": "m", "params": {}},
    {"type": "response", "id": "1", "result": {"a": [1, 2, {"b": None}]}},
    {"type": "error", "id": "1", "error": {"code": "x", "message": "y"}},
    {"type": "event", "name": "e", "payload": {"k": "مهمة"}},
    {"type": "notification", "method": "n", "params": {"x": 1.5}},
]


def mutate(rnd, text):
    b = bytearray(text.encode())
    for _ in range(rnd.randint(0, 4)):
        if not b:
            break
        i = rnd.randrange(len(b))
        op = rnd.randrange(4)
        if op == 0:
            b[i] = rnd.randrange(256)
        elif op == 1:
            del b[i]
        elif op == 2:
            b.insert(i, rnd.choice(b'{}[]",:\\\x00'))
        else:
            del b[i:]
    return b.decode("utf-8", "replace")


class ProtocolFuzz(unittest.TestCase):
    def test_decode_never_raises_anything_but_protocol_error(self):
        rnd = random.Random(SEED)
        for i in range(ITERS):
            line = mutate(rnd, json.dumps(rnd.choice(VALID)))
            try:
                msg = decode(line)
            except ProtocolError:
                continue
            except Exception as e:  # noqa: BLE001
                self.fail(f"seed {SEED} iteration {i}: {line!r} raised {type(e).__name__}: {e}")
            # an accepted message must re-encode to a single line that decodes to the same thing
            again = encode(msg) if not isinstance(msg, (bytes, str)) else msg
            self.assertNotIn("\n", again.rstrip("\n"), f"seed {SEED} iteration {i}")
            self.assertEqual(decode(again), msg, f"seed {SEED} iteration {i}: {line!r}")

    def test_random_garbage_lines(self):
        rnd = random.Random(SEED ^ 99)
        for i in range(ITERS):
            line = "".join(chr(rnd.choice([rnd.randrange(32, 127), rnd.randrange(0, 0x2FF), 0x7B, 0x22])) for _ in range(rnd.randrange(0, 60)))
            try:
                decode(line)
            except ProtocolError:
                pass
            except Exception as e:  # noqa: BLE001
                self.fail(f"seed {SEED} iteration {i}: {line!r} raised {type(e).__name__}: {e}")


if __name__ == "__main__":
    unittest.main()
