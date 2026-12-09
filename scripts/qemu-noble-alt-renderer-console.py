"""Independent read-only console check around the protected disposable witness."""
import os
from pathlib import Path
import runpy
import stat
import subprocess
import sys

SCRIPTS=Path("/opt/melania-rebind")
W=runpy.run_path(str(SCRIPTS/"qemu-drm-fresh-black-guest.py"))
NEED=W["need"]
MARK="MELANIA_NOBLE_ALT_RENDERER_OUTER_CONSOLE"

def snapshot():
    fd=os.open("/dev/tty0",os.O_RDONLY|os.O_NOCTTY|os.O_NOFOLLOW|os.O_CLOEXEC)
    try:
        s=os.fstat(fd)
        NEED(stat.S_ISCHR(s.st_mode) and s.st_rdev==os.makedev(4,0),"not actual Linux console")
        vt=W["active_vt"](fd)
        NEED(1<=vt<64 and vt!=W["TEST_VT"],"outside original-console-only profile")
        return vt
    finally:
        os.close(fd)

def main():
    NEED(sys.argv[1:]==["--isolated-alt-console"] and os.geteuid()==0
         and os.environ.get("MELANIA_QEMU_FRESH_RENDERER_PROFILE")==W["ALT_MODE"]
         and Path("/sys/class/dmi/id/sys_vendor").read_text()=="QEMU\n"
         and Path("/sys/class/dmi/id/product_name").read_text()=="Melania-Rebind-QEMU-Disposable\n"
         and Path("/proc/1/comm").read_text()=="systemd\n"
         and {p.name for p in Path("/sys/class/net").iterdir()}=={"lo"},
         "not the separately scoped disposable renderer console observer")
    before=snapshot()
    print(f"{MARK} phase=before vt={before}",flush=True)
    subprocess.run([sys.executable,str(SCRIPTS/"qemu-drm-fresh-black-guest.py"),"--isolated-fresh-seat"],check=True)
    after=snapshot()
    checked=runpy.run_path(str(SCRIPTS/"qemu-drm-driver-rebind-guest.py"))["inventory"]()
    NEED(set(checked)=={"primary","render"},"missing exact post-fixture DRM inventory")
    _,node,rdev=checked["primary"]
    NEED(after==before and node.is_char_device() and not W["primary_owners"](rdev)
         and not (W["RUNTIME"]/"seatd.sock").exists(),
         "console, lease or socket did not independently return to original")
    print(f"{MARK} phase=after vt={after} primary_owners=0 seat_socket=absent",flush=True)

if __name__=="__main__":
    main()
