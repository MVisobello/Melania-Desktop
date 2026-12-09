"""Unwired root no-listener *startup* witness, derived from injected reads.

This module never scans /proc, opens a pidfd or device, invokes logind, creates
a socket, observes retirement, or authorizes fallback. The future immutable
disposable observer supplies actual bounded reads, the old Greetd/logind
verifier, one live pidfd and separately established FD metadata. A nomination
names only a candidate, not evidence. Labels here are not runtime markers.
"""
from dataclasses import dataclass
import re
import stat

NATIVE = "/usr/lib/melania-native-diagnostic/melania-native"
UNIX_HEADER = ["Num", "RefCount", "Protocol", "Flags", "Type", "St", "Inode", "Path"]
MAX_UNIX_BYTES = 192 * 1024
MAX_FDS = 256
_ID = re.compile(r"[A-Za-z0-9]{1,64}")
_NETNS = re.compile(r"net:\[[1-9][0-9]{0,19}\]")
_CARD = re.compile(r"/dev/dri/card[0-9]{1,4}")


def nomination(data, *, owner, mode, expected_uid):
    if (expected_uid < 1000 or owner != expected_uid or not stat.S_ISREG(mode)
            or stat.S_IMODE(mode) != 0o600):
        raise ValueError("unsafe terminal process nomination")
    match = re.fullmatch(rb"([1-9][0-9]{0,9})\n", data)
    if not match or not 1 < (pid := int(match[1])) <= 2**31 - 1:
        raise ValueError("terminal startup nomination contains only an exact PID")
    return pid


@dataclass(frozen=True)
class KernelSample:
    pid: int
    # From the already pinned pidfd and verifier. File-number/path checks do
    # not attest an OFD or any framebuffer ownership.
    uid_quad: tuple[int, int, int, int]
    exe: str
    cgroups: tuple[str, ...]
    active_vt: str
    backend_config_logind: bool
    process_namespace: str
    table_namespace: str
    primary_fds: tuple[tuple[int, str, int, int, int, int], ...]  # fd, path, opened/named st_mode and st_rdev
    socket_fds: tuple[tuple[int, int], ...]             # descriptor, socket inode
    # Only inodes independently verified in bounded typed non-Unix tables
    # (e.g. expected udev netlink). Missing/unclassified is not evidence.
    non_unix_inodes: frozenset[int]
    # Source must lstat each exact native runtime socket and its .lock; any
    # existing entry is supplied, even a symlink or an unrelated owner.
    checked_native_paths: frozenset[str]
    existing_native_paths: tuple[str, ...]
    unix_table: bytes


@dataclass(frozen=True)
class StartupNoListenerObservation:
    pid: int
    uid: int
    session: str
    object_path: str
    primary_node: str
    namespace: str


def _unix_table(raw):
    if not raw or len(raw) > MAX_UNIX_BYTES or not raw.endswith(b"\n") or b"\x00" in raw:
        raise ValueError("unreadable or over-limit UNIX table")
    rows = raw.decode("utf-8", errors="strict").split("\n")[:-1]
    if len(rows) > 1024 or rows[0].split() != UNIX_HEADER:
        raise ValueError("unexpected UNIX table header or count")
    entries = {}
    for row in rows[1:]:
        fields = row.split(maxsplit=7)
        if len(fields) not in (7, 8):
            raise ValueError("incomplete UNIX socket record")
        address, refs, proto, flags, kind, state, inode = fields[:7]
        if (not re.fullmatch(r"[a-fA-F0-9]{8,16}:", address) or
                any(not re.fullmatch(r"[a-fA-F0-9]{8}", n) for n in (refs, proto, flags)) or
                not re.fullmatch(r"[a-fA-F0-9]{4}", kind) or
                not re.fullmatch(r"[a-fA-F0-9]{2}", state) or
                not re.fullmatch(r"[0-9]{1,20}", inode)):
            raise ValueError("malformed UNIX socket record")
        # A kernel row with no inode cannot be joined to any process FD.
        # It may still reveal a forbidden native pathname.
        number = int(inode)
        if number and number in entries:
            raise ValueError("ambiguous UNIX socket inode")
        name = fields[7] if len(fields) == 8 else ""
        entries[number if number else ("kernel", len(entries))] = (int(flags, 16), kind, state, name)
    return entries


