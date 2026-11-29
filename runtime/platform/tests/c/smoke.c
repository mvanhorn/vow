/* Links a C program against the packaged staticlib with its shipped linker
 * flags and runs it, so a missing symbol, a missing system library or a
 * process killed by SIGPIPE fails CI. Build with -std=c11 -Wall -Werror
 * -pedantic. */
#include "vow_platform.h"

#include <stdio.h>
#include <string.h>

static int failures = 0;

#define CHECK(cond)                                                        \
    do {                                                                   \
        if (!(cond)) {                                                     \
            fprintf(stderr, "smoke: %s:%d: %s\n", __FILE__, __LINE__, #cond); \
            failures++;                                                    \
        }                                                                  \
    } while (0)

static int finalized = 0;
static void count_finalize(void *payload) {
    (void)payload;
    finalized++;
}

static const VowCellType handle_type = {0, count_finalize};

static vow_sockaddr addr(const char *text) {
    vow_sockaddr a;
    memset(&a, 0, sizeof a);
    CHECK(vow_net_parse_addr((const uint8_t *)text, strlen(text), &a) == VOW_OK);
    return a;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "exit-now") == 0) {
        return 0;
    }
    vow_rt_init();
    CHECK(vow_platform_abi_version() == VOW_PLATFORM_ABI_VERSION);

    /* A caller of the TLS ABI must pull in its provider from the same archive. */
    vow_str empty = {0};
    VowTlsClientConfig *tls_config = NULL;
    CHECK(vow_tls_client_config_new(empty, empty, &tls_config) == VOW_OK);
    CHECK(tls_config != NULL);
    vow_tls_client_config_free(tls_config);

    /* Reference counting. */
    uint64_t base = vow_rt_live_cells();
    VowCell *c = vow_rt_alloc(&handle_type, 24);
    CHECK(((uintptr_t)c & 15u) == 0);
    CHECK(vow_rt_is_unique(c) == 1);
    vow_rt_dup(c);
    CHECK(vow_rt_is_unique(c) == 0);
    vow_rt_mark_shared(c);
    CHECK(vow_rt_is_shared(c) == 1);
    vow_rt_drop(c);
    CHECK(vow_rt_is_unique(c) == 1);
    vow_rt_drop(c);
    CHECK(finalized == 1);
    CHECK(vow_rt_live_cells() == base);

    /* Files: a missing file is an error value. */
    const char *missing = "vow-smoke-no-such-file";
    vow_buf buf;
    memset(&buf, 0, sizeof buf);
    CHECK(vow_fs_read((const uint8_t *)missing, strlen(missing), &buf) == VOW_E_NOT_FOUND);
    CHECK(vow_fs_read((const uint8_t *)missing, strlen(missing), NULL) == VOW_E_INVALID_INPUT);

    /* Sockets: writing to a peer that has gone is VOW_E_CLOSED, and the
     * process survives (no SIGPIPE). */
    vow_sockaddr any = addr("127.0.0.1:0");
    VowTcpListener *l = NULL;
    CHECK(vow_tcp_listen(&any, &l) == VOW_OK);
    vow_sockaddr bound;
    CHECK(vow_tcp_listener_local_addr(l, &bound) == VOW_OK);
    VowTcpStream *client = NULL, *server = NULL;
    CHECK(vow_tcp_connect(&bound, 5000, &client) == VOW_OK);
    CHECK(vow_tcp_accept(l, &server, NULL) == VOW_OK);
    vow_tcp_close(server);
    vow_tcp_listener_close(l);
    vow_time_sleep_ns(50u * 1000u * 1000u);
    static uint8_t chunk[4096];
    vow_status st = VOW_OK;
    for (int i = 0; i < 1000 && st == VOW_OK; i++) {
        size_t n = 0;
        st = vow_tcp_write(client, chunk, sizeof chunk, &n);
    }
    CHECK(st == VOW_E_CLOSED);
    vow_tcp_close(client);

    /* Pipes: Rust's socket calls suppress SIGPIPE themselves, but a plain
     * write to a pipe does not. Writing to the stdin of a child that has
     * exited must be VOW_E_CLOSED, which needs vow_rt_init. */
    vow_str self = {(const uint8_t *)argv[0], strlen(argv[0])};
    vow_str arg = {(const uint8_t *)"exit-now", 8};
    vow_str here = {(const uint8_t *)"", 0};
    VowChild *child = NULL;
    CHECK(vow_proc_spawn(self, &arg, 1, here, VOW_SPAWN_PIPE_STDIN | VOW_SPAWN_NULL_UNPIPED, &child) == VOW_OK);
    if (child) {
        vow_time_sleep_ns(500u * 1000u * 1000u);
        st = VOW_OK;
        for (int i = 0; i < 1000 && st == VOW_OK; i++) {
            st = vow_child_write_stdin(child, chunk, sizeof chunk);
        }
        CHECK(st == VOW_E_CLOSED);
        int32_t code = -1;
        CHECK(vow_child_wait(child, &code) == VOW_OK);
        CHECK(code == 0);
        vow_child_free(child);
    }

    if (failures) {
        fprintf(stderr, "smoke: %d failure(s)\n", failures);
        return 1;
    }
    printf("smoke: ok\n");
    return 0;
}
