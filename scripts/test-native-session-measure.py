#!/usr/bin/env python3
import importlib.util
import pathlib
import tempfile
import unittest

script = pathlib.Path(__file__).with_name('native-session-measure.py')
spec = importlib.util.spec_from_file_location('measure', script)
measure = importlib.util.module_from_spec(spec)
spec.loader.exec_module(measure)


class Measurements(unittest.TestCase):
    def test_comm_can_contain_parenthesis(self):
        rest = ' '.join(['S'] + [str(n) for n in range(4, 25)])
        self.assertEqual(measure.stat_from_text('123 (a ) b) '+rest),
                         {'cpu_ticks':29, 'start_ticks':22, 'rss_kib':24*measure.PAGE_KIB})

    def test_fdinfo_identity_and_units(self):
        parsed = measure.parse_fdinfo('drm-driver: i915\ndrm-pdev: 0000:00:02.0\n'
                                      'drm-client-id: 12\ndrm-engine-render: 1000000000 ns\n'
                                      'drm-engine-capacity-render: 2\ndrm-engine-video: 17 us\n')
        self.assertEqual(parsed, (('i915','0000:00:02.0','12'), {'render':1000000000}))
        self.assertIsNone(measure.parse_fdinfo('drm-driver: i915\ndrm-engine-render: 3 ns'))

    def test_delta_and_missing_data(self):
        a = ('i915','0000:00:02.0','12','render')
        b = ('i915','0000:00:02.0','13','render')
        self.assertEqual(measure.summarize_engine_interval({a:0,b:0},{a:1000000000,b:500000000},1),
                         {'i915/0000:00:02.0/render':150.0})
        self.assertIsNone(measure.summarize_engine_interval(None,{},1))
        self.assertIsNone(measure.summarize_engine_interval({a:10},{a:9},1))
        self.assertIsNone(measure.summarize_engine_interval({a:0},{a:1,b:0},1))

    def test_presented_timestamp_window(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp)/'frames.txt'
            path.write_text('10000000\n20000000\n30000000\n')
            self.assertEqual(measure.frame_pacing(path,0,35000000)['p95_interval_ms'],10.0)
            with self.assertRaises(ValueError):
                measure.frame_pacing(path,20000000,35000000)
            path.write_text('10000000\n10000000\n')
            with self.assertRaises(ValueError):
                measure.frame_pacing(path,0,35000000)


if __name__ == '__main__':
    unittest.main()
