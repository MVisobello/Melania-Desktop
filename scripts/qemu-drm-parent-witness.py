"""Read-only rehearsal of PCI parent custody. No runtime entry point."""
from pathlib import Path
import os
import re


class Refused(RuntimeError):
    pass


DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC


def identity(fd):
    entry = os.fstat(fd)
    return entry.st_dev, entry.st_ino


class ParentWitness:
    def __init__(self, path, alias):
        self.path, self.alias = Path(path), Path(alias)
        self.fd = os.open(self.path, DIR)
        self.next = "before"

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.next = None
        os.close(self.fd)

    def verify(self, phase):
        allowed = {"before": "gap", "gap": "after", "after": None}
        expected, self.next = self.next, None
        if phase != expected or phase not in allowed:
            raise Refused("missing or repeated custody phase")
        try:
            if self.alias.resolve(strict=True) != self.path or self.path.resolve(strict=True) != self.path:
                raise Refused("PCI parent path changed")
            current = os.open(self.path, DIR)
            try:
                if identity(current) != identity(self.fd):
                    raise Refused("pinned PCI parent was replaced")
                for fd in (self.fd, current):
                    for name, value in (("vendor", b"0x1af4\n"), ("device", b"0x1050\n")):
                        attribute = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=fd)
                        try:
                            if os.read(attribute, 64) != value:
                                raise Refused("wrong virtual PCI parent")
                        finally:
                            os.close(attribute)
                try:
                    driver = os.readlink("driver", dir_fd=self.fd)
                except FileNotFoundError:
                    driver = None
                if phase == "gap":
                    if driver is not None:
                        raise Refused("driver is still bound")
                elif driver is None or not re.fullmatch(r"(?:[.][.]/)+bus/pci/drivers/virtio-pci", driver):
                    raise Refused("unexpected bound driver")
                elif (self.path / "driver").resolve(strict=True) != self.path.parents[2] / "bus/pci/drivers/virtio-pci":
                    raise Refused("bound driver target is not canonical")
                if not os.path.samestat(os.fstat(self.fd), self.path.stat(follow_symlinks=False)):
                    raise Refused("PCI parent changed while observing driver link")
            finally:
                os.close(current)
        except OSError as error:
            raise Refused("pinned PCI parent is not independently observable") from error
        self.next = allowed[phase]
