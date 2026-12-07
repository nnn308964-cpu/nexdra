import argparse
import hashlib
import io
import json
import os
import shutil
import sys
import tempfile
import threading
import unittest
import zipfile
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import nexdra_update as nu  # noqa: E402

OWNERSHIP = json.dumps({"user_zones": ["local/**", ".nexdra-portable/**", ".nexdra-install/**", "target/**"], "not_installed": [".github/**"], "rebuild_triggers": ["*.rs", "Cargo.toml"]})


def make_zip(files: dict, wrap: str = "owner-repo-abc123", exec_names=()) -> bytes:
    b = io.BytesIO()
    with zipfile.ZipFile(b, "w") as z:
        for name, data in files.items():
            info = zipfile.ZipInfo((wrap + "/" if wrap else "") + name)
            info.external_attr = (0o755 if name in exec_names else 0o644) << 16  # nothing is executable unless a test says so
            z.writestr(info, data)
    return b.getvalue()


def v1():
    return {"VERSION": "0.1.0\n", "app/main.py": "print('v1')\n", "app/old.py": "old\n", "run.sh": "#!/bin/sh\necho 1\n",
            "update/ownership.json": OWNERSHIP, "CHANGELOG.md": "# Changelog\n\n## 0.1.0\n- first\n",
            "updates/0.1.0/OVERVIEW.md": "# Version 0.1.0\n\nThe first test release. It exists so that the update tests have an explanation to show.\n"}


def v2():
    f = v1()
    f["VERSION"] = "0.2.0\n"
    f["updates/0.2.0/OVERVIEW.md"] = "# Version 0.2.0\n\nWhat is new: a new module, a changed main script and one removed file. Nothing you own is touched.\n"
    f["app/main.py"] = "print('v2')\n"
    del f["app/old.py"]
    f["app/new.py"] = "new\n"
    f["src/lib.rs"] = "// rust\n"
    f["CHANGELOG.md"] = "# Changelog\n\n## 0.2.0\n- second\n\n## 0.1.0\n- first\n"
    return f


class Env(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="nx-upd-")
        self.root = os.path.join(self.tmp, "install")
        self.cfg = os.path.join(self.tmp, "cfg")
        os.makedirs(self.root)
        self.install_tree(v1())
        self.inst = nu.Install(self.root, self.cfg)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def install_tree(self, files):
        for name, data in files.items():
            p = os.path.join(self.root, *name.split("/"))
            os.makedirs(os.path.dirname(p), exist_ok=True)
            with open(p, "w", newline="") as f:
                f.write(data)

    def zip_of(self, files, name="up.zip", exec_names=()) -> str:
        p = os.path.join(self.tmp, name)
        with open(p, "wb") as f:
            f.write(make_zip(files, exec_names=exec_names))
        return p

    def args(self, **kw):
        d = dict(root=self.root, json=True, from_zip=None, on_conflict="abort", dry_run=False, allow_downgrade=False, allow_git=False, repo=None, ref=None, channel=None)
        d.update(kw)
        return argparse.Namespace(**d)

    def read(self, rel):
        with open(os.path.join(self.root, *rel.split("/"))) as f:
            return f.read()

    def exists(self, rel):
        return os.path.exists(os.path.join(self.root, *rel.split("/")))


class PlanRules(unittest.TestCase):
    def test_the_three_way_rules(self):
        h = lambda x: [x, False]  # noqa: E731
        base = {"same": h("a"), "up": h("a"), "gone": h("a"), "mine": h("a"), "both": h("a"), "myup": h("a"), "delmine": h("a")}
        local = {"same": h("a"), "up": h("a"), "gone": h("a"), "mine": h("EDIT"), "both": h("EDIT"), "myup": h("b"), "stray": h("z")}
        remote = {"same": h("a"), "up": h("b"), "mine": h("a"), "both": h("c"), "myup": h("b"), "new": h("n"), "delmine": h("a")}
        p = nu.make_plan(base, local, remote)
        self.assertEqual(p["update"], ["up"])
        self.assertEqual(p["delete"], ["gone"])
        self.assertEqual(p["add"], ["new"])
        self.assertEqual(p["conflict"], ["both"])
        self.assertEqual(p["modified"], ["mine"])
        self.assertEqual(p["same"], ["myup"])
        self.assertEqual(p["missing"], ["delmine"])  # removed here, unchanged upstream: left removed and reported
        self.assertNotIn("stray", sum(p.values(), []))  # a file that is only yours is never in a plan


