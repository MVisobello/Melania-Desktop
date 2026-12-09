/* A real one-window Wayland Notes client, separate from the locker and KMS.
 * Cairo supplies application text, title bar, document and background.
 * The probe observes these actual client pixels, not a compositor marker. */
#define _GNU_SOURCE
#include <cairo.h>
#include <fcntl.h>
#include <stdbool.h>
#include <signal.h>
#include <poll.h>
#include <errno.h>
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
    bool input,input_observer,pointer_focus,keyboard_focus,failed;
    unsigned clicks,keys,pointer_enters,keyboard_enters;
    struct wl_pointer *pointer;
    struct wl_keyboard *keyboard;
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
static bool paint(unsigned char *pixels,bool secondary) {
    cairo_surface_t *image=cairo_image_surface_create_for_data(pixels,CAIRO_FORMAT_RGB24,W,H,STRIDE);
    cairo_t *cr=cairo_create(image);
    box(cr,.96,.96,.91,0,0,W,H);
    if(secondary) box(cr,.29,.12,.22,0,0,W,58);
    else box(cr,.08,.19,.29,0,0,W,58);
    cairo_set_source_rgb(cr,.97,.99,1);
    text(cr,28,37,24,true,"Melania Notes");
    box(cr,.88,.90,.86,0,58,136,H-58);
    cairo_set_source_rgb(cr,.16,.29,.30);
    text(cr,19,108,15,true,"Notebooks");
    text(cr,19,147,14,false,"Desktop");
    text(cr,19,178,14,false,"Ideas");
    cairo_set_source_rgb(cr,.12,.19,.23);
    text(cr,167,119,24,true,secondary?"Second notebook":"Desktop checklist");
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
static void input_fault(struct app *app) {
    if(!app->failed) {
        fputs("MELANIA_ORDINARY_NOTES_INPUT_FAULT=true\n",stderr);
        fflush(stderr);
    }
    app->failed=true;
}
static void pointer_enter(void *p,struct wl_pointer *ptr,uint32_t serial,struct wl_surface *surface,
                          wl_fixed_t x,wl_fixed_t y) {
    (void)ptr;(void)serial;
    struct app *app=p;
    double px=wl_fixed_to_double(x),py=wl_fixed_to_double(y);
    if(app->input_observer || !app->done || app->failed || surface!=app->surface || ++app->pointer_enters!=1 ||
       px<295. || px>329. || py<175. || py>209.) {input_fault(app);return;}
    app->pointer_focus=true;
}
static void pointer_leave(void *p,struct wl_pointer *ptr,uint32_t serial,struct wl_surface *surface) {
    (void)ptr;(void)serial;
    struct app *app=p;
    if(surface!=app->surface || app->keys!=2) input_fault(app);
    app->pointer_focus=false;
}
static void pointer_motion(void *p,struct wl_pointer *ptr,uint32_t time,wl_fixed_t x,wl_fixed_t y) {
    (void)ptr;(void)time;(void)x;(void)y;
    struct app *app=p;
    if(!app->pointer_focus) input_fault(app);
}
static void pointer_button(void *p,struct wl_pointer *ptr,uint32_t serial,uint32_t time,uint32_t button,uint32_t state) {
    (void)ptr;(void)time;(void)serial;
    struct app *app=p;
    unsigned want=app->clicks==0?WL_POINTER_BUTTON_STATE_PRESSED:WL_POINTER_BUTTON_STATE_RELEASED;
    if(app->failed || !app->pointer_focus || button!=0x110 || app->clicks>=2 || want!=state) {
        input_fault(app);return;
    }
    app->clicks++;
}
static void pointer_axis(void *p,struct wl_pointer *ptr,uint32_t time,uint32_t axis,wl_fixed_t v) {
    (void)ptr;(void)time;(void)axis;(void)v;input_fault(p);
}
static const struct wl_pointer_listener pointer_listener={.enter=pointer_enter,.leave=pointer_leave,
    .motion=pointer_motion,.button=pointer_button,.axis=pointer_axis};
static void keyboard_keymap(void *p,struct wl_keyboard *kb,uint32_t format,int32_t fd,uint32_t count) {
    (void)p;(void)kb;(void)format;(void)count;if(fd>=0)close(fd);
}
static void keyboard_enter(void *p,struct wl_keyboard *kb,uint32_t serial,struct wl_surface *surface,struct wl_array *keys) {
    (void)kb;(void)serial;
    struct app *app=p;
    if(app->input_observer || !app->done || app->failed || !app->pointer_focus || surface!=app->surface || keys->size!=0 ||
       ++app->keyboard_enters!=1) {input_fault(app);return;}
    app->keyboard_focus=true;
}
static void keyboard_leave(void *p,struct wl_keyboard *kb,uint32_t serial,struct wl_surface *surface) {
    (void)kb;(void)serial;
    struct app *app=p;
    if(surface!=app->surface || app->keys!=2) input_fault(app);
    app->keyboard_focus=false;
}
static void keyboard_key(void *p,struct wl_keyboard *kb,uint32_t serial,uint32_t time,uint32_t key,uint32_t state) {
    (void)kb;(void)serial;(void)time;
    struct app *app=p;
    unsigned want=app->keys==0?WL_KEYBOARD_KEY_STATE_PRESSED:WL_KEYBOARD_KEY_STATE_RELEASED;
    if(app->failed || !app->keyboard_focus || !app->pointer_focus || app->clicks!=2 ||
        key!=67 || app->keys>=2 || want!=state) {input_fault(app);return;}
    if(++app->keys==2) {
        puts("MELANIA_ORDINARY_NOTES_EXACT_FOCUS_CLICK_F9=1,2,2");
        fflush(stdout);
    }
}
static void keyboard_modifiers(void *p,struct wl_keyboard *kb,uint32_t serial,uint32_t d,uint32_t l,uint32_t k,uint32_t g) {
    (void)p;(void)kb;(void)serial;(void)d;(void)l;(void)k;(void)g;
}
static const struct wl_keyboard_listener keyboard_listener={.keymap=keyboard_keymap,.enter=keyboard_enter,
    .leave=keyboard_leave,.key=keyboard_key,.modifiers=keyboard_modifiers};
static void seat_caps(void *p,struct wl_seat *seat,uint32_t caps) {
    struct app *app=p;
    if((caps&WL_SEAT_CAPABILITY_POINTER) && !app->pointer) {
        app->pointer=wl_seat_get_pointer(seat);
        wl_pointer_add_listener(app->pointer,&pointer_listener,app);
    }
    if((caps&WL_SEAT_CAPABILITY_KEYBOARD) && !app->keyboard) {
        app->keyboard=wl_seat_get_keyboard(seat);
        wl_keyboard_add_listener(app->keyboard,&keyboard_listener,app);
    }
}
static const struct wl_seat_listener seat_listener={.capabilities=seat_caps};
static void global(void *p,struct wl_registry *reg,uint32_t name,const char *interface,uint32_t version) {
    (void)version;
    struct app *app=p;
    if(strcmp(interface,wl_compositor_interface.name)==0)
        app->compositor=wl_registry_bind(reg,name,&wl_compositor_interface,1);
    else if(strcmp(interface,wl_shm_interface.name)==0) {
        app->shm=wl_registry_bind(reg,name,&wl_shm_interface,1);
        wl_shm_add_listener(app->shm,&shm_listener,p);
    }
    else if(app->input && strcmp(interface,wl_seat_interface.name)==0) {
        struct wl_seat *seat=wl_registry_bind(reg,name,&wl_seat_interface,1);
        wl_seat_add_listener(seat,&seat_listener,app);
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

static volatile sig_atomic_t unmap_requested;
static void request_original_unmap(int sig) {(void)sig;unmap_requested=1;}

int main(int argc,char **argv) {
    bool secondary=argc==3 && strcmp(argv[2],"secondary-qemu-optics")==0;
    if((argc!=2 && !secondary) || !getenv("MELANIA_QEMU_ORDINARY_NOTES_APP") ||
       strcmp(getenv("MELANIA_QEMU_ORDINARY_NOTES_APP"),"YES_DISPOSABLE_QEMU")!=0) return 78;
    const char *mode=getenv("MELANIA_QEMU_ORDINARY_NOTES_APP_REPLAY");
    bool replay=mode && strcmp(mode,"YES_DISPOSABLE_QEMU")==0;
    if(mode && !replay) return 78;
    if(replay && secondary) {
        struct sigaction sa={.sa_handler=request_original_unmap};
        if(sigemptyset(&sa.sa_mask)!=0 || sigaction(SIGUSR1,&sa,NULL)!=0) return 1;
    }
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
    const char *input=getenv("MELANIA_QEMU_ORDINARY_NOTES_APP_INPUT");
    const char *observer=getenv("MELANIA_QEMU_ORDINARY_NOTES_APP_INPUT_OBSERVER");
    struct app app={.input=input && strcmp(input,"YES_DISPOSABLE_QEMU")==0,
                    .input_observer=observer && strcmp(observer,"YES_DISPOSABLE_QEMU")==0};
    if(observer && (!app.input_observer || !secondary || !app.input || !replay)) return 78;
    struct wl_registry *reg=wl_display_get_registry(display);
    wl_registry_add_listener(reg,&reg_listener,&app);
    if(wl_display_roundtrip(display)<0 || !app.compositor || !app.shm || !app.wm) return 1;
    if(secondary && app.input && !app.input_observer) return 78;
    if(app.input && (wl_display_roundtrip(display)<0 || !app.pointer || !app.keyboard)) return 1;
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
    if(pixels==MAP_FAILED || !paint(pixels,secondary)) return 1;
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
    bool unmapped=false;
    while(!app.closed && !app.failed) {
        if(!replay || !secondary) {
            if(wl_display_dispatch(display)<0) break;
            continue;
        }
        if(unmap_requested) {
            if(unmapped || !app.done) {input_fault(&app);break;}
            unmap_requested=0;
            wl_surface_attach(app.surface,NULL,0,0);
            wl_surface_commit(app.surface);
            if(wl_display_roundtrip(display)<0) break;
            unmapped=true;
            puts("MELANIA_ORDINARY_NOTES_EXACT_UNMAP_ROUNDTRIP=true");
            fflush(stdout);
        }
        if(wl_display_dispatch_pending(display)<0) break;
        struct pollfd ev={.fd=wl_display_get_fd(display),.events=POLLIN};
        int result=poll(&ev,1,25);
        if(result<0 && errno==EINTR) continue;
        if(result<0 || (ev.revents&(POLLERR|POLLHUP|POLLNVAL))) break;
        if(result>0 && wl_display_dispatch(display)<0) break;
    }
    if(!app.closed) fprintf(stderr,"MELANIA_ORDINARY_NOTES_DISPATCH_ERROR=true\n");
    munmap(pixels,BYTES);
    return app.done && app.closed?0:1;
}
