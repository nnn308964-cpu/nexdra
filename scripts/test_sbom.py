import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sbom  # noqa: E402


class SbomChecks(unittest.TestCase):
    def tree(self, files):
        d = tempfile.mkdtemp(prefix="nexdra-sbom-")
        for name, body in files.items():
            p = os.path.join(d, name)
            os.makedirs(os.path.dirname(p), exist_ok=True)
            open(p, "w").write(body)
        old = sbom.ROOT
        sbom.ROOT = d
        self.addCleanup(setattr, sbom, "ROOT", old)
        return d

    def test_a_third_party_python_import_is_found_and_stdlib_is_not(self):
        self.tree({"a.py": "import os\nimport json.decoder\nfrom collections import abc\nimport requests\nfrom . import x\n"})
        self.assertEqual(list(sbom.python_imports()), ["requests"])

    def test_a_third_party_typescript_import_is_found_and_node_and_relative_are_not(self):
        self.tree({"a.ts": 'import { x } from "node:fs";\nimport { y } from "./y.ts";\nimport z from "left-pad";\nexport * from "../q.ts";\nimport "node:test";\n'})
        self.assertEqual(list(sbom.ts_imports()), ["left-pad"])

    def test_a_registry_package_in_cargo_lock_is_found(self):
        self.tree({"Cargo.lock": '[[package]]\nname = "mine"\nversion = "1.0.0"\n\n[[package]]\nname = "serde"\nversion = "1.0.1"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n'})
        own, foreign = sbom.cargo()
        self.assertEqual(own, [("mine", "1.0.0")])
        self.assertEqual([n for n, _ in foreign], ["serde"])


if __name__ == "__main__":
    unittest.main()
