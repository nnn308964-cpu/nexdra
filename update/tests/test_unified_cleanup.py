import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_update as tu  # noqa: E402
import nexdra_update as nu  # noqa: E402


OWNERSHIP = json.dumps({"user_zones": ["local/**", "target/**", ".nexdra-install/**"], "not_installed": [], "rebuild_triggers": ["*.rs"]})
OVERVIEW_1 = "This test release establishes a complete explanation long enough to exercise the updater's required release notes. It changes no user-owned data.\n"
OVERVIEW_2 = "This test release updates the application code and version. User data remains untouched, the Git checkout can be restored, and the notes explain the expected follow-up.\n"


def run_git(root, *args, **kwargs):
    result = subprocess.run(["git", "-C", root] + list(args), capture_output=True, text=True, **kwargs)
    if result.returncode:
        raise AssertionError("git %s failed: %s" % (args[0], result.stderr.strip()))
    return result.stdout.strip()


def read_text(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


class GitRepository(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not shutil.which("git"):
            raise unittest.SkipTest("Git is required for Git-engine tests")

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="nx-git-update-")
        self.source = os.path.join(self.tmp, "source")
        self.bare = os.path.join(self.tmp, "remote.git")
        self.root = os.path.join(self.tmp, "install")
        self.cfg = os.path.join(self.tmp, "cfg")
        os.makedirs(self.source)
        subprocess.run(["git", "init", "-q", self.source], check=True)
        run_git(self.source, "checkout", "-q", "-b", "main")
        run_git(self.source, "config", "user.name", "Updater Test")
        run_git(self.source, "config", "user.email", "test@example.invalid")
        self.write_source("VERSION", "1.0.0\n")
        self.write_source("update/ownership.json", OWNERSHIP)
        self.write_source("updates/1.0.0/OVERVIEW.md", OVERVIEW_1)
        self.write_source("app/core.txt", "version one\n")
        self.write_source(".gitignore", ".nexdra-install/\nlocal/\ntarget/\n")
        run_git(self.source, "add", "-A")
        run_git(self.source, "commit", "-qm", "Initial test release")
        subprocess.run(["git", "clone", "-q", "--bare", self.source, self.bare], check=True)
        subprocess.run(["git", "clone", "-q", self.bare, self.root], check=True)
        run_git(self.root, "config", "user.name", "Updater Test")
        run_git(self.root, "config", "user.email", "test@example.invalid")
        run_git(self.root, "remote", "set-url", "origin", "https://example.invalid/owner/nexdra.git")
        self.inst = nu.Install(self.root, self.cfg)
        os.makedirs(os.path.join(self.root, "local"), exist_ok=True)
        with open(os.path.join(self.root, "local", "private.txt"), "w") as f:
            f.write("user-owned\n")

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def write_source(self, rel, text):
        path = os.path.join(self.source, *rel.split("/"))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", newline="\n") as f:
            f.write(text)

    def publish_update(self, extra=None):
        self.write_source("VERSION", "1.1.0\n")
        self.write_source("updates/1.1.0/OVERVIEW.md", OVERVIEW_2)
        self.write_source("app/core.txt", "version two\n")
        if extra:
            for rel, text in extra.items():
                self.write_source(rel, text)
        run_git(self.source, "add", "-A")
        if extra:
            for rel in extra:
                run_git(self.source, "add", "-f", "--", rel)
        run_git(self.source, "commit", "-qm", "Test update")
        run_git(self.source, "push", "-q", os.path.join(self.tmp, "remote.git"), "main")
        return run_git(self.source, "rev-parse", "HEAD")

    def publish_next_update(self):
        self.write_source("VERSION", "1.2.0\n")
        self.write_source("updates/1.2.0/OVERVIEW.md", "This follow-up release verifies that a Git checkout can keep updating after rolling back a previous fast-forward update. User-owned files remain unchanged.\n")
        self.write_source("app/core.txt", "version three\n")
        run_git(self.source, "add", "-A")
        run_git(self.source, "commit", "-qm", "Follow-up test release")
        run_git(self.source, "push", "-q", os.path.join(self.tmp, "remote.git"), "main")
        return run_git(self.source, "rev-parse", "HEAD")

    def fetch_stub(self):
        original = nu.GitEngine.run
        bare = self.bare

        def run(engine, args, **kwargs):
            args = list(args)
            if args and args[0] == "fetch":
                # Keep HTTPS remote validation intact, while serving the local test's objects from a bare repository.
                args[3] = bare
            return original(engine, args, **kwargs)
        return mock.patch.object(nu.GitEngine, "run", new=run)

    def args(self, **overrides):
        values = dict(root=self.root, from_zip=None, dry_run=False, discard_changes=False, on_conflict="abort", allow_downgrade=False,
                      allow_git=True, handoff=False, ui=False, auto_after=False, json_output=True, no_rebuild=True, no_start=True)
        values.update(overrides)
        return argparse.Namespace(**values)

    def test_git_checkout_routes_through_apply_rollback_and_history(self):
        self.publish_update()
        with self.fetch_stub():
            result = nu.cmd_apply(self.inst, self.args())
        self.assertEqual(result["engine"], "git")
        self.assertTrue(result["applied"])
        self.assertEqual(self.inst.version(), "1.1.0")
        self.assertEqual(read_text(os.path.join(self.root, "app", "core.txt")), "version two\n")
        self.assertEqual(read_text(os.path.join(self.root, "local", "private.txt")), "user-owned\n")
        self.assertEqual(result["cleanup"]["status"], "SUCCESS")
        status = nu.cmd_status(self.inst, self.args())
        self.assertEqual(status["installation_type"], "GIT_CHECKOUT")
        self.assertIn("Git checkout", nu.render("status", status))
        history = nu.cmd_history(self.inst, self.args())
        self.assertEqual(history["engine"], "git")
        rollback = nu.cmd_rollback(self.inst, self.args(id=None))
        self.assertEqual(rollback["engine"], "git")
        self.assertEqual(self.inst.version(), "1.0.0")
        self.assertEqual(read_text(os.path.join(self.root, "local", "private.txt")), "user-owned\n")

    def test_dirty_checkout_blocks_apply_even_with_legacy_allow_git_flag(self):
        self.publish_update()
        with open(os.path.join(self.root, "app", "core.txt"), "w") as f:
            f.write("local edit\n")
        with self.fetch_stub(), self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(allow_git=True))
        self.assertIn("local changes", str(cm.exception))
        self.assertEqual(self.inst.version(), "1.0.0")

    def test_missing_upstream_and_diverged_history_are_refused(self):
        run_git(self.root, "branch", "--unset-upstream")
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_check(self.inst, self.args())
        self.assertIn("no remote-tracking upstream", str(cm.exception))
        run_git(self.root, "branch", "--set-upstream-to=origin/main", "main")
        # One local-only commit and one different upstream commit make the histories diverge.
        with open(os.path.join(self.root, "local-commit.txt"), "w") as f:
            f.write("local\n")
        run_git(self.root, "add", "local-commit.txt")
        run_git(self.root, "commit", "-qm", "Local commit")
        self.publish_update()
        with self.fetch_stub(), self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_check(self.inst, self.args())
        self.assertIn("diverged", str(cm.exception))

    def test_target_changes_in_user_owned_zone_are_refused(self):
        self.publish_update({"local/private.txt": "upstream overwrite\n"})
        with self.fetch_stub(), self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args())
        self.assertIn("protected user-owned zones", str(cm.exception))
        self.assertEqual(read_text(os.path.join(self.root, "local", "private.txt")), "user-owned\n")
        self.assertEqual(self.inst.version(), "1.0.0")

    def test_changed_git_target_symlink_is_refused_before_checkout_mutation(self):
        self.publish_update()
        link = os.path.join(self.source, "app", "escape")
        try:
            os.symlink(os.path.join(self.tmp, "outside-user-data"), link)
        except (OSError, NotImplementedError) as e:
            self.skipTest("symlink creation unavailable: %s" % e)
        run_git(self.source, "add", "-A")
        run_git(self.source, "commit", "-qm", "Add an unsafe symlink")
        run_git(self.source, "push", "-q", os.path.join(self.tmp, "remote.git"), "main")
        before = run_git(self.root, "rev-parse", "HEAD")
        with self.fetch_stub(), self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args())
        self.assertIn("symbolic links or submodules", str(cm.exception))
        self.assertEqual(run_git(self.root, "rev-parse", "HEAD"), before)
        self.assertFalse(os.path.lexists(os.path.join(self.root, "app", "escape")))
        self.assertEqual(self.inst.version(), "1.0.0")

    def test_changed_git_target_submodule_is_refused_before_checkout_mutation(self):
        self.publish_update()
        commit = run_git(self.source, "rev-parse", "HEAD")
        run_git(self.source, "update-index", "--add", "--cacheinfo", "160000,%s,vendor/module" % commit)
        run_git(self.source, "commit", "-qm", "Add an unsafe submodule entry")
        run_git(self.source, "push", "-q", os.path.join(self.tmp, "remote.git"), "main")
        before = run_git(self.root, "rev-parse", "HEAD")
        with self.fetch_stub(), self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args())
        self.assertIn("symbolic links or submodules", str(cm.exception))
        self.assertEqual(run_git(self.root, "rev-parse", "HEAD"), before)
        self.assertEqual(self.inst.version(), "1.0.0")

    def test_ignored_untracked_collision_is_not_overwritten_and_recovers(self):
        self.publish_update({"docs/new-guide.txt": "upstream file\n"})
        target = os.path.join(self.root, "docs", "new-guide.txt")
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with open(os.path.join(self.root, ".git", "info", "exclude"), "a") as f:
            f.write("/docs/new-guide.txt\n")
        with open(target, "w") as f:
            f.write("user file\n")
        self.assertEqual(run_git(self.root, "status", "--porcelain"), "")
        with self.fetch_stub(), self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args())
        self.assertEqual(read_text(target), "user file\n")
        self.assertEqual(self.inst.version(), "1.0.0")
        recovered = nu.cmd_recover(self.inst, self.args())
        self.assertTrue(recovered["recovered"])
        self.assertEqual(read_text(target), "user file\n")

    def test_recovery_completes_a_verified_fast_forward_after_journal_interruption(self):
        target = self.publish_update()
        with self.fetch_stub():
            result = nu.GitEngine(self.inst).apply(self.args())
        self.assertTrue(result["applied"])
        journal = os.path.join(self.inst.dir, nu.GIT_JOURNAL_FILE)
        with open(journal, encoding="utf-8") as f:
            data = json.load(f)
        data["status"] = "applying"
        with open(journal, "w", encoding="utf-8") as f:
            json.dump(data, f)
        recovered = nu.cmd_recover(self.inst, self.args())
        self.assertTrue(recovered["completed"])
        self.assertEqual(run_git(self.root, "rev-parse", "HEAD"), target)

    def test_interrupted_git_rollback_finishes_from_verified_previous_tree(self):
        original = run_git(self.root, "rev-parse", "HEAD")
        self.publish_update()
        with self.fetch_stub():
            nu.cmd_apply(self.inst, self.args())
        with mock.patch.object(nu.GitEngine, "_write_transaction", side_effect=OSError("simulated stop after ref movement")):
            with self.assertRaises(OSError):
                nu.cmd_rollback(self.inst, self.args())
        self.assertEqual(run_git(self.root, "rev-parse", "HEAD"), original)
        recovered = nu.cmd_recover(self.inst, self.args())
        self.assertTrue(recovered["completed"])
        self.assertTrue(nu.cmd_history(self.inst, self.args())["history"][-1]["rolled_back"])

    def test_interrupted_git_rollback_before_ref_movement_aborts_safely(self):
        self.publish_update()
        with self.fetch_stub():
            nu.cmd_apply(self.inst, self.args())
        updated = run_git(self.root, "rev-parse", "HEAD")
        original_run = nu.GitEngine.run
        stopped = {"done": False}

        def interrupt(engine, args, **kwargs):
            if args[:2] == ["reset", "--merge"] and not stopped["done"]:
                stopped["done"] = True
                raise OSError("simulated interruption before rollback")
            return original_run(engine, args, **kwargs)

        with mock.patch.object(nu.GitEngine, "run", new=interrupt):
            with self.assertRaises(nu.UpdateError):
                nu.cmd_rollback(self.inst, self.args())
        recovered = nu.cmd_recover(self.inst, self.args())
        self.assertTrue(recovered["recovered"])
        self.assertFalse(recovered["completed"])
        self.assertEqual(run_git(self.root, "rev-parse", "HEAD"), updated)
        self.assertEqual(self.inst.version(), "1.1.0")

    def test_a_followup_fast_forward_remains_available_after_git_rollback(self):
        self.publish_update()
        with self.fetch_stub():
            nu.cmd_apply(self.inst, self.args())
        nu.cmd_rollback(self.inst, self.args())
        target = self.publish_next_update()
        with self.fetch_stub():
            status = nu.cmd_check(self.inst, self.args())
            self.assertTrue(status["available"])
            result = nu.cmd_apply(self.inst, self.args())
        self.assertTrue(result["applied"])
        self.assertEqual(run_git(self.root, "rev-parse", "HEAD"), target)
        self.assertEqual(self.inst.version(), "1.2.0")

    def test_worktree_git_file_is_detected_and_invalid_or_nested_roots_fail_closed(self):
        worktree = os.path.join(self.tmp, "linked-worktree")
        subprocess.run(["git", "-C", self.root, "worktree", "add", "-q", "-b", "linked-test", worktree], check=True)
        self.assertTrue(os.path.isfile(os.path.join(worktree, ".git")))
        self.assertEqual(nu.Install(worktree, self.cfg).installation_type(), "GIT_CHECKOUT")
        nested = os.path.join(self.root, "nested")
        os.makedirs(os.path.join(nested, "update"), exist_ok=True)
        shutil.copy(os.path.join(self.root, "VERSION"), os.path.join(nested, "VERSION"))
        shutil.copy(os.path.join(self.root, "update", "ownership.json"), os.path.join(nested, "update", "ownership.json"))
        self.assertEqual(nu.Install(nested, self.cfg).installation_type(), "CONFLICTED_INSTALL")
        invalid = os.path.join(self.tmp, "invalid")
        os.makedirs(os.path.join(invalid, "update"))
        shutil.copy(os.path.join(self.root, "VERSION"), os.path.join(invalid, "VERSION"))
        shutil.copy(os.path.join(self.root, "update", "ownership.json"), os.path.join(invalid, "update", "ownership.json"))
        with open(os.path.join(invalid, ".git"), "w") as f:
            f.write("not a worktree pointer\n")
        self.assertEqual(nu.Install(invalid, self.cfg).installation_type(), "CONFLICTED_INSTALL")


