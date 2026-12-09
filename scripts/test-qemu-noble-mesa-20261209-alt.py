import copy
import hashlib
from pathlib import Path, PurePosixPath
import runpy
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
V = runpy.run_path(str(SRC/"check-qemu-noble-mesa-20261209-alt.py"))


class Cohort(unittest.TestCase):
    def setUp(self):
        self.plan = V["load_lock"](V["LOCK"])
        self.tabs = dict()
        for p in self.plan["packages"]:
            key = tuple(p[k] for k in ("name", "version", "arch", "path"))
            self.tabs.setdefault(p["pocket"], {})[key] = dict(zip(
                ("Package", "Version", "Architecture", "Filename", "SHA256", "Size"),
                [*key, p["sha256"], str(p["size"])]))

    def test_exact_frozen_lock_rejects_even_same_size_substitution(self):
        with tempfile.TemporaryDirectory() as work:
            f = Path(work)/"lock"
            original = V["LOCK"].read_bytes()
            f.write_bytes(original.replace(b'25.2.8-0ubuntu0.24.04.5', b'25.2.8-0ubuntu0.24.04.4', 1))
            self.assertEqual(len(f.read_bytes()), len(original))
            with self.assertRaisesRegex(ValueError, "reviewed Dec 9 profile"):
                V["load_lock"](f)

    def test_every_one_of_twenty_missing_mixed_or_rebound_fails(self):
        self.assertEqual(V["verify_cohort"](self.plan, self.tabs, {}), 20)
        for p in self.plan["packages"]:
            key = tuple(p[k] for k in ("name", "version", "arch", "path"))
            tab = self.tabs[p["pocket"]]
            exact = tab.pop(key)
            with self.subTest(p["name"]), self.assertRaisesRegex(ValueError, "exact signed package tuple"):
                V["verify_cohort"](self.plan, self.tabs, {})
            for k, v in (("SHA256", "f"*64), ("Size", str(p["size"]+1))):
                tab[key] = dict(exact, **{k:v})
                with self.assertRaisesRegex(ValueError, "exact signed package tuple"):
                    V["verify_cohort"](self.plan, self.tabs, {})
            tab[key] = exact
        with self.assertRaisesRegex(ValueError, "overwrites image"):
            V["verify_cohort"](self.plan, self.tabs, {"libgbm1":"1"})

    def test_package_file_mode_denies_link_missing_extra_and_equal_length_wrong_bytes(self):
        # Use a compact synthetic archive to exercise the exact filesystem
        # and byte branches without downloading or changing the frozen lock.
        plan = copy.deepcopy(self.plan)
        plan["packages"] = [dict(plan["packages"][0], size=4, sha256=hashlib.sha256(b"good").hexdigest())]
        pin = plan["packages"][0]
        key = tuple(pin[k] for k in ("name","version","arch","path"))
        row = dict(self.tabs[pin["pocket"]][key], Size="4", SHA256=pin["sha256"])
        tabs = {pin["pocket"]:{key:row}}
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)/"input"
            root.mkdir()
            f = root/PurePosixPath(pin["path"]).name
            with self.assertRaisesRegex(ValueError, "not the exact additive"):
                V["verify_cohort"](plan,tabs,{},root)
            outside = Path(work)/"outside"
            outside.write_bytes(b"good")
            f.symlink_to(outside)
            with self.assertRaisesRegex(ValueError, "not regular"):
                V["verify_cohort"](plan,tabs,{},root)
            f.unlink()
            f.write_bytes(b"bad!")
            with self.assertRaisesRegex(ValueError, "differ from signed"):
                V["verify_cohort"](plan,tabs,{},root)
            f.write_bytes(b"good")
            self.assertEqual(V["verify_cohort"](plan,tabs,{},root),1)
            (root/"extra.deb").write_bytes(b"good")
            with self.assertRaisesRegex(ValueError, "not the exact additive"):
                V["verify_cohort"](plan,tabs,{},root)

    def test_metadata_signature_gate_is_required_for_every_pocket(self):
        def signature(_directory,pocket,*a):
            order.append(pocket)
            if pocket == stop:
                raise ValueError("untrusted exact GPG signer")
            return [{"Package":"dummy", "Version":"1", "Architecture":"amd64"}]
        for i, stop in enumerate(V["C"]["POCKETS"]):
            order=[]
            fn=V["signed_rows"]
            with patch.dict(fn.__globals__,fixed_file=lambda *a:None), patch.dict(V["C"],signed_index=signature):
                with self.assertRaisesRegex(ValueError, "untrusted exact GPG signer"):
                    fn(self.plan,Path("."),Path("."),Path("."))
            self.assertEqual(order,list(V["C"]["POCKETS"][:i+1]))


if __name__ == "__main__":
    unittest.main()
