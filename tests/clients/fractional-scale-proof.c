/* Real Wayland fractional-scale + viewport client, compiled against the
 * distro's protocol XML. This is not a registry-only check. */
#define _POSIX_C_SOURCE 200809L
#include <wayland-client.h>
#include "fractional-scale-v1-client-protocol.h"
#include "viewporter-client-protocol.h"
#include "xdg-shell-client-protocol.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wp_fractional_scale_manager_v1 *scale_manager;
static struct wp_viewporter *viewporter;
static struct xdg_wm_base *wm;
static uint32_t preferred;
static int configured, presented;

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data;(void)version;
    if (!strcmp(interface,"wl_compositor"))
        compositor=wl_registry_bind(registry,name,&wl_compositor_interface,1);
    else if (!strcmp(interface,"wl_shm"))
        shm=wl_registry_bind(registry,name,&wl_shm_interface,1);
    else if (!strcmp(interface,"wp_fractional_scale_manager_v1"))
        scale_manager=wl_registry_bind(registry,name,&wp_fractional_scale_manager_v1_interface,1);
    else if (!strcmp(interface,"wp_viewporter"))
        viewporter=wl_registry_bind(registry,name,&wp_viewporter_interface,1);
    else if (!strcmp(interface,"xdg_wm_base"))
        wm=wl_registry_bind(registry,name,&xdg_wm_base_interface,1);
}
static void global_remove(void *data,struct wl_registry *registry,uint32_t name) {
    (void)data;(void)registry;(void)name;
}
static const struct wl_registry_listener registry_listener={global,global_remove};

static void preferred_scale(void *data,struct wp_fractional_scale_v1 *scale,uint32_t value) {
    (void)data;(void)scale;preferred=value;
}
static const struct wp_fractional_scale_v1_listener scale_listener={preferred_scale};
static void ping(void *data,struct xdg_wm_base *base,uint32_t serial) {
    (void)data;xdg_wm_base_pong(base,serial);
}
static const struct xdg_wm_base_listener wm_listener={ping};
static void configure(void *data,struct xdg_surface *surface,uint32_t serial) {
    (void)data;xdg_surface_ack_configure(surface,serial);configured=1;
}
static const struct xdg_surface_listener surface_listener={configure};
static void top_configure(void *data,struct xdg_toplevel *top,int32_t w,int32_t h,
                          struct wl_array *states) {
    (void)data;(void)top;(void)w;(void)h;(void)states;
}
static void top_close(void *data,struct xdg_toplevel *top) {
    (void)data;(void)top;exit(4);
}
static const struct xdg_toplevel_listener top_listener={
    .configure=top_configure,.close=top_close
};
static void frame_done(void *data,struct wl_callback *callback,uint32_t time) {
    (void)data;(void)time;wl_callback_destroy(callback);presented=1;
}
static const struct wl_callback_listener frame_listener={frame_done};

int main(int argc,char **argv) {
    if (argc!=2) return 2;
    uint32_t expected=(uint32_t)strtoul(argv[1],NULL,10);
    if(expected<120 || expected>480) return 2;
    struct wl_display *display=wl_display_connect(NULL);
    if(!display) return 3;
    struct wl_registry *registry=wl_display_get_registry(display);
    wl_registry_add_listener(registry,&registry_listener,NULL);
    if(wl_display_roundtrip(display)<0 || !compositor || !shm || !scale_manager ||
       !viewporter || !wm) return 5;
    xdg_wm_base_add_listener(wm,&wm_listener,NULL);
    struct wl_surface *surface=wl_compositor_create_surface(compositor);
    struct wp_fractional_scale_v1 *scale=wp_fractional_scale_manager_v1_get_fractional_scale(
        scale_manager,surface);
    wp_fractional_scale_v1_add_listener(scale,&scale_listener,NULL);
    struct wp_viewport *viewport=wp_viewporter_get_viewport(viewporter,surface);
    struct xdg_surface *role=xdg_wm_base_get_xdg_surface(wm,surface);
    xdg_surface_add_listener(role,&surface_listener,NULL);
    struct xdg_toplevel *top=xdg_surface_get_toplevel(role);
    xdg_toplevel_add_listener(top,&top_listener,NULL);
    xdg_toplevel_set_title(top,"Melania Fractional Scale Proof");
    xdg_toplevel_set_app_id(top,"melania.fractional.proof");
    wl_surface_commit(surface);
    while(!configured || !preferred)
        if(wl_display_dispatch(display)<0) return 6;
    if(preferred!=expected) {
        fprintf(stderr,"preferred scale %u != requested %u\n",preferred,expected);
        return 7;
    }
    const int logical_w=240,logical_h=160;
    const int w=logical_w*expected/120,h=logical_h*expected/120;
    const int stride=w*4,bytes=stride*h;
    char path[]="/tmp/melania-fractional-shm-XXXXXX";
    int fd=mkstemp(path);
    if(fd<0) return 8;
    unlink(path);
    if(ftruncate(fd,bytes)<0) return 8;
    uint32_t *pixels=mmap(NULL,bytes,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(pixels==MAP_FAILED) return 8;
    for(int y=0;y<h;y++) for(int x=0;x<w;x++)
        pixels[y*w+x]=((x/20+y/20)%2)?0xffc04020:0xff2040c0;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,bytes);
    struct wl_buffer *buffer=wl_shm_pool_create_buffer(pool,0,w,h,stride,WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);close(fd);
    wp_viewport_set_destination(viewport,logical_w,logical_h);
    wl_surface_attach(surface,buffer,0,0);
    wl_surface_damage(surface,0,0,logical_w,logical_h);
    struct wl_callback *callback=wl_surface_frame(surface);
    wl_callback_add_listener(callback,&frame_listener,NULL);
    wl_surface_commit(surface);
    while(!presented) if(wl_display_dispatch(display)<0) return 9;
    printf("MELANIA_FRACTIONAL_REAL_CLIENT_PASS scale=%u buffer=%dx%d viewport=%dx%d\n",
           preferred,w,h,logical_w,logical_h);
    wp_viewport_destroy(viewport);
    wp_fractional_scale_v1_destroy(scale);
    xdg_toplevel_destroy(top);xdg_surface_destroy(role);wl_surface_destroy(surface);
    wl_buffer_destroy(buffer);munmap(pixels,bytes);
    wl_display_roundtrip(display);
    wl_display_disconnect(display);
    return 0;
}
