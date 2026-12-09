/* A real one-window Wayland Notes client, separate from the locker and KMS.
 * Cairo supplies application text, title bar, document and background.
 * The probe observes these actual client pixels, not a compositor marker. */
#define _GNU_SOURCE
#include <cairo.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

enum { W=624, H=384, STRIDE=W*4, BYTES=H*STRIDE };
struct app {
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct xdg_wm_base *wm;
    struct wl_surface *surface;
    bool configured,done,closed;
};

static void text(cairo_t *cr, int x, int y, double size, bool bold, const char *s) {
    cairo_select_font_face(cr,"DejaVu Sans",CAIRO_FONT_SLANT_NORMAL,
                           bold?CAIRO_FONT_WEIGHT_BOLD:CAIRO_FONT_WEIGHT_NORMAL);
    cairo_set_font_size(cr,size);
    cairo_move_to(cr,x,y);
    cairo_show_text(cr,s);
}
static void box(cairo_t *cr, double r,double g,double b,int x,int y,int w,int h) {
    cairo_set_source_rgb(cr,r,g,b);
    cairo_rectangle(cr,x,y,w,h);
    cairo_fill(cr);
}
static bool paint(unsigned char *pixels) {
    cairo_surface_t *image=cairo_image_surface_create_for_data(pixels,CAIRO_FORMAT_RGB24,W,H,STRIDE);
    cairo_t *cr=cairo_create(image);
    box(cr,.96,.96,.91,0,0,W,H);
    box(cr,.08,.19,.29,0,0,W,58);
    cairo_set_source_rgb(cr,.97,.99,1);
    text(cr,28,37,24,true,"Melania Notes");
    box(cr,.88,.90,.86,0,58,136,H-58);
    cairo_set_source_rgb(cr,.16,.29,.30);
    text(cr,19,108,15,true,"Notebooks");
    text(cr,19,147,14,false,"Desktop");
    text(cr,19,178,14,false,"Ideas");
    cairo_set_source_rgb(cr,.12,.19,.23);
    text(cr,167,119,24,true,"Desktop checklist");
    text(cr,168,173,16,false,"Keep the original document open.");
    text(cr,168,213,16,false,"Review the layout and the text.");
    text(cr,168,253,16,false,"Save notes for the next session.");
    box(cr,.77,.81,.76,167,283,415,2);
    cairo_set_source_rgb(cr,.24,.34,.30);
    text(cr,168,322,13,false,"Local notebook  •  Three items");
    cairo_surface_flush(image);
    bool ok=cairo_status(cr)==CAIRO_STATUS_SUCCESS && cairo_surface_status(image)==CAIRO_STATUS_SUCCESS;
    cairo_destroy(cr);
    cairo_surface_destroy(image);
    return ok;
}
static void ping(void *p,struct xdg_wm_base *wm,uint32_t serial) {
    (void)p;xdg_wm_base_pong(wm,serial);
}
static const struct xdg_wm_base_listener wm_listener={.ping=ping};
static void shm_format(void *p,struct wl_shm *shm,uint32_t format) {
    (void)p;(void)shm;(void)format;
}
static const struct wl_shm_listener shm_listener={.format=shm_format};
static void buffer_release(void *p,struct wl_buffer *buffer) {(void)p;(void)buffer;}
static const struct wl_buffer_listener buffer_listener={.release=buffer_release};
static void global(void *p,struct wl_registry *reg,uint32_t name,const char *interface,uint32_t version) {
    (void)version;
    struct app *app=p;
    if(strcmp(interface,wl_compositor_interface.name)==0)
        app->compositor=wl_registry_bind(reg,name,&wl_compositor_interface,1);
    else if(strcmp(interface,wl_shm_interface.name)==0) {
        app->shm=wl_registry_bind(reg,name,&wl_shm_interface,1);
        wl_shm_add_listener(app->shm,&shm_listener,p);
    }
    else if(strcmp(interface,xdg_wm_base_interface.name)==0) {
        app->wm=wl_registry_bind(reg,name,&xdg_wm_base_interface,1);
        xdg_wm_base_add_listener(app->wm,&wm_listener,p);
    }
}
static void global_remove(void *p,struct wl_registry *r,uint32_t n) {(void)p;(void)r;(void)n;}
static const struct wl_registry_listener reg_listener={.global=global,.global_remove=global_remove};
static void configure(void *p,struct xdg_surface *surface,uint32_t serial) {
    xdg_surface_ack_configure(surface,serial);((struct app*)p)->configured=true;
}
static const struct xdg_surface_listener surface_listener={.configure=configure};
static void top_configure(void *p,struct xdg_toplevel *t,int32_t w,int32_t h,struct wl_array *s) {
    (void)p;(void)t;(void)w;(void)h;(void)s;
}
static void top_close(void *p,struct xdg_toplevel *t) {
    (void)t;((struct app*)p)->closed=true;
}
static const struct xdg_toplevel_listener top_listener={.configure=top_configure,.close=top_close};
static void presented(void *p,struct wl_callback *cb,uint32_t now) {
    (void)now;wl_callback_destroy(cb);
    ((struct app*)p)->done=true;
    puts("MELANIA_ORDINARY_NOTES_KMS_FRAME_CALLBACK=true");
    fflush(stdout);
}
static const struct wl_callback_listener frame_listener={.done=presented};

