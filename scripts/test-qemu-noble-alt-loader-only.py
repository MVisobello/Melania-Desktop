from pathlib import Path
import hashlib
import io
import json
import runpy
import subprocess
import unittest

SRC=Path(__file__).parent
G=runpy.run_path(str(SRC/"qemu-noble-alt-loader-only-guest.py"))
V=runpy.run_path(str(SRC/"verify-qemu-noble-alt-loader-receipt.py"))
S=runpy.run_path(str(SRC/"inventory-qemu-noble-loader-seat-closure.py"))
P=runpy.run_path(str(SRC/"prepare-qemu-noble-alt-loader-policy.py"))


class LoaderContracts(unittest.TestCase):
    def test_real_host_loader_list_parser_handles_interp_and_fails_closed(self):
        loader=G["BASE_PREFIX"]/G["LOADER"]
        out=subprocess.check_output([str(loader),"--inhibit-cache","--glibc-hwcaps-mask","",
                                     "--library-path","/dev/null","--list","/usr/bin/true"],text=True,timeout=5)
        facts=G["no_ambient_receipt"](out)
        self.assertEqual(set(facts),{"libc.so.6",G["LOADER"]})
        for malformed in (out+"libc.so.6 => not found\n",out+out,out+"libevil.so => /tmp/../x (0xab)\n"):
            with self.assertRaises(ValueError):
                G["no_ambient_receipt"](malformed)
        pins={n:{"source":"base","path":str(p.resolve(strict=True)),"sha256":"e"*64} for n,p in facts.items()}
        self.assertEqual(set(G["witnesses"](out,facts,pins,hash_file=lambda _:"e"*64)),set(facts))
        for altered in (out.replace(str(facts["libc.so.6"]),"/tmp/libc.so.6"),
                        out+"libevil.so => /usr/lib/x86_64-linux-gnu/libevil.so (0xab)\n"):
            with self.assertRaises(ValueError):
                G["witnesses"](altered,facts,pins,hash_file=lambda _:"e"*64)
        with self.assertRaises(ValueError):
            G["witnesses"](out,facts,pins,hash_file=lambda _:"0"*64)

    def test_seat_unknown_soname_and_version_denied(self):
        def fact(needed=(),needs=None,defs=()):
            return dict(needed=needed,version_needs=needs or {},present_definitions=defs)
        o=S["ROOT"]
        seat={o:fact(["libcap.so.2"],{"libcap.so.2":["CAP_FIXTURE"]}),
              "libcap.so.2":fact(["libc.so.6"],defs=["CAP_FIXTURE"]),
              "liblz4.so.1":fact()}
        self.assertEqual(set(S["reachable"]({"libc.so.6":fact()},seat)),{o,"libcap.so.2"})
        with self.assertRaisesRegex(ValueError,"GNU version"):
            S["reachable"]({"libc.so.6":fact()},{**seat,"libcap.so.2":fact(["libc.so.6"])})
        with self.assertRaisesRegex(ValueError,"unproved systemd loader dependency"):
            S["reachable"]({"libc.so.6":fact()},{**seat,o:fact(["libunknown.so.1"])})

    def test_policy_transitive_cycle_and_missing_provider(self):
        graph={"a":{"needed":["b"]},"b":{"needed":["a"]}}
        self.assertEqual(P["graph_closure"]({"needed":["a"]},graph),["a","b"])
        with self.assertRaisesRegex(ValueError,"unproved loader dependency"):
            P["graph_closure"]({"needed":["a"]},{"a":{"needed":["b"]}})

    def test_virtio_serial_exact_raw_sysfs_format(self):
        raw=b"melania-mesa-bundle"
        G["require_bundle_serial"](raw)
        for forged in (raw+b"\n", raw+b"\0", b" "+raw, raw[:-1], b"unrelated"):
            with self.assertRaisesRegex(ValueError,"raw VirtIO serial"):
                G["require_bundle_serial"](forged)

    def test_block_stream_requires_exact_size_sha_and_end_of_file(self):
        raw=b"X"*1024
        digest=hashlib.sha256(raw).hexdigest()
        out=io.BytesIO()
        G["copy_exact_stream"](io.BytesIO(raw),out,1024,digest)
        self.assertEqual(out.getvalue(),raw)
        for data,length,sha in ((raw[:-1],1024,digest),(raw+b"X",1024,digest),
                                (raw,1024,"0"*64),(raw,1023,digest),(raw,G["BUNDLE_CAP"]+512,digest)):
            with self.assertRaises(ValueError):
                G["copy_exact_stream"](io.BytesIO(data),io.BytesIO(),length,sha)

    def test_diagnostic_whitelists_ordered_phases_and_never_echoes_serial(self):
        import tempfile
        with tempfile.TemporaryDirectory() as work:
            s=Path(work)/"serial"
            q=Path(work)/"qemu"
            missing=V["classify"](124,s,q)
            self.assertEqual((missing["serial_state"],missing["loader_progress"]),("absent","no-loader-marker"))
            secret=b"confidential-unapproved-test-transcript"
            s.write_bytes(b"[    0.000] Linux version 6.8.0-147-generic test\r\n"+secret+b"\n"+
                          V["STAGE"]+b"runcmd\r\n"+V["STAGE"]+b"vm-admitted\n"+
                          V["STAGE"]+b"reading-bundle\n"+V["STAGE"]+b"bundle-alias-verified\n"+
                          V["STAGE"]+b"bundle-sysfs-verified\n"+V["STAGE"]+b"bundle-fd-verified\n"+
                          V["STAGE"]+b"extracting-seed\n"+
                          b"Cloud-init v. 25.3-0ubuntu1~24.04.1 running 'init-local' at test\n"+
                          b"Cloud-init v. 25.3-0ubuntu1~24.04.1 finished test. Datasource DataSourceNoCloud\n"+
                          V["STAGE"]+b"listing-dependencies")
            q.write_bytes(b"qemu-system-x86_64: Could not open "+secret+b"\n")
            good=V["classify"](124,s,q)
            self.assertEqual(good["loader_progress"],"extracting-seed")
            self.assertEqual(good["serial_clues"],["pinned_linux","cloud_init","nocloud"])
            self.assertEqual(good["qemu_clues"],["disk_error"])
            self.assertEqual(good["host_outcome"],"deadline")
            self.assertNotIn(secret.decode(),json.dumps(good))
            s.write_bytes(V["STAGE"]+b"listing-dependencies\n"+V["EXIT"]+b"78\n")
            bad=V["classify"](0,s,q)
            self.assertEqual((bad["loader_progress"],bad["guest_exit_marker"]),("invalid-loader-order",78))
            self.assertFalse(bad["actual_loader_preflight_passed"])
            s.write_bytes(b"x"*(V["CAP"]+1))
            over=V["classify"](0,s,q)
            self.assertEqual(over["serial_state"],"oversized")
            self.assertIsNone(over["serial_sha256"])

    def test_guest_receipt_rejects_replay_missing_scope_and_forged_path(self):
        pins={"libc.so.6":{"path":"/usr/lib/x86_64-linux-gnu/libc.so.6","sha256":"a"*64}}
        plan={"providers":pins,"roots":{"seatd":{"needed_closure":["libc.so.6"]}}}
        p=json.dumps(plan).encode()
        receipt={"policy_sha256":hashlib.sha256(p).hexdigest(),"actual_loader_preflight_passed":True,
                 "gpu_seat_vt_mutation":False,"package_entrypoints_invoked":False,"closures":{"seatd":pins}}
        serial=lambda r: V["MARK"]+json.dumps(r).encode()+b"\r\n"+V["EXIT"]+b"0\r\n"
        self.assertEqual(V["verify"](p,serial(receipt)),receipt)
        for out in (serial(receipt)*2,serial(receipt)[:-1],serial({**receipt,"closures":{}}),
                    serial({**receipt,"policy_sha256":"b"*64}),
                    serial({**receipt,"closures":{"seatd":{"libc.so.6":{**pins["libc.so.6"],"path":"/usr/local/libc.so.6"}}}})):
            with self.assertRaises(ValueError):
                V["verify"](p,out)


if __name__=="__main__":
    unittest.main()
