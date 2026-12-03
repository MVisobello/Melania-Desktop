/* Real Wayland fractional-scale + viewport smoke client.
 * The outer test supplies the private nested WAYLAND_DISPLAY.
 * No host display is used, no protocol events are fabricated.
 */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/mman.h>
#include <wayland-client.h>
#include "xdg-shell-client.h"
#include "fractional-scale-client.h"
#include "viewporter-client.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct wp_fractional_scale_manager_v1 *fractional;
static struct wp_viewporter *viewporter;
static uint32_t preferred;
static int configured, presented;

static void ping(void *data,struct xdg_wm_base *base,uint32_t serial) {
    (void)data; xdg_wm_base_pong(base,serial);
}
static const struct xdg_wm_base_listener wm_listener={ping};
static void global(void *data,struct wl_registry *registry,uint32_t id,
                   const char *name,uint32_t version) {
    (void)data; (void)version;
    if (!strcmp(name,"wl_compositor"))
        compositor=wl_registry_bind(registry,id,&wl_compositor_interface,1);
    else if (!strcmp(name,"wl_shm"))
        shm=wl_registry_bind(registry,id,&wl_shm_interface,1);
    else if (!strcmp(name,"xdg_wm_base"))
        wm=wl_registry_bind(registry,id,&xdg_wm_base_interface,1);
    else if (!strcmp(name,"wp_fractional_scale_manager_v1"))
        fractional=wl_registry_bind(registry,id,&wp_fractional_scale_manager_v1_interface,1);
    else if (!strcmp(name,"wp_viewporter"))
        viewporter=wl_registry_bind(registry,id,&wp_viewporter_interface,1);
}
static void removed(void *data,struct wl_registry *registry,uint32_t name) {
    (void)data;(void)registry;(void)name;
}
static const struct wl_registry_listener registry_listener={global,removed};
static void configure(void *data,struct xdg_surface *surface,uint32_t serial) {
    (void)data;xdg_surface_ack_configure(surface,serial);configured=1;
}
static const struct xdg_surface_listener surface_listener={configure};
static void top_configure(void *data,struct xdg_toplevel *top,int32_t w,int32_t h,
                          struct wl_array *states) {
    (void)data;(void)top;(void)w;(void)h;(void)states;
}
static void close_top(void *data,struct xdg_toplevel *top) {
    (void)data;(void)top;exit(4);
}
static const struct xdg_toplevel_listener top_listener={
    .configure=top_configure,.close=close_top
};
static void scale(void *data,struct wp_fractional_scale_v1 *object,uint32_t units) {
    (void)data;(void)object;preferred=units;
}
static const struct wp_fractional_scale_v1_listener scale_listener={scale};
static void frame_done(void *data,struct wl_callback *callback,uint32_t time) {
    (void)data;(void)time;presented=1;wl_callback_destroy(callback);
}
static const struct wl_callback_listener frame_listener={frame_done};

int main(void) {
    struct wl_display *display=wl_display_connect(NULL);
    if (!display) return 2;
    struct wl_registry *registry=wl_display_get_registry(display);
    wl_registry_add_listener(registry,&registry_listener,NULL);
    if (wl_display_roundtrip(display)<0 || !compositor || !shm || !wm || !fractional || !viewporter) {
        fprintf(stderr,"missing real Wayland globals\n");return 2;
    }
    xdg_wm_base_add_listener(wm,&wm_listener,NULL);
    struct wl_surface *surface=wl_compositor_create_surface(compositor);
    struct xdg_surface *role=xdg_wm_base_get_xdg_surface(wm,surface);
    xdg_surface_add_listener(role,&surface_listener,NULL);
    struct xdg_toplevel *top=xdg_surface_get_toplevel(role);
    xdg_toplevel_add_listener(top,&top_listener,NULL);
    xdg_toplevel_set_title(top,"Melania fractional scale proof");
    struct wp_fractional_scale_v1 *scale_object=wp_fractional_scale_manager_v1_get_fractional_scale(fractional,surface);
    wp_fractional_scale_v1_add_listener(scale_object,&scale_listener,NULL);
    struct wp_viewport *viewport=wp_viewporter_get_viewport(viewporter,surface);
    wl_surface_commit(surface);
    while (!configured || !preferred)
        if (wl_display_dispatch(display)<0) return 3;
    if (preferred!=180) {
        fprintf(stderr,"expected 180/120, received %u/120\n",preferred);return 3;
    }
    enum { W=300,H=180,STRIDE=W*4,BYTES=STRIDE*H };
    int fd=memfd_create("melania-fractional-buffer",MFD_CLOEXEC);
    if (fd<0 || ftruncate(fd,BYTES)<0) return 5;
    uint32_t *pixels=mmap(NULL,BYTES,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if (pixels==MAP_FAILED) return 5;
    for (size_t i=0;i<W*H;i++) pixels[i]=0xff247ace;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,BYTES);
    struct wl_buffer *buffer=wl_shm_pool_create_buffer(pool,0,W,H,STRIDE,WL_SHM_FORMAT_XRGB8888);
    wp_viewport_set_destination(viewport,200,120);
    wl_surface_attach(surface,buffer,0,0);
    wl_surface_damage(surface,0,0,200,120);
    struct wl_callback *callback=wl_surface_frame(surface);
    wl_callback_add_listener(callback,&frame_listener,NULL);
    wl_surface_commit(surface);
    while (!presented)
        if (wl_display_dispatch(display)<0) return 6;
    printf("MELANIA_FRACTIONAL_CLIENT_FRAME preferred=%u buffer=300x180 logical=200x120\n",preferred);
    fflush(stdout);
    /* Keep the buffer alive long enough for the compositor render audit. */
    sleep(2);
    wp_viewport_destroy(viewport);
    wp_fractional_scale_v1_destroy(scale_object);
    xdg_toplevel_destroy(top);xdg_surface_destroy(role);
    wl_surface_destroy(surface);wl_buffer_destroy(buffer);wl_shm_pool_destroy(pool);
    wl_display_roundtrip(display);
    munmap(pixels,BYTES);close(fd);wl_display_disconnect(display);
    return 0;
}
