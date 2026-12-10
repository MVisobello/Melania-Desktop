#!/usr/bin/env python3
"""Dormant absent-only PAM caller for a distinct disposable native test.

No package/stock, positive credential, login release or auth invocation.
"""
import os
from pathlib import Path
import stat
import sys

ISO=Path("/mnt/melania-native-package")
BASE=Path("/run/melania-native-login")
PROFILE="login-terminal-protected-pam-denial-profile"
PROFILE_BYTES=b"greetd-terminal-protected-pam-denial-v1\n"
HELPER_SOURCE="login-terminal-protected-pam-verifier"
POLICY=b"auth requisite pam_unix.so\naccount requisite pam_unix.so\n"
MAX_HELPER=1024*1024


def rooted_dir(path, uid=0):
    fd=os.open(path,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW|os.O_CLOEXEC)
    info=os.fstat(fd)
    if info.st_uid!=uid or info.st_mode&0o022:
        os.close(fd)
        raise ValueError("untrusted fixture directory")
    return fd


def immutable_file(path,maximum):
    fd=os.open(path,os.O_RDONLY|os.O_NONBLOCK|os.O_NOFOLLOW|os.O_CLOEXEC)
    with os.fdopen(fd,"rb") as stream:
        m=os.fstat(stream.fileno())
        if (not stat.S_ISREG(m.st_mode) or m.st_uid!=0 or stat.S_IMODE(m.st_mode)!=0o444 or
                not os.fstatvfs(stream.fileno()).f_flag&os.ST_RDONLY or not 0<m.st_size<=maximum):
            raise ValueError("untrusted immutable fixture file")
        data=stream.read(maximum+1)
    if len(data)!=m.st_size:
        raise ValueError("changed immutable fixture file")
    return data


def absent(parent,name):
    try:
        os.stat(name,dir_fd=parent,follow_symlinks=False)
    except FileNotFoundError:
        return
    raise FileExistsError("protected PAM destination is not absent")


def sealed_write(parent,name,data,mode):
    fd=os.open(name,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,mode,dir_fd=parent)
    try:
        with os.fdopen(fd,"wb") as stream:
            os.fchmod(stream.fileno(),mode)
            stream.write(data)
    except BaseException:
        os.unlink(name,dir_fd=parent)
        raise


def install_pair(helper_dir,policy_dir,elf):
    if not elf.startswith(b"\x7fELF\x02\x01\x01") or not 64<=len(elf)<=MAX_HELPER or elf[18:20]!=b"\x3e\x00":
        raise ValueError("fixture helper must be a bounded x86-64 ELF")
    absent(helper_dir,"pam-verifier")
    absent(policy_dir,"melania-native-lock")
    sealed_write(helper_dir,"pam-verifier",elf,0o755)
    try:
        sealed_write(policy_dir,"melania-native-lock",POLICY,0o644)
    except BaseException:
        os.unlink("pam-verifier",dir_fd=helper_dir)
        raise


def main():
    if len(sys.argv)!=1 or os.geteuid()!=0 or not os.statvfs(ISO).f_flag&os.ST_RDONLY:
        raise ValueError("protected PAM provisioning requires exact disposable root media")
    base=rooted_dir(BASE)
    try:
        marker=os.stat("DISPOSABLE",dir_fd=base,follow_symlinks=False)
        if not stat.S_ISREG(marker.st_mode) or marker.st_uid!=0 or marker.st_mode&0o022:
            raise ValueError("protected PAM fixture requires existing disposable root marker")
    finally:
        os.close(base)
    dmi=Path("/sys/class/dmi/id")
    system=" ".join((dmi/name).read_text() for name in ("sys_vendor","product_name"))
    if not any(marker in system for marker in ("QEMU","Bochs","KVM")):
        raise ValueError("protected PAM fixture requires disposable QEMU")
    if immutable_file(ISO/PROFILE,len(PROFILE_BYTES))!=PROFILE_BYTES:
        raise ValueError("protected PAM fixture profile does not match")
    elf=immutable_file(ISO/HELPER_SOURCE,MAX_HELPER)
    libexec=rooted_dir("/usr/libexec")
    try:
        try:
            os.mkdir("melania",0o755,dir_fd=libexec)
        except FileExistsError:
            pass
        helper_dir=rooted_dir("/usr/libexec/melania")
        try:
            policy_dir=rooted_dir("/etc/pam.d")
            try:
                install_pair(helper_dir,policy_dir,elf)
            finally:
                os.close(policy_dir)
        finally:
            os.close(helper_dir)
    finally:
        os.close(libexec)
    print("MELANIA_QEMU_PROTECTED_PAM_HELPER_PROVISIONED_ABSENT_ONLY=true",flush=True)


if __name__=="__main__":
    try:
        main()
    except (OSError,ValueError) as error:
        print(f"Protected fixture PAM provisioning refused: {error}",file=sys.stderr)
        raise SystemExit(78)
