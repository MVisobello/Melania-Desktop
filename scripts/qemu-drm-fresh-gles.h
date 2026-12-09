#ifndef MELANIA_FIXTURE_FRESH_GLES_H
#define MELANIA_FIXTURE_FRESH_GLES_H
#include <stdbool.h>
#include <stdint.h>
#include <EGL/egl.h>
#include <gbm.h>

struct melania_gles {
    struct gbm_device *device;
    struct gbm_surface *surface;
    struct gbm_bo *buffer;
    EGLDisplay display;
    EGLContext context;
    EGLSurface target;
    uint32_t fb;
    bool initialized;
};

/* Diagnostic only. Does not read client pixels or import a dma-buf. */
bool melania_gles_new_black(int fd, uint32_t width, uint32_t height,
                            struct melania_gles *g);
/* Call only while the matching fd/master and disabled output are verified. */
bool melania_gles_destroy(int fd, struct melania_gles *g);
#endif