def native_paths(uid):
    return frozenset(f"/run/user/{uid}/melania-native-seat-{i}{suffix}"
                     for i in range(1,9) for suffix in ("",".lock"))


def _pin(sample, pid, uid, session, namespace):
    if (sample.pid != pid or sample.uid_quad != (uid,) * 4 or sample.exe != NATIVE or
            sample.cgroups != (f"0::/user.slice/user-{uid}.slice/session-{session}.scope",) or
            sample.active_vt != "tty1" or not sample.backend_config_logind or
            sample.process_namespace != namespace or sample.table_namespace != namespace or
            sample.checked_native_paths != native_paths(uid) or sample.existing_native_paths):
        raise ValueError("terminal process/seat/namespace or native path is not pinned")
    if (not (0 < len(sample.primary_fds) <= MAX_FDS) or len(sample.socket_fds) > MAX_FDS or
            len(sample.primary_fds) + len(sample.socket_fds) > MAX_FDS or
            len(sample.non_unix_inodes) > MAX_FDS):
        raise ValueError("unexpected descriptor count")
    drm = set()
    descriptors = set()
    for fd, path, opened_mode, named_mode, opened, named in sample.primary_fds:
        if (not 0 <= fd <= 2**31 - 1 or fd in descriptors or not _CARD.fullmatch(path) or
                not stat.S_ISCHR(opened_mode) or not stat.S_ISCHR(named_mode) or
                opened <= 0 or opened != named):
            raise ValueError("invalid pinned DRM descriptor")
        descriptors.add(fd)
        drm.add((path, opened))
    if len(drm) != 1:
        raise ValueError("not exactly one registered DRM primary device")
    table = _unix_table(sample.unix_table)
    native_path = re.compile(rf"/run/user/{uid}/melania-native-seat-[1-8](?:\.lock)?(?: .*)?")
    if any(native_path.fullmatch(row[3]) for row in table.values()):
        raise ValueError("native listener pathname remains in kernel namespace")
    inodes = set()
    unix_owned = {}
    for fd, ino in sample.socket_fds:
        if not 0 <= fd <= 2**31 - 1 or fd in descriptors or not 0 < ino < 2**64:
            raise ValueError("invalid process socket descriptor")
        descriptors.add(fd)
        inodes.add(ino)
        if ino not in table:
            if ino not in sample.non_unix_inodes:
                raise ValueError("unclassified process socket")
            continue
        if ino in sample.non_unix_inodes:
            raise ValueError("process socket has conflicting table identity")
        flags, kind, state, name = table[ino]
        if flags & 0x10000:
            raise ValueError("terminal process owns a UNIX listener")
        unix_owned[ino] = (flags, kind, state, name)
    if not sample.non_unix_inodes <= inodes:
        raise ValueError("expected non-Unix sockets not held by process")
    return (next(iter(drm))[0], tuple(sorted(sample.primary_fds)), tuple(sorted(sample.socket_fds)),
            sample.non_unix_inodes, tuple(sorted(unix_owned.items())))


def observe_startup(*, pid, uid, session, namespace, deadline, now, live_pidfd,
                    read_sample, verify_authoritative_session):
    """Call the old verifier with (pid, uid, session), twice on live pidfd.

    Its preexisting GetSessionByPID/GetSession/GetSeat checks are needed:
    the observation is not separately authoritative, even with no socket.
    """
    if not 1 < pid <= 2**31 - 1 or uid < 1000 or not _ID.fullmatch(session) or not _NETNS.fullmatch(namespace):
        raise ValueError("unexpected terminal worker identity")
    def guard():
        if now() >= deadline or not live_pidfd():
            raise ValueError("terminal worker lifetime not current")
    guard()
    first = _pin(read_sample(), pid, uid, session, namespace)
    guard()
    sid = verify_authoritative_session(pid, uid, session)
    guard()
    second = _pin(read_sample(), pid, uid, session, namespace)
    guard()
    sid_again = verify_authoritative_session(pid, uid, session)
    guard()
    if first != second or sid != sid_again or not re.fullmatch(r"/org/freedesktop/login1/session/[A-Za-z0-9_]+", sid):
        raise ValueError("terminal startup snapshot changed")
    return StartupNoListenerObservation(pid, uid, session, sid, first[0], namespace)


