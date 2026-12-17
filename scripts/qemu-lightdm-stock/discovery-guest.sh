#!/usr/bin/env bash
# Disposable QEMU image only. No account password, no authentication.
set -Eeuo pipefail
export DEBIAN_FRONTEND=noninteractive
tty=/dev/ttyS0
exec >"$tty" 2>&1
fail() { printf 'MELANIA_STOCK_DISCOVERY_FAIL=%s\n' "$*"; }
trap 'fail "line_${LINENO}"; sync; poweroff -f' ERR
[[ "$EUID" == 0 && -f /run/melania-stock-discovery &&
   "$(systemd-detect-virt)" =~ ^(kvm|qemu)$ ]] || exit 78
. /etc/os-release
[[ "$ID" == ubuntu && "$VERSION_CODENAME" == noble ]] || exit 78
if [[ -e /usr/sbin/policy-rc.d ]]; then
  cp -p /usr/sbin/policy-rc.d /run/policy-rc.d.before
fi
printf '#!/bin/sh\nexit 101\n' >/usr/sbin/policy-rc.d
chmod 0755 /usr/sbin/policy-rc.d
apt-get -o Acquire::Retries=3 -qq update
apt-get -o Acquire::Retries=3 -yq --no-install-recommends install \
  lightdm slick-greeter xserver-xorg-core xserver-xorg-input-libinput \
  xauth accountsservice dbus-x11 fonts-dejavu-core gir1.2-gtk-3.0 librsvg2-common
if [[ -f /run/policy-rc.d.before ]]; then
  mv /run/policy-rc.d.before /usr/sbin/policy-rc.d
else
  rm /usr/sbin/policy-rc.d
fi
printf 'MELANIA_STOCK_DISCOVERY_OS=%s:%s\n' "$ID" "$VERSION_ID"
dpkg-query -W lightdm slick-greeter xserver-xorg-core
getent passwd melania-vm-user >/dev/null || useradd -m -s /bin/bash -c 'Melania VM' melania-vm-user
# This phase only inventories the greeter. Fail closed if its entry is invoked.
install -d -m 0755 /usr/libexec/melania-vm-acceptance /usr/share/wayland-sessions /etc/lightdm/lightdm.conf.d
printf '#!/bin/sh\nexit 78\n' >/usr/libexec/melania-vm-acceptance/lightdm-session
chmod 0755 /usr/libexec/melania-vm-acceptance/lightdm-session
for kind in native labwc; do
  install -m 0644 "/opt/melania-fixture/melania-$kind-vm.desktop" "/usr/share/wayland-sessions/melania-$kind-vm.desktop"
done
printf '[Seat:*]\ngreeter-session=slick-greeter\n' >/etc/lightdm/lightdm.conf.d/99-melania-fixture.conf
# No autologin, session default override, or preselected .dmrc.
lightdm --show-config | tee /run/melania-lightdm-config
if grep -Eq '^[[:space:][:alnum:]]*autologin-user[[:space:]]*=[[:space:]]*[^[:space:]#]' /run/melania-lightdm-config; then
  fail unexpected_autologin
  poweroff -f
  exit 1
fi
systemctl start lightdm
receipt=/var/log/lightdm/lightdm.log
greeter_log=/var/log/lightdm/seat0-greeter.log
ok=no
for ((i=0;i<240;i++)); do
 if grep -Fq 'Greeter connected version=' "$receipt" &&
    grep -Fq 'Loaded session /usr/share/wayland-sessions/melania-native-vm.desktop (' "$greeter_log" &&
    grep -Fq 'Loaded session /usr/share/wayland-sessions/melania-labwc-vm.desktop (' "$greeter_log" &&
    pgrep -x slick-greeter >/dev/null && systemctl is-active --quiet lightdm; then
  ok=yes
  break
 fi
 sleep .25
done
if [[ "$ok" != yes ]]; then
  journalctl --no-pager -u lightdm -n 120 || true
  tail -n 100 "$receipt" || true
  tail -n 65 /var/log/lightdm/x-0.log || true
  tail -n 65 /var/log/lightdm/seat0-greeter.log || true
  false
fi
grep -E 'Greeter connected version=' "$receipt"
grep -E 'Loaded session /usr/share/wayland-sessions/melania-(native|labwc)-vm[.]desktop' "$greeter_log"
printf '%s\n' 'MELANIA_STOCK_DISCOVERY_READY=true'
# Leave the packaged graphical greeter visible for the host observer.
sleep 30
[[ "$(loginctl list-sessions --no-legend | grep -c melania-vm-user || true)" == 0 ]]
printf '%s\n' 'MELANIA_STOCK_DISCOVERY_NO_USER_AUTH=true'
sync
poweroff -f
