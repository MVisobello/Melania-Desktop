"""Exact selector/host proof grammar and supervisor gates; no device/VM."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from test_qemu_native_terminal_root_collection import PIN, fake_proc, HEADER, line
from test_qemu_native_terminal_root_supervisor import adapter, w, UID

ROOT=Path(__file__).resolve().parents[1]
SCRIPT=ROOT/"scripts/run-qemu-native-diagnostic-package.sh"


class TerminalHarness(unittest.TestCase):
    def test_requires_existing_both_disposable_switches(self):
        for vm,login,wanted in [
            ("","YES_DISPOSABLE_QEMU","Disposable QEMU opt-in required"),
            ("YES_DISPOSABLE_QEMU","no","Nondefault login workload"),
            ("YES_DISPOSABLE_QEMU","YES_DISPOSABLE_QEMU","Usage:"),
        ]:
            env=dict(os.environ,MELANIA_QEMU_NATIVE_VM=vm,MELANIA_QEMU_INSTALLED_NATIVE_LOGIN=login,
                MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD="greetd-dual-terminal-boot")
            for key in ("MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS","MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT"):
                env.pop(key,None)
            trace=subprocess.run(["bash",str(SCRIPT)],env=env,capture_output=True,text=True,timeout=5)
            self.assertEqual(trace.returncode,78)
            self.assertIn(wanted,trace.stderr)

    def test_host_render_stream_independent_of_root_order_both_mandatory(self):
        source=SCRIPT.read_text()
        anchor=source.index("      /^MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2$/")
        end=source.index("    ' \"$normalized\" || die 'Wrong terminal root process/retirement proof order'",anchor)
        gate=source[anchor:end]
        roots=[
            "MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_PINNED=s11 seat0 vt1",
            "MELANIA_QEMU_DM_TERMINAL_ROOT_STARTUP_NO_LISTENER=s11 pid=8473",
            "MELANIA_QEMU_DM_TERMINAL_ROOT_STOP_ISSUED=s11 pid=8473",
            "MELANIA_QEMU_DM_TERMINAL_ROOT_PROCESS_REAPED=s11 pid=8473",
            "MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_GONE=s11",
            "MELANIA_QEMU_DM_TERMINAL_ROOT_OUTER_CONSOLE_ONE=s11",
            "MELANIA_QEMU_DM_GREETD_TERMINAL_THEN_LABWC_PASS=true",
        ]
        render=[
            "MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2",
            "MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true",
            "MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ORIGINAL_CONSOLE_RELEASED=true",
        ]
        for log,wanted in [(roots+render,0),(render+roots,0),(roots[:5]+roots[6:]+render,1),
            (roots[:2]+[roots[2].replace("8473","8474")]+roots[3:]+render,1),
            (roots[:5]+[roots[5].replace("s11","s13")]+roots[6:]+render,1),
            ([roots[0].replace("s11","s13")]+roots[1:]+render,1),
            (roots[:3]+[roots[4],roots[3]]+roots[5:]+render,1),
            (roots+render[::-1],1),(roots+render[:-1],1),(roots+render+render,1),
        ]:
            out=subprocess.run(["awk",gate],input="\n".join(log)+"\n",
                capture_output=True,text=True,timeout=5)
            self.assertEqual(out.returncode,wanted,out.stderr)

    def test_post_reap_namespace_requires_absence_of_old_pid_and_kernel_names(self):
        with tempfile.TemporaryDirectory() as loc:
            view=fake_proc(loc)
            view.put("/proc/self/ns/net",link=PIN.namespace)
            view.put("/proc/self/net/unix",HEADER)
            adapter.audit_reaped_no_native_paths(helper=w,pin=PIN,read=view,process_exists=lambda:False)
            with self.assertRaisesRegex(ValueError,"not retired"):
                adapter.audit_reaped_no_native_paths(helper=w,pin=PIN,read=view,process_exists=lambda:True)
            view.put("/proc/self/net/unix",HEADER+line(137,flags=0x10000,state=1,
                name=f"/run/user/{UID}/melania-native-seat-2"))
            with self.assertRaisesRegex(ValueError,"pathname remains"):
                adapter.audit_reaped_no_native_paths(helper=w,pin=PIN,read=view,process_exists=lambda:False)
