/* Separate diagnostic only. Parent orchestration is not default-enabled. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <libseat.h>
#include <linux/limits.h>
#include <poll.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include <drm_fourcc.h>
#ifdef MELANIA_FIXTURE_FRESH_GLES
#include "qemu-drm-fresh-gles.h"
#endif

#define PARENT "/sys/devices/pci0000:00/0000:00:05.0"
static bool active, revoked;
static void enabled(struct libseat *s, void *u) { (void)s; (void)u; active = !revoked; }
static void disabled(struct libseat *s, void *u)
{
    (void)u;
    active = false;
    revoked = true;
    libseat_disable_seat(s);
}
static const struct libseat_seat_listener listener = {enabled, disabled};

static bool same(int fd, const char *path, bool character)
{
    struct stat a, b;
    return fstat(fd, &a) == 0 && lstat(path, &b) == 0 &&
           a.st_dev == b.st_dev && a.st_ino == b.st_ino &&
           (character ? (S_ISCHR(a.st_mode) && S_ISCHR(b.st_mode) &&
                         major(a.st_rdev) == 226 && a.st_rdev == b.st_rdev) :
                        (S_ISDIR(a.st_mode) && S_ISDIR(b.st_mode)));
}

static bool exact(const char *path, const char *expected)
{
    char bytes[128];
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return false;
    ssize_t n = read(fd, bytes, sizeof(bytes));
    close(fd);
    return n >= 0 && (size_t)n == strlen(expected) && !memcmp(bytes, expected, n);
}

static bool current(struct libseat *s, int parent, int card, int fd,
                    const char *sys, const char *node)
{
    return libseat_dispatch(s, 0) >= 0 && active && !revoked &&
           same(parent, PARENT, false) && same(card, sys, false) &&
           same(fd, node, true) && drmIsMaster(fd) == 1;
}

static int prop(int fd, drmModeAtomicReq *req, uint32_t obj, uint32_t type,
                const char *name, uint64_t value)
{
    drmModeObjectPropertiesPtr p = drmModeObjectGetProperties(fd, obj, type);
    if (!p) return -1;
    int result = -1;
    for (uint32_t i = 0; i < p->count_props; i++) {
        drmModePropertyPtr def = drmModeGetProperty(fd, p->props[i]);
        if (def && !strcmp(def->name, name))
            result = drmModeAtomicAddProperty(req, obj, def->prop_id, value);
        drmModeFreeProperty(def);
        if (result >= 0) break;
    }
    drmModeFreeObjectProperties(p);
    return result;
}

static bool has(int fd, uint32_t obj, uint32_t type, const char *name, uint64_t value)
{
    drmModeObjectPropertiesPtr p = drmModeObjectGetProperties(fd, obj, type);
    if (!p) return false;
    bool matched = false;
    for (uint32_t i = 0; i < p->count_props; i++) {
        drmModePropertyPtr def = drmModeGetProperty(fd, p->props[i]);
        if (def && !strcmp(def->name, name) && p->prop_values[i] == value)
            matched = true;
        drmModeFreeProperty(def);
    }
    drmModeFreeObjectProperties(p);
    return matched;
}

#ifdef MELANIA_FIXTURE_FRESH_GLES
static bool exact_front(int fd, uint32_t connector, uint32_t crtc, uint32_t plane,
                        uint32_t fb, uint32_t blob, const drmModeModeInfo *mode)
{
    drmModeCrtcPtr c = drmModeGetCrtc(fd, crtc);
    drmModePlanePtr p = drmModeGetPlane(fd, plane);
    bool match = c && p && c->mode_valid && c->buffer_id == fb && !c->x && !c->y &&
                 !memcmp(&c->mode, mode, sizeof(*mode)) && p->crtc_id == crtc && p->fb_id == fb &&
                 has(fd, connector, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", crtc) &&
                 has(fd, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 1) &&
                 has(fd, crtc, DRM_MODE_OBJECT_CRTC, "MODE_ID", blob);
    drmModeFreePlane(p);
    drmModeFreeCrtc(c);
    return match;
}

static bool switch_front(int fd, uint32_t plane, uint32_t fb, uint32_t flags)
{
    drmModeAtomicReq *req = drmModeAtomicAlloc();
    if (!req) return false;
    bool ok = prop(fd, req, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", fb) >= 0 &&
              drmModeAtomicCommit(fd, req, flags, NULL) == 0;
    drmModeAtomicFree(req);
    return ok;
}
#endif

static bool ack(struct libseat *seat, char expected)
{
    struct pollfd fds[] = {{STDIN_FILENO, POLLIN, 0}, {libseat_get_fd(seat), POLLIN, 0}};
    char b[2];
    /* Private host bytes bound to current run. No retry or late success. */
    return poll(fds, 2, 2000) == 1 && fds[0].revents == POLLIN &&
           fds[1].revents == 0 && read(STDIN_FILENO, b, sizeof(b)) == 1 && b[0] == expected;
}

