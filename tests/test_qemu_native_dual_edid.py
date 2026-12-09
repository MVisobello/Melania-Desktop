"""Safety and exact raw EDID contracts for the isolated QEMU path."""
import importlib.util
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
def script(name):
    spec=importlib.util.spec_from_file_location(name, ROOT / "scripts" / (name+".py"))
    module=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module
host=script("qemu-native-dual-edid-host")
guest=script("qemu-native-refresh-probe")


class DisposableEdid(unittest.TestCase):
    def test_requires_raw_exact_modes_and_valid_checksums(self):
        raw=bytearray(128)
        raw[:8]=bytes.fromhex("00ffffffffffff00")
        raw[36]=8
        raw[54:62]=bytes.fromhex("2520006641001a30")  # 82290 kHz, h=1024+358, v=768+26
        raw[-1]=(-sum(raw))%256
        guest.validate_secondary_edid(raw)
        corrupt = raw.copy()
        corrupt[-1] ^= 1
        with self.assertRaisesRegex(ValueError,"checksums"):
            guest.validate_secondary_edid(corrupt)
        for offset in (36,54):
            changed = raw.copy()
            changed[offset] ^= 8
            changed[-1]=(-sum(changed[:-1]))%256
            with self.assertRaises(ValueError):
                guest.validate_secondary_edid(changed)

    def test_hotplug_fence_requires_kernel_and_pinned_card(self):
        path=b"/devices/pci0000:00/0000:00:02.0/virtio0/drm/card0"
        data=b"\0".join([b"change@"+path,b"ACTION=change",b"DEVPATH="+path,
                          b"SUBSYSTEM=drm",b"HOTPLUG=1",b"SEQNUM=42",b""])
        self.assertTrue(guest.is_card_hotplug(data,0,path))
        self.assertFalse(guest.is_card_hotplug(data,21,path))
        self.assertFalse(guest.is_card_hotplug(data,0,path.replace(b"card0",b"card1")))
        self.assertFalse(guest.is_card_hotplug(data.replace(b"HOTPLUG=1",b"HOTPLUG=0"),0,path))

    def test_secondary_fence_rejects_bound_encoder_wrong_phase_or_route(self):
        for state,opened in ((2,False),(1,True)):
            guest.validate_unowned_right(state,0,15,2,opened)
            for args in ((state,37,15,2,opened),(state,0,15,1,opened),
                         (state,0,15,2,not opened),(state,0,14,2,opened)):
                with self.assertRaisesRegex(ValueError,"must be unowned"):
                    guest.validate_unowned_right(*args)

    def test_only_right_head_receives_a_request_or_reset(self):
        commands=[]
        def gdbus(address,path,method,*args):
            self.assertEqual(address,"unix:path=/tmp/isolated-test")
            if method.endswith(".SetUIInfo"):
                commands.append((path,args))
                return "()"
            if args[-1]=="Head":
                return f"(<uint32 {path[-1]}>,)"
            return "(<'pci/0000/02.0'>,)"
        address="unix:path=/tmp/isolated-test"
        identity=host.console_identities(address,gdbus)
        host.set_right(address,identity,1024,768,gdbus)
        host.set_right(address,identity,0,0,gdbus)
        self.assertEqual(commands,[("/org/qemu/Display1/Console_1",(0,0,0,0,1024,768)),
                                   ("/org/qemu/Display1/Console_1",(0,0,0,0,0,0))])
        with self.assertRaisesRegex(ValueError,"identity changed"):
            host.set_right(address,"unrelated",1024,768,gdbus)
        self.assertEqual(len(commands),2)

    def test_never_accepts_another_pci_display_or_an_unapproved_shape(self):
        def wrong(address,path,method,*args):
            if args[-1]=="Head":
                return f"(<uint32 {path[-1]}>,)"
            return f"(<'pci/0000/0{path[-1]}.0'>,)"
        with self.assertRaisesRegex(ValueError,"not heads of the same"):
            host.console_identities("fixture",wrong)
        with self.assertRaisesRegex(ValueError,"unapproved"):
            host.set_right("fixture","unrelated",1280,800,wrong)
