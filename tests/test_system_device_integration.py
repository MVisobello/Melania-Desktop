"""Guard device controls and the preview/session safety boundary."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
SERVICES=(ROOT/"melania-services/src/lib.rs").read_text()
UI=(ROOT/"melania-settings/src/system_devices.rs").read_text()
DESKTOP=(ROOT/"melania-desktop-surface/src/main.rs").read_text()
CONFIG=(ROOT/"melania-config/src/lib.rs").read_text()

class SystemDeviceIntegration(unittest.TestCase):
    def test_audio_uses_real_devices_and_revalidates_streams(self):
        for name in ("audio_sources", "select_audio_source", "audio_streams",
                     "set_stream_volume", "set_stream_mute"):
            self.assertIn("services::"+name,UI)
        self.assertIn("same_audio_stream",SERVICES)
        self.assertIn("set-sink-input-volume",SERVICES)
        self.assertIn("set-sink-input-mute",SERVICES)
        self.assertIn("run_bounded",UI)
    def test_power_checks_logind_and_locks_before_request(self):
        self.assertIn("CanSuspend",SERVICES)
        self.assertIn("CanHibernate",SERVICES)
        sleep=SERVICES.split("pub fn request_sleep(",1)[1].split("pub fn parse_audio_sinks",1)[0]
        self.assertIn("sleep_session_allowed",sleep)
        self.assertLess(sleep.index("MELANIA_SESSION_LOCK_ACQUIRED=true"),sleep.index('command_with_timeout("systemctl"'))
        self.assertIn("if !confirm.is_active()",UI)
    def test_manual_removal_and_automount_are_safe(self):
        self.assertIn("gio::MountUnmountFlags::NONE",UI)
        self.assertNotIn("gio::MountUnmountFlags::FORCE",UI)
        self.assertIn("dialog.connect_response",UI)
        self.assertIn("automount_removable:false",CONFIG)
        self.assertIn("connect_volume_added",DESKTOP)
        self.assertIn("volume.should_automount()",DESKTOP)
        self.assertIn('std::env::var("MELANIA_NESTED_SESSION")',DESKTOP)
        self.assertIn("None::<&gio::MountOperation>",DESKTOP)

if __name__=="__main__":
    unittest.main()
