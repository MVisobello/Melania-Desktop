/* A real GTK client for the isolated native XWayland/Wayland clipboard VM.
 * All clipboard text is hard-coded test data. Input comes only from the
 * VM's keyboard; no copy or read starts at process launch. */
#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>

#ifdef MELANIA_QEMU_X11_SLEEP_TEST
#include <gdk/x11/gdkx.h>
#include <X11/Xlib.h>
#include <unistd.h>

typedef struct {
    long pid;
    guint64 start;
    Display *connection;
    Window xid;
    int width, height;
} SleepIdentity;
#endif

typedef struct {
    const char *role, *own, *peer;
    GMainLoop *loop;
    GdkClipboard *clipboard;
    gboolean x11, pending, verified, allow_geometry;
    guint geometry_key;
    int status;
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
    gboolean sleep_probe, sleep_redraw;
    gboolean wake_clipboard, wake_clipboard_armed, wake_clipboard_copied, wake_clipboard_usb;
    char *wake_own, *wake_peer;
    guint sleep_source, sleep_attempts;
    GtkWidget *sleep_canvas, *sleep_window;
    SleepIdentity sleep_before;
#endif
} Probe;

#ifdef MELANIA_QEMU_X11_SLEEP_TEST
static guint64 process_start(void) {
    g_autofree char *record = NULL;
    if (!g_file_get_contents("/proc/self/stat", &record, NULL, NULL))
        return 0;
    /* comm, field 2, is enclosed by parentheses and can contain spaces
     * or ')'. The last ')' precedes state, field 3. Start time is field 22. */
    const char *end = strrchr(record, ')');
    if (!end || end[1] != ' ')
        return 0;
    g_auto(GStrv) fields = g_strsplit(end + 2, " ", 21);
    if (g_strv_length(fields) != 21 || !fields[19][0] ||
        strspn(fields[19], "0123456789") != strlen(fields[19]))
        return 0;
    return g_ascii_strtoull(fields[19], NULL, 10);
}

/* Newer GTK deprecates its X11 interop surface. This test deliberately
 * needs that API on the original connection rather than external XOpen. */
G_GNUC_BEGIN_IGNORE_DEPRECATIONS
static gboolean query_original_x11(Probe *p, SleepIdentity *identity) {
    GtkNative *native = gtk_widget_get_native(p->sleep_window);
    GdkSurface *surface = native ? gtk_native_get_surface(native) : NULL;
    if (!surface || !GDK_IS_X11_SURFACE(surface))
        return FALSE;
    GdkDisplay *display = gdk_surface_get_display(surface);
    if (!GDK_IS_X11_DISPLAY(display))
        return FALSE;
    /* Deliberately use the existing GDK connection, never XOpenDisplay or a
     * helper process. XGetWindowAttributes waits for a server reply. */
    Display *xdisplay = gdk_x11_display_get_xdisplay(display);
    Window xid = gdk_x11_surface_get_xid(surface);
    if (!xdisplay || xid == None)
        return FALSE;
    XWindowAttributes attr = {0};
    gdk_x11_display_error_trap_push(display);
    Status queried = XGetWindowAttributes(xdisplay, xid, &attr);
    int xerror = gdk_x11_display_error_trap_pop(display);
    if (!queried || xerror || attr.map_state != IsViewable ||
        attr.override_redirect || attr.width < 5 || attr.height < 5)
        return FALSE;
    *identity = (SleepIdentity) {
        .pid = (long)getpid(), .start = process_start(),
        .connection = xdisplay, .xid = xid,
        .width = attr.width, .height = attr.height,
    };
    return identity->pid > 0 && identity->start != 0;
}
G_GNUC_END_IGNORE_DEPRECATIONS

static void log_sleep_identity(const char *phase, const SleepIdentity *id) {
    printf("MELANIA_QEMU_X11_CONTINUITY_%s role=X11 pid=%ld start=%" G_GUINT64_FORMAT
           " xid=0x%lx size=%dx%d\n",
           phase, id->pid, id->start, id->xid, id->width, id->height);
}

static gboolean await_original_x11(gpointer data) {
    Probe *p = data;
    if (query_original_x11(p, &p->sleep_before)) {
        log_sleep_identity("BEFORE", &p->sleep_before);
        // Xwayland may have committed the map-time black backing by now.
        // Ask GTK to paint again on the very same realized native surface.
        gtk_widget_queue_draw(p->sleep_canvas);
    } else if (++p->sleep_attempts < 250) {
        return G_SOURCE_CONTINUE;
    } else {
        fputs("MELANIA_QEMU_X11_CONTINUITY_FAIL=initial_x11_roundtrip\n", stderr);
        p->status = 1;
        g_main_loop_quit(p->loop);
    }
    p->sleep_source = 0;
    return G_SOURCE_REMOVE;
}

