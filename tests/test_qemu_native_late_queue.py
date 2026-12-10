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


class LateStartupEvidence(unittest.TestCase):
    def records(self):
        def phase(name,elapsed):
            return f"MELANIA_NATIVE_QEMU_LATE_STARTUP_PHASE stage={name} elapsed_ms={elapsed}"
        return [phase("normal_spare_begin",1400),
                "MELANIA_NATIVE_QEMU_ROTATION_SPARE=Normal scale120=180 samples=4",
                phase("normal_spare_complete",2850),
                phase("dual_submit_begin",3400),phase("dual_submit_complete",4600),
                "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2",
                phase("dual_scanout_complete",4650),phase("r1_request",4700),
                "MELANIA_NATIVE_QEMU_R1_BRIDGE_ESCROW=live_dispatch_no_producer",
                phase("r1_readback_complete",4740),
                "MELANIA_NATIVE_QEMU_LATE_STARTUP_READY elapsed_ms=4730 budget_ms=8000",
                "MELANIA_NATIVE_WAYLAND_SOCKET_READY=wayland-disposable"]

    def test_exact_ready_phase_preserves_quiet_scope_and_8s(self):
        guest.validate_late_startup_serial(self.records())

    def test_rejects_missing_dual_ack_or_visible_rotation_or_wide_clock_or_terminal(self):
        for index,replacement in [
            (1,"MELANIA_NATIVE_QEMU_ROTATION_SPARE=Degrees90 scale120=180 samples=4"),
            (5,"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=1"),
            (10,"MELANIA_NATIVE_QEMU_LATE_STARTUP_READY elapsed_ms=4730 budget_ms=16000"),
        ]:
            with self.subTest(replacement=replacement),self.assertRaises(ValueError):
                rows=self.records()
                rows[index]=replacement
                guest.validate_late_startup_serial(rows)
        with self.assertRaises(ValueError):
            guest.validate_late_startup_serial(self.records()+[
                "MELANIA_NATIVE_QEMU_LATE_STARTUP_TERMINAL cause=Timeout granted=false elapsed_ms=8000 budget_ms=8000"])
