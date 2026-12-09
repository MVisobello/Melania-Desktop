"""Mocked D-Bus parsing tests, not Greetd/session runtime evidence."""
import contextlib
import importlib.util
import io
from pathlib import Path
import unittest
from unittest.mock import patch

FILE=Path(__file__).resolve().parents[1]/"scripts/qemu-native-greetd-admission.py"
spec=importlib.util.spec_from_file_location("greetd_admission",FILE)
A=importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(A)


class AuthoritativeGreetdAdmission(unittest.TestCase):
    def make_query(self, override=None):
        expected={
            "GetSessionByPID": 'o "/org/freedesktop/login1/session/_37"',
            "GetSession": 'o "/org/freedesktop/login1/session/_37"',
            "GetSeat": 'o "/org/freedesktop/login1/seat/seat0"',
            "ActiveSession": '(so) "7" "/org/freedesktop/login1/session/_37"',
            "show-session": "\n".join(("Service=greetd","User=1001","Type=wayland","Remote=no",
                                       "Seat=seat0","Active=yes","VTNr=1","Scope=session-7.scope",
                                       "LockedHint=no")),
        }
        seen=[]
        def query(args):
            self.assertIn(args[0],("/usr/bin/busctl","/usr/bin/loginctl"))
            key=next(key for key in expected if key in args)
            if key=="GetSessionByPID":
                self.assertEqual(args[-2:],("u","123"))
            if key=="GetSession":
                self.assertEqual(args[-2:],("s","7"))
            if key=="GetSeat":
                self.assertEqual(args[-2:],("s","seat0"))
            if key=="ActiveSession":
                self.assertIn("/org/freedesktop/login1/seat/seat0",args)
            seen.append(key)
            return override.get(key,expected[key]) if override else expected[key]
        return seen,query

    def test_exact_system_bus_active_session_from_real_pid_shape(self):
        seen,query=self.make_query()
        self.assertEqual(A.verify_authoritative_session(query,123,1001,"7"),
                         "/org/freedesktop/login1/session/_37")
        self.assertEqual(seen,["GetSessionByPID","GetSession","GetSeat","ActiveSession","show-session"])

    def test_foreign_malformed_or_detached_dbus_identity_refuses(self):
        for key,value in (
            ("GetSessionByPID",'o "/org/freedesktop/login1/session/_38"'),
            ("GetSessionByPID",'s "/org/freedesktop/login1/session/_37"'),
            ("GetSession",'o "/org/freedesktop/login1/seat/seat0"'),
            ("GetSeat",'o "/org/freedesktop/login1/session/_37"'),
            ("ActiveSession",'(so) "9" "/org/freedesktop/login1/session/_37"'),
            ("ActiveSession",'(so) "7" "/"'),
            ("ActiveSession",'(so) "7" "/org/freedesktop/login1/session/_38"'),
        ):
            with self.subTest(key=key,value=value),self.assertRaises(ValueError):
                A.verify_authoritative_session(self.make_query({key:value})[1],123,1001,"7")

    def test_wrong_greetd_session_user_vt_or_locked_hint_refuses(self):
        base=self.make_query()[1](["/usr/bin/loginctl","show-session"])
        for old,new in (("User=1001","User=1002"),("Service=greetd","Service=sshd"),
                        ("Type=wayland","Type=tty"),("Remote=no","Remote=yes"),
                        ("Seat=seat0","Seat=seat1"),("Active=yes","Active=no"),
                        ("VTNr=1","VTNr=2"),("LockedHint=no","LockedHint=yes"),
                        ("Scope=session-7.scope","Scope=session-8.scope")):
            with self.subTest(property=old),self.assertRaises(ValueError):
                A.verify_authoritative_session(self.make_query(
                    {"show-session":base.replace(old,new)})[1],123,1001,"7")
        with self.assertRaises(ValueError):
            A.verify_authoritative_session(self.make_query(
                {"show-session":base+"\nActive=yes"})[1],123,1001,"7")

    def test_reject_unsafe_nomination_before_query(self):
        def never(_):
            self.fail("unsafe nomination reached D-Bus")
        for pid,uid,sid in ((1,1001,"7"),(123,0,"7"),(123,1001,"../7"),(2**32,1001,"7")):
            with self.assertRaises(ValueError):
                A.verify_authoritative_session(never,pid,uid,sid)


class InstalledPinnedAdmission(unittest.TestCase):
    def invoke(self, bus, pins, alive, now=10.0, outer=30.0):
        published=io.StringIO()
        with contextlib.redirect_stdout(published), patch.object(A,"require_observer_profile"), \
                patch.object(A,"require_declared_backend") as backend, \
                patch.object(A,"verify_authoritative_session",side_effect=bus) as system_bus, \
                patch.object(A,"Path") as path, patch.object(A.time,"monotonic",return_value=now), \
                patch.object(A,"command") as command:
            path.return_value.read_text.return_value="tty1\n"
            # Make the actual implementation exercise its exception/proof path;
            # verify_authoritative_session specifics are tested separately above.
            expected=("438","/dev/dri/card0")
            try:
                A.observe_pinned(1001,"7",123,lambda:next(alive),expected,lambda:next(pins),outer)
            except ValueError as error:
                return published.getvalue(),error
            backend.assert_called_once_with(123)
            self.assertEqual(system_bus.call_count,2)
            command.assert_not_called()
        return published.getvalue(),None

    def test_only_the_same_live_pid_scope_and_kernel_pins_can_publish(self):
        pin=("438","/dev/dri/card0")
        result,error=self.invoke(["scope-a","scope-a"],iter([pin,pin]),iter([True,True]))
        self.assertIsNone(error)
        self.assertIn(A.MARKER,result)
        for bus,pins,alive,outer in (
            (["scope-a","scope-b"],[pin,pin],[True,True],30.0),
            (["scope-a","scope-a"],[pin,("439","/dev/dri/card0")],[True,True],30.0),
            (["scope-a","scope-a"],[pin,pin],[True,False],30.0),
            (["scope-a","scope-a"],[pin,pin],[True,True],10.0),
            ([],[],[False],30.0),
        ):
            with self.subTest(bus=bus,pins=pins,alive=alive,outer=outer):
                result,error=self.invoke(bus,iter(pins),iter(alive),outer=outer)
                self.assertIsInstance(error,ValueError)
                self.assertEqual(result,"")

    def test_integration_uses_existing_retirement_order_no_greeter_authority(self):
        root=FILE.parents[1]
        retirement=(root/"scripts/qemu-native-runtime-retirement.py").read_text()
        body=retirement.split("def main():",1)[1]
        stages=("read_candidate(BASE", "pidfd = os.pidfd_open(pid)", "kernel_pins(pid",
                "ROOT_RUNTIME_PINNED", "observe_optional_admission(", "watch.poll(int(remaining",
                "require_socket_retired", "ROOT_RUNTIME_RETIRED")
        pos=0
        for stage in stages:
            pos=body.index(stage,pos)+len(stage)
        greeter=(root/"scripts/qemu-native-session-greeter.py").read_text()
        self.assertNotIn("ADMISSION_ONLY_LOCK_NOT_STARTED",greeter)
        self.assertIn("fresh-login-authorized",greeter)
