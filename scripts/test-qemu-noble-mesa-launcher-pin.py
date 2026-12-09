"""Run pre-QEMU launcher entrypoint with deterministic stand-ins, never a VM."""
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
PLAN = ROOT/"docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json"
LAUNCHER = ROOT/"scripts/run-qemu-drm-fresh-black.sh"
BUNDLE = "93dfc20b421e207df641426444503fcd20e56019ae6cde5c600608fd45e276ca"


def cmdfile(folder, label, content):
    path = folder / label
    path.write_text("#!/bin/bash\nset -eu\n" + content + "\n")
    path.chmod(0o700)


class Launcher(unittest.TestCase):
    def test_exact_plan_file_hash_agrees_across_all_authority_boundaries(self):
        actual = hashlib.sha256(PLAN.read_bytes()).hexdigest()
        expected = [
            (LAUNCHER, r"(?m)^[ \t]*plan_sha=([a-f0-9]+)$"),
            (ROOT/"scripts/qemu-drm-fresh-black-guest.py", r'(?m)^MESA_PLAN_SHA = "([a-f0-9]+)"$'),
            (ROOT/"scripts/run-qemu-drm-fresh-black-host.py", r'(?m)^MESA_PLAN_SHA = "([a-f0-9]+)"$'),
            (ROOT/"scripts/fetch-qemu-noble-mesa-inputs.py", r'(?m)^LOCK_HASH = "([a-f0-9]+)"$'),
        ]
        for path, pattern in expected:
            self.assertEqual(re.search(pattern, path.read_text()).group(1), actual, path.name)

    def launch_until_guestfish_stub(self, *, change_plan=False, change_bundle=False, malformed_pin=False):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            src, fake, inputs = folder/"src", folder/"bin", folder/"inputs"
            for directory in (src/"scripts", src/"docs", fake, inputs/"seat", inputs/"mesa"):
                directory.mkdir(parents=True)
            plan = src/"docs"/PLAN.name
            shutil.copyfile(PLAN, plan)
            if change_plan:
                plan.write_bytes(plan.read_bytes() + b"\n")
            target = src/"scripts"/LAUNCHER.name
            script = LAUNCHER.read_text()
            if malformed_pin:
                script = re.sub(r"(?m)^([ \t]*plan_sha=)[a-f0-9]+$",r"\g<1>bad",script)
            target.write_text(script)
            for placeholder in ["image", "helper", "seat/seatd.deb", "seat/libseat1.deb"]:
                (inputs/placeholder).touch()
            cmdfile(fake,"readelf",'printf "%s\\n" "Advanced Micro Devices X86-64"')
            cmdfile(fake,"dpkg-deb",'''case "$3" in
 Package) basename "$2" .deb;;
 Architecture) echo amd64;;
 Version) echo 0.8.0-1;;
 *) exit 99;;
esac''')
            cmdfile(fake,"sha256sum",'''last="${!#}"
case "$last" in
 */inputs/image) echo '04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94  image';;
 */inputs/helper) echo "$FIXTURE_HELPER_SHA  helper";;
 */inputs/seat/seatd.deb) echo '63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a  seatd.deb';;
 */inputs/seat/libseat1.deb) echo 'd6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f  libseat1.deb';;
 */mesa-additions.tar)
    if [[ "$(cat "$last")" == BUNDLE_FIXTURE ]]; then echo "$FIXTURE_BUNDLE_SHA  mesa-additions.tar";
    else exec /usr/bin/sha256sum "$@"; fi;;
 *) exec /usr/bin/sha256sum "$@";;
esac''')
            # This stand-in represents the already independently verified
            # checker outputs. It never evaluates GPU, package or image code.
            cmdfile(fake,"python3",'''[[ "$1" == */scripts/check-qemu-noble-mesa-payload.py ]]
last="${!#}"
printf '%s\\n' CHECKER_REACHED >> "$FIXTURE_TRACE"
printf '%s' "$FIXTURE_CONTENT" > "$last"
printf '%s\\n' CHECKER_FIXTURE_SUCCESS''')
            cmdfile(fake,"guestfish",'''printf '%s\\n' GUESTFISH_STUB_NOT_EXECUTED >> "$FIXTURE_TRACE"
exit 73''')
            for forbidden in ("qemu-img","qemu-system-x86_64","cloud-localds"):
                cmdfile(fake,forbidden,'''printf '%s\\n' FORBIDDEN_COMMAND >> "$FIXTURE_TRACE"; exit 99''')
            trace = folder/"trace"
            env = dict(os.environ, PATH=str(fake)+os.pathsep+os.environ["PATH"],
                       MELANIA_QEMU_FRESH_BLACK="YES_DISPOSABLE_QEMU",
                       MELANIA_QEMU_FRESH_BLACK_BOOT="PINNED_NOBLE_NO_FBDEV",
                       MELANIA_QEMU_FRESH_RENDERER="YES_DISPOSABLE_QEMU",
                       MELANIA_QEMU_MESA_SOURCE_ROOT=str(inputs/"mesa"),
                       FIXTURE_HELPER_SHA="1"*64, FIXTURE_BUNDLE_SHA=BUNDLE,
                       FIXTURE_CONTENT="WRONG_BUNDLE" if change_bundle else "BUNDLE_FIXTURE",
                       FIXTURE_TRACE=str(trace))
            report=folder/"report"
            command=["bash",str(target),str(inputs/"image"),str(inputs/"seat"),
                     str(inputs/"helper"),env["FIXTURE_HELPER_SHA"],str(report)]
            done=subprocess.run(command,cwd=folder,env=env,capture_output=True,text=True,timeout=10)
            marks=trace.read_text().splitlines() if trace.exists() else []
            receipts=(report/"mesa-payload.sha256").read_text() if (report/"mesa-payload.sha256").exists() else ""
            return done,marks,receipts

    def test_exact_launch_reaches_checker_and_payload_receipt_without_qemu(self):
        done,marks,receipts = self.launch_until_guestfish_stub()
        self.assertEqual(done.returncode,73,done.stderr)
        self.assertEqual(marks,["CHECKER_REACHED","GUESTFISH_STUB_NOT_EXECUTED"])
        self.assertIn(BUNDLE+"  mesa-additions.tar",receipts)

    def test_changed_plan_and_malformed_pin_fail_before_checker(self):
        for opts,reason in [({"change_plan":True},"SHA256 mismatch expected="),
                            ({"malformed_pin":True},"pin is not 64 lowercase SHA256")]:
            done,marks,receipts=self.launch_until_guestfish_stub(**opts)
            self.assertEqual(done.returncode,78,done.stderr)
            self.assertIn(reason,done.stderr)
            self.assertEqual(marks,[])
            self.assertFalse(receipts)

    def test_changed_bundle_fails_before_inspection_or_launch(self):
        done,marks,receipts=self.launch_until_guestfish_stub(change_bundle=True)
        self.assertEqual(done.returncode,78,done.stderr)
        self.assertIn("verified additive Mesa bundle SHA256 mismatch expected=",done.stderr)
        self.assertEqual(marks,["CHECKER_REACHED"])
        self.assertFalse(receipts)


if __name__ == "__main__":
    unittest.main()
