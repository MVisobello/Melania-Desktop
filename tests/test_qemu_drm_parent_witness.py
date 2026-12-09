"""Offline-only test of the read-only collector, using ordinary folders."""
import runpy
import tempfile
import unittest
from pathlib import Path


M = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/qemu-drm-parent-witness.py"))
ParentWitness, Refused = M["ParentWitness"], M["Refused"]


class ParentCustody(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.path = root / "devices/pci0000:00/0000:00:05.0"
        self.alias = root / "0000:00:05.0"
        self.alias.symlink_to(self.path, target_is_directory=True)
        self.make_parent()
        (root / "bus/pci/drivers/virtio-pci").mkdir(parents=True)
        self.driver = self.path / "driver"
        self.driver.symlink_to("../../../bus/pci/drivers/virtio-pci")

    def make_parent(self):
        self.path.mkdir(parents=True)
        (self.path / "vendor").write_text("0x1af4\n")
        (self.path / "device").write_text("0x1050\n")

    def witness(self):
        return ParentWitness(self.path, self.alias)

    def test_same_open_parent_after_gap(self):
        with self.witness() as reader:
            reader.verify("before")
            self.driver.unlink()
            reader.verify("gap")
            self.driver.symlink_to("../../../bus/pci/drivers/virtio-pci")
            reader.verify("after")
            with self.assertRaises(Refused):
                reader.verify("after")

    def test_identical_replacement_at_same_bdf_is_not_parent_continuity(self):
        with self.witness() as reader:
            reader.verify("before")
            self.path.rename(self.path.with_name("old"))
            self.make_parent()
            with self.assertRaisesRegex(Refused, "replaced"):
                reader.verify("gap")

    def test_missing_gap_or_still_bound_is_terminal(self):
        with self.witness() as reader:
            reader.verify("before")
            with self.assertRaisesRegex(Refused, "phase"):
                reader.verify("after")
        with self.witness() as reader:
            reader.verify("before")
            with self.assertRaisesRegex(Refused, "still bound"):
                reader.verify("gap")
            self.driver.unlink()
            with self.assertRaisesRegex(Refused, "phase"):
                reader.verify("gap")

    def test_disappearing_alias_and_wrong_driver_are_rejected(self):
        with self.witness() as reader:
            reader.verify("before")
            self.alias.unlink()
            with self.assertRaises(Refused):
                reader.verify("gap")
        self.alias.symlink_to(self.path, target_is_directory=True)
        self.driver.unlink()
        self.driver.symlink_to("../../../bus/pci/drivers/not-virtio-pci")
        with self.witness() as reader:
            with self.assertRaisesRegex(Refused, "unexpected bound driver"):
                reader.verify("before")
