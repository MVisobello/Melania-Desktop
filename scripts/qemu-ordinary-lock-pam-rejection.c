/*
 * Disposable-QEMU witness build only. Build this translation unit, the
 * unchanged pam-verifier.c in its include path, and link with:
 * -Wl,--wrap=pam_authenticate,--wrap=pam_end -lpam
 *
 * The wrappers call Linux PAM exactly once and return the original status.
 * The only extra effect is one fixed negative-result marker, after actual
 * password conversation and completed PAM cleanup. Nothing authorizes a
 * successful authentication or issues a session/compositor permission here.
 */
#define main melania_original_verifier_main
#include "pam-verifier.c"
#undef main
#include <stdio.h>

static struct {
    unsigned authenticate_calls;
    unsigned end_calls;
    pam_handle_t *auth_handle;
    bool answered;
    bool rejected;
    bool ended_normally;
} observation;

int __real_pam_authenticate(pam_handle_t *handle, int flags);
int __real_pam_end(pam_handle_t *handle, int result);

int __wrap_pam_authenticate(pam_handle_t *handle, int flags) {
    ++observation.authenticate_calls;
    const int result = __real_pam_authenticate(handle, flags);
    const void *item = NULL;
    if (result == PAM_AUTH_ERR && flags == PAM_DISALLOW_NULL_AUTHTOK &&
        pam_get_item(handle, PAM_CONV, &item) == PAM_SUCCESS && item != NULL) {
        const struct pam_conv *conv = item;
        if (conv->conv == converse && conv->appdata_ptr != NULL) {
            /* Observe only whether the original code answered the one
             * hidden prompt. Do not copy, inspect or report its bytes. */
            const struct credential *credential = conv->appdata_ptr;
            observation.answered = credential->answered;
        }
        observation.auth_handle = handle;
        observation.rejected = true;
    }
    return result;
}

int __wrap_pam_end(pam_handle_t *handle, int result) {
    ++observation.end_calls;
    const bool matching = observation.auth_handle == handle && result == PAM_AUTH_ERR;
    const int ended = __real_pam_end(handle, result);
    observation.ended_normally = matching && ended == PAM_SUCCESS;
    observation.auth_handle = NULL;
    return ended;
}

/* Linux-PAM is not entered by this companion outside the explicit guest
 * mode. The enclosing trusted runner separately insists on a readonly
 * disposable payload, pinned seat/lock owner, and exact original fronts. */
static bool guest(void) {
    const char *opt = getenv("MELANIA_QEMU_ORDINARY_PAM_REJECTION");
    if (opt == NULL || strcmp(opt, "YES_DISPOSABLE_QEMU") != 0) return false;
    static const char *ids[] = {"/sys/class/dmi/id/sys_vendor", "/sys/class/dmi/id/product_name"};
    for (size_t i = 0; i < sizeof ids / sizeof ids[0]; ++i) {
        const int fd = open(ids[i], O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
        if (fd < 0) continue;
        char buf[129] = {0};
        const ssize_t len = read(fd, buf, sizeof buf - 1);
        close(fd);
        if (len > 0 && (strstr(buf, "QEMU") != NULL || strstr(buf, "Bochs") != NULL))
            return true;
    }
    return false;
}

int main(int argc, char **argv) {
    if (!guest()) return 78;
    const int result = melania_original_verifier_main(argc, argv);
    if (result == 1 && observation.authenticate_calls == 1 && observation.end_calls == 1 &&
        observation.answered && observation.rejected && observation.ended_normally) {
        if (fputs("MELANIA_QEMU_WRONG_PAM_EXACT_AUTH_ERR=true\n", stdout) == EOF ||
            fflush(stdout) == EOF) return 74;
    }
    /* Even an unexpected successful authentication is not an authorization:
     * force a distinct diagnostic error, and never output any receipt. */
    return result == 0 ? 70 : result;
}