class Apply(Env):
    def test_update_add_delete_and_user_files_are_untouched(self):
        os.makedirs(os.path.join(self.root, "local"))
        open(os.path.join(self.root, "local", "mine.txt"), "w").write("keep me")
        os.makedirs(os.path.join(self.root, "target", "release"))
        open(os.path.join(self.root, "target", "release", "bin"), "w").write("binary")
        st = self.inst.state()
        self.assertNotIn("local/mine.txt", st["files"])
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertTrue(res["applied"])
        self.assertEqual((res["from"], res["to"]), ("0.1.0", "0.2.0"))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertTrue(self.exists("app/new.py"))
        self.assertFalse(self.exists("app/old.py"))
        self.assertEqual(self.read("local/mine.txt"), "keep me")
        self.assertEqual(self.read("target/release/bin"), "binary")
        self.assertTrue(res["needs_rebuild"], "a .rs file changed")
        self.assertIn("0.2.0", res["changelog"])
        self.assertEqual(self.inst.version(), "0.2.0")
        self.assertEqual(nu.cmd_verify(self.inst, self.args())["clean"], True)

    def test_a_second_run_with_the_same_snapshot_changes_nothing(self):
        z = self.zip_of(v2())
        nu.cmd_apply(self.inst, self.args(from_zip=z))
        res = nu.cmd_apply(self.inst, self.args(from_zip=z))
        self.assertEqual(res["changed"], 0)

    def test_executable_bit_follows_the_archive(self):
        if os.name == "nt":
            self.skipTest("no executable bit on Windows")
        f = v2()
        f["run.sh"] = "#!/bin/sh\necho 2\n"
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(f, exec_names=("run.sh",))))
        self.assertTrue(os.stat(os.path.join(self.root, "run.sh")).st_mode & 0o100)

    def test_dry_run_changes_nothing(self):
        before = self.read("app/main.py")
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2()), dry_run=True))
        self.assertFalse(res["applied"])
        self.assertEqual(self.read("app/main.py"), before)
        self.assertEqual(self.inst.version(), "0.1.0")

    def test_downgrade_is_refused_unless_asked(self):
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v1(), "old.zip")))
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v1(), "old.zip"), allow_downgrade=True))
        self.assertEqual(res["to"], "0.1.0")


class Conflicts(Env):
    def edit_system_file(self):
        self.inst.state()
        open(os.path.join(self.root, "app", "main.py"), "w").write("print('MY EDIT')\n")

    def test_a_locally_edited_system_file_stops_the_update_by_default(self):
        self.edit_system_file()
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertIn("app/main.py", str(cm.exception))
        self.assertEqual(self.read("app/main.py"), "print('MY EDIT')\n")
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertFalse(self.exists("app/new.py"), "nothing at all was applied")

    def test_overwrite_takes_upstream_and_keeps_a_backup_that_rollback_restores(self):
        self.edit_system_file()
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2()), on_conflict="overwrite"))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        rb = nu.cmd_rollback(self.inst, self.args(id=None))
        self.assertEqual(rb["backup"], res["backup"])
        self.assertEqual(self.read("app/main.py"), "print('MY EDIT')\n")
        self.assertEqual(self.read("app/old.py"), "old\n")
        self.assertFalse(self.exists("app/new.py"))
        self.assertEqual(self.inst.version(), "0.1.0")