int main(int argc,char **argv) {
    if(argc!=2 || !getenv("MELANIA_QEMU_ORDINARY_NOTES_APP") ||
       strcmp(getenv("MELANIA_QEMU_ORDINARY_NOTES_APP"),"YES_DISPOSABLE_QEMU")!=0) return 78;
    char name[64]={0};
    for(int i=0;i<200 && name[0]==0;i++) {
        FILE *source=fopen(argv[1],"r");
        if(source) {
            if(fscanf(source,"%63[A-Za-z0-9-]",name)!=1) name[0]=0;
            fclose(source);
        }
        if(!name[0]) usleep(100000);
    }
    if(!name[0]) return 1;
    struct wl_display *display=wl_display_connect(name);
    if(!display) return 1;
    struct app app={0};
    struct wl_registry *reg=wl_display_get_registry(display);
    wl_registry_add_listener(reg,&reg_listener,&app);
    if(wl_display_roundtrip(display)<0 || !app.compositor || !app.shm || !app.wm) return 1;
    app.surface=wl_compositor_create_surface(app.compositor);
    struct xdg_surface *xdg=xdg_wm_base_get_xdg_surface(app.wm,app.surface);
    xdg_surface_add_listener(xdg,&surface_listener,&app);
    struct xdg_toplevel *top=xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top,&top_listener,&app);
    xdg_toplevel_set_title(top,"Melania Notes");
    xdg_toplevel_set_app_id(top,"org.melania.Notes.Qemu");
    wl_surface_commit(app.surface);
    if(wl_display_roundtrip(display)<0 || !app.configured || app.closed) return 1;
    int fd=memfd_create("melania-notes-document",MFD_CLOEXEC);
    if(fd<0 || ftruncate(fd,BYTES)!=0) return 1;
    unsigned char *pixels=mmap(NULL,BYTES,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(pixels==MAP_FAILED || !paint(pixels)) return 1;
    struct wl_shm_pool *pool=wl_shm_create_pool(app.shm,fd,BYTES);
    struct wl_buffer *buffer=wl_shm_pool_create_buffer(pool,0,W,H,STRIDE,WL_SHM_FORMAT_XRGB8888);
    wl_buffer_add_listener(buffer,&buffer_listener,&app);
    struct wl_callback *frame=wl_surface_frame(app.surface);
    wl_callback_add_listener(frame,&frame_listener,&app);
    wl_surface_attach(app.surface,buffer,0,0);
    wl_surface_damage(app.surface,0,0,W,H);
    wl_surface_commit(app.surface);
    wl_shm_pool_destroy(pool);
    close(fd);
    if(wl_display_flush(display)<0) return 1;
    // Keep the original application role alive for the restored frame.
    while(!app.closed && wl_display_dispatch(display)>=0) {}
    if(!app.closed) fprintf(stderr,"MELANIA_ORDINARY_NOTES_DISPATCH_ERROR=true\n");
    munmap(pixels,BYTES);
    return app.done && app.closed?0:1;
}
