"""Root-confirmed read-only Greetd start preflight; no path to tagged return.

Intentionally separate from the proven boot-only supervisor. No main entry,
privileged read or file writer is installed by this module. The upcoming
fixture has to supply the existing root observer's exact pin and perform an
actual same-worker readback, then its old independently verified console
retirement. A data receipt here can never grant a kernel operation.
"""
from dataclasses import dataclass
import re

PROFILE_FILE="login-terminal-parked-profile"
PROFILE_BYTES=b"greetd-terminal-parked-readonly-v1\n"
START_FILE="greetd-terminal-parked-start"
RETURN_FILE="greetd-terminal-parked-return"


@dataclass(frozen=True)
class StartWitness:
    session:str
    pid:int
    challenge:int

    def encode(self):
        return f"start-v1 {self.session} {self.pid} {self.challenge:016x}\n".encode("ascii")


def preflight(*, profile, root_readonly, confirmed_pin, current_pin,
              challenge, start_exists, return_exists, now, deadline):
    """No hardware/root evidence is synthesized: all evidence is injected.

    The established root witness must remain current across preflight and
    root-owned publication, and a future writer must use the exclusive root
    directory and no-overwrite publication. Shell/child stdout is not proof.
    """
    if (not root_readonly or profile!=PROFILE_BYTES or confirmed_pin is None or
            current_pin()!=confirmed_pin or not now()<deadline or start_exists() or return_exists()):
        raise ValueError("read-only parked startup requires exclusive exact profile and current root pin")
    if (not re.fullmatch(r"[A-Za-z0-9]{1,64}",confirmed_pin.session) or
            type(confirmed_pin.pid) is not int or not 1<confirmed_pin.pid<2**31 or
            type(challenge) is not int or not 0<challenge<2**64):
        raise ValueError("invalid read-only parked identity or challenge")
    # Even a fresh caller must not tolerate stale root phase files or an
    # identity transition observed between separate checks.
    if current_pin()!=confirmed_pin or not now()<deadline or start_exists() or return_exists():
        raise ValueError("read-only parked scope changed during preflight")
    return StartWitness(confirmed_pin.session,confirmed_pin.pid,challenge)


def reject_return(*, alternate_kernel_proof):
    """This lane never presents alternate fronts, so return is unavailable.

    An apparent witness (old cookie, process marker, mocked value, even a
    foreign live fixture's proof) is forbidden, not treated as optional.
    """
    if alternate_kernel_proof is not None:
        raise ValueError("read-only parked profile cannot carry an alternate kernel receipt")
    return "DENIED_NO_OWNED_ALTERNATE_KERNEL_COMPLETION"
