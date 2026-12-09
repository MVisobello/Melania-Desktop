"""Fail closed unless the one isolated guest returned exact loader evidence."""
import hashlib
import json
from pathlib import Path
import sys

MARK=b"MELANIA_NOBLE_ALT_LOADER_ONLY="
EXIT=b"MELANIA_NOBLE_ALT_LOADER_ONLY_EXIT="


def verify(policy_bytes,serial):
    if not (0<len(policy_bytes)<=256*1024 and 0<len(serial)<=1024*1024):
        raise ValueError("unbounded loader evidence")
    policy=json.loads(policy_bytes)
    lines=serial.split(b"\n")
    proof=[(i,x[len(MARK):].rstrip(b"\r")) for i,x in enumerate(lines) if x.startswith(MARK)]
    exits=[(i,x[len(EXIT):].rstrip(b"\r")) for i,x in enumerate(lines) if x.startswith(EXIT)]
    if not (serial.endswith(b"\n") and len(proof)==len(exits)==1 and
            proof[0][0]<exits[0][0] and exits[0][1]==b"0"):
        raise ValueError("missing, malformed or unordered guest loader result")
    receipt=json.loads(proof[0][1].decode("ascii"))
    if not (receipt["policy_sha256"]==hashlib.sha256(policy_bytes).hexdigest()
            and receipt["actual_loader_preflight_passed"] is True and receipt["gpu_seat_vt_mutation"] is False
            and receipt["package_entrypoints_invoked"] is False):
        raise ValueError("guest loader result does not bind to reviewed policy")
    expected={role:{n:{k:policy["providers"][n][k] for k in ("path","sha256")}
                     for n in r["needed_closure"]} for role,r in policy["roots"].items()}
    if not expected or receipt["closures"]!=expected:
        raise ValueError("guest loader closure differs from the exact policy")
    return receipt


if __name__=="__main__":
    print(json.dumps(verify(Path(sys.argv[1]).read_bytes(),Path(sys.argv[2]).read_bytes()),sort_keys=True))