class Safety(Env):
    def test_a_failure_halfway_puts_everything_back(self):
        self.inst.state()
        real = nu.Install._write_file
        calls = []

        def flaky(self_, rel, data, ex, protect):
            calls.append(rel)
            if len(calls) == 3:
                raise OSError("disk full")
            return real(self_, rel, data, ex, protect)
        nu.Install._write_file = flaky
        try:
            with self.assertRaises(OSError):
                nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        finally:
            nu.Install._write_file = real
        self.assertEqual(self.read("app/main.py"), "print('v1')\n")
        self.assertEqual(self.read("app/old.py"), "old\n")
        self.assertFalse(self.exists("app/new.py"))
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(nu.cmd_verify(self.inst, self.args())["clean"], True)

    def test_recover_undoes_an_update_that_was_killed(self):
        self.inst.state()
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        j = os.path.join(self.inst.dir, "journal.json")
        data = json.load(open(j))
        data["status"] = "applying"  # as if the process died before it could finish
        json.dump(data, open(j, "w"))
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        out = nu.cmd_recover(self.inst, self.args())
        self.assertTrue(out["recovered"])
        self.assertEqual(self.inst.version(), "0.1.0")

    def test_unsafe_archives_are_refused_before_anything_is_written(self):
        for bad in ({"../evil.txt": "x", "VERSION": "9.9.9\n"}, {"/abs.txt": "x", "VERSION": "9.9.9\n"}, {"a/..\\b": "x", "VERSION": "9.9.9\n"}):
            b = io.BytesIO()
            with zipfile.ZipFile(b, "w") as z:
                for n, d in bad.items():
                    z.writestr(n, d)
            p = os.path.join(self.tmp, "bad.zip")
            open(p, "wb").write(b.getvalue())
            with self.assertRaises(nu.UpdateError):
                nu.cmd_apply(self.inst, self.args(from_zip=p))
        self.assertEqual(self.inst.version(), "0.1.0")

    def test_case_collisions_and_missing_version_are_refused(self):
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of({"VERSION": "0.3.0\n", "A.txt": "1", "a.txt": "2"})))
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of({"README": "not nexdra"})))

    def test_a_second_update_cannot_run_at_the_same_time(self):
        lock = self.inst.lock()
        try:
            with self.assertRaises(nu.UpdateError):
                self.inst.lock()
        finally:
            self.inst.unlock(lock)

    def test_git_checkouts_are_left_to_git(self):
        os.makedirs(os.path.join(self.root, ".git"))
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))

    def test_detach_blocks_updates_until_attached(self):
        nu.cmd_detach(self.inst, self.args())
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        nu.cmd_attach(self.inst, self.args(adopt_local=False))
        self.assertTrue(nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))["applied"])

    def test_attach_refuses_while_system_files_differ_unless_adopted(self):
        self.inst.state()
        open(os.path.join(self.root, "app", "main.py"), "w").write("changed")
        nu.cmd_detach(self.inst, self.args())
        with self.assertRaises(nu.UpdateError):
            nu.cmd_attach(self.inst, self.args(adopt_local=False))
        nu.cmd_attach(self.inst, self.args(adopt_local=True))
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])

    def test_protect_makes_system_files_read_only_and_updates_still_work(self):
        nu.cmd_protect(self.inst, self.args(cmd="protect"))
        self.assertFalse(os.access(os.path.join(self.root, "app", "main.py"), os.W_OK) and os.name != "nt" and os.geteuid() != 0)
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        nu.cmd_protect(self.inst, self.args(cmd="unprotect"))


