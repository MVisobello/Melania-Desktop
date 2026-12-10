"""Exact retained selected-rate evidence/cage contracts, no virtual hardware mock pass."""
import copy
import json
import os
from pathlib import Path
import unittest
from unittest import mock

from test_qemu_native_dual_edid import guest,host


class ActiveSelectedEvidence(unittest.TestCase):
    def records(self):
        left=dict(connector=36,crtc=35,encoder=37,framebuffer=52,refresh_millihz=74994,rows={})
        right=dict(connector=43,crtc=42,encoder=44,framebuffer=54,refresh_millihz=74993,
            rows={"result":"eligible_exact_pair","offered":{key:[val] for key,val in guest.EXPECTED_FULL_RIGHT.items()}})
        changed=dict(device=57856,left=left,right=right)
        original=copy.deepcopy(changed)
        original["right"]["refresh_millihz"]=60004
        old=(1090<<32)|1
        reverse=old+1
        return [
            "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_74993="+json.dumps(changed),
            "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_60004="+json.dumps(original),
            f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=candidate right:43:42:54 left:36:35:52 cookie:{old}",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_POLICY_EXPIRED_MS=50007",
            f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=restored right:43:42:54 left:36:35:52 cookie:{reverse}",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_RETURNED_ORIGINALS=true",
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=3 generation=3 connector=43 crtc=42 fb=53",
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=3 generation=3",
            "MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true",
            f"MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE cookie={old} mode=1024x768 refresh_millihz=74993 right_proxy=7 right_surface=12",
            f"MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE cookie={reverse} mode=1024x768 refresh_millihz=60004 right_proxy=7 right_surface=12",
            "MELANIA_QEMU_ACTIVE_SELECTED_FRESH_RIGHT=surface:12 output:7",
            "MELANIA_QEMU_ACTIVE_SELECTED_CLIENT_EXIT_AFTER_CONSOLE=true",
            "MELANIA_QEMU_KERNEL_OFFERS_AFTER_WORKER={}",
        ]

    def test_exact_active_receipts(self):
        guest.validate_active_selected_serial(self.records())

    def test_refuses_early_reverse_stale_cookie_left_drift_wrong_peer_or_kms_head(self):
        for index,change in [
            (3,lambda line:line.replace("50007","49999")),
            (4,lambda line:line[:-1]+"1"),
            (1,lambda line:line.replace('"framebuffer": 52','"framebuffer": 61')),
            (10,lambda line:line.replace("right_proxy=7","right_proxy=8")),
            (6,lambda line:line.replace("connector=43","connector=36")),
        ]:
            with self.subTest(index=index),self.assertRaises(ValueError):
                rows=self.records()
                rows[index]=change(rows[index])
                guest.validate_active_selected_serial(rows)
        with self.assertRaises(ValueError):
            guest.validate_active_selected_serial(self.records()+
                ["MELANIA_QEMU_ACTIVE_SELECTED_TERMINAL_NO_RESET=true"])

    def test_candidate_sampler_requires_isolated_explicit_scope(self):
        with mock.patch.dict(os.environ,{guest.DUAL_OPT_IN:"YES_DISPOSABLE_QEMU"},clear=True),              mock.patch.object(guest,"guest_connector") as query:
            with self.assertRaisesRegex(ValueError,"explicit selected-retained"):
                guest.scan_dual(exact_active=True,active_rate=74993)
            query.assert_not_called()

    def test_terminal_observer_does_not_send_reset(self):
        runner=(Path(__file__).resolve().parents[1]/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
        self.assertIn('if [[ "$dual_refresh_tagged" == 1 || "$dual_refresh_active_selected" == 1 ]]; then',runner)
        with mock.patch.object(host,"set_right") as write,              mock.patch.object(host,"wait_serial",side_effect=ValueError("terminal code 74")):
            with self.assertRaisesRegex(ValueError,"terminal code 74"):
                host.request_then_restore("bus","right","serial",terminal_disposable=True)
            write.assert_called_once_with("bus","right",1024,768)
