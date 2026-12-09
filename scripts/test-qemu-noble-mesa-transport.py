import contextlib
import hashlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
LOAD = runpy.run_path(str(SRC / "fetch-qemu-noble-mesa-inputs.py"))
LOCK = json.loads((SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json").read_text())
PLACEMENT = json.loads((SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-TRANSPORT.json").read_text())


class Transport(unittest.TestCase):
    def test_exact_record_rejects_mismatched_vendor_domain_and_filenames(self):
        LOAD["checked_routes"](LOCK, PLACEMENT)
        for bad in ["https://snapshot.ubuntu.com/ubuntu/20261209T010000Z/dists/noble-updates/InRelease",
                    "https://archive.ubuntu.com/ubuntu/dists/noble-updates/InRelease",
                    "https://snapshot.ubuntu.com/ubuntu/20261017T001000Z/dists/noble-security/InRelease"]:
            plan = json.loads(json.dumps(PLACEMENT))
            plan["metadata"]["noble-updates"]["release"] = [bad]
            with self.assertRaises(ValueError):
                LOAD["checked_routes"](LOCK, plan)
        plan = json.loads(json.dumps(PLACEMENT))
        plan["packages"]["libicu74"]["exact_url"] = "https://launchpadlibrarian.net/742979193/different.deb"
        with self.assertRaises(ValueError):
            LOAD["checked_routes"](LOCK, plan)

    def test_http_and_wrong_bytes_never_override_pin_or_remove_audit(self):
        payload = b"reviewed historical"
        digest = hashlib.sha256(payload).hexdigest()
        buf = io.StringIO()
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(buf):
            dest = Path(work)/"noble-updates.InRelease"
            attempts = iter([(22,"503",b""), (0,"200",b"newer"), (0,"200",payload)])
            def fake_run(args, **kw):
                rc,http,raw = next(attempts)
                Path(args[-1]).write_bytes(raw)
                return subprocess.CompletedProcess(args, rc, http, "")
            with patch.object(LOAD["subprocess"], "run", fake_run):
                LOAD["fetch"](dest, ["https://snapshot.ubuntu.com/first",
                                     "https://snapshot.ubuntu.com/second"],
                              len(payload), digest, len(payload), quick=True, budget=LOAD["StageBudget"]())
            self.assertEqual(dest.read_bytes(), payload)
            self.assertFalse(dest.with_suffix(dest.suffix+".part").exists())
            rows = [json.loads(row) for row in buf.getvalue().splitlines()]
            self.assertEqual([r["status"] for r in rows], ["transport","wrong-digest-or-length","exact-bytes"])
            self.assertEqual([r["attempt"] for r in rows], [1,2,1])

    def test_missing_route_stops_without_partial_destination(self):
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(io.StringIO()):
            target = Path(work)/"index.xz"
            with patch.object(LOAD["subprocess"], "run",
                              return_value=subprocess.CompletedProcess([], 22, "404", "")):
                with self.assertRaises(SystemExit):
                    LOAD["fetch"](target, ["https://snapshot.ubuntu.com/first"], 32, "0"*64,
                                  quick=True, budget=LOAD["StageBudget"]())
            self.assertFalse(target.exists())


    def test_pinned_index_gets_size_aware_budget_but_big_packages_are_capped(self):
        for size,want in [(126125,30),(1397344,58),(1143768,50),(30574382,180)]:
            self.assertEqual(LOAD["transfer_seconds"](size), want)
        self.assertEqual(LOAD["ACQUISITION_SECONDS"], 600)
        self.assertEqual(LOAD["WORKERS"], 8)

    def test_partial_http_200_timeout_only_allows_fresh_attempt(self):
        buf = io.StringIO()
        data = b"whole signed payload"
        calls = []
        digest = hashlib.sha256(data).hexdigest()
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(buf):
            dest = Path(work)/"noble-updates.main.xz"
            def fake_run(args, **kw):
                staging = Path(args[-1])
                self.assertFalse(staging.exists(), "must not resume a partial record")
                self.assertNotIn("-C", args)
                calls.append(args)
                if len(calls) == 1:
                    staging.write_bytes(data[:-1])
                    return subprocess.CompletedProcess(args, 28, "200", "")
                staging.write_bytes(data)
                return subprocess.CompletedProcess(args, 0, "200", "")
            with patch.object(LOAD["subprocess"], "run", fake_run):
                LOAD["fetch"](dest, ["https://snapshot.ubuntu.com/one"], len(data), digest, len(data),
                              quick=True, budget=LOAD["StageBudget"]())
            self.assertEqual(dest.read_bytes(), data)
        self.assertEqual([json.loads(r)["status"] for r in buf.getvalue().splitlines()], ["transport","exact-bytes"])

    def test_two_resources_share_remaining_time_and_cannot_overrun_stage(self):
        now = [0.0]
        budget = LOAD["StageBudget"](10, clock=lambda: now[0])
        calls = []
        def fake_run(args, **kw):
            calls.append(kw["timeout"])
            now[0] += 6
            return subprocess.CompletedProcess(args, 22, "404", "")
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(io.StringIO()):
            target = Path(work)/"index.xz"
            with patch.object(LOAD["subprocess"], "run", fake_run):
                with self.assertRaises(SystemExit):
                    LOAD["fetch"](target, ["https://snapshot.ubuntu.com/one"], 13, "0"*64, budget=budget)
                with self.assertRaises(LOAD["AcquisitionExpired"]):
                    LOAD["fetch"](target, ["https://snapshot.ubuntu.com/two"], 13, "0"*64, budget=budget)
                with self.assertRaises(LOAD["AcquisitionExpired"]):
                    LOAD["fetch"](target, ["https://snapshot.ubuntu.com/three"], 13, "0"*64, budget=budget)
        self.assertEqual(calls, [10,4])


class FourPackageSnapshot(unittest.TestCase):
    def setUp(self):
        self.pins = {x["name"]:x for x in LOCK["packages"] + LOCK["base_abi_packages"]}
        self.names = {"libegl-mesa0", "libgl1-mesa-dri", "libelf1t64", "libexpat1"}

    def arguments(self, name):
        row = self.pins[name]
        orig = PLACEMENT["packages"][name]
        return row, Path(row["path"]).name, orig["size"], orig["exact_url"]

    def test_exact_origins_only_for_four_matching_plan_rows_keep_prior_order(self):
        with_new = set()
        for name in self.pins:
            args = self.arguments(name)
            old = LOAD["package_origins"](*args)
            new = LOAD["package_origins"](*args, four_package_snapshot=True)
            self.assertEqual(len(old), 4)
            if new != old:
                with_new.add(name)
                self.assertEqual(new[1:], old)
                self.assertEqual(new[0], "https://snapshot.ubuntu.com/ubuntu/20261017T060000Z/" + args[0]["path"])
        self.assertEqual(with_new, self.names)
        self.assertNotIn("libc6", with_new)
        self.assertNotIn("libgbm1", with_new)

    def test_changed_tuple_filename_or_origin_is_not_eligible_for_route(self):
        for name in self.names:
            pin, basename, length, audited = self.arguments(name)
            for k, v in {"pocket":"noble", "arch":"arm64", "version":"9", "sha256":"0"*64,
                         "path":"pool/../" + basename}.items():
                with self.subTest(name=name,key=k), self.assertRaisesRegex(ValueError, "different verified tuple"):
                    LOAD["package_origins"](dict(pin, **{k:v}), basename, length, audited, four_package_snapshot=True)
            for changed in ((pin, basename, length+1, audited), (pin, "../"+basename, length, audited)):
                with self.assertRaisesRegex(ValueError, "different verified tuple"):
                    LOAD["package_origins"](*changed, four_package_snapshot=True)
        fn = LOAD["package_origins"]
        for invalid in ("https://snapshot.ubuntu.com.example/ubuntu/20261017T060000Z",
                        "http://snapshot.ubuntu.com/ubuntu/20261017T060000Z",
                        "https://snapshot.ubuntu.com/ubuntu/20261017T060000Z?route=",
                        "https://snapshot.ubuntu.com/ubuntu/20261017T060001Z"):
            with patch.dict(fn.__globals__, FOUR_PACKAGE_SNAPSHOT=invalid):
                with self.assertRaisesRegex(ValueError, "unreviewed 06:00 official package route"):
                    fn(*self.arguments("libegl-mesa0"), four_package_snapshot=True)

    def test_route_http_200_same_length_cannot_replace_signed_bytes_or_enter_cache(self):
        pin, basename, length, audited = self.arguments("libegl-mesa0")
        wanted = LOAD["package_origins"](pin, basename, length, audited, four_package_snapshot=True)
        seen = []
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(output):
            root = Path(work)
            (root/"debs").mkdir()
            def simulated_curl(args, **kw):
                seen.append(args[-3])
                self.assertEqual(args[args.index("--max-filesize")+1], str(length))
                # Same requested name and exact byte length, wrong signed SHA.
                Path(args[-1]).write_bytes(b"x"*length)
                return subprocess.CompletedProcess(args, 0, "200", "")
            records = {basename:(pin,"debs",length,audited)}
            budget = LOAD["StageBudget"]()
            cache = LOAD["PackageCache"](root/"empty-input-cache", root, records, budget)
            try:
                with patch.object(LOAD["subprocess"], "run", simulated_curl):
                    with self.assertRaisesRegex(SystemExit, "incomplete exact acquisition"):
                        LOAD["acquire_packages"](root, records, budget=budget, cache=cache,
                                                 four_package_snapshot=True)
                self.assertFalse(cache.ready.exists())
                self.assertEqual(list(cache.writer.iterdir()), [])
                self.assertEqual(list((root/"debs").iterdir()), [])
            finally:
                cache.close()
        self.assertEqual(seen, wanted)
        self.assertEqual([json.loads(l)["status"] for l in output.getvalue().splitlines()
                          if '"status"' in l], ["wrong-digest-or-length"] * len(wanted))


class ThreeImmutableDirectWindows(unittest.TestCase):
    setUp = FourPackageSnapshot.setUp
    arguments = FourPackageSnapshot.arguments
    def test_limit_applies_to_only_three_immutable_signed_tuples_not_other_origins(self):
        names = {"libgl1-mesa-dri", "libelf1t64", "libexpat1"}
        selected = set()
        for name in self.pins:
            pin, filename, size, audited = self.arguments(name)
            routes = LOAD["package_origins"](pin, filename, size, audited, four_package_snapshot=True)
            window = LOAD["direct_package_window"]
            for route in routes:
                extra = window(pin, filename, route, size, size, pin["sha256"])
                if extra is not None:
                    selected.add(name)
                    self.assertEqual(extra, 115)
                    self.assertEqual(route, audited)
            self.assertIsNone(window(None, filename, audited, size, size, pin["sha256"]))
        self.assertEqual(selected, names)
        self.assertEqual(LOAD["transfer_seconds"](3264314), 115)  # libc6 remains adaptive, not overridden

    def test_immutable_publication_tuple_substitutions_do_not_extend_time(self):
        pin, filename, size, audited = self.arguments("libgl1-mesa-dri")
        window = LOAD["direct_package_window"]
        for url in (audited+"?foo=1", audited.replace("878938916","878938917"),
                    audited.replace("launchpadlibrarian.net","launchpadlibrarian.net.example"),
                    audited.replace("https:", "http:")):
            self.assertIsNone(window(pin, filename, url, size, size, pin["sha256"]))
        for k, v in {"pocket":"noble", "arch":"arm64", "version":"9", "sha256":"0"*64,
                     "path":"pool/../" + filename}.items():
            self.assertIsNone(window(dict(pin, **{k:v}), filename, audited, size, size, pin["sha256"]))
        self.assertIsNone(window(pin, filename, audited, size+1, size, pin["sha256"]))
        self.assertIsNone(window(pin, filename, audited, size, size+1, pin["sha256"]))
        self.assertIsNone(window(pin, filename, audited, size, size, "0"*64))
        self.assertIsNone(window(pin, "../"+filename, audited, size, size, pin["sha256"]))

    def test_real_fetch_precedence_fallback_and_shared_deadline_bound(self):
        pin, filename, size, audited = self.arguments("libelf1t64")
        wanted = LOAD["package_origins"](pin, filename, size, audited, four_package_snapshot=True)
        for total, pass_through in ((600, [30, 115, 30, 30, 30]), (65, [30, 45, 30, 30, 30])):
            calls, now = [], [0.]
            def simulated_curl(args, **kw):
                calls.append((args[-3], float(args[args.index("--max-time")+1]),
                              args[args.index("--connect-timeout")+1]))
                if len(calls) == 1:
                    now[0] += 20
                # A 200 of the right byte length and wrong bytes is still rejected.
                Path(args[-1]).write_bytes(b"z"*size)
                return subprocess.CompletedProcess(args, 0, "200", "")
            with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(io.StringIO()):
                root = Path(work)
                (root/"debs").mkdir()
                with patch.object(LOAD["subprocess"], "run", simulated_curl):
                    with self.assertRaisesRegex(SystemExit, "incomplete exact acquisition"):
                        LOAD["acquire_packages"](root, {filename:(pin,"debs",size,audited)},
                            budget=LOAD["StageBudget"](total, clock=lambda:now[0]), four_package_snapshot=True)
                self.assertEqual(list((root/"debs").iterdir()), [])
            self.assertEqual([x[0] for x in calls], wanted)
            self.assertEqual([x[1] for x in calls], pass_through)
            self.assertEqual([x[2] for x in calls], ["8.000"]*len(calls))


if __name__ == "__main__":
    unittest.main()
