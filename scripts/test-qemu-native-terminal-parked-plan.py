"""Injected recipe contract tests. No proc, device, PAM, or root actions."""
from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
from types import SimpleNamespace
import sys
import unittest

here=Path(__file__).parent
spec=spec_from_file_location("parked_plan",here/"qemu-native-terminal-parked-plan.py")
plan=module_from_spec(spec)
sys.modules[spec.name]=plan
spec.loader.exec_module(plan)


class ReadOnlyPreflight(unittest.TestCase):
    def setUp(self):
        pin=SimpleNamespace(session="s19",pid=27,lease=3,topology=7)
        self.options=dict(profile=plan.PROFILE_BYTES,root_readonly=True,
           confirmed_pin=pin,current_pin=lambda:pin,challenge=17,
           start_exists=lambda:False,return_exists=lambda:False,
           now=lambda:2,deadline=9)

    def test_distinct_exact_profile_only_and_no_return_capability(self):
        start=plan.preflight(**self.options)
        self.assertEqual(start.encode(),b"start-v1 s19 27 0000000000000011\n")
        self.assertNotEqual(plan.START_FILE,plan.RETURN_FILE)
        self.assertNotEqual(plan.START_FILE,"greetd-terminal-stop")
        self.assertEqual(plan.reject_return(alternate_kernel_proof=None),
                         "DENIED_NO_OWNED_ALTERNATE_KERNEL_COMPLETION")
        for proof in [True, 17, start, b"return", object()]:
            with self.subTest(proof=proof),self.assertRaises(ValueError):
                plan.reject_return(alternate_kernel_proof=proof)

    def test_stale_foreign_nonexclusive_and_expired_starts_refused(self):
        for change in [
            dict(profile=b"greetd-terminal-boot-only\n"), dict(root_readonly=False),
            dict(start_exists=lambda:True),dict(return_exists=lambda:True),
            dict(now=lambda:9),dict(challenge=0),dict(challenge=True),
            dict(current_pin=lambda:None),
            dict(current_pin=lambda:SimpleNamespace(session="s19",pid=27,lease=4,topology=7)),
        ]:
            with self.subTest(change=change),self.assertRaises(ValueError):
                plan.preflight(**(self.options|change))

    def test_identity_or_duplicate_change_during_preflight_refused(self):
        old=self.options["confirmed_pin"]
        pins=iter([old,None])
        with self.assertRaises(ValueError):
            plan.preflight(**(self.options|dict(current_pin=lambda:next(pins))))
        late=iter([False,True])
        with self.assertRaises(ValueError):
            plan.preflight(**(self.options|dict(return_exists=lambda:next(late))))

    def test_live_protocol_parser_refuses_wrong_pid_and_return_publication(self):
        import os
        from tempfile import TemporaryDirectory
        spec=spec_from_file_location("parked_supervisor",here/"qemu-native-terminal-root-supervisor.py")
        supervisor=module_from_spec(spec)
        spec.loader.exec_module(supervisor)
        start=plan.preflight(**self.options)
        with TemporaryDirectory() as path:
            base=Path(path)
            source=base/"render.log"
            source.write_text("MELANIA_NATIVE_QEMU_GREETD_PARKED_READBACK_AND_RETURN_DENIED=s19 pid=27 start=0000000000000011\n")
            source.chmod(0o600)
            self.assertTrue(supervisor.read_parked_marker(source,os.getuid(),start))
            with self.assertRaises(ValueError):
                supervisor.read_parked_marker(source,os.getuid(),plan.StartWitness("s19",28,17))
            with self.assertRaises(ValueError):
                supervisor.publish_parked_phase(base,plan.RETURN_FILE,b"not permitted")
            supervisor.publish_parked_phase(base,plan.START_FILE,start.encode())
            self.assertEqual((base/plan.START_FILE).read_bytes(),start.encode())
            with self.assertRaises(FileExistsError):
                supervisor.publish_parked_phase(base,plan.START_FILE,start.encode())
            (base/plan.RETURN_FILE).touch()
            with self.assertRaises(ValueError):
                supervisor.publish_parked_phase(base,"greetd-terminal-parked-stop",b"not permitted")


if __name__=="__main__":
    unittest.main()
