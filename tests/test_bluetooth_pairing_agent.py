"""Guard scoped BlueZ Agent1 and verified sleep path."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
AGENT=(ROOT/"melania-settings/src/bluetooth_agent.rs").read_text()
UI=(ROOT/"melania-settings/src/connectivity_controls.rs").read_text()
PANEL=(ROOT/"melania-panel/src/session_actions.rs").read_text()
class PairingAgent(unittest.TestCase):
    def test_scoped_agent_and_explicit_confirmation(self):
        for marker in ('GetNameOwner','sender!=Some(expected.as_str())',
                       'args.child_value(0).str()!=Some(selected.as_str())',
                       'RegisterAgent','UnregisterAgent','"Pair"',
                       'RequestPinCode','RequestPasskey','RequestConfirmation',
                       'gtk::ResponseType::Accept','entry.set_text("")',
                       'CancelPairing','"Paired"','sleep_session_allowed'):
            self.assertIn(marker,AGENT)
        self.assertNotIn('"RequestDefaultAgent"',AGENT)
        self.assertNotIn('std::fs',AGENT)
        self.assertIn('bluetooth_agent::attach(&pair,&discovered,&section,&status)',UI)
    def test_start_menu_sleep_shares_safe_service(self):
        self.assertIn('melania_services::sleep_session_allowed',PANEL)
        self.assertIn('melania_services::request_sleep(mode)',PANEL)
if __name__=="__main__":
    unittest.main()