@dataclass(frozen=True)
class VerifiedDisposablePin:
    # Produced only by the future immutable root Greetd observer after DMI,
    # read-only media/profile, real nonroot active scope and original pidfd
    # are verified. No selector or producer is introduced by this module.
    pid: int
    uid: int
    session: str
    namespace: str
    primary_node: str


class BoundedInspectionReads:
    """Small pathname backend for the independent read-only inspector.

    Not an authority. The isolated test mirrors all target pathnames under a
    temporary directory. The caller must pass the original root-proven pin and
    its same live pidfd callback before any pathname is inspected.
    """
    def read(self, path, limit):
        import os
        fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
                raise ValueError("unexpected proc evidence file type")
            content = stream.read(limit+1)
        if len(content)>limit:
            raise ValueError("proc evidence file exceeds bound")
        return content

    def entries(self, path, limit):
        import os
        with os.scandir(path) as cursor:
            for index, entry in enumerate(cursor):
                if index>=limit:
                    raise ValueError("too many proc descriptors to attest")
                yield entry.name

    def link(self, path):
        import os
        value=os.readlink(path)
        if len(value)>4096:
            raise ValueError("unexpected proc link length")
        return value

    def stat(self, path):
        import os
        return os.stat(path)

    def exists(self, path):
        import os
        try:
            os.lstat(path)
            return True
        except FileNotFoundError:
            return False


def _netlink_inodes(raw):
    """Only the expected udev/routing protocols are eligible for classification.

    A future actual guest trace must establish their exact presence. An
    unknown non-Unix FD remains unclassified and cannot pass the witness.
    """
    if not raw or len(raw)>MAX_UNIX_BYTES or not raw.endswith(b"\n") or b"\x00" in raw:
        raise ValueError("over-limit or unreadable netlink evidence")
    rows=raw.decode("ascii").splitlines()
    if (len(rows)>1024 or rows[0].split()!=
            ["sk","Eth","Pid","Groups","Rmem","Wmem","Dump","Locks","Drops","Inode"]):
        raise ValueError("unexpected netlink table schema")
    classified=set()
    seen=set()
    for row in rows[1:]:
        fields=row.split()
        if (len(fields)!=10 or not fields[1].isdigit() or
                not re.fullmatch(r"[0-9]{1,20}",fields[-1])):
            raise ValueError("malformed netlink table record")
        proto,inode=int(fields[1]),int(fields[-1])
        # Kernel sockets may have no userspace inode. They cannot
        # classify a held process descriptor, even on a known protocol.
        if inode==0:
            continue
        if not 0<inode<2**64 or inode in seen:
            raise ValueError("ambiguous netlink inode")
        seen.add(inode)
        if proto in (0,15):  # NETLINK_ROUTE and NETLINK_KOBJECT_UEVENT
            classified.add(inode)
    return classified