static gboolean request_sleep_redraw(Probe *p) {
    if (p->sleep_redraw)
        return TRUE; /* Do not admit a second paint on F9 auto-repeat. */
    SleepIdentity after;
    if (p->sleep_source || !query_original_x11(p, &after) ||
        after.pid != p->sleep_before.pid || after.start != p->sleep_before.start ||
        after.connection != p->sleep_before.connection ||
        after.xid != p->sleep_before.xid || after.width != p->sleep_before.width ||
        after.height != p->sleep_before.height) {
        fputs("MELANIA_QEMU_X11_CONTINUITY_FAIL=changed_x11_identity\n", stderr);
        p->status = 1;
        g_main_loop_quit(p->loop);
        return TRUE;
    }
    log_sleep_identity("AFTER", &after);
    p->sleep_redraw = TRUE;
    gtk_widget_queue_draw(p->sleep_canvas);
    return TRUE;
}
#endif

static void draw(GtkDrawingArea *area, cairo_t *cr, int w, int h, gpointer data) {
    (void)area; (void)w; (void)h;
    const Probe *probe = data;
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
    if (probe->sleep_probe && probe->sleep_redraw)
        cairo_set_source_rgb(cr, 94.0/255, 201.0/255, 88.0/255);
    else
#endif
    if (probe->x11)
        cairo_set_source_rgb(cr, 214.0/255, 59.0/255, 36.0/255);
    else
        cairo_set_source_rgb(cr, 31.0/255, 135.0/255, 204.0/255);
    cairo_paint(cr);
}

#ifdef MELANIA_QEMU_X11_SLEEP_TEST
static void report_wake_clipboard(Probe *p, const char *phase, const char *text) {
    g_autofree char *digest = text ? g_compute_checksum_for_string(G_CHECKSUM_SHA256, text, -1) : NULL;
    printf("MELANIA_QEMU_X11_WAKE_CLIP_CLIENT role=%s pid=%ld start=%" G_GUINT64_FORMAT
           " phase=%s digest=%s mono_us=%" G_GINT64_FORMAT "\n",
           p->role, (long)getpid(), process_start(), phase, digest ? digest : "-", g_get_monotonic_time());
}

static gboolean fail_wake_clipboard(Probe *p, const char *reason) {
    g_printerr("MELANIA_QEMU_X11_WAKE_CLIP_FIXTURE_FAIL=%s\n", reason);
    p->status = 1;
    g_main_loop_quit(p->loop);
    return TRUE;
}

static gboolean wake_clipboard_key(Probe *p, guint keyval) {
    if (keyval == GDK_KEY_F10) {
        if (p->wake_clipboard_armed || (p->x11 && !p->sleep_redraw))
            return fail_wake_clipboard(p, "invalid_arm");
        p->wake_clipboard_armed = TRUE;
        report_wake_clipboard(p, "armed", NULL);
        return TRUE;
    }
    if (keyval == GDK_KEY_F11) {
        if (!p->x11 || !p->wake_clipboard_armed || !p->wake_clipboard_copied || !p->verified ||
            !gdk_clipboard_is_local(p->clipboard))
            return fail_wake_clipboard(p, "invalid_own_selection_clear");
        gdk_clipboard_set_content(p->clipboard, NULL);
        puts("MELANIA_QEMU_X11_WAKE_CLIP_FIXTURE_CLEAR_REQUEST=true");
        return TRUE;
    }
    if (keyval == GDK_KEY_F6 || keyval == GDK_KEY_F7 || keyval == GDK_KEY_F8)
        return !p->wake_clipboard_armed || keyval == GDK_KEY_F8;
    return FALSE;
}
#endif

static void pasted(GObject *source, GAsyncResult *result, gpointer data) {
    Probe *p = data;
    GError *error = NULL;
    gchar *text = gdk_clipboard_read_text_finish(GDK_CLIPBOARD(source), result, &error);
    p->pending = FALSE;
    if (error || g_strcmp0(text, p->peer) != 0) {
        fprintf(stderr, "MELANIA_QEMU_CLIP_%s_PASTE_FAILED=%s\n", p->role,
                error ? error->message : "wrong selection payload");
        p->status = 1;
        g_main_loop_quit(p->loop);
    } else {
        p->verified = TRUE;
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
        if (p->wake_clipboard)
            report_wake_clipboard(p, "pasted", text);
#endif
        printf("MELANIA_QEMU_CLIP_%s_PEER_BYTES_VERIFIED=true\n", p->role);
    }
    g_clear_error(&error);
    g_free(text);
}

