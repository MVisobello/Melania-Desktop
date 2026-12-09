/* Test-only fresh renderer fixture, not linked to the desktop/compositor. */
#define _GNU_SOURCE
#include "qemu-drm-fresh-gles.h"
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <drm_fourcc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <xf86drmMode.h>

static EGLConfig matching_config(EGLDisplay dpy)
{
    const EGLint attr[] = { EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
                           EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
                           EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8,
                           EGL_NONE };
    EGLConfig configs[128];
    EGLint length = 0;
    if (!eglChooseConfig(dpy, attr, configs, 128, &length))
        return NULL;
    for (EGLint i = 0; i < length; ++i) {
        EGLint visual = 0;
        if (eglGetConfigAttrib(dpy, configs[i], EGL_NATIVE_VISUAL_ID, &visual) &&
            (uint32_t)visual == DRM_FORMAT_XRGB8888)
            return configs[i];
    }
    return NULL;
}

static bool prove_clear(uint32_t w, uint32_t h)
{
    uint8_t sample[4] = {0, 0, 0, 0};
    glDisable(GL_DITHER);
    glDisable(GL_SCISSOR_TEST);
    glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
    glViewport(0, 0, (GLsizei)w, (GLsizei)h);
    /* Render a visible-value canary offscreen before clearing it. The
     * independent host never receives a front containing this canary. */
    glClearColor(1.0f, 0.0f, 0.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glReadPixels(0, 0, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, sample);
    if (glGetError() != GL_NO_ERROR || sample[0] != 255 || sample[1] || sample[2])
        return false;
    size_t bytes = (size_t)w * h * 4;
    uint8_t *rgba = malloc(bytes);
    if (!rgba) return false;
    memset(rgba, 0x7d, bytes);
    glClearColor(0, 0, 0, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, (GLsizei)w, (GLsizei)h, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    glFinish();
    bool black = glGetError() == GL_NO_ERROR;
    for (size_t p = 0; p < bytes; p += 4)
        if (rgba[p] || rgba[p+1] || rgba[p+2]) { black = false; break; }
    free(rgba);
    return black;
}

static void report_driver(void)
{
    const GLubyte *renderer = glGetString(GL_RENDERER);
    if (!renderer) return;
    /* Hex message cannot forge or split a serial marker. Driver is not
     * evidence of hardware acceleration, only records the real GL name. */
    fputs("MELANIA_FRESH_RENDERER_DRIVER_HEX=", stdout);
    for (size_t i = 0; i < 160 && renderer[i]; ++i) printf("%02x", renderer[i]);
    putchar('\n');
    fflush(stdout);
}

bool melania_gles_new_black(int fd, uint32_t w, uint32_t h,
                            struct melania_gles *g)
{
    if (!w || !h || w > 1920 || h > 1200 || g->device) return false;
    g->device = gbm_create_device(fd);
    if (!g->device) return false;
    g->display = eglGetPlatformDisplay(EGL_PLATFORM_GBM_KHR, g->device, NULL);
    if (g->display == EGL_NO_DISPLAY || eglInitialize(g->display, NULL, NULL) != EGL_TRUE)
        return false;
    g->initialized = true;
    if (eglBindAPI(EGL_OPENGL_ES_API) != EGL_TRUE) return false;
    EGLConfig config = matching_config(g->display);
    if (!config) return false;
    const EGLint ctx[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
    g->context = eglCreateContext(g->display, config, EGL_NO_CONTEXT, ctx);
    if (g->context == EGL_NO_CONTEXT) return false;
    g->surface = gbm_surface_create(g->device, w, h, GBM_FORMAT_XRGB8888,
                                     GBM_BO_USE_SCANOUT | GBM_BO_USE_RENDERING);
    if (!g->surface) return false;
    g->target = eglCreatePlatformWindowSurface(g->display, config, g->surface, NULL);
    if (g->target == EGL_NO_SURFACE ||
        eglMakeCurrent(g->display, g->target, g->target, g->context) != EGL_TRUE ||
        !prove_clear(w, h))
        return false;
    report_driver();
    if (eglSwapBuffers(g->display, g->target) != EGL_TRUE) return false;
    g->buffer = gbm_surface_lock_front_buffer(g->surface);
    if (!g->buffer || gbm_bo_get_width(g->buffer) != w || gbm_bo_get_height(g->buffer) != h ||
        gbm_bo_get_format(g->buffer) != GBM_FORMAT_XRGB8888 ||
        gbm_bo_get_plane_count(g->buffer) != 1)
        return false;
    uint64_t modifier = gbm_bo_get_modifier(g->buffer);
    uint32_t handles[4] = {gbm_bo_get_handle(g->buffer).u32};
    uint32_t pitches[4] = {gbm_bo_get_stride(g->buffer)};
    uint32_t offsets[4] = {gbm_bo_get_offset(g->buffer, 0)};
    if (!handles[0] || pitches[0] < w * 4 || offsets[0] != 0) return false;
    if (modifier == DRM_FORMAT_MOD_INVALID || modifier == DRM_FORMAT_MOD_LINEAR)
        return drmModeAddFB2(fd, w, h, DRM_FORMAT_XRGB8888, handles, pitches, offsets, &g->fb, 0) == 0;
    uint64_t modifiers[4] = {modifier, 0, 0, 0};
    return drmModeAddFB2WithModifiers(fd, w, h, DRM_FORMAT_XRGB8888, handles, pitches,
                                      offsets, modifiers, &g->fb, DRM_MODE_FB_MODIFIERS) == 0;
}

bool melania_gles_destroy(int fd, struct melania_gles *g)
{
    bool ok = true;
    if (g->fb && drmModeRmFB(fd, g->fb) != 0) return false;
    if (g->initialized)
        ok &= eglMakeCurrent(g->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT) == EGL_TRUE;
    if (g->buffer) gbm_surface_release_buffer(g->surface, g->buffer);
    if (g->target != EGL_NO_SURFACE) ok &= eglDestroySurface(g->display, g->target) == EGL_TRUE;
    if (g->context != EGL_NO_CONTEXT) ok &= eglDestroyContext(g->display, g->context) == EGL_TRUE;
    if (g->initialized) ok &= eglTerminate(g->display) == EGL_TRUE;
    if (g->surface) gbm_surface_destroy(g->surface);
    if (g->device) gbm_device_destroy(g->device);
    return ok;
}
