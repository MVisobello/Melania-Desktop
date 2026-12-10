// Experimental, uninstalled password verifier for a separately owned worker.
// It never sees a Wayland connection and cannot unlock or reopen the session.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pwd.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <unistd.h>
#include <security/pam_appl.h>

#define SERVICE "melania-native-lock"
#define LIMIT 512

// A disposable guest build can identify the rejected stage during
// provisioning. Never print PAM text, input, names or environment data.
#ifdef MELANIA_PAM_FIXTURE_DIAGNOSTICS
#include <stdio.h>
#define FIXTURE_STAGE(s) fputs("MELANIA_PAM_FIXTURE_STAGE=" s "\n", stderr)
#else
#define FIXTURE_STAGE(s) ((void)0)
#endif

struct credential {
    char text[LIMIT + 1];
    size_t size;
    bool answered;
};

static bool read_exact(void *out, size_t count) {
    unsigned char *p = out;
    while (count != 0) {
        ssize_t n = read(STDIN_FILENO, p, count);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        p += n;
        count -= (size_t)n;
    }
    return true;
}

static bool request(struct credential *secret) {
    unsigned char length[2], extra = 0;
    if (!read_exact(length, sizeof length)) return false;
    size_t n = (size_t)length[0] * 256 + length[1];
    if (n == 0 || n > LIMIT || !read_exact(secret->text, n) ||
        memchr(secret->text, '\0', n) != NULL) return false;
    // Exactly one request. The supervisor closes its write end and owns
    // the deadline and child reaping; a short read is never a password.
    ssize_t tail;
    do { tail = read(STDIN_FILENO, &extra, 1); }
    while (tail < 0 && errno == EINTR);
    explicit_bzero(&extra, sizeof extra);
    if (tail != 0) return false;
    secret->size = n;
    return true;
}

static int converse(int count, const struct pam_message **messages,
                    struct pam_response **responses, void *data) {
    struct credential *secret = data;
    if (count < 1 || count > PAM_MAX_NUM_MSG || messages == NULL ||
        responses == NULL) return PAM_CONV_ERR;
    *responses = NULL;

    // This worker answers exactly one hidden password prompt. It does not
    // interpret, display, or log PAM messages and cannot do a password change.
    int password_index = -1;
    for (int i = 0; i < count; ++i) {
        if (messages[i] == NULL) return PAM_CONV_ERR;
        switch (messages[i]->msg_style) {
        case PAM_PROMPT_ECHO_OFF:
            if (secret->answered || password_index >= 0) return PAM_CONV_ERR;
            password_index = i;
            break;
        case PAM_TEXT_INFO:
        case PAM_ERROR_MSG:
            break;
        default:
            return PAM_CONV_ERR;
        }
    }
    struct pam_response *reply = calloc((size_t)count, sizeof *reply);
    if (reply == NULL) return PAM_BUF_ERR;
    if (password_index >= 0) {
        reply[password_index].resp = malloc(secret->size + 1);
        if (reply[password_index].resp == NULL) {
            free(reply);
            return PAM_BUF_ERR;
        }
        memcpy(reply[password_index].resp, secret->text, secret->size + 1);
        explicit_bzero(secret->text, sizeof secret->text);
        secret->answered = true;
    }
    *responses = reply;  // Ownership of the callback allocation passes to PAM.
    return PAM_SUCCESS;
}

static bool same_user(pam_handle_t *pam, const char *name) {
    const void *item = NULL;
    return pam_get_item(pam, PAM_USER, &item) == PAM_SUCCESS &&
           item != NULL && strcmp(name, item) == 0;
}

enum outcome { VERIFY_ERROR, VERIFY_WRONG_PASSWORD, VERIFY_ACCEPTED };

static enum outcome verify(const char *user, struct credential *secret) {
    pam_handle_t *pam = NULL;
    struct pam_conv conv = { converse, secret };
#ifdef MELANIA_PAM_TEST_CONFDIR
    // The test executable exclusively uses a private fixture directory.
    int status = pam_start_confdir(SERVICE, user, &conv, MELANIA_PAM_TEST_CONFDIR, &pam);
#else
    // Do not allow the system's "other" service to substitute for a
    // missing Melania profile. Nothing installs this experimental file.
    int fd = open("/etc/pam.d/" SERVICE, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    struct stat st;
    bool profile = fd >= 0 && fstat(fd, &st) == 0 && S_ISREG(st.st_mode) &&
                   st.st_uid == 0 && (st.st_mode & (S_IWGRP | S_IWOTH)) == 0;
    if (fd >= 0) close(fd);
    if (!profile) { FIXTURE_STAGE("profile"); return VERIFY_ERROR; }
    int status = pam_start(SERVICE, user, &conv, &pam);
#endif
    if (status != PAM_SUCCESS || pam == NULL) { FIXTURE_STAGE("start"); return VERIFY_ERROR; }
    status = pam_authenticate(pam, PAM_DISALLOW_NULL_AUTHTOK);
    // Only the explicit PAM auth stage may produce a negative-password
    // witness. An account refusal, helper fault, changed user or failed
    // conversation never masquerades as a verified credential denial.
    const bool wrong_password = status == PAM_AUTH_ERR &&
                                secret->answered && same_user(pam, user);
    if (status != PAM_SUCCESS) FIXTURE_STAGE("authenticate");
    if (status == PAM_SUCCESS && (!secret->answered || !same_user(pam, user)))
        status = PAM_AUTH_ERR;
    if (status == PAM_SUCCESS) {
        status = pam_acct_mgmt(pam, PAM_DISALLOW_NULL_AUTHTOK);
        if (status != PAM_SUCCESS) FIXTURE_STAGE("account");
    }
    if (status == PAM_SUCCESS && !same_user(pam, user)) status = PAM_AUTH_ERR;
    if (pam_end(pam, status) != PAM_SUCCESS) return VERIFY_ERROR;
    if (status == PAM_SUCCESS) return VERIFY_ACCEPTED;
    return wrong_password ? VERIFY_WRONG_PASSWORD : VERIFY_ERROR;
}

int main(int argc, char **argv) {
    (void)argv;
    // Never setuid and never accept a requested username. The child
    // supervisor must spawn this under the locked session's ordinary UID.
    const uid_t uid = getuid();
    if (argc != 1 || uid == 0 || uid != geteuid() || getgid() != getegid() ||
        isatty(STDIN_FILENO) || prctl(PR_SET_DUMPABLE, 0) != 0) { FIXTURE_STAGE("identity"); return 1; }

    struct passwd entry, *resolved = NULL;
    char account[16384];
    if (getpwuid_r(uid, &entry, account, sizeof account, &resolved) != 0 ||
        resolved == NULL || entry.pw_uid != uid || entry.pw_name[0] == '\0') { FIXTURE_STAGE("lookup"); return 1; }

    struct credential secret = {0};
    const bool framed = request(&secret);
    if (!framed) FIXTURE_STAGE("frame");
    const enum outcome result = framed ? verify(entry.pw_name, &secret) : VERIFY_ERROR;
    explicit_bzero(&secret, sizeof secret);
    // No password, PAM prompt or status detail is printed. The exit code
    // is not a desktop unlock receipt; no live compositor consumes it.
#ifdef MELANIA_PAM_DIAGNOSTIC_DISTINCT_REJECTION
    // Special disposable test artifact only; no message or secret.
    if (result == VERIFY_WRONG_PASSWORD) return 17;
#endif
    return result == VERIFY_ACCEPTED ? 0 : 1;
}
