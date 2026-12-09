#ifndef MELANIA_QEMU_X11_SELECTION_IDENTITY_H
#define MELANIA_QEMU_X11_SELECTION_IDENTITY_H
/* Test-only X11 observation helper; never grants clipboard authority by
 * itself. The caller must pass the known guest-local X connection and a
 * separately pinned original process/start time and mapped top-level. */
#include <X11/Xlib.h>
#include <stdbool.h>
#include <stdint.h>
#include <sys/types.h>

typedef struct {
    Display *observer;
    Window original;
    XID base, mask;
    pid_t pid;
    uint64_t start;
} MelaniaQemuX11Peer;

uint64_t melania_qemu_x11_proc_start(pid_t pid);
bool melania_qemu_x11_peer_pin(Display *, Window, pid_t, uint64_t, MelaniaQemuX11Peer *);
bool melania_qemu_x11_peer_matches(const MelaniaQemuX11Peer *, Window);
/* Check an actual server SelectionRequest before writing any property.
 * Synthetic events, other selections/targets, None, unknown requestors,
 * and stale or changed owners fail closed. */
bool melania_qemu_x11_selection_request(const MelaniaQemuX11Peer *,
    const XSelectionRequestEvent *, Window broker, Atom clipboard, Atom utf8);
/* Return the exact, still-owned live selection source of this peer only. */
Window melania_qemu_x11_selection_owner(const MelaniaQemuX11Peer *, Atom clipboard);
#endif
