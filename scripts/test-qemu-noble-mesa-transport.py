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
                              len(payload), digest, len(payload), quick=True)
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
                    LOAD["fetch"](target, ["https://snapshot.ubuntu.com/first"], 32, "0"*64, quick=True)
            self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main()
