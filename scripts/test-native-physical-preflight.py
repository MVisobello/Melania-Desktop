import importlib.util
import pathlib
import tempfile
import unittest

FILE = pathlib.Path(__file__).with_name("native-physical-preflight.py")
spec = importlib.util.spec_from_file_location("preflight", FILE)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

class InventoryTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp.name)
        self.drm = self.root / "drm"
        self.drm.mkdir()
        self.dev = self.root / "dri"
        self.dev.mkdir()

    def tearDown(self):
        self.temp.cleanup()

    def test_connector_filters_and_deduplicates(self):
        output = self.drm / "card0-eDP-1"
        output.mkdir()
        (output / "status").write_text("connected\n")
        (output / "enabled").write_text("enabled\n")
        (output / "modes").write_text("1920x1200\n1920x1200\n800x600\ninvalid mode\n")
        (self.drm / "renderD128").mkdir()
        (self.drm / "card0").mkdir()
        (self.drm / "invalid-card").mkdir()
        result = mod.connector_inventory(self.drm)
        self.assertEqual(len(result), 1)
        self.assertEqual(result[0]["advertised_resolutions"], ["1920x1200", "800x600"])
        self.assertTrue(result[0]["status_stable_during_read"])

    def test_missing_status_is_not_stable(self):
        output = self.drm / "card1-DP-1"
        output.mkdir()
        (output / "status").write_text("not-a-status\n")
        result = mod.connector_inventory(self.drm)[0]
        self.assertIsNone(result["status"])
        self.assertIsNone(result["advertised_resolutions"])
        self.assertFalse(result["status_stable_during_read"])

    def test_only_primary_cards_and_driver_basename(self):
        device = self.drm / "card2" / "device"
        device.mkdir(parents=True)
        driver = self.root / "i915"
        driver.mkdir()
        (device / "driver").symlink_to(driver)
        (device / "vendor").write_text("0x8086\n")
        (device / "device").write_text("0x46d1\n")
        (self.drm / "card2-DP-3").mkdir()
        (self.drm / "renderD129").mkdir()
        cards = mod.gpu_inventory(self.drm, self.dev)
        self.assertEqual(len(cards), 1)
        self.assertEqual(cards[0]["driver"], "i915")
        self.assertEqual(cards[0]["pci_vendor"], "0x8086")
        self.assertFalse(cards[0]["node_writable_by_user"])

    def test_missing_directories(self):
        self.assertEqual(mod.gpu_inventory(self.root / "missing", self.dev), [])
        self.assertEqual(mod.connector_inventory(self.root / "missing"), [])

    def test_unrelated_pid_is_not_compositor(self):
        import os
        self.assertIsNone(mod.process_identity(os.getpid()))
        self.assertIsNone(mod.process_identity(None))

if __name__ == "__main__":
    unittest.main()