class SourceSettings(Env):
    def test_default_override_and_reset(self):
        os.makedirs(os.path.join(self.root, "update"), exist_ok=True)
        json.dump({"repo": "upstream/nexdra", "ref": "main", "channel": "branch", "api_base": "https://api.github.com"}, open(os.path.join(self.root, "update", "source.json"), "w"))
        a = lambda **kw: argparse.Namespace(**dict(dict(action="show", value=None, ref=None, channel=None, api_base=None, token_env=None), **kw))  # noqa: E731
        self.assertEqual(nu.cmd_source(self.inst, a())["effective"]["repo"], "upstream/nexdra")
        out = nu.cmd_source(self.inst, a(action="set", value="me/my-fork", ref="dev", token_env="MY_TOKEN"))
        self.assertEqual((out["effective"]["repo"], out["effective"]["ref"], out["effective"]["token_env"]), ("me/my-fork", "dev", "MY_TOKEN"))
        self.assertEqual(json.load(open(os.path.join(self.cfg, "update.json")))["repo"], "me/my-fork")
        self.assertEqual(nu.cmd_source(self.inst, a(action="reset"))["effective"]["repo"], "upstream/nexdra")

    def test_bad_values_are_refused_and_nothing_is_written(self):
        a = lambda **kw: argparse.Namespace(**dict(dict(action="set", value=None, ref=None, channel=None, api_base=None, token_env=None), **kw))  # noqa: E731
        for bad in (dict(value="not a repo"), dict(value="a/b", ref="../x"), dict(value="a/b", api_base="http://evil.example.com"), dict(value="a/b", token_env="lowercase"), dict(value="a/b", channel="nightly")):
            with self.assertRaises((nu.UpdateError, SystemExit)):
                nu.cmd_source(self.inst, a(**bad))
        self.assertFalse(os.path.exists(os.path.join(self.cfg, "update.json")))


class OfficialSource(Env):
    def test_status_names_an_unofficial_source(self):
        os.makedirs(os.path.join(self.root, "update"), exist_ok=True)
        with open(os.path.join(self.root, "release.conf"), "w") as f:
            f.write("product=Nexdra\nrepository=owner/official\n")
        json.dump({"repo": "owner/official", "ref": "main", "channel": "branch", "api_base": "https://api.github.com"}, open(os.path.join(self.root, "update", "source.json"), "w"))
        st = nu.cmd_status(self.inst, self.args())
        self.assertTrue(st["official_source"])
        self.assertNotIn("UNOFFICIAL", nu.render("status", st))
        st = nu.cmd_status(self.inst, self.args(repo="someone/fork"))
        self.assertFalse(st["official_source"])
        self.assertIn("UNOFFICIAL SOURCE: updates come from someone/fork, not from the only official repository owner/official", nu.render("status", st))


