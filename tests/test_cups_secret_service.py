"""Verify CUPS operations and Secret Service integration boundaries."""
import unittest
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
PRINT=(ROOT/"melania-services/src/printing.rs").read_text()
VAULT=(ROOT/"melania-services/src/secret_service.rs").read_text()
UI=(ROOT/"melania-settings/src/printing_controls.rs").read_text()
PAGES=(ROOT/"melania-settings/src/gnome_pages.rs").read_text()

class IntegrationTests(unittest.TestCase):
    def test_print_actions_are_explicit_and_personal(self):
        for marker in ('owner!=user','my_jobs()?.iter().any(|j|j==job)',
                       'command("lpoptions",&["-d",name])','libc::geteuid()==0'):
            self.assertIn(marker,PRINT)
        self.assertIn('if !ack.is_active()',UI)
        self.assertNotIn('lpadmin',PRINT)
        self.assertNotIn('cancel-all',PRINT)
        self.assertIn('printing_controls::append(&devices)',PAGES)
    def test_vault_delegates_to_standard_provider(self):
        for marker in ('NameHasOwner','StartServiceByName','sleep_session_allowed','org.freedesktop.secrets'):
            self.assertIn(marker,VAULT)
        for marker in ('GetSecret','GetSecrets','CreateItem','secret-tool'):
            self.assertNotIn(marker,VAULT)
        self.assertIn('keyring_controls::append(&privacy)',PAGES)
if __name__=="__main__":
    unittest.main()
