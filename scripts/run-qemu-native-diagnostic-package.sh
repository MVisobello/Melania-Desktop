#!/usr/bin/env bash
# Exact package and client payload; never install or launch native DRM on host.
set -euo pipefail
export LC_ALL=C
die() { printf '%s\n' "$*" >&2; exit 78; }
[[ "${MELANIA_QEMU_NATIVE_VM:-}" == YES_DISPOSABLE_QEMU ]] || die 'Disposable QEMU opt-in required'
login_mode="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN:-no}"
case "$login_mode" in
  no|YES_DISPOSABLE_QEMU) ;;
  *) die 'Invalid installed native QEMU login opt-in' ;;
esac
login_load="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD:-finite}"
admission=no
dual_admission=no
dual_terminal=no
dual_tagged=no
private_wire=no
optical_echo=no
protected_denial=no
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-private-lock-pam-denial ]]; then
  protected_denial=yes
  login_load=greetd-dual-private-lock-optical-echo
fi
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-private-lock-optical-echo ]]; then
  optical_echo=yes
  login_load=greetd-dual-private-lock-wire
fi
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-private-lock-wire ]]; then
  private_wire=yes
  login_load=greetd-dual-terminal-tagged-operation
fi
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-terminal-tagged-operation ]]; then
  dual_terminal=yes
  dual_tagged=yes
  login_load=greetd-dual-admission
fi
dual_parked=no
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-terminal-parked-readonly ]]; then
  dual_terminal=yes
  dual_parked=yes
  login_load=greetd-dual-admission
fi
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-terminal-boot ]]; then
  dual_terminal=yes
  login_load=greetd-dual-admission
fi
dual_prepare=no
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-prepare ]]; then
  dual_prepare=yes
  login_load=greetd-dual-admission
fi
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-dual-admission ]]; then
  dual_admission=yes
  login_load=greetd-admission
fi
if [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:greetd-admission ]]; then
  admission=yes
  # The existing PAM, 12-frame failure, teardown and fallback are unchanged.
  login_load=runtime-incomplete
fi
case "$login_mode:$login_load" in
  *:finite|YES_DISPOSABLE_QEMU:persistent|YES_DISPOSABLE_QEMU:startup-refusal|YES_DISPOSABLE_QEMU:runtime-incomplete) ;;
  *) die 'Nondefault login workload requires the disposable display-manager probe' ;;
esac
previous="${MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS:-}"
previous_commit="${MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT:-}"
if [[ -n "$previous" || -n "$previous_commit" ]]; then
  [[ "$login_mode:$login_load" == YES_DISPOSABLE_QEMU:persistent &&
     -n "$previous" && "$previous_commit" =~ ^[0-9a-f]{40}$ ]] ||
    die 'Native package transition requires the persistent disposable display-manager probe'