def collect_kernel_sample(*, pin, verify_root_disposable_pin, current_pidfd, deadline, now, reads):
    """Collect just the supplied process's read-only facts; never a selector.

    verify_root_disposable_pin() must freshly return the same external pin
    for this root-only disposable observation, not merely an env flag.
    The authoritative session observer separately verifies logind both times.
    """
    if (not isinstance(pin,VerifiedDisposablePin) or not 1<pin.pid<=2**31-1 or
            pin.uid<1000 or not _ID.fullmatch(pin.session) or
            not _NETNS.fullmatch(pin.namespace) or not _CARD.fullmatch(pin.primary_node)):
        raise ValueError("missing exact verified disposable process identity")

    def guard(*, verify_context=False):
        if now()>=deadline or not current_pidfd():
            raise ValueError("pinned disposable process is not current")
        if verify_context:
            if verify_root_disposable_pin()!=pin:
                raise ValueError("unverified root disposable inspection context")
            if now()>=deadline or not current_pidfd():
                raise ValueError("process changed while verifying disposable inspection context")

    proc=f"/proc/{pin.pid}"
    guard(verify_context=True)
    before_namespace=reads.link(f"{proc}/ns/net")
    if before_namespace!=pin.namespace:
        raise ValueError("foreign process network namespace")
    exe=reads.link(f"{proc}/exe")
    status=reads.read(f"{proc}/status",16384).decode("ascii").splitlines()
    allowed_uids=[row.split()[1:] for row in status if row.startswith("Uid:")]
    cgroups=tuple(reads.read(f"{proc}/cgroup",4096).decode("ascii").splitlines())
    expected_cgroup=(f"0::/user.slice/user-{pin.uid}.slice/session-{pin.session}.scope",)
    if (exe!=NATIVE or allowed_uids!=[[str(pin.uid)]*4] or cgroups!=expected_cgroup):
        raise ValueError("process changed before descriptor inspection")
    env=reads.read(f"{proc}/environ",16384)
    if not env.endswith(b"\x00"):
        raise ValueError("invalid bounded runtime environment framing")
    named_backend=[part for part in env.split(b"\x00") if part.startswith(b"LIBSEAT_BACKEND=")]
    blocked=(b"MELANIA_NATIVE_LOCK_WIRE",b"MELANIA_NATIVE_TRUSTED_LOCK_PID",
             b"MELANIA_NATIVE_QEMU_ORDINARY_LOCK",b"MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL")
    if named_backend!=[b"LIBSEAT_BACKEND=logind"] or any(
            part.startswith(blocked) for part in env.split(b"\x00")):
        raise ValueError("unexpected terminal backend config")
    # Process-only sockets and exact DRM nodes: other process FDs are not
    # stat/open'd, and character equipment is never opened by this observer.
    cards=[]
    sockets=[]
    for name in reads.entries(f"{proc}/fd",MAX_FDS):
        guard()
        if not re.fullmatch(r"(?:0|[1-9][0-9]{0,9})",name) or int(name)>2**31-1:
            raise ValueError("unexpected proc descriptor name")
        fd=int(name)
        path=f"{proc}/fd/{fd}"
        target=reads.link(path)
        socket=re.fullmatch(r"socket:\[([1-9][0-9]{0,19})\]",target)
        if socket:
            sockets.append((fd,int(socket[1])))
        elif target.startswith("/dev/dri/card"):
            if target!=pin.primary_node:
                raise ValueError("unowned/changed primary DRM node under nominee")
            opened,named=reads.stat(path),reads.stat(target)
            cards.append((fd,target,opened.st_mode,named.st_mode,opened.st_rdev,named.st_rdev))
    guard()
    unix=reads.read(f"{proc}/net/unix",MAX_UNIX_BYTES)
    observed_unix=_unix_table(unix)
    owned={ino for _,ino in sockets}
    needs_classification=owned-observed_unix.keys()
    netlink=frozenset()
    if needs_classification:
        netlink=frozenset(needs_classification & _netlink_inodes(reads.read(f"{proc}/net/netlink",MAX_UNIX_BYTES)))
        if netlink!=needs_classification:
            raise ValueError("unknown non-Unix descriptor ownership")
    checked=native_paths(pin.uid)
    existing=tuple(sorted(name for name in checked if reads.exists(name)))
    active=reads.read("/sys/class/tty/tty0/active",16).decode("ascii").strip()
    after_namespace=reads.link(f"{proc}/ns/net")
    if after_namespace!=before_namespace:
        raise ValueError("network namespace changed during table reads")
    guard(verify_context=True)
    return KernelSample(pin.pid,(pin.uid,)*4,exe,cgroups,active,True,after_namespace,before_namespace,
                        tuple(cards),tuple(sockets),netlink,checked,existing,unix)
