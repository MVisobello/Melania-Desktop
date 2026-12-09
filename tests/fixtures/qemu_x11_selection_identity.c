/* Run only via the private Xvfb smoke. Two real X selections, not Wayland
 * bridging or suspend evidence. The second connection shares peer PID. */
#include "melania-qemu-x11-selection-identity.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static const char to_peer[] = "isolated X11 parent to original connection";
static const char from_peer[] = "isolated original connection to X11 parent";
typedef struct { Window main, helper, rogue; } Windows;

static Display *open_x(void) {
    Display *d = XOpenDisplay(NULL);
    assert(d);
    return d;
}

static Window window(Display *d) {
    return XCreateSimpleWindow(d, DefaultRootWindow(d), 0, 0, 20, 20, 0, 0, 0);
}

static Atom atom(Display *d, const char *name) { return XInternAtom(d, name, False); }

static void reply(Display *d, XSelectionRequestEvent *request, const char *text) {
    XEvent out = {0};
    out.xselection = (XSelectionEvent) {
        .type=SelectionNotify, .display=d, .requestor=request->requestor,
        .selection=request->selection, .target=request->target, .time=request->time,
        .property=text ? request->property : None,
    };
    if (text) {
        XChangeProperty(d, request->requestor, request->property, request->target,
            8, PropModeReplace, (const unsigned char *)text, (int)strlen(text));
    }
    assert(XSendEvent(d, request->requestor, False, 0, &out));
    XFlush(d);
}

static void paste(Display *d, Window requestor, const char *expected) {
    const Atom clipboard=atom(d,"CLIPBOARD"), utf8=atom(d,"UTF8_STRING");
    const Atom property=atom(d,"_MELANIA_LOCAL_TEST_VALUE");
    XConvertSelection(d, clipboard, utf8, property, requestor, CurrentTime);
    XFlush(d);
    XEvent event;
    do { XNextEvent(d, &event); } while (event.type != SelectionNotify);
    assert(event.xselection.requestor == requestor && event.xselection.selection == clipboard);
    if (!expected) {
        assert(event.xselection.property == None);
        return;
    }
    assert(event.xselection.property == property);
    Atom actual_type=None;
    int format=0;
    unsigned long count=0, extra=0;
    unsigned char *data=NULL;
    assert(XGetWindowProperty(d, requestor, property, 0, 32, True, utf8, &actual_type,
        &format, &count, &extra, &data) == Success);
    assert(actual_type == utf8 && format == 8 && !extra && count == strlen(expected) &&
           memcmp(data, expected, count) == 0);
    XFree(data);
}

static void peer(int ready, int cmd) {
    Display *d=open_x(), *rogue=open_x();
    Windows windows={.main=window(d), .helper=window(d), .rogue=window(rogue)};
    XMapWindow(d, windows.main);
    XSync(d, False);
    XSync(rogue, False);
    assert(write(ready, &windows, sizeof(windows)) == (ssize_t)sizeof(windows));
    char action=0;
    assert(read(cmd, &action, 1) == 1 && action == 'r');
    paste(rogue, windows.rogue, NULL);
    paste(d, windows.helper, to_peer);
    assert(read(cmd, &action, 1) == 1 && action == 'o');
    const Atom clipboard=atom(d,"CLIPBOARD");
    XSetSelectionOwner(d, clipboard, windows.helper, CurrentTime);
    XSync(d, False);
    assert(XGetSelectionOwner(d, clipboard) == windows.helper);
    assert(write(ready, "o", 1) == 1);
    XEvent event;
    do { XNextEvent(d, &event); } while (event.type != SelectionRequest);
    assert(event.xselectionrequest.owner == windows.helper);
    reply(d, &event.xselectionrequest, from_peer);
    assert(read(cmd, &action, 1) == 1 && action == 'e');
    XCloseDisplay(rogue);
    XCloseDisplay(d);
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--proc-only") == 0) {
        const uint64_t stamp=melania_qemu_x11_proc_start(getpid());
        assert(stamp > 0 && melania_qemu_x11_proc_start(getpid()) == stamp);
        assert(!melania_qemu_x11_proc_start(0) && !melania_qemu_x11_proc_start(-1));
        MelaniaQemuX11Peer pin={0};
        assert(!melania_qemu_x11_peer_pin(NULL, None, getpid(), stamp, &pin));
        assert(!melania_qemu_x11_peer_matches(&pin, 1));
        assert(melania_qemu_x11_selection_owner(&pin, 1) == None);
        puts("Kernel process-start and fail-closed null-gate smoke passed.");
        return 0;
    }
    assert(argc == 1);
    int signal[2], ready[2];
    assert(pipe(signal) == 0 && pipe(ready) == 0);
    pid_t pid=fork();
    assert(pid >= 0);
    if (!pid) {
        close(signal[1]);
        close(ready[0]);
        peer(ready[1], signal[0]);
        _exit(0);
    }
    close(signal[0]);
    close(ready[1]);

    Windows windows={0};
    assert(read(ready[0], &windows, sizeof(windows)) == (ssize_t)sizeof(windows));
    Display *d=open_x();
    const Window broker=window(d);
    const Atom clipboard=atom(d,"CLIPBOARD"), utf8=atom(d,"UTF8_STRING");
    const uint64_t start=melania_qemu_x11_proc_start(pid);
    MelaniaQemuX11Peer pin={0}, bad={0};
    assert(start && !melania_qemu_x11_peer_pin(d, windows.main, pid, start+1, &bad));
    assert(!melania_qemu_x11_peer_pin(d, windows.main, getpid(), melania_qemu_x11_proc_start(getpid()), &bad));
    assert(melania_qemu_x11_peer_pin(d, windows.main, pid, start, &pin));
    assert(melania_qemu_x11_peer_matches(&pin, windows.helper));
    assert(!melania_qemu_x11_peer_matches(&pin, windows.rogue));
    assert(!melania_qemu_x11_peer_matches(&pin, broker));
    assert(melania_qemu_x11_selection_owner(&pin, clipboard) == None);

    XSetSelectionOwner(d, clipboard, broker, CurrentTime);
    XSync(d, False);
    assert(write(signal[1], "r", 1) == 1);
    for (int i=0; i<2; i++) {
        XEvent event;
        do { XNextEvent(d, &event); } while (event.type != SelectionRequest);
        XSelectionRequestEvent request=event.xselectionrequest;
        const bool same=melania_qemu_x11_selection_request(&pin, &request, broker, clipboard, utf8);
        assert(same == (i == 1));
        assert(request.requestor == (i == 0 ? windows.rogue : windows.helper));
        request.send_event=True;
        assert(!melania_qemu_x11_selection_request(&pin, &request, broker, clipboard, utf8));
        reply(d, &event.xselectionrequest, same ? to_peer : NULL);
    }
    assert(write(signal[1], "o", 1) == 1);
    char owned;
    assert(read(ready[0], &owned, 1) == 1 && owned == 'o');
    assert(melania_qemu_x11_selection_owner(&pin, clipboard) == windows.helper);
    paste(d, broker, from_peer);
    assert(melania_qemu_x11_selection_owner(&pin, clipboard) == windows.helper);
    assert(write(signal[1], "e", 1) == 1);
    int status=0;
    assert(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    assert(!melania_qemu_x11_peer_matches(&pin, windows.helper));
    assert(melania_qemu_x11_selection_owner(&pin, clipboard) == None);
    XCloseDisplay(d);
    puts("Xvfb: exact XRes connection passed both X11 transfers; unrelated same-PID connection rejected.");
}
