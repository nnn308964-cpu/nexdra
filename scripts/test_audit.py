"""Tests for the audit script itself: each check must actually fail on a planted violation."""
import os
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import audit  # noqa: E402


def tree(files):
    d = tempfile.mkdtemp(prefix="nexdra-audit-")
    for name, text in files.items():
        p = os.path.join(d, name)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "w") as f:
            f.write(text)
    return d


class AuditTests(unittest.TestCase):
    def tearDown(self):
        pass

    def test_real_repository_passes(self):
        self.assertEqual(audit.main(["x", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")]), 0)

    def test_registry_dependency_in_lock_and_toml_fails(self):
        d = tree({"Cargo.lock": '[[package]]\nname = "serde"\nversion = "1"\nsource = "registry+https://x"\n',
                  "a/Cargo.toml": '[package]\nname="a"\nversion = "0.1.0"\n[dependencies]\nserde = "1"\n'})
        self.assertEqual(len(audit.check_rust_deps(d)), 2)
        shutil.rmtree(d)

    def test_path_dependencies_are_fine(self):
        d = tree({"a/Cargo.toml": '[dependencies]\nb = { path = "../b" }\n'})
        self.assertEqual(audit.check_rust_deps(d), [])

    def test_third_party_python_import_fails_but_stdlib_and_local_pass(self):
        d = tree({"m/x.py": "import json\nimport requests\nfrom helper import f\n", "m/helper.py": "def f(): pass\n"})
        p = audit.check_python_imports(d)
        self.assertEqual(len(p), 1)
        self.assertIn("requests", p[0])
        shutil.rmtree(d)

    def test_node_dependencies_and_imports(self):
        d = tree({"package.json": '{"dependencies":{"left-pad":"1"}}', "a.ts": 'import x from "left-pad";\nimport y from "node:fs";\nimport z from "./z.ts";\n'})
        p = audit.check_node_deps(d)
        self.assertEqual(len(p), 2)
        shutil.rmtree(d)

    def test_secrets_are_found_unless_marked_as_fake(self):
        d = tree({"a.txt": "key = sk-abcdefghijklmnopqrstuvwxyz123456\n", "b.txt": "x = 'sk-abcdefghijklmnopqrstuvwxyz123456'  # audit-allow\n",
                  "c.txt": "-----BEGIN RSA PRIVATE KEY-----\n"})
        p = audit.check_secrets(d)
        self.assertEqual(sorted(x.split(":")[0] for x in p), ["a.txt", "c.txt"])
        shutil.rmtree(d)

    def test_missing_docs_are_reported(self):
        d = tree({"README.md": "x\n"})
        p = audit.check_docs(d)
        self.assertTrue(any("ARCHITECTURE.md" in x for x in p))
        self.assertTrue(any("docs/USER_GUIDE.md" in x for x in p))
        self.assertFalse(any("missing or empty document: README.md" == x for x in p))
        shutil.rmtree(d)

    def test_version_mismatch_is_reported(self):
        d = tree({"a/Cargo.toml": 'version = "0.1.0"\n', "b/Cargo.toml": 'version = "0.2.0"\n'})
        self.assertEqual(len(audit.check_versions(d)), 1)
        shutil.rmtree(d)


if __name__ == "__main__":
    unittest.main()
