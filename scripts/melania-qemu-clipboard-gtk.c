/* A real GTK client for the isolated native XWayland/Wayland clipboard VM.
 * All clipboard text is hard-coded test data. Input comes only from the
 * VM's keyboard; no copy or read starts at process launch. */
#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    const char *role, *own, *peer;
    GMainLoop *loop;
    GdkClipboard *clipboard;
    gboolean x11, pending, verified;
    int status;
} Probe;

static void draw(GtkDrawingArea *area, cairo_t *cr, int w, int h, gpointer data) {
    (void)area; (void)w; (void)h;
    const Probe *probe = data;
    if (probe->x11)
        cairo_set_source_rgb(cr, 214.0/255, 59.0/255, 36.0/255);
    else
        cairo_set_source_rgb(cr, 31.0/255, 135.0/255, 204.0/255);
    cairo_paint(cr);
}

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
        printf("MELANIA_QEMU_CLIP_%s_PEER_BYTES_VERIFIED=true\n", p->role);
    }
    g_clear_error(&error);
    g_free(text);
}

static gboolean key(GtkEventControllerKey *controller, guint keyval, guint keycode,
                    GdkModifierType modifiers, gpointer data) {
    (void)controller; (void)keycode; (void)modifiers;
    Probe *p = data;
    if (keyval == GDK_KEY_F6) {
        gdk_clipboard_set_text(p->clipboard, p->own);
        printf("MELANIA_QEMU_CLIP_%s_COPY_REQUEST=true\n", p->role);
    } else if (keyval == GDK_KEY_F7 && !p->pending && !p->verified) {
        p->pending = TRUE;
        gdk_clipboard_read_text_async(p->clipboard, NULL, pasted, p);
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
    const char *x11_text = "native-xwayland clipboard test: X11 -> Wayland #301";
    const char *wayland_text = "native-xwayland clipboard test: Wayland -> X11 #602";
    p.own = p.x11 ? x11_text : wayland_text;
    p.peer = p.x11 ? wayland_text : x11_text;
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
    gtk_window_present(GTK_WINDOW(window));
    printf("MELANIA_QEMU_CLIP_%s_CLIENT_READY=true\n", p.role);
    g_main_loop_run(p.loop);
    gtk_window_destroy(GTK_WINDOW(window));
    gdk_display_flush(display);
    g_main_loop_unref(p.loop);
    return p.status;
}
