import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
LOAD = runpy.run_path(str(SRC/"fetch-qemu-noble-mesa-inputs.py"))
DOC = SRC.parent/"docs"
PLAN = json.loads((DOC/"NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json").read_text())
PLACEMENT = json.loads((DOC/"NATIVE-QEMU-NOBLE-MESA-TRANSPORT.json").read_text())


def digest(body):
    return hashlib.sha256(body).hexdigest()


def case(name, body, folder="debs"):
    pin = {"name": name, "version": "1", "path": "pool/" + name + ".deb", "sha256":digest(body)}
    return (name + ".deb", (pin, folder, len(body), "https://archive.ubuntu.com/ubuntu/" + pin["path"]))


class Cache(unittest.TestCase):
    def setUp(self):
        self.temp = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))
        self.work = Path(self.temp)
        self.stage = self.work/"staging"
        self.path = self.work/"gha-cache"
        self.stage.mkdir(mode=0o700)
        for folder in ("debs", "base-debs"):
            (self.stage/folder).mkdir(mode=0o700)
        self.budget = LOAD["StageBudget"]()
        self.a, self.b = b"hello", b"exact!"
        self.records = dict((case("a", self.a), case("b", self.b, "base-debs")))

    def start(self, **kw):
        cache = LOAD["PackageCache"](self.path, self.stage, self.records, self.budget, **kw)
        self.addCleanup(cache.close)
        return cache

    def test_exact_lock_count_total_and_every_row_or_nothing(self):
        keys = {}
        base = {}
        rows = {p:{} for p in PLAN["metadata"]}
        for pin in PLAN["packages"] + PLAN["base_abi_packages"]:
            p, v, a, f = ident = tuple(pin[k] for k in ("name", "version", "arch", "path"))
            keys[p] = pin["pocket"], ident
            rows[pin["pocket"]][ident] = {"Size":str(PLACEMENT["packages"][p]["size"]),
                                          "SHA256":pin["sha256"]}
            if pin in PLAN["base_abi_packages"]:
                base[p] = v
        bound = LOAD["bind_packages"](PLAN, PLACEMENT, rows, base)
        self.assertEqual(len(bound), 42)
        self.assertEqual(sum(r[2] for r in bound.values()), 58_922_842)
        self.assertEqual(LOAD["MAX_CACHE_BYTES"], 64 * 1024 * 1024)
        for p,(pocket, ident) in keys.items():
            raw = rows[pocket].pop(ident)
            with self.assertRaisesRegex(ValueError, "missing exact freshly signed"):
                LOAD["bind_packages"](PLAN, PLACEMENT, rows, base)
            rows[pocket][ident] = dict(raw, SHA256="0"*64)
            with self.assertRaisesRegex(ValueError, "unreviewed size/pin"):
                LOAD["bind_packages"](PLAN, PLACEMENT, rows, base)
            rows[pocket][ident] = dict(raw, Size=str(int(raw["Size"])+1))
            with self.assertRaisesRegex(ValueError, "transport report does not match signed size"):
                LOAD["bind_packages"](PLAN, PLACEMENT, rows, base)
            rows[pocket][ident] = raw
        base.pop(next(iter(base)))
        with self.assertRaisesRegex(ValueError, "base ABI version drift"):
            LOAD["bind_packages"](PLAN, PLACEMENT, rows, base)

    def test_first_run_empty_and_outside_path_not_followed(self):
        cache = self.start()
        self.assertFalse(cache.copy_valid(self.stage/"debs/a.deb", len(self.a), digest(self.a)))
        self.assertEqual(list(self.path.iterdir()), [])
        self.assertFalse(cache.ready.exists())

    def test_unknown_oversized_symlink_hardlink_partial_subdir_and_nonregular_are_cold(self):
        # A structure failure makes the whole raw namespace cold; only fresh
        # vetted regular bytes may populate the new save namespace.
        external = self.work/"external"
        external.write_bytes(self.a)
        def large_file(p):
            with (p/"b.deb").open("xb") as f:
                f.truncate(70*1024*1024)

        for i, bad in enumerate([
            lambda p: (p/"surprise.deb").write_bytes(self.b),
            lambda p: (p/"b.deb").write_bytes(self.b + b"\0"),
            lambda p: (p/"b.deb").symlink_to(external),
            lambda p: os.link(external, p/"b.deb"),
            lambda p: (p/"b.deb.part").write_bytes(self.b),
            lambda p: (p/"b.deb").mkdir(),
            lambda p: os.mkfifo(p/"b.deb"),
            large_file,
        ]):
            with self.subTest(case=i):
                self.stage = self.work/f"trial{i}"
                self.stage.mkdir()
                self.path = self.work/f"cache{i}"
                self.path.mkdir()
                (self.path/"a.deb").write_bytes(self.a)
                bad(self.path)
                self.assertFalse(self.start().copy_valid(self.stage/"a.deb",len(self.a),digest(self.a)))
                self.assertEqual(list(self.path.iterdir()), [])
                self.assertEqual(external.read_bytes(), self.a)

    def test_root_symlink_and_restore_failure_are_cold(self):
        foreign = self.work/"foreign"
        foreign.mkdir()
        (foreign/"a.deb").write_bytes(self.a)
        self.path.symlink_to(foreign, target_is_directory=True)
        self.assertFalse(self.start().members)
        self.assertTrue(self.path.is_dir() and not self.path.is_symlink())
        self.assertEqual((foreign/"a.deb").read_bytes(), self.a)
        self.stage = self.work/"next-stage"
        self.stage.mkdir()
        (self.path/"a.deb").write_bytes(self.a)
        self.assertFalse(self.start(restored_ok=False).members)
        self.assertEqual(list(self.path.iterdir()), [])

    def test_wrong_bytes_length_match_does_not_materialize_or_allow_target(self):
        self.path.mkdir()
        (self.path/"a.deb").write_bytes(b"bad!!")
        cache = self.start()
        dest = self.stage/"debs/a.deb"
        self.assertFalse(cache.copy_valid(dest, len(self.a), digest(self.a)))
        self.assertFalse(dest.exists())
        self.assertFalse(cache.ready.exists())
        self.assertFalse(list(dest.parent.iterdir()))

    def test_after_inspection_swapped_member_is_not_followed(self):
        self.path.mkdir()
        (self.path/"a.deb").write_bytes(self.a)
        cache = self.start()
        old = self.stage/"untrusted-package-cache/a.deb"
        external = self.work/"outside"
        external.write_bytes(self.a)
        old.unlink()
        old.symlink_to(external)
        dest = self.stage/"debs/a.deb"
        self.assertFalse(cache.copy_valid(dest, len(self.a), digest(self.a)))
        self.assertFalse(dest.exists())

    def test_loss_then_retry_retains_union_and_acquisition_still_fails_until_complete(self):
        calls = []
        loss = True
        def lane(dest, *args, **kw):
            calls.append(dest.name)
            if dest.name == "b.deb" and loss:
                raise SystemExit("transport loss")
            dest.write_bytes(self.a if dest.name == "a.deb" else self.b)
        fn = LOAD["acquire_packages"]
        with patch.dict(fn.__globals__, fetch=lane):
            first = self.start()
            with self.assertRaisesRegex(SystemExit, "incomplete exact acquisition"):
                fn(self.stage, self.records, budget=self.budget, cache=first)
            self.assertTrue(first.ready.exists())
            self.assertEqual([p.name for p in self.path.iterdir()], ["a.deb"])
            # Model the Actions archive roundtrip into fresh regular files.
            archive = {p.name:p.read_bytes() for p in self.path.iterdir()}
            self.path = self.work/"new-gha-cache"
            self.path.mkdir()
            for name, body in archive.items():
                (self.path/name).write_bytes(body)
            self.stage = self.work/"new-out"
            self.stage.mkdir()
            for d in ("debs", "base-debs"):
                (self.stage/d).mkdir()
            second = self.start()
            loss = False
            # Earlier network task must not be able to starve a previously
            # authenticated item that happened to be later in lock order.
            fn(self.stage, dict(reversed(list(self.records.items()))), budget=self.budget, cache=second)
        self.assertCountEqual(calls, ["a.deb","b.deb","b.deb"])
        self.assertEqual({p.name:p.read_bytes() for p in self.path.iterdir()}, {"a.deb":self.a, "b.deb":self.b})
        self.assertTrue(second.ready.exists())

    def test_restore_timeout_does_not_replace_previous_complete_cache_with_prefix(self):
        self.path.mkdir()
        (self.path/"a.deb").write_bytes(self.a)
        (self.path/"b.deb").write_bytes(self.b)
        cache = self.start()
        original = cache.copy_valid
        def expire(dest, *args):
            if dest.name == "b.deb":
                raise LOAD["AcquisitionExpired"]("timed out while restoring")
            return original(dest, *args)
        with patch.object(cache, "copy_valid", expire):
            with self.assertRaises(LOAD["AcquisitionExpired"]):
                LOAD["acquire_packages"](self.stage, self.records, budget=self.budget, cache=cache)
        self.assertEqual(list(self.path.iterdir()), [self.path/"a.deb"])
        self.assertFalse(cache.ready.exists())

    def test_cache_write_failure_and_shared_deadline_cannot_admit_target(self):
        cache = self.start()
        dest = self.stage/"debs/a.deb"
        dest.write_bytes(self.a)
        with patch.object(LOAD["os"], "link", side_effect=OSError("cannot stage")):
            with self.assertRaises(OSError):
                cache.preserve(dest)
        self.assertFalse(cache.ready.exists())
        cache.budget = LOAD["StageBudget"](0)
        with self.assertRaises(LOAD["AcquisitionExpired"]):
            cache.preserve(dest)
        self.assertFalse(cache.ready.exists())

    def test_main_never_reads_or_exports_package_cache_before_signed_release_gates(self):
        cache_file = self.path/"a.deb"
        self.path.mkdir()
        cache_file.write_bytes(self.a)
        fresh = self.work/"metadata-output"
        attempted = []
        def verify(p, pocket, keyring, home, pins):
            attempted.append(pocket)
            raise ValueError("untrusted exact signature")
        fn = LOAD["main"]
        with patch.object(sys, "argv", ["fetch", "--plan", str(DOC/"NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json"),
                "--transport", str(DOC/"NATIVE-QEMU-NOBLE-MESA-TRANSPORT.json"),
                "--new-inputs", str(fresh), "--package-cache", str(self.path)]), \
                patch.dict(fn.__globals__, fetch=lambda *a, **k: None), \
                patch.object(LOAD["signal"], "setitimer"), patch.object(LOAD["signal"], "signal"), \
                patch.object(LOAD["subprocess"], "run"), \
                patch.dict(LOAD["C"], verify_cloud_manifest=lambda *a: {}, signed_index=verify):
            with self.assertRaisesRegex(ValueError, "untrusted exact signature"):
                fn()
        self.assertEqual(len(attempted), 1)
        self.assertEqual(cache_file.read_bytes(), self.a)
        self.assertFalse((fresh/"untrusted-package-cache").exists())
        self.assertFalse((fresh/"package-cache-export-ready").exists())

    def test_actual_workflow_acquisition_shell_keeps_partial_or_tee_failure_closed(self):
        wf = (SRC.parent/".github/workflows/qemu-drm-fresh-renderer-metadata-cache.yml").read_text()
        body = wf.split("PACKAGE_CACHE_RESTORE:", 1)[1].split("        run: |\n", 1)[1].split("      - name:", 1)[0]
        body = "\n".join(line[10:] for line in body.splitlines() if line)
        timeout = self.work/"timeout"
        timeout.write_text("""#!/bin/bash
for arg do
    if [[ "$arg" == --new-inputs ]]; then
        shift
        mkdir "$1"
        if [[ "$MAKE_SUBSET" == yes ]]; then touch "$1/package-cache-export-ready"; fi
        break
    fi
    shift
done
printf 'bounded-evidence\n'
exit "$ACQUIRE_RC"
""")
        timeout.chmod(0o700)
        for i, (rc, subset, write_log, target) in enumerate((
            (1, "yes", True, False), (1, "no", True, False),
            (0, "yes", False, False), (0, "yes", True, True),
        )):
            stage = self.work/f"trial{i}"
            stage.mkdir()
            envfile, output = stage/"env", stage/"outputs"
            envfile.touch()
            output.touch()
            report_dir = stage/"reports/fresh-black-target"
            if write_log:
                report_dir.mkdir(parents=True)
            result = subprocess.run(["bash", "-c", body], cwd=stage, capture_output=True, text=True,
                                    env=dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}",
                                             RUNNER_TEMP=str(stage), GITHUB_ENV=str(envfile),
                                             GITHUB_OUTPUT=str(output), PACKAGE_CACHE_RESTORE="success",
                                             ACQUIRE_RC=str(rc), MAKE_SUBSET=subset))
            self.assertEqual(result.returncode == 0, target, result.stderr)
            self.assertEqual(bool(envfile.read_text()), target)
            self.assertEqual(output.read_text() == "eligible=true\n", subset == "yes")
            if write_log:
                self.assertEqual((report_dir/"mesa-source-fetch.txt").read_text(), "bounded-evidence\n")

    def test_workflow_never_enables_target_from_cache_and_exports_evidence_on_failure(self):
        wf = (SRC.parent/".github/workflows/qemu-drm-fresh-renderer-metadata-cache.yml").read_text()
        self.assertIn("branches: [probe/graphics-fresh-renderer-metadata-cache/1237b51]", wf)
        self.assertIn("cancel-in-progress: false", wf)
        self.assertEqual(wf.count("key: noble-renderer-locked-debs-v1-"), 2)
        self.assertEqual(wf.count("github.run_number }}-${{ github.run_attempt }}"), 2)
        self.assertEqual(wf.count("path: ${{ runner.temp }}/exact-noble-mesa-package-cache"), 2)
        self.assertIn("if: always() && !cancelled() && steps.acquire-mesa.outputs.eligible == 'true'", wf)
        self.assertLess(wf.index('exit "$rc"'), wf.index("MELANIA_QEMU_MESA_SOURCE_ROOT=%s"))
        self.assertLess(wf.index("Prove complete Mesa closure"), wf.index("Run one offline same-lease renderer"))
        self.assertIn("if: always()", wf[wf.index("actions/upload-artifact"):])
        for start,end in [("Prove complete Mesa closure","Independently pin clean boot"),
                          ("Independently pin clean boot", "Run one offline same-lease renderer"),
                          ("Run one offline same-lease renderer", "actions/upload-artifact")]:
            step = wf[wf.index(start):wf.index(end)]
            self.assertNotIn("if: always()", step)
            self.assertNotIn("continue-on-error", step)


if __name__ == "__main__":
    unittest.main()
