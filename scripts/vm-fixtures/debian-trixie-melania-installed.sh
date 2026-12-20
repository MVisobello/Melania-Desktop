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

# Reload the exact encrypted record from the private preseed sent to
# the installer. Its original shell variable was deliberately cleared.
digest="$(sed -n 's|^d-i passwd/user-password-crypted password ||p' "$temp/preseed.cfg")"
if [[ ! "$digest" =~ ^\$6\$[./a-zA-Z0-9]+\$[./a-zA-Z0-9]+$ ]]; then
  echo MELANIA_TRIXIE_QA_PRESEED_HASH_NOT_AVAILABLE=true
  exit 78
fi

# Verify the disposable preseed credential made it to the real guest account.
# Read the stock disk only; the hash is never written to reports or serial.
# Pass the expected hash on a private anonymous fd, not argv or the environment.
qa_enroll=false
if sudo env LIBGUESTFS_BACKEND=direct LIBGUESTFS_BACKEND_SETTINGS=force_tcg \
  timeout 480 guestfish --ro -a "$temp/empty.qcow2" -i cat /etc/shadow 2>/dev/null |
  python3 -c 'import hmac,os,sys
expected=os.fdopen(3).read().strip()
rows=[line.split(":",2)[1] for line in sys.stdin if line.startswith("debianqa:")]
sys.exit(0 if len(rows)==1 and expected and hmac.compare_digest(rows[0],expected) else 1)' \
  3<<<"$digest"; then
  echo MELANIA_TRIXIE_INSTALLED_QA_CREDENTIAL_MATCH=true
else
  echo MELANIA_TRIXIE_INSTALLED_QA_CREDENTIAL_MATCH=false
  qa_enroll=true
fi

overlay="$temp/melania-overlay.qcow2"
qemu-img create -f qcow2 -F qcow2 -b "$temp/empty.qcow2" "$overlay"
cat > "$temp/qa.service" <<'UNIT'
[Unit]
Description=Provision Melania in the disposable Debian QA VM
After=network-online.target display-manager.service
Wants=network-online.target
ConditionHost=debianqatest

[Service]
Type=oneshot
ExecStart=/bin/bash /usr/local/libexec/debian-trixie-melania-firstboot.sh
TimeoutStartSec=1200

[Install]
WantedBy=multi-user.target
UNIT
sudo env LIBGUESTFS_BACKEND=direct LIBGUESTFS_BACKEND_SETTINGS=force_tcg \
  timeout 480 guestfish --rw -a "$overlay" -i <<EOF
mkdir-p /usr/local/libexec
mkdir-p /etc/systemd/system/multi-user.target.wants
upload $OLDPWD/scripts/vm-fixtures/debian-trixie-melania-firstboot.sh /usr/local/libexec/debian-trixie-melania-firstboot.sh
chmod 0755 /usr/local/libexec/debian-trixie-melania-firstboot.sh
upload $temp/qa.service /etc/systemd/system/melania-trixie-qa.service
chmod 0644 /etc/systemd/system/melania-trixie-qa.service
ln-s ../melania-trixie-qa.service /etc/systemd/system/multi-user.target.wants/melania-trixie-qa.service
sync
EOF
# If the installer did not preserve the disposable preseed credential,
# provision only the same test account into this disposable QA overlay.
if [[ "$qa_enroll" == true ]]; then
  (
    umask 077
    set +x
    printf 'debianqa:%s\n' "$digest" > "$temp/qa-credential.encrypted"
    trap 'rm -f -- "$temp/qa-credential.encrypted"' EXIT
    sudo env LIBGUESTFS_BACKEND=direct LIBGUESTFS_BACKEND_SETTINGS=force_tcg \
      timeout 480 guestfish --rw -a "$overlay" -i <<EOF
upload $temp/qa-credential.encrypted /root/.melania-trixie-qa-enrollment
chmod 0600 /root/.melania-trixie-qa-enrollment
sync
EOF
  )
