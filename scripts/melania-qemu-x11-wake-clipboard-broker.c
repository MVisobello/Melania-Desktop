/* QEMU diagnostic, launched after protected wake with private parent pipes.
 * Neither a generic clipboard manager nor a Wayland/input authority. */
#define _POSIX_C_SOURCE 200809L
#include "melania-qemu-x11-selection-identity.h"
#include <X11/Xatom.h>
#include <inttypes.h>
#include <errno.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static int64_t tick(void) {
    struct timespec t={0};
    if (clock_gettime(CLOCK_MONOTONIC,&t)) return 0;
    return (int64_t)t.tv_sec*1000000+t.tv_nsec/1000;
}
static bool wait_input(int fd,int64_t until) {
    const int64_t n=(until-tick())/1000;
    struct pollfd p={.fd=fd,.events=POLLIN};
    return n>0 && n<=12000 && poll(&p,1,(int)n)==1 && (p.revents&POLLIN);
}
static bool line(char *out,size_t cap,int64_t until) {
    for (size_t i=0;i+1<cap;i++) {
        char c;
        if (!wait_input(STDIN_FILENO,until)||read(STDIN_FILENO,&c,1)!=1) return false;
        if (c=='\n') {out[i]=0;return true;}
        if (c<32||c>126) return false;
        out[i]=c;
    }
    return false;
}
static bool guest(void) {
    const char *opt=getenv("MELANIA_NATIVE_QEMU_X11_WAKE_CLIP_BROKER");
    if (geteuid()==0 || !opt || strcmp(opt,"YES_DISPOSABLE_QEMU")!=0) return false;
    const char *files[]={"/sys/class/dmi/id/sys_vendor","/sys/class/dmi/id/product_name"};
    for (size_t i=0;i<2;i++) {
        FILE *f=fopen(files[i],"r");
        if (!f) continue;
        char buf[128]={0};
        const bool ok=fgets(buf,sizeof(buf),f) &&
            (strstr(buf,"QEMU")||strstr(buf,"Bochs")||strstr(buf,"KVM"));
        fclose(f);
        if (ok) return true;
    }
    return false;
}
typedef struct {
    Display *d;
    Window broker;
    Atom clip,targets,utf8,property;
    MelaniaQemuX11Peer peer;
    int64_t until;
} Proof;
static bool next(Proof *p,XEvent *ev) {
    if (tick()>=p->until) return false;
    if (!XPending(p->d)&&!wait_input(ConnectionNumber(p->d),p->until)) return false;
    if (!XPending(p->d)) return false;
    XNextEvent(p->d,ev);
    return true;
}
static void reply(Proof *p,const XSelectionRequestEvent *r,Atom property) {
    XEvent out={0};
    out.xselection=(XSelectionEvent){.type=SelectionNotify,.display=p->d,.requestor=r->requestor,
        .selection=r->selection,.target=r->target,.time=r->time,.property=property};
    XSendEvent(p->d,r->requestor,False,0,&out);
    XFlush(p->d);
}
static bool serve(Proof *p,const char *actual,const char *expected) {
    if (strcmp(actual,expected)||XGetSelectionOwner(p->d,p->clip)!=None) return false;
    XSetSelectionOwner(p->d,p->clip,p->broker,CurrentTime);
    XSync(p->d,False);
    if (XGetSelectionOwner(p->d,p->clip)!=p->broker) return false;
    puts("PUBLISHED");
    for (unsigned attempt=0;attempt<24;attempt++) {
        XEvent e;
        if (!next(p,&e)||e.type==SelectionClear) return false;
        if (e.type!=SelectionRequest) continue;
        const XSelectionRequestEvent *r=&e.xselectionrequest;
        const bool query=r->target==p->targets;
        if (!melania_qemu_x11_selection_request(&p->peer,r,p->broker,p->clip,query?p->targets:p->utf8)) {
            if (!r->send_event) reply(p,r,None);
            continue;
        }
        if (query) {
            const Atom supported[]={p->targets,p->utf8};
            XChangeProperty(p->d,r->requestor,r->property,XA_ATOM,32,PropModeReplace,
                (const unsigned char *)supported,2);
            reply(p,r,r->property);
            continue;
        }
        const int64_t at=tick();
        XChangeProperty(p->d,r->requestor,r->property,p->utf8,8,PropModeReplace,
            (const unsigned char *)actual,(int)strlen(actual));
        reply(p,r,r->property);
        XSync(p->d,False);
        if (XGetSelectionOwner(p->d,p->clip)!=p->broker ||
            !melania_qemu_x11_peer_matches(&p->peer,r->requestor)) return false;
        printf("SENT %lx %" PRId64 "\n",r->requestor,at);
        return true;
    }
    return false;
}
static bool receive(Proof *p,const char *expected) {
    Window owner=None;
    for (unsigned i=0;i<120 && tick()<p->until;i++) {
        const Window seen=XGetSelectionOwner(p->d,p->clip);
        if (seen!=None && seen!=p->broker) {
            owner=melania_qemu_x11_selection_owner(&p->peer,p->clip);
            if (owner!=seen) return false;
            break;
        }
        const struct timespec wait={.tv_nsec=10000000};
        nanosleep(&wait,NULL);
    }
    if (owner==None) return false;
    const int64_t at=tick();
    XDeleteProperty(p->d,p->broker,p->property);
    XConvertSelection(p->d,p->clip,p->utf8,p->property,p->broker,CurrentTime);
    XFlush(p->d);
    for (unsigned i=0;i<24;i++) {
        XEvent e;
        if (!next(p,&e)) return false;
        if (e.type!=SelectionNotify) continue;
        const XSelectionEvent *n=&e.xselection;
        if (n->requestor!=p->broker||n->selection!=p->clip||
            n->target!=p->utf8||n->property!=p->property) return false;
        int format=0;Atom type=None;
        unsigned long count=0,more=0;
        unsigned char *data=NULL;
        int rc=XGetWindowProperty(p->d,p->broker,p->property,0,16,True,p->utf8,
                                   &type,&format,&count,&more,&data);
        const size_t want=strlen(expected);
        const bool ok=rc==Success&&type==p->utf8&&format==8&&count==want&&!more&&data&&
            !memcmp(data,expected,want)&&melania_qemu_x11_selection_owner(&p->peer,p->clip)==owner;
        if (ok) printf("RECEIVED %lx %" PRId64 " %.*s\n",owner,at,(int)count,data);
        if (data) XFree(data);
        return ok;
    }
    return false;
}
static bool number(const char *arg,const char *alphabet,int base,uintmax_t max,uintmax_t *value) {
    if (!arg || !*arg || strspn(arg,alphabet)!=strlen(arg)) return false;
    errno=0;
    *value=strtoumax(arg,NULL,base);
    return !errno && *value && *value<=max;
}
int main(int argc,char **argv) {
    setvbuf(stdout,NULL,_IOLBF,0);
    uintmax_t pid,start,xid;
    const char *hex="0123456789abcdef", *decimal="0123456789";
    if (argc!=5 || !guest() ||
        !number(argv[1],decimal,10,INT32_MAX,&pid) ||
        !number(argv[2],decimal,10,UINT64_MAX,&start) ||
        !number(argv[3],hex,16,UINT32_MAX,&xid) ||
        strlen(argv[4])!=32 || strspn(argv[4],hex)!=32) return 2;
    const char *display=getenv("DISPLAY");
    if (!display||display[0]!=':'||!display[1]||strspn(display+1,decimal)!=strlen(display+1)) return 2;
    Proof p={.until=tick()+12000000};
    p.d=XOpenDisplay(display);
    if (!p.d) return 3;
    int status=1;
    if (!melania_qemu_x11_peer_pin(p.d,(Window)xid,(pid_t)pid,(uint64_t)start,&p.peer)) goto done;
    p.broker=XCreateSimpleWindow(p.d,DefaultRootWindow(p.d),0,0,1,1,0,0,0);
    p.clip=XInternAtom(p.d,"CLIPBOARD",False);
    p.targets=XInternAtom(p.d,"TARGETS",False);
    p.utf8=XInternAtom(p.d,"UTF8_STRING",False);
    p.property=XInternAtom(p.d,"_MELANIA_QEMU_WAKE_TRANSFER",False);
    if (!p.broker||!p.clip||!p.targets||!p.utf8||!p.property||
        XGetSelectionOwner(p.d,p.clip)!=None) goto done;
    puts("EMPTY_AND_PINNED");
    char a[64],w[64],x[64];
    snprintf(w,sizeof(w),"melania-wake:%s:WAYLAND",argv[4]);
    snprintf(x,sizeof(x),"melania-wake:%s:X11",argv[4]);
    if (line(a,sizeof(a),p.until)&&serve(&p,a,w)&&line(a,sizeof(a),p.until)&&
        !strcmp(a,"PULL")&&receive(&p,x)&&line(a,sizeof(a),p.until)&&!strcmp(a,"CHECK_CLEAR")) {
        for (unsigned i=0;i<120 && tick()<p.until;i++) {
            const Window former=XGetSelectionOwner(p.d,p.clip);
            if (former==None) {puts("FINAL_X11_EMPTY");status=0;break;}
            if (melania_qemu_x11_selection_owner(&p.peer,p.clip)!=former) break;
            const struct timespec wait={.tv_nsec=10000000};
            nanosleep(&wait,NULL);
        }
    }
done:
    if (p.broker&&p.clip&&XGetSelectionOwner(p.d,p.clip)==p.broker)
        XSetSelectionOwner(p.d,p.clip,None,CurrentTime);
    XCloseDisplay(p.d);
    return status;
}
