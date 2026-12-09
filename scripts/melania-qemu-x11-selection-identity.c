/* QEMU diagnostic helper. Not linked into the compositor or shipped. */
#include "melania-qemu-x11-selection-identity.h"
#include <X11/extensions/XRes.h>
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

uint64_t melania_qemu_x11_proc_start(pid_t pid) {
    if (pid <= 0) return 0;
    char path[64], record[4096];
    int written = snprintf(path, sizeof(path), "/proc/%jd/stat", (intmax_t)pid);
    if (written <= 0 || (size_t)written >= sizeof(path)) return 0;
    FILE *f = fopen(path, "r");
    if (!f) return 0;
    const bool read = fgets(record, sizeof(record), f) != NULL;
    fclose(f);
    if (!read) return 0;
    /* comm may contain a space or closing parenthesis; find the final one. */
    char *end = strrchr(record, ')'), *pid_end = NULL;
    errno = 0;
    if (strtoimax(record, &pid_end, 10) != (intmax_t)pid || errno ||
        !pid_end || *pid_end != ' ' || !end || end[1] != ' ' ||
        end[2] == 'Z' || end[2] == 'X') return 0;
    char *field = end + 2;
    for (unsigned i = 3; i < 22; i++) {
        const size_t n = strcspn(field, " ");
        if (!n || field[n] != ' ') return 0;
        field += n + 1;
    }
    if (*field < '0' || *field > '9') return 0;
    errno = 0;
    const uintmax_t value = strtoumax(field, &end, 10);
    if (errno || *end != ' ' || value > UINT64_MAX) return 0;
    return (uint64_t)value;
}

static bool unique_client(Display *dpy, Window resource, XID *base, XID *mask) {
    if (!dpy || resource == None || resource > UINT32_MAX) return false;
    XResClient *clients = NULL;
    int count = 0, matched = 0;
    if (!XResQueryClients(dpy, &count, &clients) || count < 1 || count > 512) {
        if (clients) XFree(clients);
        return false;
    }
    for (int i = 0; i < count; i++) {
        const XID b = clients[i].resource_base, m = clients[i].resource_mask;
        if (b && m && !(b & m) && (resource & ~m) == b) {
            matched++;
            *base = b;
            *mask = m;
        }
    }
    XFree(clients);
    return matched == 1;
}

static bool client_pid(Display *dpy, XID base, pid_t expected) {
    XResClientIdSpec request = { .client = base, .mask = XRES_CLIENT_ID_PID_MASK };
    XResClientIdValue *ids = NULL;
    long count = 0;
    /* libXRes 1.2 returns Success (zero), unlike QueryClients. */
    const int status = XResQueryClientIds(dpy, 1, &request, &count, &ids);
    bool okay = status == Success && ids && count == 1 &&
        XResGetClientIdType(ids) == XRES_CLIENT_ID_PID && XResGetClientPid(ids) == expected;
    if (ids) XResClientIdsDestroy(count, ids);
    return okay;
}

bool melania_qemu_x11_peer_pin(Display *dpy, Window original, pid_t pid,
                              uint64_t start, MelaniaQemuX11Peer *out) {
    if (!out) return false;
    *out = (MelaniaQemuX11Peer){0};
    MelaniaQemuX11Peer pin = {.observer=dpy, .original=original, .pid=pid, .start=start};
    int major=0, minor=0;
    if (!dpy || !start || melania_qemu_x11_proc_start(pid) != start ||
        !XResQueryVersion(dpy, &major, &minor) ||
        (major < 1 || (major == 1 && minor < 2)) ||
        !unique_client(dpy, original, &pin.base, &pin.mask) ||
        !client_pid(dpy, pin.base, pid) ||
        melania_qemu_x11_proc_start(pid) != start) return false;
    *out = pin;
    return true;
}

bool melania_qemu_x11_peer_matches(const MelaniaQemuX11Peer *pin, Window resource) {
    if (!pin || !pin->observer || !pin->base || !pin->start || resource == None ||
        (resource & ~pin->mask) != pin->base ||
        melania_qemu_x11_proc_start(pin->pid) != pin->start) return false;
    XID base=0, mask=0;
    return unique_client(pin->observer, resource, &base, &mask) &&
        base == pin->base && mask == pin->mask &&
        client_pid(pin->observer, base, pin->pid) &&
        melania_qemu_x11_proc_start(pin->pid) == pin->start;
}

bool melania_qemu_x11_selection_request(const MelaniaQemuX11Peer *pin,
    const XSelectionRequestEvent *event, Window broker, Atom clipboard, Atom utf8) {
    return pin && event && pin->observer && event->display == pin->observer &&
        event->type == SelectionRequest && !event->send_event &&
        broker != None && clipboard != None && utf8 != None &&
        event->owner == broker && event->selection == clipboard &&
        event->target == utf8 && event->property != None &&
        XGetSelectionOwner(pin->observer, clipboard) == broker &&
        melania_qemu_x11_peer_matches(pin, event->requestor) &&
        XGetSelectionOwner(pin->observer, clipboard) == broker;
}

Window melania_qemu_x11_selection_owner(const MelaniaQemuX11Peer *pin, Atom clipboard) {
    if (!pin || !pin->observer || clipboard == None) return None;
    const Window owner = XGetSelectionOwner(pin->observer, clipboard);
    if (!melania_qemu_x11_peer_matches(pin, owner) ||
        XGetSelectionOwner(pin->observer, clipboard) != owner) return None;
    return owner;
}