class FakeGitHub(BaseHTTPRequestHandler):
    zip_bytes = b""
    sha = "a" * 40
    seen = []

    def log_message(self, *a):
        pass

    def do_GET(self):
        FakeGitHub.seen.append((self.path, self.headers.get("Authorization")))
        if self.path.startswith("/repos/me/fork/commits/"):
            body, ctype = json.dumps({"sha": self.sha}).encode(), "application/json"
        elif self.path.startswith("/repos/me/fork/contents/VERSION"):
            body, ctype = b"0.2.0\n", "text/plain"
        elif self.path.startswith("/repos/me/fork/zipball/"):
            body, ctype = self.zip_bytes, "application/zip"
        else:
            self.send_response(404)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Network(Env):
    def setUp(self):
        super().setUp()
        FakeGitHub.zip_bytes = make_zip(v2())
        FakeGitHub.seen = []
        self.srv = HTTPServer(("127.0.0.1", 0), FakeGitHub)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.api = "http://127.0.0.1:%d" % self.srv.server_port
        os.makedirs(self.cfg)
        json.dump({"repo": "me/fork", "ref": "main", "api_base": self.api, "token_env": "NX_TEST_TOKEN"}, open(os.path.join(self.cfg, "update.json"), "w"))

    def tearDown(self):
        self.srv.shutdown()
        super().tearDown()

    def test_check_diff_apply_and_record_the_commit(self):
        os.environ["NX_TEST_TOKEN"] = "secret-token"
        try:
            chk = nu.cmd_check(self.inst, self.args())
            self.assertEqual((chk["remote_version"], chk["remote_sha"], chk["newer_version"]), ("0.2.0", "a" * 40, True))
            d = nu.cmd_diff(self.inst, self.args())
            self.assertEqual((d["plan"]["update"], d["plan"]["delete"]), (["CHANGELOG.md", "VERSION", "app/main.py"], ["app/old.py"]))
            res = nu.cmd_apply(self.inst, self.args())
            self.assertEqual(res["to"], "0.2.0")
            st = self.inst.state()
            self.assertEqual(st["installed"]["sha"], "a" * 40)
            self.assertEqual(st["installed"]["repo"], "me/fork")
            self.assertFalse(nu.cmd_check(self.inst, self.args())["available"], "same commit: up to date")
            self.assertTrue(all(auth == "Bearer secret-token" for _, auth in FakeGitHub.seen), "the token is sent to the configured host")
            self.assertFalse(os.path.exists(os.path.join(self.inst.dir, "cache")), "the snapshot is removed after a successful update")
        finally:
            del os.environ["NX_TEST_TOKEN"]
        self.assertNotIn("secret-token", open(self.inst.state_file).read())
        self.assertNotIn("secret-token", open(os.path.join(self.cfg, "update.json")).read())

    def test_unknown_repository_gives_a_clear_message(self):
        json.dump({"repo": "me/other", "ref": "main", "api_base": self.api}, open(os.path.join(self.cfg, "update.json"), "w"))
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_check(self.inst, self.args())
        self.assertIn("me/other", str(cm.exception))

    def test_an_unreachable_server_changes_nothing(self):
        json.dump({"repo": "me/fork", "ref": "main", "api_base": "http://127.0.0.1:9"}, open(os.path.join(self.cfg, "update.json"), "w"))
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args())
        self.assertIn("nothing was changed", str(cm.exception))
        self.assertEqual(self.inst.version(), "0.1.0")


class Policy(unittest.TestCase):
    def test_zone_patterns(self):
        pol = nu.Policy.load()
        for rel in ("local/x", "local", ".nexdra-portable/state/a", "target/release/x", ".git/config", "a/b/__pycache__/x.pyc", "x/node_modules/y", "notes.local", ".env"):
            self.assertTrue(pol.is_user(rel) or rel in ("local",), rel)
        for rel in ("kernel/src/lib.rs", "VERSION", "docs/local.md", "locale/en.json"):
            self.assertTrue(pol.is_managed(rel), rel)



class LineEndings(Env):
    def test_converted_line_endings_are_not_an_edit(self):
        self.inst.state()
        p = os.path.join(self.root, "app", "main.py")
        data = open(p, "rb").read().replace(b"\n", b"\r\n")  # what a Windows checkout does
        open(p, "wb").write(data)
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertEqual(res["plan"]["conflict"], [])
        self.assertEqual(self.read("app/main.py").strip(), "print('v2')")

    def test_binary_files_are_compared_byte_for_byte(self):
        self.assertNotEqual(nu.hash_bytes(b"\x00a\r\nb"), nu.hash_bytes(b"\x00a\nb"))
        self.assertEqual(nu.hash_bytes(b"a\r\nb"), nu.hash_bytes(b"a\nb"))



def _has_openssl():
    try:
        import subprocess
        out = subprocess.run(["openssl", "version"], capture_output=True, text=True).stdout
        return out.startswith("OpenSSL 3")
    except OSError:
        return False


