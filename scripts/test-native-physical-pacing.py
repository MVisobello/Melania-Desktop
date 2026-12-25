#!/usr/bin/env python3
"""Test trace completeness and exact connector/window selection."""
import importlib.util
from pathlib import Path
import unittest

spec=importlib.util.spec_from_file_location("pacing",Path(__file__).with_name("native-physical-pacing.py"))
pacing=importlib.util.module_from_spec(spec)
spec.loader.exec_module(pacing)

BEGIN="MELANIA_NATIVE_PHYSICAL_KMS_TRACE_BEGIN pid=123 epoch=4\n"
A="MELANIA_NATIVE_PHYSICAL_KMS_TIMESTAMPS pid=123 epoch=4 connector=36 crtc=35 ns=900,1000,1300,1600,2000,2100\n"
B="MELANIA_NATIVE_PHYSICAL_KMS_TIMESTAMPS pid=123 epoch=4 connector=43 crtc=42 ns=1100,1400,1700\n"
END="MELANIA_NATIVE_PHYSICAL_KMS_TRACE_END pid=123 epoch=4 samples=9 lost=0\n"
LOG=[BEGIN,A,B,END]

def capture():
    return {"schema":1,"label":"melania-native","executable_basename":"melania-native",
            "pid":123,"sampling_start_monotonic_ns":1000,"sampling_end_monotonic_ns":2000,
            "summary":{"frame_pacing":None,"kept_original_metric":3}}

class TraceTest(unittest.TestCase):
    def test_window_and_connector(self):
        actual=pacing.attach(capture(),LOG,4,36,35)
        self.assertEqual(actual["summary"]["frame_pacing"]["presented_frames"],4)
        self.assertAlmostEqual(actual["summary"]["frame_pacing"]["p95_interval_ms"],0.0004)
        self.assertEqual(actual["summary"]["kept_original_metric"],3)
        self.assertEqual(actual["frame_pacing_evidence"]["source"],"verified_drm_page_flip_monotonic")

    def test_corrupt_or_lost(self):
        for log in [LOG[:-1], [BEGIN,A,B,END.replace("lost=0","lost=1")],
                    [BEGIN,A,B,END.replace("samples=9","samples=8")],
                    [BEGIN,A,A,B,END.replace("samples=9","samples=15")],
                    [A,BEGIN,B,END],[BEGIN,A,B,END,BEGIN]]:
            with self.assertRaises(ValueError):
                pacing.attach(capture(),log,4,36,35)

    def test_missing_and_no_overwrite(self):
        with self.assertRaises(ValueError):
            pacing.attach(capture(),LOG,5,36,35)
        with self.assertRaises(ValueError):
            pacing.attach(capture(),LOG,4,43,35)
        old=capture();old["summary"]["frame_pacing"]={"presented_frames":99}
        with self.assertRaises(ValueError):
            pacing.attach(old,LOG,4,36,35)
        idle=capture();idle["sampling_start_monotonic_ns"]=3000;idle["sampling_end_monotonic_ns"]=4000
        actual=pacing.attach(idle,LOG,4,36,35)
        self.assertIsNone(actual["summary"]["frame_pacing"])
        self.assertTrue(actual["frame_pacing_evidence"]["insufficient_presentations"])

if __name__=="__main__":
    unittest.main()
