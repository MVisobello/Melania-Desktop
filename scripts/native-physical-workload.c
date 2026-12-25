// Deterministic nonprivileged client used identically under both compositors.
// Local callback receipt times are APP CADENCE, never KMS presentation times.
#define _GNU_SOURCE
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

enum { WIDTH=640, HEIGHT=480, STRIDE=WIDTH*4, BYTES=STRIDE*HEIGHT, MAX_FRAMES=14400 };
struct slot { struct wl_buffer *buffer; uint32_t *pixels; bool busy; };
struct app {
    struct wl_display *display;
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct xdg_wm_base *wm;
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *top;
    struct wl_callback *callback;
    struct slot slots[2];
    bool configured, closed, bad_size, pending;
    unsigned submitted, completed;
    uint64_t times[MAX_FRAMES];
    uint64_t start, finish;
};
static uint64_t now_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC,&t)!=0) { perror("clock_gettime"); exit(1); }
    return (uint64_t)t.tv_sec*UINT64_C(1000000000)+(uint64_t)t.tv_nsec;
}
static void shm_format(void *data,struct wl_shm *shm,uint32_t format) {(void)data;(void)shm;(void)format;}
static const struct wl_shm_listener shm_listener={shm_format};
static void global(void *data,struct wl_registry *r,uint32_t name,const char *interface,uint32_t version) {
    struct app *a=data;
    (void)version;
    if (!strcmp(interface,wl_compositor_interface.name))
        a->compositor=wl_registry_bind(r,name,&wl_compositor_interface,1);
    else if (!strcmp(interface,wl_shm_interface.name)) {
        a->shm=wl_registry_bind(r,name,&wl_shm_interface,1);
        wl_shm_add_listener(a->shm,&shm_listener,a);
    }
    else if (!strcmp(interface,xdg_wm_base_interface.name))
        a->wm=wl_registry_bind(r,name,&xdg_wm_base_interface,1);
}
static void removed(void *data,struct wl_registry *r,uint32_t name) {(void)data;(void)r;(void)name;}
static const struct wl_registry_listener registry_listener={global,removed};
static void ping(void *data,struct xdg_wm_base *wm,uint32_t serial) {(void)data;xdg_wm_base_pong(wm,serial);}
static const struct xdg_wm_base_listener wm_listener={ping};
static void configured(void *data,struct xdg_surface *surface,uint32_t serial) {
    struct app *a=data;xdg_surface_ack_configure(surface,serial);a->configured=true;
}
static const struct xdg_surface_listener surface_listener={configured};
static void size(void *data,struct xdg_toplevel *t,int32_t w,int32_t h,struct wl_array *states) {
    struct app *a=data;(void)t;(void)states;
    if ((w!=0&&w!=WIDTH)||(h!=0&&h!=HEIGHT)) a->bad_size=true;
}
static void close_top(void *data,struct xdg_toplevel *t) {
    struct app *a=data;(void)t;a->closed=true;
}
// Bound to version 1: newer toplevel events cannot arrive.
static const struct xdg_toplevel_listener top_listener={.configure=size,.close=close_top};
static void released(void *data,struct wl_buffer *buffer) {
    struct slot *s=data;(void)buffer;s->busy=false;
}
static const struct wl_buffer_listener buffer_listener={released};
static void frame_done(void *data,struct wl_callback *cb,uint32_t time) {
    struct app *a=data;(void)time;
    if (cb != a->callback || !a->pending || a->completed>=MAX_FRAMES) {
        a->closed=true;return;
    }
    a->times[a->completed++]=now_ns();
    a->pending=false;a->callback=NULL;wl_callback_destroy(cb);
}
static const struct wl_callback_listener frame_listener={frame_done};

