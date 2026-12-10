"""Exact retained original role/front and console ordering contracts."""
import json
import unittest

from test_qemu_native_dual_edid import guest


class LateQueueEvidence(unittest.TestCase):
    def records(self):
        boot=dict(device=10,left=dict(connector=36,crtc=35,framebuffer=51,refresh_millihz=74994),
                  right=dict(connector=43,crtc=42,framebuffer=53,refresh_millihz=60004))
        live=json.loads(json.dumps(boot))
        live["left"]["framebuffer"]=57
        live["right"]["framebuffer"]=58
        return [
            "MELANIA_QEMU_NATIVE_DUAL_REFRESH_CAPABILITY="+json.dumps(boot),
            "MELANIA_QEMU_LATE_QUEUE_ACTIVE="+json.dumps(live),
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=2 generation=2",
            "MELANIA_NATIVE_QEMU_LATE_QUEUE_NO_WRITE_RETURN=front_ids:[58, 57]",
            "MELANIA_NATIVE_QEMU_LATE_QUEUE_BRIDGE_READ_ONLY_RETURNED=true",
            "MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true",
            "MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true",
            "MELANIA_QEMU_LATE_QUEUE_CLIENT_HELD=7:13",
            "MELANIA_QEMU_LATE_QUEUE_CLIENT_RETURNED=7:13",
            "MELANIA_QEMU_LATE_QUEUE_CLIENT_EXIT_AFTER_CONSOLE=true",
            "MELANIA_QEMU_KERNEL_OFFERS_AFTER_WORKER={}",
        ]

    def test_requires_clean_real_shutdown_before_acknowledged_socket_close(self):
        for forbidden in ("MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED=3 generation=3",
                          "MELANIA_NATIVE_WINDOW_REMOVED=1",
                          "MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=true"):
            with self.subTest(forbidden=forbidden),self.assertRaises(ValueError):
                guest.validate_late_queue_serial(self.records()+[forbidden])
        for missing in (5,6,9):
            with self.subTest(missing=missing),self.assertRaises(ValueError):
                rec=self.records()
                del rec[missing]
                guest.validate_late_queue_serial(rec)

    def test_exact_live_fronts_and_roles(self):
        guest.validate_late_queue_serial(self.records())

    def test_rejects_stale_fronts_replacement_role_tagged_write_and_early_reply(self):
        for index,replacement in [
            (3,"MELANIA_NATIVE_QEMU_LATE_QUEUE_NO_WRITE_RETURN=front_ids:[51, 53]"),
            (3,"MELANIA_NATIVE_QEMU_LATE_QUEUE_NO_WRITE_RETURN=front_ids:[57, 57]"),
            (8,"MELANIA_QEMU_LATE_QUEUE_CLIENT_RETURNED=7:16"),
            (4,"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=candidate"),
        ]:
            with self.subTest(replacement=replacement),self.assertRaises(ValueError):
                records=self.records()
                records[index]=replacement
                guest.validate_late_queue_serial(records)
        records=self.records()
        records[2],records[3]=records[3],records[2]
        with self.assertRaises(ValueError):
            guest.validate_late_queue_serial(records)
        records=self.records()
        records.insert(4,records[3])
        with self.assertRaises(ValueError):
            guest.validate_late_queue_serial(records)
