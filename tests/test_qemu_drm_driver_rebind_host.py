"""Pure fixture-host verifier checks; no VM or host PCI socket use."""
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
M = runpy.run_path(str(ROOT / "scripts/check-qemu-drm-driver-rebind.py"))
GUEST = runpy.run_path(str(ROOT / "scripts/qemu-drm-driver-rebind-guest.py"))
BDF = "/devices/pci0000:00/0000:00:05.0"
PREFIX = "MELANIA_QEMU_DRM_REBIND_"


def report():
    def event(seq, sub, act, path):
        return f"KERNEL seq={seq} subsystem={sub} action={act} path={path}"
    return [
        "PRIVATE_ARM_REQUIRED=true",
        "KERNEL_RELEASE=6.8.0-test",
        "PARENT phase=before dev=9 inode=81",
        f"GENERATION phase=before primary=card0 render=renderD128 primary_inode=4 render_inode=5 fd_dev=6 fd_inode=7 fd_rdev={os.makedev(226,128)}",
        event(111, "drm", "remove", BDF + "/drm/card0"),
        event(113, "drm", "remove", BDF + "/drm/renderD128"),
        event(114, "pci", "unbind", BDF),
        "PARENT phase=gap dev=9 inode=81",
        "OLD_RENDER_ENODEV=gap",
        event(118, "drm", "add", BDF + "/drm/card1"),
        event(119, "drm", "add", BDF + "/drm/renderD129"),
        event(120, "pci", "bind", BDF),
        "PARENT phase=after dev=9 inode=81",
        f"GENERATION phase=after primary=card1 render=renderD129 primary_inode=14 render_inode=15 fd_dev=6 fd_inode=17 fd_rdev={os.makedev(226,129)}",
        "OLD_RENDER_ENODEV=after",
        "NEW_RENDER_VERSION_QUERY=ok",
        "SAME_PARENT_NEW_DRM_RENDER_QUERY_ONLY=true",
        "GUEST_EXIT=0",
    ]


class HostWitness(unittest.TestCase):
    def test_exact_pci_checks_guest_target_without_fallback(self):
        target = {"slot": 5, "function": 0, "qdev_id": "melania-rebind-gpu",
                  "class_info": {"class": 768}, "id": {"vendor": 0x1af4, "device": 0x1050, "subsystem": 1}}
        M["require_pci"]([{"bus": 0, "devices": [target]}])
        for bad in (dict(target, slot=4), dict(target, qdev_id="other"), dict(target, function=1),
                    dict(target, id={"vendor": 0x1af4, "device": 0x1041})):
            with self.assertRaises(ValueError):
                M["require_pci"]([{"bus": 0, "devices": [bad]}])
        with self.assertRaises(ValueError):
            M["require_pci"]([{"bus": 0, "devices": [target, dict(target, slot=7)]}])

    def test_one_token_only_exact_byte_not_blank_or_extra(self):
        for sent in (b"R", b"N", b"RR", b"R\n", b""):
            read, write = os.pipe()
            try:
                os.write(write, sent)
                os.close(write)
                if sent == b"R":
                    GUEST["read_private_token"](read)
                else:
                    with self.assertRaisesRegex(ValueError, "private host authorization"):
                        GUEST["read_private_token"](read)
            finally:
                os.close(read)

    def test_real_archived_parser_rejects_stale_or_reordered_evidence(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            data = folder / "serial.log"
            host = folder / "host.log"
            qmp = "MELANIA_HOST_DRM_REBIND_QMP_EXACT_PCI=0000:00:05.0 1af4:1050\n"
            token = M["TOKEN"] + "\n"
            host.write_text(qmp + token)

            def format_rows(rows):
                return ("\n".join(PREFIX + row for row in rows) + "\n").encode()

            good = report()
            data.write_bytes(b"boot\xe2[ console\r\n" + format_rows(good))
            self.assertRegex(M["verify"](folder), r"^[0-9a-f]{64}$")
            for bad in (
                good[:7] + good[8:], good[:14] + good[15:], good + [good[14]],
                good[:2] + [good[4]] + good[2:4] + good[5:],
                [line.replace("phase=gap dev=9 inode=81", "phase=gap dev=9 inode=99") for line in good],
                [line.replace("primary_inode=14", "primary_inode=4") for line in good],
                [line.replace("action=unbind", "action=remove") for line in good],
                [line.replace("seq=119", "seq=113") for line in good],
                [line.replace("action=add path=" + BDF + "/drm/card1", "action=add path=" + BDF + "/drm/card7") for line in good],
            ):
                with self.subTest(bad=bad):
                    data.write_bytes(format_rows(bad))
                    with self.assertRaises(ValueError):
                        M["verify"](folder)
            for raw in (format_rows(good)[:-1], format_rows(good).replace(b"GUEST_EXIT=0", b"GUEST_EXIT=0\xe2")):
                data.write_bytes(raw)
                with self.assertRaises(ValueError):
                    M["verify"](folder)
            data.write_bytes(format_rows(good))
            host.write_text(token + qmp)
            with self.assertRaisesRegex(ValueError, "before QMP"):
                M["verify"](folder)

    def test_live_reader_never_arms_on_a_partial_receipt(self):
        with tempfile.TemporaryDirectory() as work:
            log = Path(work) / "serial"
            log.write_text(M["ARM"])
            self.assertEqual(list(M["lines"](log, live=True)), [])
            with self.assertRaisesRegex(ValueError, "unterminated"):
                list(M["lines"](log))

    def test_unflagged_host_runner_fails_before_any_workspace_setup(self):
        runner = ROOT / "scripts/run-qemu-drm-driver-rebind.sh"
        result = subprocess.run(["bash", str(runner)], env={"PATH": os.environ["PATH"]},
                                capture_output=True, check=False)
        self.assertEqual(result.returncode, 78)
        self.assertIn(b"explicit disposable opt-in", result.stderr)
