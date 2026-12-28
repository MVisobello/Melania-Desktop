"""Guard the local-only real media inspector integration."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
CORE=(ROOT/'melania-files-core/src/media_preview.rs').read_text()
UI=(ROOT/'melania-files/src/media_inspector.rs').read_text()
MAIN=(ROOT/'melania-files/src/main.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-files-media-wayland.sh').read_text()
CI=(ROOT/'.github/workflows/full-desktop-e2e.yml').read_text()

class MediaInspectorTests(unittest.TestCase):
    def test_local_bounded_snapshot_and_no_decoder_original_path(self):
        for token in ("MAX_MEDIA_BYTES:u64=64*1024*1024","MAX_PHOTO_BYTES:usize=1024*1024",
                      "O_NOFOLLOW","O_NONBLOCK","STATX_MNT_ID","F_SEAL_WRITE",
                      "F_SEAL_GROW","F_SEAL_SHRINK","supported_signature","check_references","check_media_structure"):
            self.assertIn(token,CORE)
        self.assertIn('gtk::MediaFile::for_filename(format!("/proc/self/fd/{}"',UI)
        self.assertNotIn("MediaFile::for_input_stream",UI)
        self.assertIn("std::thread::spawn",UI)
        self.assertNotIn("Command::",UI)

    def test_explicit_and_cancel(self):
        select=UI[UI.index("pub fn select"):UI.index("impl Inner")]
        self.assertNotIn("media.play()",select)
        self.assertIn("inner.press()",UI)
        self.assertIn("self.media.clear()",UI)
        self.assertIn("cancel.store(true,Ordering::Release)",UI)
        self.assertIn("media_preview.retain(media_selection.as_deref())",MAIN)
        self.assertIn("browser.media_preview.clear()",MAIN)
        self.assertIn("inspector_scroll.connect_unmap",MAIN)
        self.assertIn("state.media_preview.select(&selected_path)",MAIN)

    def test_actual_test_activated_and_pixels_validated(self):
        for marker in ("MELANIA_MEDIA_ADVANCING","MELANIA_MEDIA_PAUSED",
                       "MELANIA_MEDIA_SEEK_REQUEST","MELANIA_MEDIA_VOLUME",
                       "MELANIA_PHOTO_METADATA","MELANIA_MEDIA_STOPPED",
                       "MELANIA_MEDIA_FRAME","MELANIA_FILES_MEDIA_REAL=PASS",
                       "gst-launch-1.0","module-null-sink","pactl list short sink-inputs","click_control","min(r,g,b)>30","media-result.txt"):
            self.assertIn(marker,SMOKE)
        self.assertIn("bash scripts/smoke-files-media-wayland.sh",CI)
        self.assertIn("libgtk-4-media-gstreamer",CI)

if __name__=="__main__":
    unittest.main()
