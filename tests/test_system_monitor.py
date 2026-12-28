"""Resource monitor wiring and safety contract; GTK smoke supplies real evidence."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/"melania-settings/src/main.rs").read_text()
CORE=(ROOT/"melania-settings/src/system_metrics.rs").read_text()
UI=(ROOT/"melania-settings/src/system_monitor.rs").read_text()
AUDIT=(ROOT/"scripts/audit-settings-nav-gtk.sh").read_text()

class SystemMonitor(unittest.TestCase):
    def test_real_lazy_page_and_direct_navigation(self):
        self.assertIn('("Monitor di sistema", "monitor", "applications-system")',MAIN)
        self.assertIn('lazy_pages::register(&stack,"monitor","Monitor di sistema");',MAIN)
        self.assertIn('Some(system_monitor::page())',MAIN)
        self.assertIn('Monitor di sistema',UI)
    def test_bounded_read_only_kernel_metrics(self):
        for endpoint in ("/proc/stat","/proc/meminfo","/proc/diskstats","/proc/net/dev","/sys/class/drm","/sys/class/power_supply"):
            self.assertIn(endpoint,CORE)
        self.assertIn("MAX_PROCESSES: usize = 4096",CORE)
        self.assertIn("MAX_SAMPLE",CORE)
        self.assertIn("checked_sub",CORE)
        self.assertIn("cpu_available",CORE)
        self.assertNotIn("Command::",CORE+UI)
        self.assertNotIn("cmdline",CORE)
        self.assertNotIn("environ",CORE)
        self.assertNotIn("fs::write",CORE+UI)
    def test_worker_stops_with_page_and_pause(self):
        self.assertIn("mpsc::sync_channel(1)",UI)
        self.assertIn("connect_map",UI)
        self.assertIn("connect_unmap",UI)
        self.assertIn("self.stop.store(true",UI)
        self.assertIn("generation.get().wrapping_add(1)",UI)
        self.assertIn("worker_for_pause.borrow_mut().take()",UI)
    def test_real_process_sample_and_screenshot_not_a_stub(self):
        self.assertIn("MELANIA_MONITOR_TEST_PID",AUDIT)
        self.assertIn("MELANIA_MONITOR_SAMPLE_OK",AUDIT)
        self.assertIn("MELANIA_MONITOR_STOPPED",AUDIT)
        self.assertIn('shown.contains(&pid)',UI)
        self.assertIn("p.rss.is_some_and(|v|v>0)",UI)
        self.assertIn("p.cpu.is_some_and(|v|v>0.0)",UI)
        self.assertIn("scrot",AUDIT)