fi
[[ $# == 7 ]] || die "Usage: $0 PACKAGE.deb CLIENT CLOUD.qcow2 CLOUD_SHA256 SOURCE_SHA DEB_VERSION REPORT_DIR"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
deb="$(realpath -e "$1")"
client="$(realpath -e "$2")"
image="$(realpath -e "$3")"
image_hash="$4"
source_sha="$5"
deb_version="$6"
[[ "$image_hash" =~ ^[0-9a-f]{64}$ && "$source_sha" =~ ^[0-9a-f]{40}$ ]] || die 'Expected exact image and source hashes'
[[ -f "$deb" && -x "$client" && -f "$image" ]] || die 'Required package, client or image missing'
dpkg --validate-version "$deb_version"
[[ "$(dpkg-deb -f "$deb" Package)" == melania-native-diagnostic &&
   "$(dpkg-deb -f "$deb" Architecture)" == amd64 &&
   "$(dpkg-deb -f "$deb" Version)" == "$deb_version" ]] || die 'Wrong package'
previous_version=
if [[ -n "$previous" ]]; then
  previous="$(realpath -e "$previous")"
  [[ -f "$previous" && "$previous" != "$deb" && "$previous_commit" != "$source_sha" &&
     "$(dpkg-deb -f "$previous" Package)" == melania-native-diagnostic &&
     "$(dpkg-deb -f "$previous" Architecture)" == amd64 ]] || die 'Wrong previous diagnostic package'
  previous_version="$(dpkg-deb -f "$previous" Version)"
  dpkg --validate-version "$previous_version"
  dpkg --compare-versions "$previous_version" lt "$deb_version" || die 'Previous version must be older'
fi
[[ "$(sha256sum < "$image" | cut -d' ' -f1)" == "$image_hash" ]] || die 'Cloud image checksum mismatch'
mkdir -p "$7"
report="$(realpath -e "$7")"
[[ ! -e "$report/serial.log" ]] || die 'Use a fresh report directory'
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
qemu-img create -q -f qcow2 -F qcow2 -b "$image" overlay.qcow2
qemu-img resize -q overlay.qcow2 +4G
mkdir payload
cp "$deb" payload/candidate.deb
install -m 0555 "$client" payload/client
install -m 0444 "$root/scripts/qemu-native-diagnostic-package-guest.sh" payload/guest.sh
install -m 0444 "$root/scripts/qemu-native-package-apt.sh" payload/guest-apt.sh
printf '%s\n' "$source_sha" > payload/expected-commit
printf '%s\n' "$deb_version" > payload/expected-version
files=(candidate.deb client guest.sh guest-apt.sh expected-commit expected-version)
if [[ -n "$previous" ]]; then
  cp "$previous" payload/previous.deb
  printf '%s\n' "$previous_commit" > payload/previous-commit
  printf '%s\n' "$previous_version" > payload/previous-version
  files+=(previous.deb previous-commit previous-version)
fi
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  install -m 0444 "$root/scripts/qemu-native-session-greeter.py" payload/login-greeter.py
  install -m 0444 "$root/scripts/qemu-native-login-guest.sh" payload/login-guest.sh
  install -m 0444 "$root/scripts/qemu-native-login-session.sh" payload/login-session.sh
  install -m 0444 "$root/scripts/qemu-native-labwc-client.sh" payload/login-labwc-client.sh
  printf '%s\n' YES_DISPOSABLE_QEMU > payload/login-opt-in
  files+=(login-greeter.py login-guest.sh login-session.sh login-labwc-client.sh login-opt-in)
  if [[ "$login_load" == persistent ]]; then
    printf '%s\n' persistent > payload/login-workload
    install -m 0444 "$root/scripts/measure-native-resources.py" payload/login-measure.py
    files+=(login-workload login-measure.py)
  elif [[ "$login_load" == startup-refusal ]]; then
    printf '%s\n' startup-refusal > payload/login-workload
    files+=(login-workload)
  elif [[ "$login_load" == runtime-incomplete ]]; then
    printf '%s\n' runtime-incomplete > payload/login-workload
    install -m 0444 "$root/scripts/qemu-native-runtime-retirement.py" payload/login-runtime-witness.py
    files+=(login-workload login-runtime-witness.py)
    if [[ "$admission" == yes ]]; then
      printf '%s\n' greetd-admission > payload/login-admission-profile
      install -m 0444 "$root/scripts/qemu-native-greetd-admission.py" payload/login-admission.py
      files+=(login-admission-profile login-admission.py)
      if [[ "$dual_admission" == yes ]]; then
        printf '%s\n' greetd-dual-admission > payload/login-dual-profile
        chmod 0444 payload/login-dual-profile
        files+=(login-dual-profile)
        if [[ "$dual_terminal" == yes ]]; then
          if [[ "$dual_tagged" == yes ]]; then
            printf '%s\n' greetd-terminal-tagged-operation-v1 > payload/login-terminal-tagged-operation-profile
            chmod 0444 payload/login-terminal-tagged-operation-profile
            files+=(login-terminal-tagged-operation-profile)
            if [[ "$private_wire" == yes ]]; then
              printf '%s\n' greetd-terminal-private-lock-wire-v1 > payload/login-terminal-private-lock-wire-profile
              chmod 0444 payload/login-terminal-private-lock-wire-profile
              files+=(login-terminal-private-lock-wire-profile)
              if [[ "$optical_echo" == yes ]]; then
                printf '%s\n' greetd-private-wire-optical-echo-v1 > payload/login-private-wire-optical-echo-profile
                chmod 0444 payload/login-private-wire-optical-echo-profile
                install -m 0444 "$root/scripts/melania_private_wire_echo.py" payload/melania_private_wire_echo.py
                files+=(login-private-wire-optical-echo-profile melania_private_wire_echo.py)
                if [[ "$protected_denial" == yes ]]; then
                  printf '%s\n' greetd-terminal-protected-pam-denial-v1 > payload/login-terminal-protected-pam-denial-profile
                  chmod 0444 payload/login-terminal-protected-pam-denial-profile
                  cc -std=c17 -Wall -Wextra -Werror -DMELANIA_PAM_DIAGNOSTIC_DISTINCT_REJECTION \
                    "$root/melania-native/auth/pam-verifier.c" -lpam -o payload/login-terminal-protected-pam-verifier
                  chmod 0444 payload/login-terminal-protected-pam-verifier
                  install -m 0444 "$root/scripts/qemu-native-protected-pam-preinstall.py" payload/login-terminal-protected-pam-preinstall.py
                  files+=(login-terminal-protected-pam-denial-profile login-terminal-protected-pam-verifier login-terminal-protected-pam-preinstall.py)
                fi
              fi
            fi
          elif [[ "$dual_parked" == yes ]]; then
            printf '%s\n' greetd-terminal-parked-readonly-v1 > payload/login-terminal-parked-profile
            chmod 0444 payload/login-terminal-parked-profile
            install -m 0444 "$root/scripts/qemu-native-terminal-parked-plan.py" payload/login-terminal-parked-plan.py
            files+=(login-terminal-parked-profile login-terminal-parked-plan.py)
          else
            printf '%s\n' greetd-terminal-boot-only > payload/login-terminal-admission-profile
            chmod 0444 payload/login-terminal-admission-profile
            files+=(login-terminal-admission-profile)
          fi
          install -m 0444 "$root/scripts/qemu-native-terminal-root-witness.py" payload/login-terminal-root-witness.py
          install -m 0444 "$root/scripts/qemu-native-terminal-root-supervisor.py" payload/login-terminal-root-supervisor.py
          files+=(login-terminal-root-witness.py login-terminal-root-supervisor.py)
        fi
        if [[ "$dual_prepare" == yes ]]; then
          printf '%s\n' greetd-dual-prepare > payload/login-dual-prepare-profile
          chmod 0444 payload/login-dual-prepare-profile
          files+=(login-dual-prepare-profile)
        fi
      fi
    fi
  fi
fi
(cd payload && sha256sum "${files[@]}" > SHA256SUMS)
cp payload/SHA256SUMS "$report/payload.sha256"
printf '%s\n' "$image_hash" > "$report/cloud-image.sha256"
iso_ownership=()
if [[ "$admission" == yes ]]; then
  # The host runner is unprivileged. Record root ownership in the new
  # read-only ISO instead of inheriting the host UID via Rock Ridge.
  iso_ownership=(-uid 0 -gid 0)
fi
genisoimage -quiet -R -J "${iso_ownership[@]}" -V MELANIA_PKG -o payload.iso payload
cat > meta-data <<'YAML'
instance-id: melania-diagnostic-package-vm
local-hostname: melania-package-qemu
YAML
cat > user-data <<'YAML'
#cloud-config
growpart:
  mode: auto
  devices: ["/"]
resize_rootfs: true
ssh_pwauth: false
package_update: false
package_upgrade: false
runcmd:
  - [bash, -c, 'code=0; mkdir -p /mnt/melania-native-package; mount -t iso9660 -o ro /dev/disk/by-label/MELANIA_PKG /mnt/melania-native-package && MELANIA_QEMU_INSTALLED_NATIVE=YES_DISPOSABLE_QEMU bash /mnt/melania-native-package/guest.sh > /dev/ttyS0 2>&1 || code=$?; echo MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=$code > /dev/ttyS0; sync; poweroff -f']
YAML
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  # The packaged service stays masked; the disposable guest starts a
  # dedicated transient service with its own immutable PAM fixture command.
  awk '
    /^runcmd:$/ { print "bootcmd:"; print "  - [systemctl, mask, --runtime, greetd.service]" }
    { print }
  ' user-data > user-data.login
  mv user-data.login user-data
fi
cloud-localds seed.iso user-data meta-data
status=0
watchdog=(timeout --signal=TERM --kill-after=10s 1200s)
if [[ "$login_mode" == YES_DISPOSABLE_QEMU &&
      ( "$login_load" == startup-refusal || "$login_load" == runtime-incomplete ) ]]; then
  watchdog=(python3 "$root/scripts/watch-qemu-package-refusal.py" --serial "$report/serial.log"
    --receipt "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" --)
fi
display_device=(-vga virtio)
if [[ "$dual_admission" == yes ]]; then
  display_device=(-vga none -device virtio-gpu-pci,id=melania-dual-greetd,max_outputs=2)
fi
wire_qmp=()
wire_echo=()
watcher_echo=()
if [[ "$private_wire" == yes ]]; then
  wire_qmp=(-qmp "unix:$work/private-wire.qmp,server=on,wait=off")
  if [[ "$optical_echo" == yes ]]; then
    wire_echo=(-device virtio-serial-pci,id=wireecho
      -chardev "socket,id=wireecho,path=$work/private-wire.echo,server=on,wait=off"
      -device virtserialport,bus=wireecho.0,chardev=wireecho,name=org.melania.private-wire-optics)
    watcher_echo=(--optical-echo "$work/private-wire.echo")
    [[ "$protected_denial" == no ]] || watcher_echo+=(--protected-denial)
  fi
  watchdog=(python3 "$root/scripts/watch-qemu-installed-private-lock.py"
    --serial "$report/serial.log" --qmp "$work/private-wire.qmp" --report "$report" "${watcher_echo[@]}" --)
fi
"${watchdog[@]}" qemu-system-x86_64 \
  -nodefaults -machine q35,accel=tcg -cpu max -smp 2 -m 3072 \
  -display none "${display_device[@]}" -serial "file:$report/serial.log" -monitor none -no-reboot "${wire_qmp[@]}" "${wire_echo[@]}" \
  -device qemu-xhci,id=melania-usb -device usb-kbd,bus=melania-usb.0 \
  -device usb-tablet,bus=melania-usb.0 -device virtio-scsi-pci,id=scsi \
  -drive if=none,file=overlay.qcow2,id=rootdisk,format=qcow2 -device scsi-hd,drive=rootdisk \
  -drive if=none,file=seed.iso,id=seed,format=raw,media=cdrom -device scsi-cd,drive=seed \
  -drive if=none,file=payload.iso,id=payload,format=raw,media=cdrom -device scsi-cd,drive=payload \
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0 || status=$?
[[ -s "$report/serial.log" ]] || die 'Guest produced no serial evidence'
sed 's/\r$//' "$report/serial.log" > "$report/serial.normalized.log"
((status==0)) || die "QEMU failed with status $status; inspect serial evidence"
normalized="$report/serial.normalized.log"
if [[ "$private_wire" == yes ]]; then
  [[ -s "$report/private-wire-optical-receipt.json" &&
     "$(grep -Fc "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" "$normalized")" == 1 &&
     "$(grep -Fc 'MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_BLACK_CAPTURE_READY=' "$normalized")" == 1 ]] ||
    die 'No independently authenticated live wire and optical termination receipt'
  if [[ "$optical_echo" == yes ]]; then
    [[ "$(grep -Fc 'MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_ECHO_ACCEPTED=' "$normalized")" == 1 ]] ||
      die 'No exact same-run non-secret optical echo accepted'
    printf '%s\n' 'MELANIA_QEMU_INSTALLED_PRIVATE_LOCK_OPTICAL_ECHO=true'
    if [[ "$protected_denial" == yes ]]; then
      [[ "$(grep -Fc 'MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_PROTECTED_PAM_WRONG_PASSWORD_HELD=' "$normalized")" == 1 ]] ||
        die 'No scoped real protected PAM rejection on live black'
      printf '%s\n' 'MELANIA_QEMU_INSTALLED_PRIVATE_LOCK_PROTECTED_PAM_DENIAL=true'
    fi
  fi
  printf '%s\n' 'MELANIA_QEMU_INSTALLED_PRIVATE_LOCK_WIRE_QMP_HELD=true'
  exit 0
fi

proof=MELANIA_QEMU_INSTALLED_NATIVE_KMS_RETURNED=true
if [[ "$login_mode" == YES_DISPOSABLE_QEMU ]]; then
  proof=MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true
  if [[ "$login_load" == startup-refusal ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No exact packaged startup refusal and fresh Labwc login observed'
  elif [[ "$dual_terminal" == yes ]]; then
    ! grep -Eq '^MELANIA_NATIVE_WAYLAND_SOCKET_READY=|^MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_(SUBMIT|COMMIT|FLIP|SCANOUT)|^MELANIA_QEMU_DM_GREETD_DUAL_THEN_LABWC_PASS=true$' "$normalized" ||
      die 'Ordinary compositor or tagged scanout evidence in the terminal-only run'
    awk '
      /^MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2$/ { boot=NR; b++ }
      /^MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true$/ { blocked=NR; k++ }
      /^MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ORIGINAL_CONSOLE_RELEASED=true$/ { released=NR; v++ }
      /^MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_PINNED=/ { pin=NR; p++; pin_id=$0; sub(/^.*PINNED=/,"",pin_id); sub(/ .*/,"",pin_id) }
      /^MELANIA_QEMU_DM_TERMINAL_ROOT_STARTUP_NO_LISTENER=/ { held=NR; h++; first=$0; sub(/^.*NO_LISTENER=/,"",first) }
      /^MELANIA_QEMU_DM_TERMINAL_ROOT_STOP_ISSUED=/ { stop=NR; s++; handoff=$0; sub(/^.*STOP_ISSUED=/,"",handoff) }
      /^MELANIA_QEMU_DM_TERMINAL_ROOT_PROCESS_REAPED=/ { reaped=NR; r++; last=$0; sub(/^.*PROCESS_REAPED=/,"",last) }
      /^MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_GONE=/ { gone=NR; g++; gone_id=$0; sub(/^.*GONE=/,"",gone_id) }
      /^MELANIA_QEMU_DM_TERMINAL_ROOT_OUTER_CONSOLE_ONE=/ { console=NR; c++; console_id=$0; sub(/^.*ONE=/,"",console_id) }
      /^MELANIA_QEMU_DM_GREETD_TERMINAL_THEN_LABWC_PASS=true$/ { labwc=NR; l++ }
      END { split(first,parts," "); exit !(b==1 && k==1 && v==1 && boot<blocked && blocked<released &&
                  p==1 && h==1 && s==1 && r==1 && g==1 && c==1 && l==1 &&
                  first==handoff && first==last && parts[1]==pin_id && pin_id==gone_id && gone_id==console_id &&
                  pin<held && held<stop && stop<reaped && reaped<gone && gone<console && console<labwc) }
    ' "$normalized" || die 'Wrong terminal root process/retirement proof order'
    if [[ "$dual_tagged" == yes ]]; then
      ! grep -Eq '^MELANIA_NATIVE_QEMU_GREETD_TAGGED_QUARANTINED=true$|^MELANIA_NATIVE_QEMU_GREETD_PARKED_READBACK_AND_RETURN_DENIED=' "$normalized" ||
        die 'Tagged terminal attempted a read-only or quarantined path'
      awk '
        /^MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_START=/ { a=NR; ac++; start=$0; sub(/^.*START=/,"",start) }
        /^MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_RETURN=/ { b=NR; bc++; turn=$0; sub(/^.*RETURN=/,"",turn) }
        /^MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_RETIRE=/ { c=NR; cc++; retire=$0; sub(/^.*RETIRE=/,"",retire) }
        /^MELANIA_QEMU_DM_TERMINAL_ROOT_PROCESS_REAPED=/ { reaped=NR; pr=$0; sub(/^.*REAPED=/,"",pr) }
        /^MELANIA_NATIVE_QEMU_GREETD_TAGGED_OWNED_SPARES_BLACK=2$/ { spares=NR; sc++ }
        /^MELANIA_NATIVE_QEMU_GREETD_TAGGED_FORWARD_CRTCS=/ { cf=NR; fc++; fs=$0; sub(/^.*CRTCS=/,"",fs) }
        /^MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURN_CRTCS=/ { cr=NR; rc++; cs=$0; sub(/^.*CRTCS=/,"",cs) }
        /^MELANIA_NATIVE_QEMU_GREETD_TAGGED_FORWARD_HELD=/ { f=NR; fh++; forward=$0; sub(/^.*HELD=/,"",forward) }
        /^MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURNED_BOOT=/ { g=NR; gh++; returned=$0; sub(/^.*BOOT=/,"",returned) }
        /^MELANIA_NATIVE_QEMU_GREETD_TAGGED_ORIGINAL_CONSOLE_RELEASED=true$/ { close_at=NR; cl++ }
        /^MELANIA_QEMU_DM_GREETD_TERMINAL_THEN_LABWC_PASS=true$/ { stock=NR }
        /^MELANIA_QEMU_DM_GREETD_TAGGED_THEN_LABWC_PASS=true$/ { complete=NR; cp++ }
        END {
          ns=split(start,st," "); nt=split(turn,tr," "); nh=split(fs,h," ");
          x=st[4]; sub(/^cookie=/,"",x); y=tr[5]; sub(/^returned=/,"",y);
          exit !(ac==1 && bc==1 && cc==1 && fc==1 && rc==1 && fh==1 && gh==1 && cl==1 && cp==1 && sc==1 &&
            a<b && b<c && c<reaped && spares<cf && cf<f && f<cr && cr<g && g<close_at && stock<complete &&
            ns==4 && nt==5 && nh==2 && h[1]!=h[2] && h[1] ~ /^[0-9a-f]+$/ && h[2] ~ /^[0-9a-f]+$/ &&
            h[1] !~ /^0+$/ && h[2] !~ /^0+$/ && fs==cs && start==forward && turn==retire && turn==returned &&
            st[1]==tr[1] && st[2]==tr[2] && st[3]==tr[3] && pr==st[1] " " st[2] &&
            length(x)==16 && length(y)==16 && x ~ /^[a-f0-9]+$/ && y ~ /^[a-f0-9]+$/ &&
            x!=y && tr[4]=="forward=" x)
        }
      ' "$normalized" || die 'Missing strict tagged forward/return and same-console cold retirement evidence'
    fi
    if [[ "$dual_parked" == yes ]]; then
      awk '
        /^MELANIA_QEMU_DM_TERMINAL_PARKED_START_ISSUED=/ { a=NR; ac++; start=$0; sub(/^.*ISSUED=/,"",start) }
        /^MELANIA_NATIVE_QEMU_GREETD_PARKED_READBACK_AND_RETURN_DENIED=/ { b=NR; bc++; readback=$0; sub(/^.*DENIED=/,"",readback) }
        /^MELANIA_QEMU_DM_TERMINAL_PARKED_RETURN=DENIED_NO_OWNED_ALTERNATE_KERNEL_COMPLETION / { c=NR; cc++; denied=$0; sub(/^.*COMPLETION /,"",denied) }
        /^MELANIA_QEMU_DM_TERMINAL_ROOT_STOP_ISSUED=/ { d=NR; stop=$0; sub(/^.*ISSUED=/,"",stop) }
        END { split(start,parts," ");
          exit !(ac==1 && bc==1 && cc==1 && a<c && c<d && start==readback && start==denied &&
            stop==parts[1] " " parts[2] && parts[3] ~ /^start=[a-f0-9]+$/ && length(parts[3])==22) }
      ' "$normalized" || die 'Missing exact parked readback, no-kernel-return denial or separate cleanup'
    fi
  elif [[ "$dual_admission" == yes ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_GREETD_DUAL_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No dual startup/readback, native retirement and fresh Labwc login observed'
  elif [[ "$login_load" == runtime-incomplete ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true' "$normalized")" == 1 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 0 &&
       "$(grep -Fxc 'MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true' "$normalized")" == 0 ]] ||
      die 'No exact installed runtime failure and fresh Labwc login observed'
  else
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true' "$normalized")" == 1 ]] ||
      die 'No authenticated native and Labwc sequence observed'
  fi
  if [[ "$admission" == yes && "$dual_terminal" == no ]]; then
    awk -v dual="$dual_admission" '
      /^MELANIA_QEMU_DM_GREETD_DUAL_ROOT_SHUTDOWN=/ { shutdown=NR; h++ }
      /^MELANIA_QEMU_DM_ROOT_RUNTIME_PINNED=/ { pinned=NR; p++ }
      /^MELANIA_QEMU_DM_ADMISSION_GET_SESSION_BY_PID=/ { session=NR; s++ }
      /^MELANIA_QEMU_DM_ADMISSION_ONLY_LOCK_NOT_STARTED=true$/ { observed=NR; o++ }
      /^MELANIA_QEMU_DM_ROOT_RUNTIME_RETIRED=/ { retired=NR; r++ }
      /^MELANIA_QEMU_DM_ROOT_NATIVE_SESSION_GONE=/ { gone=NR; g++ }
      /^MELANIA_QEMU_DM_RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true$/ && dual=="no" { labwc=NR; l++ }
      /^MELANIA_QEMU_DM_GREETD_DUAL_THEN_LABWC_PASS=true$/ && dual=="yes" { labwc=NR; l++ }
      END { exit !((dual=="no" ? h==0 : h==1 && observed<shutdown && shutdown<retired) && p==1 && s==1 && o==1 && r==1 && g==1 && l==1 &&
                  pinned<session && session<observed && observed<retired && retired<gone && gone<labwc) }
    ' "$normalized" || die 'No exact admission-only witness before verified retirement/fresh Labwc login'
  fi
  if [[ "$dual_prepare" == yes ]]; then
    awk '
      /^MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2$/ { boot=NR; b++ }
      /^MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_SPARES_PREPARED_OFFSCREEN=2$/ { prepared=NR; p++ }
      /^MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true$/ { idle=NR; i++ }
      /^MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_CONSUMED=true$/ { restored=NR; r++ }
      /^MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_RELEASED=true$/ { released=NR; l++ }
      /^MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_(SUBMIT|COMMIT|FLIP|SCANOUT)/ { bad=1 }
      END {exit !(b==1 && p==1 && i==1 && r==1 && l==1 && !bad &&
                  boot<prepared && prepared<idle && idle<restored && restored<released)}
    ' "$normalized" || die 'No exact offscreen pair before unchanged console retirement'
  elif grep -Fq 'MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_SPARES_PREPARED_OFFSCREEN=' "$normalized"; then
    die 'Offscreen tagged preparation unexpectedly ran in the stock profile'
  fi
  if [[ "$login_load" == persistent ]]; then
    [[ "$(grep -Fxc 'MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true' "$normalized")" == 1 ]] ||
      die 'No authenticated persistent workload and quiet interval observed'
  fi
  if [[ -n "$previous" ]]; then
    awk -v old="$previous_commit $previous_version" -v new="$source_sha $deb_version" '
      $0=="MELANIA_QEMU_DM_ARCHIVE_BEFORE_VERIFIED=" old {before=NR; b++}
      $0=="MELANIA_QEMU_DM_ARCHIVE_UPGRADE_VERIFIED=" new {upgrade=NR; u++}
      /^MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true$/ {login=NR; l++}
      $0=="MELANIA_QEMU_DM_ARCHIVE_DOWNGRADE_VERIFIED=" old {down=NR; d++}
      /^MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true$/ {returned=NR; r++}
      END {exit !(b==1 && u==1 && l==1 && d==1 && r==1 &&
                  before<upgrade && upgrade<login && login<down && down<returned)}
    ' "$normalized" || die 'No ordered authenticated native package upgrade and downgrade observed'
  fi
fi
for marker in "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version" \
              'MELANIA_QEMU_INSTALLED_NATIVE_NON_VT_REFUSED=true' "$proof" \
              'MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0'; do
  [[ "$(grep -Fxc "$marker" "$normalized")" == 1 ]] || die "Missing exact guest evidence: $marker"
done
! grep -Eq '^MELANIA_QEMU_(INSTALLED_NATIVE_FAIL|DM_GUEST_FAIL|DM_SESSION_FAIL)=|Kernel panic' "$normalized" || die 'Guest failure marker present'
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_PACKAGE_RUNTIME_PASS=true'