@unittest.skipUnless(_has_openssl(), "needs the OpenSSL 3 command-line tool")
class Signatures(Env):
    def setUp(self):
        super().setUp()
        self.keys = os.path.join(self.tmp, "keys")
        os.makedirs(self.keys)
        k = nu.cmd_keygen(self.inst, argparse.Namespace(out=os.path.join(self.keys, "rel")))
        self.priv, self.pub = k["private"], k["public"]

    def signed_zip(self, files, tamper=None, key=None):
        """A snapshot of `files` signed with `key` (default: the trusted one); `tamper` changes a file after signing."""
        stage = os.path.join(self.tmp, "stage")
        shutil.rmtree(stage, ignore_errors=True)
        for name, data in files.items():
            p = os.path.join(stage, *name.split("/"))
            os.makedirs(os.path.dirname(p), exist_ok=True)
            open(p, "w", newline="").write(data)
        nu.cmd_sign(nu.Install(stage, self.cfg), argparse.Namespace(key=key or self.priv))
        out = dict(files)
        out["update/signature.json"] = open(os.path.join(stage, "update", "signature.json")).read()
        if tamper:
            out[tamper] = "tampered\n"
        return self.zip_of(out, "signed.zip")

    def trust(self):
        d = os.path.join(self.root, "update", "trusted_keys")
        os.makedirs(d, exist_ok=True)
        shutil.copy(self.pub, os.path.join(d, "rel-public.pem"))

    def test_a_valid_signature_is_accepted_and_reported(self):
        self.trust()
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.signed_zip(v2())))
        self.assertEqual(res["signature"]["status"], "valid")
        self.assertEqual(self.inst.version(), "0.2.0")

    def test_a_snapshot_changed_after_signing_is_refused(self):
        self.trust()
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.signed_zip(v2(), tamper="app/main.py")))
        self.assertIn("signature", str(cm.exception))
        self.assertEqual(self.inst.version(), "0.1.0")

    def test_a_signature_from_an_untrusted_key_is_refused(self):
        self.trust()
        other = nu.cmd_keygen(self.inst, argparse.Namespace(out=os.path.join(self.keys, "other")))
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.signed_zip(v2(), key=other["private"])))
        self.assertIn("trusted key", str(cm.exception))

    def test_an_unsigned_snapshot_is_refused_once_a_key_is_trusted_or_required(self):
        self.trust()
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))

    def test_without_keys_unsigned_is_allowed_and_said_so(self):
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertEqual(res["signature"]["status"], "unsigned")

    def test_require_signature_refuses_unsigned_even_without_keys(self):
        os.makedirs(self.cfg, exist_ok=True)
        json.dump({"require_signature": True}, open(os.path.join(self.cfg, "update.json"), "w"))
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))

    def test_a_user_key_in_the_config_folder_is_trusted_too(self):
        d = os.path.join(self.cfg, "update_keys")
        os.makedirs(d)
        shutil.copy(self.pub, os.path.join(d, "mine.pem"))
        self.assertEqual(nu.cmd_apply(self.inst, self.args(from_zip=self.signed_zip(v2())))["signature"]["status"], "valid")

    def test_keygen_never_overwrites_a_key(self):
        with self.assertRaises(nu.UpdateError):
            nu.cmd_keygen(self.inst, argparse.Namespace(out=os.path.join(self.keys, "rel")))



class Notice(Env):
    def test_a_fresh_cached_check_makes_no_request_and_notify_is_opt_in(self):
        self.inst.state()
        json.dump({"available": True, "installed_version": "0.1.0", "remote_version": "0.2.0", "checked_at": nu.now()}, open(os.path.join(self.inst.dir, "last_check.json"), "w"))
        out = nu.cmd_check(self.inst, self.args(max_age=3600))  # no source is configured: it would raise if it tried the network
        self.assertTrue(out["cached"] and out["available"])
        self.assertFalse(nu.cmd_notify(self.inst, argparse.Namespace(action="show"))["check_on_start"])
        self.assertTrue(nu.cmd_notify(self.inst, argparse.Namespace(action="on"))["check_on_start"])
        self.assertEqual(json.load(open(os.path.join(self.cfg, "update.json")))["check_on_start"], True)


if __name__ == "__main__":
    unittest.main()