fi
unset digest
sudo chown "$(id -u):$(id -g)" "$overlay"
serial="$out/provision-receipts.log"
qmp="$temp/trixie-firstboot-qmp"
qemu-system-x86_64 -machine "q35,accel=$accel" -m 4096 -smp 4 \
  -device virtio-vga -device qemu-xhci -device usb-tablet \
  -nic user,model=virtio-net-pci -display none \
  -drive "file=$overlay,if=virtio,format=qcow2" \
  -drive "if=none,id=qanative,format=raw,media=cdrom,readonly=on,file=$RUNNER_TEMP/trixie-melania.iso" \
  -device ide-cd,drive=qanative,id=qacd -boot order=c \
  -serial "file:$serial" -qmp "unix:$qmp,server=on,wait=off" > "$out/provision-qemu.log" 2>&1 &
vm=$!
greeter_failed=0
for i in $(seq 1 400); do
  if grep -Fqx 'MELANIA_TRIXIE_DISK_GUEST_ENTRIES_READY=true' "$serial" 2>/dev/null; then break; fi
  if grep -q '^TRIXIE_QA_STAGE_FAILED=' "$serial" 2>/dev/null; then greeter_failed=1; break; fi
  kill -0 "$vm" 2>/dev/null || exit 78
  sleep 3
done
capture_greeter() {
python3 - "$qmp" "$1" <<'PY'
import json
import socket
import sys
import time
from pathlib import Path
qmp, out = map(Path, sys.argv[1:])
time.sleep(4)
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
    peer.settimeout(10)
    peer.connect(str(qmp))
    f = peer.makefile("rwb")
    assert "QMP" in json.loads(f.readline())
    def execute(command, **args):
        f.write((json.dumps({"execute": command, "arguments": args}) + "\n").encode())
        f.flush()
        for line in f:
            message = json.loads(line)
            if "event" in message:
                continue
            if "return" not in message:
                raise RuntimeError(f"QMP {command} failed")
            return message["return"]
        raise EOFError("QMP closed")
    execute("qmp_capabilities")
    execute("screendump", filename=str(out / "provisioned-debian-greeter.ppm"))
PY
}
capture_greeter "$out"

grep -Fqx 'MELANIA_TRIXIE_DISK_GUEST_PACKAGES_INSTALLED=true' "$serial"
grep -Fqx 'MELANIA_TRIXIE_DISK_GUEST_TEST_ENTRIES_REGISTERED=true' "$serial"
if ((greeter_failed)); then exit 78; fi
grep -Fqx 'MELANIA_TRIXIE_DISK_GUEST_ENTRIES_READY=true' "$serial"
echo MELANIA_TRIXIE_INSTALLED_GUEST_PROVISIONED=true
python3 "$OLDPWD/scripts/vm-fixtures/debian-trixie-gui-picker.py" "$qmp" "$out" "$temp/credential"

labwc_submitted=0
for i in $(seq 1 300); do
  if grep -Fqx 'MELANIA_TRIXIE_NATIVE_AND_FALLBACK_PASSED=true' "$serial"; then
    ((labwc_submitted==1))
    grep -Fx 'MELANIA_TRIXIE_NATIVE_GRAPHICS_AND_XWAYLAND=true' "$serial"
    grep -Fx 'MELANIA_TRIXIE_NATIVE_CLEAN_RETIREMENT=true' "$serial"
    grep -Fx 'MELANIA_TRIXIE_LABWC_FRESH_CLIENT_AND_RETIREMENT=true' "$serial"
    exit 0
  fi
  if ((labwc_submitted==0)) && grep -Fqx 'MELANIA_TRIXIE_NATIVE_CLEAN_RETIREMENT=true' "$serial"; then
    mkdir -p "$out/labwc-gui"
    capture_greeter "$out/labwc-gui"
    python3 "$OLDPWD/scripts/vm-fixtures/debian-trixie-gui-picker.py" "$qmp" "$out/labwc-gui" "$temp/credential" labwc
    labwc_submitted=1
  fi
  if grep -q '^TRIXIE_QA_STAGE_FAILED=' "$serial"; then
    grep '^TRIXIE_QA_STAGE_FAILED=' "$serial" | tail -1
    exit 78
  fi
  kill -0 "$vm" 2>/dev/null || exit 78
  sleep 2
done
echo TRIXIE_QA_HOST_RUNTIME_TIMEOUT
exit 78