class Cleanup(tu.Env):
    def cleanup_args(self, **overrides):
        values = dict(root=self.root, dry_run=False, verbose=True, status=False, policy=False, keep_backups=None, transaction_id="")
        values.update(overrides)
        return argparse.Namespace(**values)

    def add_backup(self, uid, corrupt=False):
        before = self.inst.state()
        base = os.path.join(self.inst.dir, "backups", uid)
        files = os.path.join(base, "files", "app")
        os.makedirs(files, exist_ok=True)
        with open(os.path.join(self.root, "app", "main.py"), "rb") as f:
            original = f.read()
        with open(os.path.join(files, "main.py"), "wb") as f:
            f.write(b"corrupted backup\n" if corrupt else original)
        nu.write_json(os.path.join(base, "state-before.json"), before)
        meta = {"id": uid, "todo": {"add": [], "update": ["app/main.py"], "delete": []}, "backed_up": ["app/main.py"], "missing_before": []}
        meta["seal"] = hashlib.sha256(json.dumps(meta, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        nu.write_json(os.path.join(base, "meta.json"), meta)
        return base

    def test_cleanup_dry_run_reports_retention_without_mutation(self):
        ids = ["20200101-000001-aaaaaaa", "20200102-000001-bbbbbbb", "20200103-000001-ccccccc"]
        paths = [self.add_backup(uid) for uid in ids]
        result = nu.cmd_cleanup(self.inst, self.cleanup_args(dry_run=True, keep_backups=2))
        self.assertEqual(result["status"], "PREVIEW")
        self.assertEqual(result["candidate_count"], 1)
        self.assertIn(ids[0], result["candidates"][0]["path"])
        self.assertTrue(all(os.path.isdir(path) for path in paths))
        self.assertFalse(os.path.exists(os.path.join(self.cfg, "update.json")), "a preview must not persist the requested retention setting")

    def test_cleanup_retains_two_valid_backups_but_preserves_modified_and_unknown_data(self):
        ids = ["20200101-000001-aaaaaaa", "20200102-000001-bbbbbbb", "20200103-000001-ccccccc", "20200104-000001-ddddddd"]
        paths = [self.add_backup(uid, corrupt=(i == 0)) for i, uid in enumerate(ids)]
        unknown = os.path.join(self.inst.dir, "backups", "do-not-recognize")
        os.makedirs(unknown)
        with open(os.path.join(unknown, "user.txt"), "w") as f:
            f.write("preserve\n")
        os.makedirs(os.path.join(self.root, "local"), exist_ok=True)
        local = os.path.join(self.root, "local", "keep.txt")
        with open(local, "w") as f:
            f.write("mine\n")
        result = nu.cmd_cleanup(self.inst, self.cleanup_args(keep_backups=2))
        self.assertEqual(result["status"], "SUCCESS")
        self.assertTrue(os.path.isdir(paths[0]), "modified rollback data is never deleted")
        self.assertFalse(os.path.exists(paths[1]), "the oldest valid excess backup is pruned")
        self.assertTrue(os.path.isdir(paths[2]), "the two newest valid backups are retained")
        self.assertTrue(os.path.isdir(paths[3]))
        self.assertTrue(os.path.isfile(os.path.join(unknown, "user.txt")))
        self.assertEqual(read_text(local), "mine\n")
        with open(os.path.join(self.inst.dir, "cleanup.json"), encoding="utf-8") as f:
            report = json.load(f)
        self.assertGreaterEqual(report["excluded_count"], 2)
        self.assertEqual(nu.cmd_cleanup(self.inst, self.cleanup_args(status=True))["report"]["status"], "SUCCESS")

    def test_cleanup_keeps_the_current_transaction_even_when_same_second_ids_sort_earlier(self):
        ids = ["20260101-120000-aaaaaaa", "20260101-120000-bbbbbbb", "20260101-120000-ccccccc"]
        paths = [self.add_backup(uid) for uid in ids]
        result = self.inst.cleanup(keep_backups=1, transaction_id=ids[0])
        self.assertEqual(result["status"], "SUCCESS")
        self.assertTrue(os.path.isdir(paths[0]), "the just-completed transaction remains rollback-capable")
        self.assertFalse(os.path.exists(paths[1]))
        self.assertFalse(os.path.exists(paths[2]))

    def test_cache_gc_removes_only_verified_archives_and_stale_recognized_partials(self):
        cache = os.path.join(self.inst.dir, "cache")
        os.makedirs(cache)
        valid_name = "a" * 40 + ".zip"
        valid = os.path.join(cache, valid_name)
        with open(valid, "wb") as f:
            f.write(b"verified archive bytes")
        with open(valid + ".sha256", "w") as f:
            f.write(hashlib.sha256(b"verified archive bytes").hexdigest() + "\n")
        corrupt_name = "b" * 40 + ".zip"
        corrupt = os.path.join(cache, corrupt_name)
        with open(corrupt, "wb") as f:
            f.write(b"modified cache")
        with open(corrupt + ".sha256", "w") as f:
            f.write("0" * 64 + "\n")
        partial_name = "c" * 40 + ".zip.part"
        partial = os.path.join(cache, partial_name)
        with open(partial, "wb") as f:
            f.write(b"stale partial")
        old = nu.now() - 7200
        os.utime(partial, (old, old))
        unknown = os.path.join(cache, "notes.txt")
        with open(unknown, "w") as f:
            f.write("user-owned unknown\n")
        preview = self.inst.cleanup(dry_run=True, verbose=True)
        names = [os.path.basename(c["path"]) for c in preview["candidates"]]
        self.assertIn(valid_name, names)
        self.assertIn(valid_name + ".sha256", names)
        self.assertIn(partial_name, names)
        self.assertNotIn(corrupt_name, names)
        self.assertTrue(os.path.exists(valid), "preview never deletes")
        report = self.inst.cleanup(verbose=True)
        self.assertEqual(report["status"], "SUCCESS")
        self.assertFalse(os.path.exists(valid))
        self.assertFalse(os.path.exists(valid + ".sha256"))
        self.assertFalse(os.path.exists(partial))
        self.assertTrue(os.path.exists(corrupt))
        self.assertTrue(os.path.exists(unknown))

    def test_cleanup_preserves_symlinked_managed_roots_and_external_files(self):
        if not hasattr(os, "symlink"):
            self.skipTest("symlinks are unavailable")
        external = os.path.join(self.tmp, "outside-cleanup")
        os.makedirs(external)
        marker = os.path.join(external, "user-file.txt")
        with open(marker, "w") as f:
            f.write("do not delete\n")
        os.makedirs(self.inst.dir, exist_ok=True)
        try:
            os.symlink(external, os.path.join(self.inst.dir, "backups"), target_is_directory=True)
        except (OSError, NotImplementedError) as e:
            self.skipTest("symlink creation unavailable: %s" % e)
        report = nu.cmd_cleanup(self.inst, self.cleanup_args())
        self.assertEqual(report["status"], "SUCCESS")
        self.assertTrue(os.path.isfile(marker))
        self.assertTrue(any("managed cleanup root is a symlink" in x["reason"] for x in report["excluded"]))

    def test_cleanup_resumes_partial_deletion_without_restoring_a_damaged_backup(self):
        ids = ["20200101-000001-aaaaaaa", "20200102-000001-bbbbbbb", "20200103-000001-ccccccc"]
        paths = [self.add_backup(uid) for uid in ids]
        trash = os.path.join(self.inst.dir, "cleanup-trash")
        os.makedirs(trash)
        moved = os.path.join(trash, ids[0])
        os.replace(paths[0], moved)
        os.remove(os.path.join(moved, "files", "app", "main.py"))  # simulate interruption during recursive deletion
        nu.write_json(os.path.join(self.inst.dir, "cleanup-journal.json"), {
            "status": "applying", "active": {"kind": "backup", "relative": "backups/" + ids[0], "id": ids[0], "bytes": 1234}})
        report = nu.cmd_cleanup(self.inst, self.cleanup_args(keep_backups=2))
        self.assertEqual(report["status"], "SUCCESS")
        self.assertFalse(os.path.exists(moved))
        self.assertEqual(report["deleted"][0]["path"], "backups/" + ids[0])
        self.assertTrue(all(os.path.isdir(p) for p in paths[1:]))

    def test_cleanup_reports_backup_deletion_completed_before_interruption(self):
        uid = "20260101-120000-aaaaaaa"
        path = self.add_backup(uid)
        size, safe, _ = self.inst._cleanup_tree_size(path)
        self.assertTrue(safe)
        shutil.rmtree(path)  # deletion completed, but the process stopped before journal/report finalization
        nu.write_json(os.path.join(self.inst.dir, "cleanup-journal.json"), {
            "status": "applying", "active": {"kind": "backup", "relative": "backups/" + uid, "id": uid, "bytes": size}})
        report = nu.cmd_cleanup(self.inst, self.cleanup_args())
        self.assertEqual(report["status"], "SUCCESS")
        self.assertEqual(report["deleted"], [{"path": "backups/" + uid, "kind": "backup", "bytes": size, "resumed": True}])

    def test_cleanup_preview_and_execution_share_the_update_lock(self):
        lock = self.inst.lock()
        try:
            with self.assertRaises(nu.UpdateError) as cm:
                nu.cmd_cleanup(self.inst, self.cleanup_args(dry_run=True))
            self.assertIn("another update is running", str(cm.exception))
        finally:
            self.inst.unlock(lock)

    def test_cleanup_is_blocked_by_an_incomplete_snapshot_transaction(self):
        nu.write_json(os.path.join(self.inst.dir, "journal.json"), {"status": "applying", "id": "interrupted"})
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_cleanup(self.inst, self.cleanup_args())
        self.assertIn("update transaction is incomplete", str(cm.exception))

    def test_snapshot_install_is_classified_standalone_and_unknown_roots_are_readable(self):
        self.assertEqual(self.inst.installation_type(), "STANDALONE_INSTALL")
        unknown_root = os.path.join(self.tmp, "not-nexdra")
        os.makedirs(unknown_root)
        unknown = nu.Install(unknown_root, self.cfg)
        status = nu.cmd_status(unknown, argparse.Namespace())
        self.assertEqual(status["installation_type"], "UNKNOWN")
        self.assertIn("No update engine selected", nu.render("status", status))


class SnapshotRecoverySafety(tu.Env):
    def test_windows_replace_temporarily_clears_readonly_destination_and_restores_it_on_failure(self):
        destination = os.path.join(self.root, "readonly.txt")
        source = os.path.join(self.root, "replacement.tmp")
        with open(destination, "w", encoding="utf-8") as f:
            f.write("original\n")
        with open(source, "w", encoding="utf-8") as f:
            f.write("replacement\n")
        os.chmod(destination, 0o444)
        real_replace = os.replace

        def windows_replace(src, dst):
            if not os.stat(dst).st_mode & nu.stat.S_IWRITE:
                raise PermissionError("simulated Windows read-only destination")
            return real_replace(src, dst)

        with mock.patch.object(nu, "IS_WINDOWS", True), mock.patch.object(nu.os, "replace", side_effect=windows_replace):
            nu.Install._replace_file_atomically(source, destination)
        self.assertEqual(read_text(destination), "replacement\n")

        with open(source, "w", encoding="utf-8") as f:
            f.write("second replacement\n")
        os.chmod(destination, 0o444)
        with mock.patch.object(nu, "IS_WINDOWS", True), mock.patch.object(nu.os, "replace", side_effect=PermissionError("simulated failure")):
            with self.assertRaises(PermissionError):
                nu.Install._replace_file_atomically(source, destination)
        self.assertEqual(read_text(destination), "replacement\n")
        self.assertFalse(os.stat(destination).st_mode & nu.stat.S_IWRITE, "failed replacement restores the destination's read-only mode")

    def test_windows_remove_temporarily_clears_readonly_file(self):
        destination = os.path.join(self.root, "readonly-remove.txt")
        with open(destination, "w", encoding="utf-8") as f:
            f.write("created by update\n")
        os.chmod(destination, 0o444)
        real_remove = os.remove

        def windows_remove(path):
            if not os.stat(path).st_mode & nu.stat.S_IWRITE:
                raise PermissionError("simulated Windows read-only file")
            return real_remove(path)

        with mock.patch.object(nu, "IS_WINDOWS", True), mock.patch.object(nu.os, "remove", side_effect=windows_remove):
            nu.Install._remove_file(destination)
        self.assertFalse(os.path.lexists(destination))

    def test_snapshot_apply_refuses_insufficient_space_before_creating_a_journal(self):
        self.inst.state()
        archive = self.zip_of(tu.v2())
        with mock.patch.object(nu.shutil, "disk_usage", return_value=type("Usage", (), {"free": 0})()):
            with self.assertRaises(nu.UpdateError) as cm:
                nu.cmd_apply(self.inst, self.args(from_zip=archive))
        self.assertIn("not enough free space", str(cm.exception))
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(self.read("app/main.py"), "print('v1')\n")
        self.assertFalse(os.path.exists(os.path.join(self.inst.dir, "journal.json")))

    def test_snapshot_apply_refuses_symlinked_managed_parent_without_touching_external_files(self):
        self.inst.state()
        outside = os.path.join(self.tmp, "outside")
        os.makedirs(outside)
        with open(os.path.join(outside, "main.py"), "w", encoding="utf-8") as f:
            f.write("external-main\n")
        with open(os.path.join(outside, "old.py"), "w", encoding="utf-8") as f:
            f.write("external-old\n")
        shutil.move(os.path.join(self.root, "app"), os.path.join(self.tmp, "original-app"))
        try:
            os.symlink(outside, os.path.join(self.root, "app"), target_is_directory=True)
        except (OSError, NotImplementedError) as e:
            self.skipTest("symlink creation unavailable: %s" % e)
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2()), on_conflict="overwrite"))
        self.assertIn("symlink or non-directory parent", str(cm.exception))
        self.assertEqual(read_text(os.path.join(outside, "main.py")), "external-main\n")
        self.assertEqual(read_text(os.path.join(outside, "old.py")), "external-old\n")
        self.assertEqual(self.inst.version(), "0.1.0")

    def test_recovery_after_interrupted_backup_copy_keeps_the_intact_original(self):
        self.inst.state()

        def partial_copy(src, dst, *args, **kwargs):
            with open(src, "rb") as source, open(dst, "wb") as target:
                target.write(source.read(3))
            raise OSError("simulated process interruption during backup copy")

        with mock.patch.object(nu.shutil, "copy2", new=partial_copy), \
             mock.patch.object(nu.Install, "_rollback_dir", side_effect=OSError("simulated process stop")):
            with self.assertRaises(OSError):
                nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        recovered = nu.cmd_recover(self.inst, self.args())
        self.assertTrue(recovered["recovered"])
        self.assertEqual(self.read("app/main.py"), "print('v1')\n")
        self.assertEqual(self.read("app/old.py"), "old\n")
        self.assertEqual(self.inst.version(), "0.1.0")

    def test_manual_rollback_refuses_a_corrupted_backup_without_changing_the_update(self):
        result = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        backup = os.path.join(self.inst.dir, "backups", result["backup"], "files", "app", "main.py")
        with open(backup, "w", encoding="utf-8") as f:
            f.write("truncated\n")
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_rollback(self.inst, self.args(id=result["backup"]))
        self.assertIn("incomplete or does not match", str(cm.exception))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertEqual(self.inst.version(), "0.2.0")

    def test_manual_rollback_refuses_tampered_backup_metadata_even_if_file_hash_is_changed_to_match(self):
        result = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        backup_dir = os.path.join(self.inst.dir, "backups", result["backup"])
        backup = os.path.join(backup_dir, "files", "app", "main.py")
        meta_path = os.path.join(backup_dir, "meta.json")
        with open(backup, "wb") as f:
            f.write(b"forged backup\n")
        with open(meta_path, encoding="utf-8") as f:
            meta = json.load(f)
        meta["actual_before"]["app/main.py"] = [hashlib.sha256(b"forged backup\n").hexdigest(), False]
        with open(meta_path, "w", encoding="utf-8") as f:
            json.dump(meta, f)
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_rollback(self.inst, self.args(id=result["backup"]))
        self.assertIn("backup metadata checksum is invalid", str(cm.exception))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertEqual(self.inst.version(), "0.2.0")

    def test_manual_rollback_refuses_missing_completed_backup_metadata(self):
        result = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        backup_dir = os.path.join(self.inst.dir, "backups", result["backup"])
        os.remove(os.path.join(backup_dir, "meta.json"))
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_rollback(self.inst, self.args(id=result["backup"]))
        self.assertIn("backup metadata is missing", str(cm.exception))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertEqual(self.inst.version(), "0.2.0")


if __name__ == "__main__":
    unittest.main()