/* Use ordinary GDK windows and an actual held pointer button, not X11
 * synthetic input or a private compositor command. */
static void geometry_press(GtkGestureClick *gesture, int count, double x, double y, gpointer data) {
    Probe *p = data;
    if (count != 1 || !p->x11 || !p->allow_geometry || !p->geometry_key)
        return;
    GtkEventController *controller = GTK_EVENT_CONTROLLER(gesture);
    GdkEvent *event = gtk_event_controller_get_current_event(controller);
    GtkWidget *widget = gtk_event_controller_get_widget(controller);
    GtkNative *native = widget ? gtk_widget_get_native(widget) : NULL;
    GdkSurface *surface = native ? gtk_native_get_surface(native) : NULL;
    if (!event || !surface || !GDK_IS_TOPLEVEL(surface))
        return;
    GdkDevice *device = gdk_event_get_device(event);
    guint32 stamp = gdk_event_get_time(event);
    guint button = gtk_gesture_single_get_current_button(GTK_GESTURE_SINGLE(gesture));
    if (button != 1 || !device)
        return;
    guint geometry_key = p->geometry_key;
    p->geometry_key = 0;
    if (geometry_key == GDK_KEY_F9) {
        gdk_toplevel_begin_move(GDK_TOPLEVEL(surface), device, (int)button, x, y, stamp);
        puts("MELANIA_QEMU_X11_MULTIHEAD_MOVE_REQUEST=true");
    } else {
        gdk_toplevel_begin_resize(GDK_TOPLEVEL(surface), GDK_SURFACE_EDGE_SOUTH_EAST,
                                  device, (int)button, x, y, stamp);
        puts("MELANIA_QEMU_X11_MULTIHEAD_RESIZE_REQUEST=true");
    }
}

static gboolean key(GtkEventControllerKey *controller, guint keyval, guint keycode,
                    GdkModifierType modifiers, gpointer data) {
    (void)controller; (void)keycode; (void)modifiers;
    Probe *p = data;
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
    if (p->sleep_probe && keyval == GDK_KEY_F9)
        return request_sleep_redraw(p);
    if (p->wake_clipboard_usb) {
        if (keyval==GDK_KEY_F6 || keyval==GDK_KEY_F7)
            return fail_wake_clipboard(p, "fixture_keys_refused_in_usb_profile");
        if (modifiers & GDK_CONTROL_MASK) {
            switch (gdk_keyval_to_lower(keyval)) {
                case GDK_KEY_c: keyval=GDK_KEY_F6; break;
                case GDK_KEY_v: keyval=GDK_KEY_F7; break;
                default: break;
            }
        }
    }
    if (p->wake_clipboard && wake_clipboard_key(p, keyval))
        return TRUE;
    if (p->wake_clipboard && keyval == GDK_KEY_F6) {
        if (p->wake_clipboard_copied)
            return fail_wake_clipboard(p, "second_copy");
        p->wake_clipboard_copied = TRUE;
        report_wake_clipboard(p, "copy", p->own);
    }
    if (p->wake_clipboard && keyval == GDK_KEY_F7) {
        if (p->pending || p->verified || gdk_clipboard_is_local(p->clipboard))
            return fail_wake_clipboard(p, "paste_is_local_or_repeated");
        report_wake_clipboard(p, "read_requested", NULL);
    }
#endif
    if (keyval == GDK_KEY_F6) {
        gdk_clipboard_set_text(p->clipboard, p->own);
        printf("MELANIA_QEMU_CLIP_%s_COPY_REQUEST=true\n", p->role);
    } else if (keyval == GDK_KEY_F7 && !p->pending && !p->verified) {
        p->pending = TRUE;
        gdk_clipboard_read_text_async(p->clipboard, NULL, pasted, p);
    } else if (p->x11 && p->allow_geometry && p->verified &&
               (keyval == GDK_KEY_F9 || keyval == GDK_KEY_F10)) {
        p->geometry_key = keyval;
        puts(keyval == GDK_KEY_F9 ? "MELANIA_QEMU_X11_MULTIHEAD_MOVE_ARMED=true" :
                                   "MELANIA_QEMU_X11_MULTIHEAD_RESIZE_ARMED=true");
    } else if (keyval == GDK_KEY_F8 && p->verified) {
        printf("MELANIA_QEMU_CLIP_%s_CLOSE_REQUEST=true\n", p->role);
        g_main_loop_quit(p->loop);
    } else {
        return FALSE;
    }
    return TRUE;
}

