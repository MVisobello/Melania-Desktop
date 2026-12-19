#!/usr/bin/env bash
# Debian installer is only given the empty, dedicated QEMU disk below.
set -Eeuo pipefail
export LC_ALL=C
umask 077
out="$PWD/reports/trixie-stock"
mkdir -p "$out"
temp="$(mktemp -d "$RUNNER_TEMP/trixie-qa.XXXXXX")"
vm=""
cleanup() {
  if [[ -n "$vm" ]]; then kill "$vm" 2>/dev/null || true; wait "$vm" 2>/dev/null || true; fi
  rm -rf -- "$temp"
}
trap cleanup EXIT
cp scripts/vm-fixtures/debian-trixie-stock-preseed.cfg "$temp/preseed.template"
cd "$temp"
iso=debian-13.8.0-amd64-netinst.iso
url=https://cdimage.debian.org/debian-cd/current/amd64/iso-cd
fingerprint=DF9B9C49EAA9298432589D76DA87E80D6294BE9B
fetch() { curl --fail --silent --show-error --location --retry 3 --connect-timeout 20 --max-time 800 --proto '=https' --proto-redir '=https' "$1" -o "$2"; }
fetch https://www.debian.org/CD/key-DA87E80D6294BE9B.txt debian.asc
gpg --batch --dearmor -o "$temp/debian.gpg" debian.asc
fetch "$url/SHA512SUMS" SHA512SUMS
fetch "$url/SHA512SUMS.sign" SHA512SUMS.sign
gpgv --status-fd 1 --keyring "$temp/debian.gpg" SHA512SUMS.sign SHA512SUMS > signature.status
awk -v key="$fingerprint" '$2=="VALIDSIG" && ($3==key || $NF==key) {ok=1} END {exit !ok}' signature.status
awk -v f="$iso" '($2==f || $2=="*"f) && $1 ~ /^[0-9a-f]+$/ && length($1)==128 {print $1"  "f; n++} END {exit n!=1}' SHA512SUMS > exact.sha512
fetch "$url/$iso" "$iso"
sha512sum --strict -c exact.sha512
cp exact.sha512 "$out/verified-installer.sha512"
xorriso -osirrox on -indev "$iso" -extract /install.amd/vmlinuz linux -extract /install.amd/gtk/initrd.gz orig.gz
openssl rand -hex 16 > credential
digest="$(openssl passwd -6 -stdin < credential)"
sed "s|@FIXTURE_HASH@|$digest|" preseed.template > preseed.cfg
unset digest
gzip -dc orig.gz > initrd
printf 'preseed.cfg\n' | cpio --quiet --append --create --format=newc -F initrd
cpio --quiet --list -F initrd | grep -Fx preseed.cfg
gzip -2 initrd
accel=tcg
[[ ! -r /dev/kvm || ! -w /dev/kvm ]] || accel=kvm
qemu-img create -f qcow2 "$temp/empty.qcow2" 32G
qemu-system-x86_64 -machine "q35,accel=$accel" -m 4096 -smp 4 \
  -device virtio-vga -device qemu-xhci -device usb-tablet -nic user,model=virtio-net-pci -display none \
  -drive "file=$temp/empty.qcow2,if=virtio,format=qcow2" \
  -drive "file=$temp/$iso,format=raw,media=cdrom,readonly=on" \
  -kernel linux -initrd initrd.gz \
  -append 'auto=true priority=critical console=tty0 ---' \
  -no-reboot -serial "file:$temp/install.serial" -qmp "unix:$temp/installer-qmp,server=on,wait=off" &
vm=$!
if ! python3 "$OLDPWD/scripts/vm-fixtures/debian-trixie-install-watch.py" "$temp/installer-qmp" "$out" "$vm"; then
  for key in MELANIA_DEBIAN_PRESEED_LOADED=true MELANIA_DEBIAN_VM_DISK_GUARD_PASS=true MELANIA_DEBIAN_REFUSED_DISK_LAYOUT MELANIA_DEBIAN_INSTALLER_WROTE_LIGHTDM_XFCE=true; do
    if grep -Fq -- "$key" "$temp/install.serial"; then echo "$key"; fi
  done
  exit 78
fi
wait "$vm"
vm=""
grep -Fq 'MELANIA_DEBIAN_INSTALLER_WROTE_LIGHTDM_XFCE=true' install.serial
echo MELANIA_DEBIAN_STOCK_INSTALLER_FINISHED=true
qemu-img check -f qcow2 "$temp/empty.qcow2"
sudo env LIBGUESTFS_BACKEND=direct LIBGUESTFS_BACKEND_SETTINGS=force_tcg \
  timeout 480 guestfish --ro -a "$temp/empty.qcow2" -i \
  cat /etc/os-release : is-file /usr/share/xsessions/xfce.desktop : is-file /boot/grub/grub.cfg \
  > "$out/installed-root.txt"
grep -qx 'ID=debian' "$out/installed-root.txt"
grep -Eq '^VERSION_CODENAME="?trixie"?$' "$out/installed-root.txt"
test "$(tail -n2 "$out/installed-root.txt" | grep -c '^true$')" = 2
echo MELANIA_DEBIAN_STOCK_LIGHTDM_XFCE_DISK_VERIFIED=true

qemu-system-x86_64 -machine "q35,accel=$accel" -m 4096 -smp 4 \
  -device virtio-vga -nic user,model=virtio-net-pci -display none \
  -drive "file=$temp/empty.qcow2,if=virtio,format=qcow2" \
  -boot order=c -qmp "unix:$temp/stock-qmp,server=on,wait=off" > "$out/boot-qemu.log" 2>&1 &
vm=$!
python3 - "$temp/stock-qmp" "$out" <<'PY'
import json
import re
import socket
import subprocess
import sys
import time
from pathlib import Path
qmp, out = map(Path, sys.argv[1:])
for _ in range(60):
    if qmp.exists():
        break
    time.sleep(.5)
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
    peer.settimeout(10)
    peer.connect(str(qmp))
    f = peer.makefile("rwb")
    assert "QMP" in json.loads(f.readline())
    def execute(command, **args):
        f.write((json.dumps({"execute": command, "arguments": args}) + "\n").encode())
        f.flush()
        while True:
            result = json.loads(f.readline())
            if "event" in result:
                continue
            if "return" not in result:
                raise RuntimeError(f"QMP {command} failed")
            return result["return"]
    execute("qmp_capabilities")
    assert len([b for b in execute("query-block") if b.get("inserted")]) == 1
    frame = out / "last-boot-frame.ppm"
    for _ in range(100):
        execute("screendump", filename=str(frame))
        matches = subprocess.check_output(["tesseract", str(frame), "stdout", "--psm", "11"],
                                          text=True, timeout=20, stderr=subprocess.DEVNULL)
        if re.search(r"\b(?:debian\s*qa|debianqa)\b", matches, re.I) and re.search(r"\b(?:password|log\s*in)\b", matches, re.I):
            frame.rename(out / "stock-lightdm-greeter.ppm")
            print("MELANIA_DEBIAN_STOCK_LIGHTDM_GREETER_VISIBLE=true")
            break
        time.sleep(3)
    else:
        raise SystemExit("Stock Debian greeter not verified by OCR")
PY