// Service only Wayland events until an actual event or a bounded local
// deadline. Polling does not render additional frames or spin at idle.
static int dispatch_until(struct app *a,uint64_t deadline) {
    while (wl_display_prepare_read(a->display)!=0)
        if (wl_display_dispatch_pending(a->display)<0) return -1;
    int flush=wl_display_flush(a->display);
    if(flush<0&&errno!=EAGAIN){wl_display_cancel_read(a->display);return -1;}
    struct pollfd fd={.fd=wl_display_get_fd(a->display),.events=POLLIN|(flush<0?POLLOUT:0)};
    uint64_t now=now_ns();
    int ms=deadline>now?(int)((deadline-now+999999)/1000000):0;
    int r=poll(&fd,1,ms);
    if(r<0&&errno==EINTR){wl_display_cancel_read(a->display);return 0;}
    if(r<0||(fd.revents&(POLLERR|POLLHUP|POLLNVAL))){wl_display_cancel_read(a->display);return -1;}
    if(r>0&&(fd.revents&POLLIN)) {
        if(wl_display_read_events(a->display)<0)return -1;
    }else wl_display_cancel_read(a->display);
    if(r>0&&(fd.revents&POLLOUT)) {
        if(wl_display_flush(a->display)<0&&errno!=EAGAIN)return -1;
    }
    return wl_display_dispatch_pending(a->display)<0?-1:0;
}
static int submit(struct app *a,unsigned index) {
    struct slot *s=NULL;
    for(unsigned i=0;i<2;i++) if(!a->slots[i].busy){s=&a->slots[i];break;}
    if(!s||a->pending)return 0;
    // The same 640×480 SHM pixels and moving square, independent of GPU
    // and compositor. No readback, privileged counters or dynamic quality.
    unsigned square_x=(index*7)%(WIDTH-96),square_y=(index*3)%(HEIGHT-96);
    for(unsigned y=0;y<HEIGHT;y++)for(unsigned x=0;x<WIDTH;x++){
        uint32_t pixel=((x+index)&255)<<16 | ((y+index*3)&255)<<8 | ((x^y)&255);
        if(x>=square_x&&x<square_x+96&&y>=square_y&&y<square_y+96)pixel=0x00ffffff;
        s->pixels[y*WIDTH+x]=pixel|0xff000000;
    }
    s->busy=true;
    wl_surface_attach(a->surface,s->buffer,0,0);
    wl_surface_damage(a->surface,0,0,WIDTH,HEIGHT);
    a->callback=wl_surface_frame(a->surface);
    if(!a->callback)return -1;
    wl_callback_add_listener(a->callback,&frame_listener,a);a->pending=true;
    wl_surface_commit(a->surface);a->submitted++;
    return 1;
}
static int run(struct app *a,unsigned seconds,unsigned fps) {
    a->display=wl_display_connect(NULL);
    if(!a->display)return -1;
    struct wl_registry *registry=wl_display_get_registry(a->display);
    wl_registry_add_listener(registry,&registry_listener,a);
    if(wl_display_roundtrip(a->display)<0||!a->compositor||!a->shm||!a->wm)return -1;
    xdg_wm_base_add_listener(a->wm,&wm_listener,a);
    a->surface=wl_compositor_create_surface(a->compositor);
    a->xdg=xdg_wm_base_get_xdg_surface(a->wm,a->surface);
    xdg_surface_add_listener(a->xdg,&surface_listener,a);
    a->top=xdg_surface_get_toplevel(a->xdg);
    xdg_toplevel_add_listener(a->top,&top_listener,a);
    xdg_toplevel_set_title(a->top,"Melania benchmark SHM 640x480");
    xdg_toplevel_set_app_id(a->top,"org.melania.validation.workload");
    xdg_toplevel_set_min_size(a->top,WIDTH,HEIGHT);
    xdg_toplevel_set_max_size(a->top,WIDTH,HEIGHT);
    wl_surface_commit(a->surface);
    uint64_t configure_deadline=now_ns()+UINT64_C(5000000000);
    while(!a->configured&&!a->closed&&now_ns()<configure_deadline)
        if(dispatch_until(a,configure_deadline)<0)return -1;
    if(!a->configured||a->closed||a->bad_size)return -1;
    int fd=memfd_create("melania-benchmark-shm",MFD_CLOEXEC);
    if(fd<0||ftruncate(fd,2*BYTES)<0)return -1;
    void *memory=mmap(NULL,2*BYTES,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(memory==MAP_FAILED)return -1;
    struct wl_shm_pool *pool=wl_shm_create_pool(a->shm,fd,2*BYTES);
    for(unsigned i=0;i<2;i++){
        struct slot *s=&a->slots[i];
        s->pixels=(uint32_t*)((char*)memory+i*BYTES);
        s->buffer=wl_shm_pool_create_buffer(pool,i*BYTES,WIDTH,HEIGHT,STRIDE,WL_SHM_FORMAT_XRGB8888);
        wl_buffer_add_listener(s->buffer,&buffer_listener,s);
    }
    wl_shm_pool_destroy(pool);close(fd);
    uint64_t period=UINT64_C(1000000000)/fps;
    a->start=now_ns();
    uint64_t next=a->start,deadline=a->start+(uint64_t)seconds*UINT64_C(1000000000);
    while(!a->closed&&!a->bad_size&&now_ns()<deadline) {
        if(wl_display_dispatch_pending(a->display)<0)return -1;
        uint64_t now=now_ns();
        bool available=!a->pending&&(!a->slots[0].busy||!a->slots[1].busy);
        if(available&&now>=next&&now<deadline) {
            if(submit(a,a->submitted)<0)return -1;
            // Do not catch up by issuing a burst when a compositor stalls.
            next=now+period;
        }
        uint64_t wake=deadline;
        if(!a->pending&&(!a->slots[0].busy||!a->slots[1].busy)&&next<wake)wake=next;
        if(dispatch_until(a,wake)<0)return -1;
    }
    a->finish=now_ns();
    // Only callback times observed during the fixed workload count.
    // Abort a closed/resized/stalled workload rather than reporting fake zero.
    int status=(!a->closed&&!a->bad_size&&a->submitted>0&&a->completed>0&&
        a->finish>=deadline&&a->finish-deadline<UINT64_C(2000000000))?0:-1;
    if(a->callback)wl_callback_destroy(a->callback);
    xdg_toplevel_destroy(a->top);xdg_surface_destroy(a->xdg);wl_surface_destroy(a->surface);
    for(unsigned i=0;i<2;i++)wl_buffer_destroy(a->slots[i].buffer);
    wl_display_flush(a->display);
    wl_display_disconnect(a->display);
    munmap(memory,2*BYTES);
    return status;
}
static unsigned parse(const char *text,unsigned min,unsigned max) {
    char *end=NULL;errno=0;unsigned long n=strtoul(text,&end,10);
    if(errno||!end||*end||n<min||n>max)return 0;
    return (unsigned)n;
}
int main(int argc,char **argv) {
    if(argc!=4){fprintf(stderr,"usage: %s SECONDS FPS CALLBACK_CSV\n",argv[0]);return 2;}
    unsigned seconds=parse(argv[1],5,120),fps=parse(argv[2],10,60);
    if(!seconds||!fps)return 2;
    struct app *a=calloc(1,sizeof(*a));
    if(!a)return 1;
    if(run(a,seconds,fps)<0){fprintf(stderr,"workload incomplete; no valid capture\n");free(a);return 1;}
    FILE *f=fopen(argv[3],"wx");
    if(!f){perror("callback capture");free(a);return 1;}
    fprintf(f,"scope=application_callback_receipt_not_presentation\nwidth=%u\nheight=%u\nrequested_fps=%u\nrequested_seconds=%u\nstart_ns=%"PRIu64"\nend_ns=%"PRIu64"\nsubmitted=%u\ncompleted=%u\ncallback_monotonic_ns\n",WIDTH,HEIGHT,fps,seconds,a->start,a->finish,a->submitted,a->completed);
    for(unsigned i=0;i<a->completed;i++)fprintf(f,"%"PRIu64"\n",a->times[i]);
    int failed=ferror(f);
    if(fclose(f)!=0)failed=1;
    free(a);
    return failed?1:0;
}
