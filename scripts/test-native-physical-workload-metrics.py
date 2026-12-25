#!/usr/bin/env python3
import importlib.util
import pathlib
import tempfile
import unittest

spec=importlib.util.spec_from_file_location('attach',pathlib.Path(__file__).with_name('native-physical-workload-metrics.py'))
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)

class WorkloadTest(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.path=pathlib.Path(self.temp.name)/'client.csv'
        self.report={'schema':1,'label':'labwc','phase':'load',
                     'sampling_start_monotonic_ns':2_000_000_000,
                     'sampling_end_monotonic_ns':5_000_000_000,
                     'summary':{'frame_pacing':None}}
        self.data='\n'.join(['scope='+m.SCOPE,'width=640','height=480','requested_fps=30',
                 'requested_seconds=5','start_ns=1000000000','end_ns=6000000000',
                 'submitted=5','completed=4','callback_monotonic_ns',
                 '1500000000','2500000000','3500000000','4500000000'])+'\n'
        self.path.write_text(self.data)
    def tearDown(self):
        self.temp.cleanup()
    def test_application_metric_separate(self):
        r=m.attach(self.report,[self.path])['summary']
        self.assertIsNone(r['frame_pacing'])
        self.assertEqual(r['application_callback_cadence']['callbacks_total'],3)
        self.assertEqual(r['application_callback_cadence']['worst_client_p95_ms'],1000)
    def test_reject_duplicate_and_uncovered(self):
        with self.assertRaises(ValueError):
            m.attach(self.report,[self.path,self.path])
        self.report['sampling_start_monotonic_ns']=500_000_000
        with self.assertRaises(ValueError): m.attach(self.report,[self.path])
    def test_reject_wrong_scope_and_nonmonotonic(self):
        for modified in (self.data.replace(m.SCOPE,'physical'),
                         self.data.replace('3500000000','2500000000')):
            self.path.write_text(modified)
            with self.assertRaises(ValueError): m.attach(self.report,[self.path])

if __name__=='__main__': unittest.main()
