"""The named tablet injector sends raw scanout coordinates, never desktop coordinates."""
import runpy
import subprocess
import unittest
from pathlib import Path

ROOT=Path(__file__).resolve().parents[1]
INJECTOR=runpy.run_path(str(ROOT/"scripts/inject-qemu-native-bound-absolute.py"))
AXES=INJECTOR["raw_tablet_axes"]


class BoundTabletProjection(unittest.TestCase):
    def test_right_270_degree_projection_uses_raw_1024x768(self):
        self.assertEqual(AXES(0,0),(0,32767))
        self.assertEqual(AXES(384,170.75),
                         (round(256*32767/1023),round(192*32767/767)))
        self.assertNotEqual(AXES(206,227.25),
                            (round((1280+206)*32767/1791),round(227.25*32767/682)))
        with self.assertRaises(ValueError):
            AXES(512,0)

    def test_click_is_held_and_released_between_the_two_last_motions(self):
        phases=INJECTOR["bound_tablet_sequence"]()
        self.assertEqual([[event["type"] for event in phase] for phase in phases],
                         [["abs", "abs"], ["abs", "abs"], ["btn"], ["btn"], ["abs", "abs"]])
        self.assertEqual(phases[2][0]["data"], {"button": "left", "down": True})
        self.assertEqual(phases[3][0]["data"], {"button": "left", "down": False})
        self.assertEqual(tuple(event["data"]["value"] for event in phases[4]), AXES(40,60))

    def test_ci_accepts_the_exact_bound_absolute_probe_ref(self):
        picker=ROOT/"scripts/select-native-qemu-probe.sh"
        command=["bash",str(picker),"probe/native/bound-absolute/012abcd"]
        selected=subprocess.run(command,capture_output=True,text=True,check=True)
        self.assertEqual(selected.stdout.strip(),"bound-absolute")
        command[-1]="probe/native/bound-absolute/123"
        self.assertEqual(subprocess.run(command,capture_output=True).returncode,78)

    def test_proof_requires_distinct_input_and_scanout_receipts(self):
        host=(ROOT/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
        guest=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
        self.assertIn("MELANIA_QEMU_BOUND_ABSOLUTE_QMP_PROJECTION_PASS=true",host)
        self.assertIn("MELANIA_NATIVE_BOUND_ABSOLUTE_DEVICE=Virtual-2",host)
        for edge in ("true", "false"):
            self.assertIn(f"code=272 pressed={edge} named=true eligible=true accepted=true",host)
        self.assertIn("MELANIA_QEMU_XDG_SHM_MULTIHEAD_RIGHT_PORTRAIT_270_VISIBLE_PASS=true",host)
        self.assertIn("MELANIA_ABSOLUTE_OUTPUT=Virtual-2",guest)
        self.assertIn("bound_absolute_console_not_restored",guest)


if __name__=="__main__":
    unittest.main()
