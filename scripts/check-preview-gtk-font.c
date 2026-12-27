/* Verify effective GTK typography in the isolated preview session. */
#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    gtk_init();
    GtkSettings *settings = gtk_settings_get_default();
    if (!settings)
        return 2;

    g_autofree char *requested = NULL;
    g_object_get(settings, "gtk-font-name", &requested, NULL);
    if (g_strcmp0(requested, "Inter 10") != 0) {
        fprintf(stderr, "FAIL: isolated GTK Inter preference did not load (%s)\n",
                requested ? requested : "unset");
        return 3;
    }

    GtkWidget *sample = g_object_ref_sink(gtk_label_new("Impostazioni · Accessibilità"));
    PangoContext *context = gtk_widget_get_pango_context(sample);
    const PangoFontDescription *description = pango_context_get_font_description(context);
    g_autoptr(PangoFont) font = pango_context_load_font(context, description);
    PangoFontDescription *actual = font ? pango_font_describe(font) : NULL;
    const char *family = actual ? pango_font_description_get_family(actual) : NULL;
    const gboolean verified = family && g_strcmp0(family, "Inter") == 0;
    if (verified)
        puts("MELANIA_INTER_PREVIEW_GTK_RESOLVED=Inter 10");
    else
        fprintf(stderr, "FAIL: GTK/Pango used a fallback (%s)\n", family ? family : "unset");
    if (actual)
        pango_font_description_free(actual);
    g_object_unref(sample);
    return verified ? 0 : 4;
}
