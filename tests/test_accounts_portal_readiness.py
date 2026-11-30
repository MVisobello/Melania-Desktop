"""Verify session-owned account and portal boundaries."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
ACCOUNTS=(ROOT/"melania-services/src/accounts.rs").read_text()
PORTALS=(ROOT/"melania-services/src/portals.rs").read_text()
UI=(ROOT/"melania-settings/src/account_portal_controls.rs").read_text()
SHELL=(ROOT/"scripts/melania-labwc-supervisor").read_text()
STAGE=(ROOT/"scripts/stage-melania-labwc-session.py").read_text()

class IntegrationTests(unittest.TestCase):
    def test_only_current_account_and_display_name(self):
        for marker in ('libc::geteuid()', 'FindUserById','/org/freedesktop/Accounts/User{uid}',
                       'SetRealName','sleep_session_allowed','RealName'):
            self.assertIn(marker,ACCOUNTS)
        for marker in ('SetPassword','SetAccountType','CreateUser','DeleteUser'):
            self.assertNotIn(marker,ACCOUNTS)
        self.assertIn('accounts::set_real_name',UI)
    def test_portals_use_current_bus_no_capture(self):
        for marker in ('--user','NameHasOwner','--auto-start=no','StartServiceByName','sleep_session_allowed','"version"'):
            self.assertIn(marker,PORTALS)
        for marker in ('CreateSession','SelectSources','OpenPipeWireRemote'):
            self.assertNotIn(marker,PORTALS)
        self.assertIn('activation_vars+=(XDG_DATA_DIRS)',SHELL)
        self.assertIn('melania-portals.conf',STAGE)
        self.assertIn('org.freedesktop.impl.portal.ScreenCast=wlr',STAGE)
        self.assertIn('portals::features()',UI)
if __name__=="__main__":
    unittest.main()