int main(int argc, char **argv)
{
    unsigned minor_number;
    const char *renderer_flag = getenv("MELANIA_QEMU_FRESH_RENDERER");
    if (renderer_flag && strcmp(renderer_flag, "YES_DISPOSABLE_QEMU")) return 78;
#ifdef MELANIA_FIXTURE_FRESH_GLES
    bool fresh_renderer = renderer_flag != NULL;
    if (fresh_renderer &&
        (!getenv("MELANIA_QEMU_FRESH_BLACK_BOOT") ||
         strcmp(getenv("MELANIA_QEMU_FRESH_BLACK_BOOT"), "PINNED_NOBLE_NO_FBDEV")))
        return 78;
#else
    if (renderer_flag) return 78;
#endif
    char extra, node[32], sys[PATH_MAX], dev_attr[PATH_MAX], wanted[32];
    /* fd 3 holds the original PCI parent, fd 4 the new sysfs card directory.
     * No KMS, client, input or old-render fd is transferred to this process. */
    if (argc != 3 || strcmp(argv[1], "--isolated-fresh-black") ||
        !getenv("MELANIA_QEMU_FRESH_BLACK") ||
        strcmp(getenv("MELANIA_QEMU_FRESH_BLACK"), "YES_DISPOSABLE_QEMU") ||
        geteuid() || getenv("DISPLAY") || getenv("WAYLAND_DISPLAY") ||
        !exact("/sys/class/dmi/id/sys_vendor", "QEMU\n") ||
        !exact("/sys/class/dmi/id/product_name", "Melania-Rebind-QEMU-Disposable\n") ||
        !exact(PARENT "/vendor", "0x1af4\n") || !exact(PARENT "/device", "0x1050\n") ||
        sscanf(argv[2], "card%u%c", &minor_number, &extra) != 1 || minor_number >= 64)
        return 78;
    snprintf(wanted, sizeof(wanted), "card%u", minor_number);
    if (strcmp(wanted, argv[2])) return 78;
    snprintf(node, sizeof(node), "/dev/dri/card%u", minor_number);
    snprintf(sys, sizeof(sys), PARENT "/drm/card%u", minor_number);
    snprintf(dev_attr, sizeof(dev_attr), PARENT "/drm/card%u/dev", minor_number);
    snprintf(wanted, sizeof(wanted), "226:%u\n", minor_number);
    if (!same(3, PARENT, false) || !same(4, sys, false) || !exact(dev_attr, wanted) ||
        !getenv("LIBSEAT_BACKEND") || strcmp(getenv("LIBSEAT_BACKEND"), "seatd") ||
        !getenv("SEATD_SOCK") || strcmp(getenv("SEATD_SOCK"), "/run/melania-fresh-black/seatd.sock"))
        return 78;

    struct libseat *seat = libseat_open_seat(&listener, NULL);
    if (!seat) return 1;
    int fd = -1, device = -1, result = 1;
    bool committed = false;
#ifdef MELANIA_FIXTURE_FRESH_GLES
    bool renderer_committed = false, output_disabled = false;
    struct melania_gles g = {0};
#endif
    drmModeResPtr r = NULL;
    drmModeConnectorPtr connector = NULL;
    drmModePlaneResPtr planes = NULL;
    drmModeAtomicReq *req = NULL;
    drmModeCrtcPtr before = NULL, readback = NULL;
    uint32_t crtc = 0, plane = 0, fb = 0, blob = 0;
    struct drm_mode_create_dumb dumb = {0};
    struct drm_mode_map_dumb map = {0};
    void *pixels = MAP_FAILED;
#define CHECK(v) do { if (!(v)) { fprintf(stderr, "MELANIA_FRESH_BLACK_REFUSED line=%d errno=%d\n", __LINE__, errno); goto out; } } while (0)
#define CURRENT() current(seat, 3, 4, fd, sys, node)
#define ADD(obj, type, key, val) CHECK(prop(fd, req, (obj), (type), (key), (val)) >= 0)
    CHECK(!strcmp(libseat_seat_name(seat), "seat0"));
    CHECK(libseat_dispatch(seat, 1000) >= 0 && active && !revoked);
    device = libseat_open_device(seat, node, &fd);
    CHECK(device >= 0 && fd >= 0 && CURRENT());
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && minor(st.st_rdev) == minor_number);
    CHECK(drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1) == 0 &&
          drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1) == 0);
    r = drmModeGetResources(fd);
    /* max_outputs=1 fixture: reject any ambiguous/uncovered route. */
    CHECK(r && r->count_crtcs == 1 && r->count_connectors == 1);
    crtc = r->crtcs[0];
    connector = drmModeGetConnector(fd, r->connectors[0]);
    CHECK(connector && connector->connection == DRM_MODE_CONNECTED && connector->count_modes > 0 &&
          connector->count_encoders > 0);
    bool route = false;
    for (int i = 0; i < connector->count_encoders; i++) {
        drmModeEncoderPtr e = drmModeGetEncoder(fd, connector->encoders[i]);
        if (e && (e->possible_crtcs & 1)) route = true;
        drmModeFreeEncoder(e);
    }
    CHECK(route);
    before = drmModeGetCrtc(fd, crtc);
    /* No borrowing or restoring another owner's console buffers. A dedicated
     * VM driver must begin disabled or this candidate does not qualify. */
    CHECK(before && !before->mode_valid && before->buffer_id == 0 &&
          has(fd, connector->connector_id, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", 0) &&
          has(fd, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 0));
    planes = drmModeGetPlaneResources(fd);
    CHECK(planes);
    for (uint32_t i = 0; i < planes->count_planes; i++) {
        drmModePlanePtr p = drmModeGetPlane(fd, planes->planes[i]);
        if (!p) goto out;
        drmModeObjectPropertiesPtr props = drmModeObjectGetProperties(fd, p->plane_id, DRM_MODE_OBJECT_PLANE);
        bool primary = false, xrgb = false;
        if (props) {
            for (uint32_t j = 0; j < props->count_props; j++) {
                drmModePropertyPtr d = drmModeGetProperty(fd, props->props[j]);
                if (d && !strcmp(d->name, "type") && props->prop_values[j] == DRM_PLANE_TYPE_PRIMARY)
                    primary = true;
                drmModeFreeProperty(d);
            }
            drmModeFreeObjectProperties(props);
        }
        for (uint32_t j = 0; j < p->count_formats; j++)
            xrgb |= p->formats[j] == DRM_FORMAT_XRGB8888;
        if (primary && xrgb && (p->possible_crtcs & 1)) {
            if (plane != 0 || p->fb_id || p->crtc_id) { drmModeFreePlane(p); goto out; }
            plane = p->plane_id;
        }
        drmModeFreePlane(p);
    }
    CHECK(plane);
    drmModeModeInfo mode = connector->modes[0];
    CHECK(mode.hdisplay > 0 && mode.hdisplay <= 1920 && mode.vdisplay > 0 && mode.vdisplay <= 1200);
    dumb.width = mode.hdisplay; dumb.height = mode.vdisplay; dumb.bpp = 32;
    CHECK(drmIoctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &dumb) == 0 &&
          dumb.pitch >= dumb.width * 4 && dumb.size >= (uint64_t)dumb.pitch * dumb.height &&
          dumb.size <= 16 * 1024 * 1024);
    map.handle = dumb.handle;
    CHECK(drmIoctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &map) == 0);
    pixels = mmap(NULL, dumb.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
    CHECK(pixels != MAP_FAILED);
    memset(pixels, 0, dumb.size);
    for (size_t i = 0; i < dumb.size; ++i) CHECK(((volatile unsigned char *)pixels)[i] == 0);
    uint32_t handles[4] = {dumb.handle}, pitch[4] = {dumb.pitch}, offset[4] = {0};
    CHECK(drmModeAddFB2(fd, dumb.width, dumb.height, DRM_FORMAT_XRGB8888,
                       handles, pitch, offset, &fb, 0) == 0);
    CHECK(drmModeCreatePropertyBlob(fd, &mode, sizeof(mode), &blob) == 0);
    req = drmModeAtomicAlloc();
    CHECK(req && CURRENT());
    ADD(connector->connector_id, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", crtc);
    ADD(crtc, DRM_MODE_OBJECT_CRTC, "MODE_ID", blob);
    ADD(crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 1);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "FB_ID", fb);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "CRTC_ID", crtc);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "SRC_X", 0);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "SRC_Y", 0);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "SRC_W", (uint64_t)dumb.width << 16);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "SRC_H", (uint64_t)dumb.height << 16);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "CRTC_X", 0);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "CRTC_Y", 0);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "CRTC_W", dumb.width);
    ADD(plane, DRM_MODE_OBJECT_PLANE, "CRTC_H", dumb.height);
    CHECK(drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_TEST_ONLY | DRM_MODE_ATOMIC_ALLOW_MODESET, NULL) == 0 && CURRENT());
    readback = drmModeGetCrtc(fd, crtc);
    CHECK(readback && !readback->mode_valid && !readback->buffer_id);
    drmModeFreeCrtc(readback); readback = NULL;
    puts("MELANIA_FRESH_BLACK_TEST_ONLY_UNCHANGED=true");
    CHECK(drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_ALLOW_MODESET, NULL) == 0);
    committed = true;
    CHECK(CURRENT());
    readback = drmModeGetCrtc(fd, crtc);
    CHECK(readback && readback->mode_valid && readback->buffer_id == fb && !readback->x && !readback->y &&
          !memcmp(&readback->mode, &mode, sizeof(mode)));
    drmModePlanePtr front = drmModeGetPlane(fd, plane);
    bool match = front && front->crtc_id == crtc && front->fb_id == fb;
    drmModeFreePlane(front);
    CHECK(match &&
          has(fd, connector->connector_id, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", crtc) &&
          has(fd, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 1) &&
          has(fd, crtc, DRM_MODE_OBJECT_CRTC, "MODE_ID", blob));
    drmModeAtomicFree(req); req = NULL;
    printf("MELANIA_FRESH_BLACK_HELD card=%s node_inode=%ju connector=%u crtc=%u plane=%u fb=%u width=%u height=%u\n",
           argv[2], (uintmax_t)st.st_ino, connector->connector_id, crtc, plane, fb, dumb.width, dumb.height);
    fflush(stdout);
    CHECK(ack(seat, 'B') && CURRENT());
#ifdef MELANIA_FIXTURE_FRESH_GLES
    if (fresh_renderer) {
        /* Same new verified lease stays open and original black stays live
         * while creating fresh resources. Do not retain or enable client state. */
#define EXACT_FRONT(target) exact_front(fd, connector->connector_id, crtc, plane, target, blob, &mode)
        CHECK(EXACT_FRONT(fb) && melania_gles_new_black(fd, dumb.width, dumb.height, &g) &&
              g.fb && g.fb != fb && CURRENT() && EXACT_FRONT(fb));
        CHECK(switch_front(fd, plane, g.fb, DRM_MODE_ATOMIC_TEST_ONLY) &&
              CURRENT() && EXACT_FRONT(fb));
        puts("MELANIA_FRESH_RENDERER_TEST_ONLY_UNCHANGED=true");
        /* Blocking atomic commit: no old event queue or cached ACK used. */
        CHECK(switch_front(fd, plane, g.fb, 0));
        renderer_committed = true;
        CHECK(CURRENT() && EXACT_FRONT(g.fb));
        printf("MELANIA_FRESH_RENDERER_HELD previous_fb=%u card=%s node_inode=%ju connector=%u crtc=%u plane=%u fb=%u width=%u height=%u\n",
               fb, argv[2], (uintmax_t)st.st_ino, connector->connector_id, crtc, plane, g.fb,
               dumb.width, dumb.height);
        fflush(stdout);
        CHECK(ack(seat, 'G') && CURRENT() && EXACT_FRONT(g.fb));
    }
#endif
    result = 0;
out:
    drmModeAtomicFree(req);
#ifdef MELANIA_FIXTURE_FRESH_GLES
    if (renderer_committed) {
        /* If still admissible, restore the actual independently captured
         * first black front before disabling. Never issue stale ioctls. */
        if (!CURRENT() || !switch_front(fd, plane, fb, 0) || !CURRENT() || !EXACT_FRONT(fb))
            result = 1;
        else
            puts("MELANIA_FRESH_RENDERER_BASELINE_RESTORED=true");
    }
#endif
    if (committed) {
        if (!CURRENT()) result = 1; /* Revocation: no old-authority ioctl. */
        else {
            req = drmModeAtomicAlloc();
            bool restored = req &&
                prop(fd, req, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", 0) >= 0 &&
                prop(fd, req, plane, DRM_MODE_OBJECT_PLANE, "CRTC_ID", 0) >= 0 &&
                prop(fd, req, connector->connector_id, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", 0) >= 0 &&
                prop(fd, req, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 0) >= 0 &&
                prop(fd, req, crtc, DRM_MODE_OBJECT_CRTC, "MODE_ID", 0) >= 0 &&
                drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_ALLOW_MODESET, NULL) == 0;
            drmModeAtomicFree(req);
            drmModeCrtcPtr restored_crtc = restored ? drmModeGetCrtc(fd, crtc) : NULL;
            if (!restored_crtc || restored_crtc->mode_valid || restored_crtc->buffer_id ||
                !has(fd, connector->connector_id, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", 0) ||
                !has(fd, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 0) ||
                !has(fd, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", 0))
                result = 1;
#ifdef MELANIA_FIXTURE_FRESH_GLES
            else
                output_disabled = true;
#endif
            drmModeFreeCrtc(restored_crtc);
        }
    }
    /* Preserve fail-closed behavior on terminal loss. The isolated owner FD
     * close releases its resources; don't issue teardown ioctls after revoke. */
#ifdef MELANIA_FIXTURE_FRESH_GLES
    /* Destructors may touch DRM; on revoked or unverified detach let
     * termination clean userspace and release the owned device FD. */
    if (g.device && (!output_disabled || !CURRENT() || !melania_gles_destroy(fd, &g)))
        result = 1;
#endif
    if (pixels != MAP_FAILED) munmap(pixels, dumb.size);
    drmModeFreeCrtc(readback); drmModeFreeCrtc(before);
    drmModeFreePlaneResources(planes);
    drmModeFreeConnector(connector);
    drmModeFreeResources(r);
    if (device >= 0 && libseat_close_device(seat, device) != 0) result = 1;
    if (fd >= 0 && close(fd) != 0) result = 1;
    if (libseat_close_seat(seat) != 0) result = 1;
    if (!result) puts("MELANIA_FRESH_BLACK_LEASE_CLOSED=true");
    return result;
}
