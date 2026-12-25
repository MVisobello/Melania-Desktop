#!/usr/bin/env python3
import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location('compare', pathlib.Path(__file__).with_name('native-session-compare.py'))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


def captures():
    result = []
    for label in module.LABELS:
        for phase in module.PHASES:
            for repetition in range(3):
                start = len(result) * 100_000_000_000
                median = 4 if label == 'labwc' else 3
                result.append({'schema': 1, 'label': label, 'phase': phase, 'pid': 123,
                               'executable_basename': label, 'kernel': '6.12', 'cpu_logical_count': 4,
                               'sampling_start_monotonic_ns': start, 'sampling_end_monotonic_ns': start + 60_000_000_000,
                               'expected_interval_s': 1, 'sample_count': 60,
                               'samples': [{'interval_s': 1} for _ in range(60)],
                               'summary': {'cpu_mean_percent_one_core': median,
                                           'rss_kib': {'median': 678}, 'pss_kib': {'median': 456},
                                           'gpu_unavailable_intervals': 0,
                                           'gpu_busy_equivalent_percent_one_engine': {'i915/device/render': {'median': median}},
                                           'frame_pacing': {'p95_interval_ms': 16, 'presented_frames': 3600}}})
    return result


class CompareTest(unittest.TestCase):
    def test_equal_protocol(self):
        r = module.compare(captures())
        self.assertEqual(r['runs_per_compositor_phase'], 3)
        self.assertEqual(r['results']['load']['metrics']['cpu_mean_percent_one_core']['relative_change_percent'], -25)
        self.assertEqual(r['results']['load']['gpu_busy_equivalent_percent_one_engine']['i915/device/render']['native_minus_labwc'], -1)
        self.assertTrue(r['hardware_and_workload_equivalence_requires_manual_confirmation'])

    def test_no_gpu_or_frame_not_zero(self):
        r = captures()
        r[0]['summary']['gpu_busy_equivalent_percent_one_engine'] = None
        r[0]['summary']['frame_pacing'] = None
        result = module.compare(r)['results']['idle']
        self.assertIsNone(result['gpu_busy_equivalent_percent_one_engine'])
        self.assertIsNone(result['metrics']['frame_p95_interval_ms']['native_minus_labwc'])

    def test_different_gpu_engine_refused_for_metric(self):
        r = captures()
        r[0]['summary']['gpu_busy_equivalent_percent_one_engine'] = {'different': {'median': 4}}
        self.assertIsNone(module.compare(r)['results']['idle']['gpu_busy_equivalent_percent_one_engine'])

    def test_pacing_scope_cannot_be_mixed(self):
        r=captures()
        for capture in r:
            capture['frame_pacing_evidence']={'source':'verified_drm_page_flip_monotonic','connector':36,'crtc':35}
        self.assertEqual(module.compare(r)['results']['idle']['metrics']['frame_p95_interval_ms']['native_minus_labwc'],0)
        r[0]['frame_pacing_evidence']['source']='application_callback_receipt_not_presentation'
        self.assertIsNone(module.compare(r)['results']['idle']['metrics']['frame_p95_interval_ms']['native_minus_labwc'])

    def test_common_workload_protocol(self):
        r=captures()
        for capture in r:
            if capture['phase']=='load':
                capture['summary']['application_callback_cadence']={
                    'scope':'application_callback_receipt_not_presentation','client_count':2,
                    'width':640,'height':480,'requested_fps':30,'requested_seconds':90,
                    'callbacks_total':3500,'worst_client_p95_ms':40,'worst_client_gap_ms':50}
        result=module.compare(r)['results']['load']
        self.assertTrue(result['comparable_application_callback_scope'])
        self.assertEqual(result['metrics']['application_callbacks_total']['native_minus_labwc'],0)
        r[3]['summary']['application_callback_cadence']['client_count']=1
        with self.assertRaises(ValueError):module.compare(r)

    def test_invalid_cohort(self):
        for field, value in [('kernel', 'other'), ('executable_basename', 'launcher'), ('sample_count', 59),
                             ('sampling_end_monotonic_ns', 40_000_000_000)]:
            r = captures()
            r[0][field] = value
            with self.assertRaises(ValueError):
                module.compare(r)
        r = captures()
        with self.assertRaises(ValueError):
            module.compare(r[:-1])
        with self.assertRaises(ValueError):
            module.compare(r + [r[0]])


if __name__ == '__main__':
    unittest.main()