int main(int argc, char **argv) {
    if (argc != 2 || (strcmp(argv[1], "X11") && strcmp(argv[1], "WAYLAND")))
        return 2;
    setvbuf(stdout, NULL, _IOLBF, 0);
    Probe p = {.role=argv[1], .x11=strcmp(argv[1], "X11")==0};
    p.allow_geometry = g_strcmp0(g_getenv("MELANIA_QEMU_X11_MULTIHEAD_GEOMETRY"), "YES_DISPOSABLE_QEMU") == 0;
    const char *sleep = g_getenv("MELANIA_QEMU_X11_SLEEP_ROUNDTRIP");
    if (sleep) {
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
        if (!p.x11 || p.allow_geometry || strcmp(sleep, "YES_DISPOSABLE_QEMU"))
            return 2;
        p.sleep_probe = TRUE;
#else
        fputs("X11 sleep fixture requires an explicitly built test binary\n", stderr);
        return 2;
#endif
    }

    const char *x11_text = "native-xwayland clipboard test: X11 -> Wayland #301";
    const char *wayland_text = "native-xwayland clipboard test: Wayland -> X11 #602";
    p.own = p.x11 ? x11_text : wayland_text;
    p.peer = p.x11 ? wayland_text : x11_text;
    const char *clipboard_token = g_getenv("MELANIA_QEMU_X11_WAKE_CLIPBOARD_TOKEN");
    const char *usb_clip = g_getenv("MELANIA_QEMU_X11_WAKE_CLIPBOARD_USB");
    if (usb_clip && (!clipboard_token || strcmp(usb_clip, "YES_DISPOSABLE_QEMU"))) return 2;
    if (clipboard_token) {
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
        if (strlen(clipboard_token) != 32 || strspn(clipboard_token, "0123456789abcdef") != 32 ||
            p.allow_geometry || (p.x11 && !p.sleep_probe))
            return 2;
        p.wake_clipboard = TRUE;
        p.wake_clipboard_usb = usb_clip != NULL;
        p.wake_own = g_strdup_printf("melania-wake:%s:%s", clipboard_token, p.role);
        p.wake_peer = g_strdup_printf("melania-wake:%s:%s", clipboard_token, p.x11 ? "WAYLAND" : "X11");
        p.own = p.wake_own;
        p.peer = p.wake_peer;
#else
        fputs("Wake clipboard fixture requires an explicitly built test binary\n", stderr);
        return 2;
#endif
    }
    gtk_init();
    GdkDisplay *display = gdk_display_get_default();
    if (!display || strcmp(G_OBJECT_TYPE_NAME(display), p.x11 ? "GdkX11Display" : "GdkWaylandDisplay"))
        return 3;
    p.clipboard = gdk_display_get_clipboard(display);
    p.loop = g_main_loop_new(NULL, FALSE);
    GtkWidget *window = gtk_window_new();
    GtkWidget *canvas = gtk_drawing_area_new();
    gtk_window_set_title(GTK_WINDOW(window), p.role);
    gtk_window_set_decorated(GTK_WINDOW(window), FALSE);
    gtk_window_set_default_size(GTK_WINDOW(window), 280, 180);
    gtk_drawing_area_set_draw_func(GTK_DRAWING_AREA(canvas), draw, &p, NULL);
    gtk_window_set_child(GTK_WINDOW(window), canvas);
    gtk_widget_set_focusable(canvas, TRUE);
    gtk_window_set_focus(GTK_WINDOW(window), canvas);
    GtkEventController *keys = gtk_event_controller_key_new();
    gtk_event_controller_set_propagation_phase(keys, GTK_PHASE_CAPTURE);
    g_signal_connect(keys, "key-pressed", G_CALLBACK(key), &p);
    gtk_widget_add_controller(window, keys);
    if (p.x11 && p.allow_geometry) {
        GtkGesture *press = gtk_gesture_click_new();
        gtk_gesture_single_set_button(GTK_GESTURE_SINGLE(press), 1);
        g_signal_connect(press, "pressed", G_CALLBACK(geometry_press), &p);
        gtk_widget_add_controller(canvas, GTK_EVENT_CONTROLLER(press));
    }

    gtk_window_present(GTK_WINDOW(window));
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
    if (p.sleep_probe) {
        p.sleep_canvas = canvas;
        p.sleep_window = window;
        p.sleep_source = g_timeout_add(20, await_original_x11, &p);
    }
#endif
    printf("MELANIA_QEMU_CLIP_%s_CLIENT_READY=true\n", p.role);
    g_main_loop_run(p.loop);
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
    if (p.sleep_source)
        g_source_remove(p.sleep_source);
#endif
    gtk_window_destroy(GTK_WINDOW(window));
    gdk_display_flush(display);
    g_main_loop_unref(p.loop);
#ifdef MELANIA_QEMU_X11_SLEEP_TEST
    g_free(p.wake_own);
    g_free(p.wake_peer);
#endif
    return p.status;
}
