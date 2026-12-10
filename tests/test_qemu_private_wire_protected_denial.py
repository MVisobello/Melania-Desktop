"""Only exact ordering and fixed non-secret QMP event design; no VM or PAM."""
import time
import unittest
from unittest import mock

import test_qemu_private_wire_optical_echo as fixture

watch=fixture.watch
READY=fixture.READY+fixture.CHALLENGE+fixture.ACCEPTED+fixture.CONSUMED
ARMED=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_PROTECTED_KEYBOARD_ARMED="+fixture.ID+fixture.NONCE+b"\n"
DENIED=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_PROTECTED_PAM_WRONG_PASSWORD_HELD="+fixture.ID+fixture.NONCE+b"\n"


class ProtectedDenial(unittest.TestCase):
    def test_exact_arm_and_rejection_must_follow_current_optical_worker(self):
        scope=fixture.EVIDENCE
        nonce=fixture.NONCE
        self.assertEqual(watch.exact_denial_phase(READY,scope,nonce),0)
        self.assertEqual(watch.exact_denial_phase(READY+ARMED,scope,nonce),1)
        self.assertEqual(watch.exact_denial_phase(READY+ARMED+DENIED,scope,nonce),2)
        for bad in (READY+DENIED,ARMED+READY,READY+ARMED+ARMED,
                READY+ARMED+DENIED.replace(b"123",b"124")):
            with self.assertRaises(ValueError):
                watch.exact_denial_phase(bad,scope,nonce)

    def test_negative_character_only_short_batches_and_cancellation(self):
        qmp=mock.Mock()
        with mock.patch.object(watch.time,"sleep"):
            watch.send_protected_negative_canary(qmp,time.monotonic()+1)
        pairs=[]
        for call in qmp.command.call_args_list:
            command,payload=call.args
            self.assertEqual(command,"input-send-event")
            events=payload["events"]
            self.assertLessEqual(len(events),8)
            pairs.extend(events)
        self.assertEqual(len(pairs),98)
        for i,event in enumerate(pairs):
            self.assertEqual(event["data"],{"down":i%2==0,"key":{"type":"qcode","data":"z" if i<96 else "ret"}})
        qmp.reset_mock()
        with self.assertRaises(ValueError):
            watch.send_protected_negative_canary(qmp,time.monotonic())
        qmp.command.assert_not_called()
