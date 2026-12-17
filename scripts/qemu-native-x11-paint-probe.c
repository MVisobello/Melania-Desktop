/* Private installed QEMU X11 repaint witness. Never an installed application. */
#include <X11/Xlib.h>
#include <stdio.h>
#include <unistd.h>

static int paint(Display *display, Window window, GC gc, const char *color) {
    XColor actual, exact;
    int screen = DefaultScreen(display);
    if (!XAllocNamedColor(display, DefaultColormap(display, screen), color, &actual, &exact)) {
        return 0;
    }
    XSetForeground(display, gc, actual.pixel);
    XFillRectangle(display, window, gc, 0, 0, 320, 192);
    XSync(display, False);
    return 1;
}

int main(void) {
    Display *display = XOpenDisplay(NULL);
    if (!display) return 1;
    int screen = DefaultScreen(display);
    Window window = XCreateSimpleWindow(display, RootWindow(display, screen),
        120, 130, 320, 192, 0, BlackPixel(display, screen), BlackPixel(display, screen));
    XStoreName(display, window, "Melania X11 repaint witness");
    XSelectInput(display, window, ExposureMask);
    GC gc = XCreateGC(display, window, 0, NULL);
    XMapWindow(display, window);
    for (;;) {
        XEvent event;
        XNextEvent(display, &event);
        if (event.type == Expose && event.xexpose.window == window) break;
    }
    if (!paint(display, window, gc, "#264c80")) return 2;
    char byte;
    if (read(STDIN_FILENO, &byte, 1) != 1 || byte != 'R') return 3;
    if (!paint(display, window, gc, "#169b65")) return 4;
    puts("MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_REDRAW_CLIENT_PASS=true");
    fflush(stdout);
    if (read(STDIN_FILENO, &byte, 1) != 0) return 5;
    XFreeGC(display, gc);
    XDestroyWindow(display, window);
    XCloseDisplay(display);
    return 0;
}
