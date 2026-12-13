/* Vow runtime platform layer: C ABI (plan KTD7, U13).
 *
 * This header is the contract between compiled Vow code, the Vow standard
 * library and the precompiled platform staticlib. The test
 * `header_matches_exports` checks that every exported symbol is declared here.
 *
 * Conventions:
 * - Fallible functions return vow_status: VOW_OK (0) or a VOW_E_* code. The
 *   raw OS error of the last failure on the calling thread is
 *   vow_last_os_error(). No function panics on bad input or OS failure.
 * - Strings in are (pointer, length) UTF-8 runs, borrowed for the call.
 * - vow_buf values returned through out pointers are owned by the caller and
 *   released with vow_buf_free.
 * - Handles are opaque and released exactly once with their close or free
 *   function.
 * - Pointer and length pairs: a null pointer with a nonzero length, or a
 *   length above PTRDIFF_MAX, is VOW_E_INVALID_INPUT.
 * - Required out pointers are checked before any resource is acquired: a
 *   null one is VOW_E_INVALID_INPUT and nothing leaks. Optional outputs are
 *   marked as such.
 * - Call vow_rt_init once from main before anything else.
 * - Link libvow_platform.a with -L<package dir> and the flags in the
 *   package's native-static-libs.txt.
 */
#ifndef VOW_PLATFORM_H
#define VOW_PLATFORM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
#define VOW_NORETURN [[noreturn]]
#define VOW_ALIGN16 alignas(16)
#define VOW_STATIC_ASSERT(c, m) static_assert(c, m)
#define VOW_ALIGNOF(t) alignof(t)
#else
#define VOW_NORETURN _Noreturn
#define VOW_ALIGN16 _Alignas(16)
#define VOW_STATIC_ASSERT(c, m) _Static_assert(c, m)
#define VOW_ALIGNOF(t) _Alignof(t)
#endif

#ifdef __cplusplus
extern "C" {
#endif

#define VOW_PLATFORM_ABI_VERSION 3u
uint32_t vow_platform_abi_version(void);
/* Runtime start-up; call once from main first. Ignores SIGPIPE on Unix so
 * writes to a closed peer return VOW_E_CLOSED instead of killing the
 * process. */
void vow_rt_init(void);

/* The lowest stack address a compiled function may start at; set by
 * vow_rt_init, 0 until then. Below it a function panics with "stack
 * overflow". */
extern uintptr_t vow_rt_stack_limit; /* main thread, for older objects */
uintptr_t vow_rt_current_stack_limit(void); /* active worker or coroutine */

/* ---- Status codes ---------------------------------------------------- */
typedef int32_t vow_status;
#define VOW_OK 0
/* 1..9 mirror the standard library's ErrorKind (spec 15), in order. */
#define VOW_E_NOT_FOUND 1
#define VOW_E_PERMISSION_DENIED 2
#define VOW_E_ALREADY_EXISTS 3
#define VOW_E_INVALID_INPUT 4
#define VOW_E_TIMED_OUT 5
#define VOW_E_CONNECTION_REFUSED 6
#define VOW_E_INTERRUPTED 7
#define VOW_E_CANCELLED 8
#define VOW_E_OTHER 9
#define VOW_E_WOULD_BLOCK 10 /* runtime-internal: park and retry */
#define VOW_E_CLOSED 11      /* peer closed, broken pipe, missing pipe */
#define VOW_E_TLS 12         /* TLS handshake or record failure */
int32_t vow_last_os_error(void);

/* ---- Buffers ---------------------------------------------------------- */
typedef struct vow_str { const uint8_t *ptr; size_t len; } vow_str;
typedef struct vow_buf { uint8_t *ptr; size_t len; size_t cap; } vow_buf;
void vow_buf_free(vow_buf buf);

/* ---- Raw allocation and panics --------------------------------------- */
/* Never return NULL: out of memory is a Vow panic ("out of memory"). */
void *vow_alloc(size_t size, size_t align);
void *vow_alloc_zeroed(size_t size, size_t align);
void *vow_realloc(void *p, size_t old_size, size_t align, size_t new_size);
void vow_free(void *p, size_t size, size_t align);
typedef void (*vow_panic_hook)(const uint8_t *msg, size_t len);
void vow_rt_set_panic_hook(vow_panic_hook hook);
/* Flushes stdout, runs the hook or prints "panic: <msg>", exits 101. */
VOW_NORETURN void vow_rt_panic(const uint8_t *msg, size_t len);

/* ---- Reference-counted cells (spec 3.12) ------------------------------ */
/* Header: int32 rc at 0, uint32 reserved (zero) at 4, type pointer at 8;
 * payload at 16, 16-byte aligned. The allocator records the payload size.
 * rc > 0 local, rc < 0 shared (count -rc), rc == 0 immortal. Counts never
 * saturate: passing 2147483647 panics with "reference count overflow". */
typedef struct VowCell VowCell;
typedef struct VowCellType {
    /* Calls visit once for each cell pointer held in the payload. */
    void (*children)(void *payload, void (*visit)(VowCell *child));
    /* Releases non-cell resources the payload owns; NULL when none. */
    void (*finalize)(void *payload);
} VowCellType;
struct VowCell {
    VOW_ALIGN16 int32_t rc;
    uint32_t reserved;
    const VowCellType *type;
};
VOW_STATIC_ASSERT(sizeof(VowCell) == 16, "VowCell header is 16 bytes");
VOW_STATIC_ASSERT(VOW_ALIGNOF(VowCell) == 16, "VowCell is 16-byte aligned");
#define VOW_CELL_HEADER 16
VowCell *vow_rt_alloc(const VowCellType *type, uint64_t size);
void vow_rt_dup(VowCell *cell);
void vow_rt_drop(VowCell *cell);
uint32_t vow_rt_is_unique(const VowCell *cell); /* caller owns a counted ref */
uint32_t vow_rt_is_shared(const VowCell *cell);
void vow_rt_mark_shared(VowCell *cell);
void vow_rt_free(VowCell *cell);
/* Not part of spec 3.12: cells allocated and not yet freed, for the leak
 * checker. */
uint64_t vow_rt_live_cells(void);

/* ---- Blocking-call handoff (KTD8) ------------------------------------ */
typedef void (*vow_blocking_hook)(void *ctx);
void vow_blocking_set_hooks(vow_blocking_hook enter, vow_blocking_hook exit, void *ctx);
void vow_blocking_enter(void);
void vow_blocking_exit(void);

/* ---- Coroutines -------------------------------------------------------- */
typedef struct VowCoro VowCoro;
typedef uint64_t (*vow_coro_entry)(void *arg, VowCoro *self, uint64_t input);
/* A coroutine is active from resume until it suspends or returns; resuming
 * an active or finished coroutine is VOW_E_INVALID_INPUT. Stacks have one
 * guard page, so generated code must probe frames larger than a page. For
 * now the scheduler keeps each coroutine on the worker that created it.
 * stack_size 0 means the default; above VOW_CORO_MAX_STACK is invalid. */
#define VOW_CORO_DEFAULT_STACK (256u * 1024u)
#define VOW_CORO_MAX_STACK (1024u * 1024u * 1024u)
vow_status vow_coro_new(size_t stack_size, vow_coro_entry entry, void *arg, VowCoro **out);
/* A child observes cancellation of any ancestor, including a request made
 * before creation. Cancelling a child leaves its siblings and parent alone.
 * parent must stay live during this call. */
vow_status vow_coro_new_child(VowCoro *parent, size_t stack_size, vow_coro_entry entry, void *arg, VowCoro **out);
vow_status vow_coro_resume(VowCoro *c, uint64_t input, uint64_t *value /* optional */, uint8_t *done /* optional */);
uint64_t vow_coro_suspend(VowCoro *self, uint64_t value);
VowCoro *vow_coro_current(void);
/* A cancellation request is sticky and may come from another worker holding
 * a live handle. The current coroutine can poll it even without suspending.
 * On a thread's own stack, vow_coro_cancelled() returns zero. */
void vow_coro_cancel(VowCoro *c);
uint8_t vow_coro_cancelled(void);
uint8_t vow_coro_is_done(VowCoro *c);
void vow_coro_free(VowCoro *c);

/* ---- Runnable tasks --------------------------------------------------- */
typedef struct VowSchedWorker VowSchedWorker;
typedef void (*vow_sched_entry)(const VowSchedWorker *worker, void *arg);
typedef void (*vow_scope_body)(const VowSchedWorker *worker, const void *closure, void *out);
/* Invoke body on the caller and wait for its descendants. The closure and
 * result slot remain owned by the caller. Nested calls reuse the pool. */
void vow_task_scope(vow_scope_body body, const void *closure, void *out);
/* Run root and every transitively submitted entry, once each, on a pool of
 * workers (>0). Returns after all entries and worker threads have exited.
 * Worker creation failure returns an error without invoking root. */
vow_status vow_sched_run(size_t workers, vow_sched_entry root, void *arg);
/* On the calling worker, run body with a fresh scope on the same pool.
 * Returns once all entries submitted through the new scope have finished.
 * Invoke from the worker thread that received the context. */
vow_status vow_sched_scope(const VowSchedWorker *worker, vow_sched_entry body, void *arg);
/* worker is borrowed for its entry invocation. Submitted arg must remain
 * live for the new invocation and be safe to access on another thread. */
vow_status vow_sched_submit(const VowSchedWorker *worker, vow_sched_entry entry, void *arg);
typedef struct VowSchedTask VowSchedTask;
/* Spawn publishes writes performed by entry to every successful join.
 * The handle remains valid after scope exit. Drop it exactly once after
 * all borrowers have returned. Dropping early leaves the task running. */
vow_status vow_sched_spawn(const VowSchedWorker *worker, vow_sched_entry entry, void *arg,
                           const VowSchedTask **out);
uint8_t vow_sched_task_done(const VowSchedTask *task);
void vow_sched_task_join(const VowSchedTask *task);
void vow_sched_task_drop(const VowSchedTask *task);
typedef struct VowTaskClosure { const void *code; VowCell *env; } VowTaskClosure;
/* Spawn borrows closure and returns an owned task cell. Join borrows its
 * result storage; copy and retain its children before releasing task. */
VowCell *vow_task_spawn(const VowSchedWorker *worker, vow_scope_body body, const VowTaskClosure *closure,
                        const VowCellType *result_type, uint64_t size);
const void *vow_task_join(VowCell *task);
uint8_t vow_task_done(VowCell *task);

/* ---- Threads and parkers --------------------------------------------- */
typedef struct VowThread VowThread;
typedef struct VowParker VowParker;
typedef void (*vow_thread_entry)(void *arg);
vow_status vow_thread_spawn(vow_thread_entry entry, void *arg, size_t stack_size, VowThread **out);
vow_status vow_thread_join(VowThread *t);
void vow_thread_detach(VowThread *t);
void vow_thread_yield(void);
size_t vow_thread_available_parallelism(void);
uint64_t vow_thread_current_id(void);
VowParker *vow_parker_new(void);
vow_status vow_parker_park(VowParker *p, uint64_t timeout_ns, uint8_t *woken);
vow_status vow_parker_unpark(VowParker *p);
void vow_parker_free(VowParker *p);

/* ---- Time --------------------------------------------------------------- */
uint64_t vow_time_monotonic_ns(void);
int64_t vow_time_wall_ns(void);
void vow_time_sleep_ns(uint64_t ns);

/* ---- Files ------------------------------------------------------------- */
#define VOW_OPEN_READ 1u
#define VOW_OPEN_WRITE 2u
#define VOW_OPEN_APPEND 4u
#define VOW_OPEN_CREATE 8u
#define VOW_OPEN_TRUNCATE 16u
#define VOW_OPEN_CREATE_NEW 32u
#define VOW_FILE_KIND_OTHER 0
#define VOW_FILE_KIND_FILE 1
#define VOW_FILE_KIND_DIR 2
#define VOW_FILE_KIND_SYMLINK 3
typedef struct vow_metadata {
    uint64_t size;
    int64_t modified_ns;
    uint8_t kind;
    uint8_t readonly;
} vow_metadata;
typedef struct VowFile VowFile;
vow_status vow_fs_read(const uint8_t *path, size_t len, vow_buf *out);
vow_status vow_fs_write(const uint8_t *path, size_t len, const uint8_t *data, size_t data_len);
vow_status vow_fs_append(const uint8_t *path, size_t len, const uint8_t *data, size_t data_len);
vow_status vow_fs_exists(const uint8_t *path, size_t len, uint8_t *out);
vow_status vow_fs_metadata(const uint8_t *path, size_t len, vow_metadata *out);
/* Names sorted by bytes, each followed by a NUL byte. */
vow_status vow_fs_list_dir(const uint8_t *path, size_t len, vow_buf *out);
vow_status vow_fs_create_dir(const uint8_t *path, size_t len);
vow_status vow_fs_create_dir_all(const uint8_t *path, size_t len);
vow_status vow_fs_remove(const uint8_t *path, size_t len);
vow_status vow_fs_remove_dir_all(const uint8_t *path, size_t len);
vow_status vow_fs_rename(vow_str from, vow_str to);
vow_status vow_fs_copy(vow_str from, vow_str to);
vow_status vow_fs_temp_dir(vow_buf *out);
vow_status vow_file_open(const uint8_t *path, size_t len, uint32_t flags, VowFile **out);
vow_status vow_file_read(VowFile *f, uint8_t *dst, size_t cap, size_t *n);
vow_status vow_file_write(VowFile *f, const uint8_t *data, size_t len);
vow_status vow_file_flush(VowFile *f);
vow_status vow_file_sync(VowFile *f);
void vow_file_close(VowFile *f);

/* ---- Sockets -------------------------------------------------------- */
typedef struct vow_sockaddr {
    uint8_t family; /* 4 or 6 */
    uint8_t _pad;
    uint16_t port;
    uint32_t flowinfo;
    uint32_t scope_id;
    uint8_t ip[16];
} vow_sockaddr;
typedef struct VowTcpStream VowTcpStream;
typedef struct VowTcpListener VowTcpListener;
typedef struct VowUdpSocket VowUdpSocket;
vow_status vow_net_parse_addr(const uint8_t *text, size_t len, vow_sockaddr *out);
/* out receives an array of vow_sockaddr; len is in bytes. */
vow_status vow_net_resolve(const uint8_t *host, size_t len, uint16_t port, vow_buf *out);
/* Blocking connect, run inside the blocking-call hooks. */
vow_status vow_tcp_connect(const vow_sockaddr *addr, int64_t timeout_ms, VowTcpStream **out);
/* Non-blocking connect: start, wait for VOW_POLL_WRITE, then finish, which
 * returns VOW_E_WOULD_BLOCK while the connect is still in progress. */
vow_status vow_tcp_connect_start(const vow_sockaddr *addr, VowTcpStream **out);
vow_status vow_tcp_connect_finish(VowTcpStream *s);
vow_status vow_tcp_listen(const vow_sockaddr *addr, VowTcpListener **out);
vow_status vow_tcp_accept(VowTcpListener *l, VowTcpStream **out, vow_sockaddr *peer /* optional */);
vow_status vow_tcp_listener_local_addr(VowTcpListener *l, vow_sockaddr *out);
vow_status vow_tcp_listener_set_nonblocking(VowTcpListener *l, uint8_t on);
uint64_t vow_tcp_listener_raw(VowTcpListener *l);
void vow_tcp_listener_close(VowTcpListener *l);
vow_status vow_tcp_read(VowTcpStream *s, uint8_t *dst, size_t cap, size_t *n);
vow_status vow_tcp_write(VowTcpStream *s, const uint8_t *data, size_t len, size_t *n);
vow_status vow_tcp_write_all(VowTcpStream *s, const uint8_t *data, size_t len);
vow_status vow_tcp_shutdown(VowTcpStream *s, uint32_t how); /* 0 read, 1 write, 2 both */
vow_status vow_tcp_set_nonblocking(VowTcpStream *s, uint8_t on);
vow_status vow_tcp_set_timeouts(VowTcpStream *s, int64_t read_ms, int64_t write_ms);
vow_status vow_tcp_set_nodelay(VowTcpStream *s, uint8_t on);
vow_status vow_tcp_local_addr(VowTcpStream *s, vow_sockaddr *out);
vow_status vow_tcp_peer_addr(VowTcpStream *s, vow_sockaddr *out);
uint64_t vow_tcp_raw(VowTcpStream *s);
void vow_tcp_close(VowTcpStream *s);
vow_status vow_udp_bind(const vow_sockaddr *addr, VowUdpSocket **out);
vow_status vow_udp_send_to(VowUdpSocket *u, const uint8_t *data, size_t len, const vow_sockaddr *to, size_t *n);
vow_status vow_udp_recv_from(VowUdpSocket *u, uint8_t *dst, size_t cap, size_t *n, vow_sockaddr *from /* optional */);
vow_status vow_udp_local_addr(VowUdpSocket *u, vow_sockaddr *out);
vow_status vow_udp_set_nonblocking(VowUdpSocket *u, uint8_t on);
vow_status vow_udp_set_read_timeout(VowUdpSocket *u, int64_t ms);
uint64_t vow_udp_raw(VowUdpSocket *u);
void vow_udp_close(VowUdpSocket *u);

/* ---- Poller (one-shot registrations) ---------------------------------- */
/* Events beyond cap are kept and returned by the next wait without
 * blocking; cap must be at least 1. A poller is safe to use from several
 * threads at once. */
#define VOW_POLL_READ 1u
#define VOW_POLL_WRITE 2u
typedef struct vow_poll_event { uint64_t key; uint8_t readable; uint8_t writable; } vow_poll_event;
typedef struct VowPoller VowPoller;
vow_status vow_poller_new(VowPoller **out);
vow_status vow_poller_add(VowPoller *p, uint64_t raw, uint64_t key, uint32_t interest);
vow_status vow_poller_modify(VowPoller *p, uint64_t raw, uint64_t key, uint32_t interest);
vow_status vow_poller_delete(VowPoller *p, uint64_t raw);
vow_status vow_poller_wait(VowPoller *p, int64_t timeout_ms, vow_poll_event *out, size_t cap, size_t *n);
vow_status vow_poller_notify(VowPoller *p);
void vow_poller_free(VowPoller *p);

/* ---- TLS (rustls) ------------------------------------------------------ */
typedef struct VowTlsClientConfig VowTlsClientConfig;
typedef struct VowTlsServerConfig VowTlsServerConfig;
typedef struct VowTls VowTls;
vow_status vow_tls_client_config_new(vow_str extra_roots_pem, vow_str alpn, VowTlsClientConfig **out);
void vow_tls_client_config_free(VowTlsClientConfig *c);
vow_status vow_tls_server_config_new(vow_str cert_chain_pem, vow_str key_pem, vow_str alpn, VowTlsServerConfig **out);
void vow_tls_server_config_free(VowTlsServerConfig *c);
/* ALPN lists are comma-separated, empty entries ignored. A name over
 * VOW_TLS_ALPN_MAX_NAME bytes, or a list whose wire encoding exceeds 65535
 * bytes, is VOW_E_INVALID_INPUT. */
#define VOW_TLS_ALPN_MAX_NAME 255
/* Every function taking a VowTcpStream consumes it, even on failure. */
/* Resumable: start, then call vow_tls_handshake until it returns VOW_OK,
 * waiting on the poller for vow_tls_interest while it returns
 * VOW_E_WOULD_BLOCK. */
vow_status vow_tls_client_start(VowTlsClientConfig *cfg, VowTcpStream *tcp, vow_str server_name, VowTls **out);
vow_status vow_tls_server_start(VowTlsServerConfig *cfg, VowTcpStream *tcp, VowTls **out);
vow_status vow_tls_handshake(VowTls *t);
uint32_t vow_tls_interest(VowTls *t); /* VOW_POLL_READ | VOW_POLL_WRITE */
/* Blocking: whole handshake on a blocking socket inside the hooks. */
vow_status vow_tls_connect(VowTlsClientConfig *cfg, VowTcpStream *tcp, vow_str server_name, VowTls **out);
vow_status vow_tls_accept(VowTlsServerConfig *cfg, VowTcpStream *tcp, VowTls **out);
vow_status vow_tls_read(VowTls *t, uint8_t *dst, size_t cap, size_t *n);
/* *n is how many plaintext bytes TLS took; never pass those again. Unsent
 * records go out with vow_tls_flush (VOW_E_WOULD_BLOCK while the socket is
 * full). */
vow_status vow_tls_write(VowTls *t, const uint8_t *data, size_t len, size_t *n);
vow_status vow_tls_flush(VowTls *t);
vow_status vow_tls_alpn(VowTls *t, vow_buf *out);
vow_status vow_tls_set_nonblocking(VowTls *t, uint8_t on);
uint64_t vow_tls_raw(VowTls *t);
void vow_tls_close(VowTls *t);

/* ---- Processes and standard streams ----------------------------------- */
#define VOW_SPAWN_PIPE_STDIN 1u
#define VOW_SPAWN_PIPE_STDOUT 2u
#define VOW_SPAWN_PIPE_STDERR 4u
#define VOW_SPAWN_NULL_UNPIPED 8u
typedef struct vow_output { int32_t code; vow_buf stdout_; vow_buf stderr_; } vow_output;
typedef struct VowChild VowChild;
vow_status vow_proc_run(vow_str cmd, const vow_str *args, size_t nargs, vow_str cwd, vow_output *out);
vow_status vow_proc_spawn(vow_str cmd, const vow_str *args, size_t nargs, vow_str cwd, uint32_t flags, VowChild **out);
vow_status vow_child_wait(VowChild *c, int32_t *code);
vow_status vow_child_kill(VowChild *c);
uint32_t vow_child_id(VowChild *c);
vow_status vow_child_write_stdin(VowChild *c, const uint8_t *data, size_t len);
vow_status vow_child_close_stdin(VowChild *c);
vow_status vow_child_read_stdout(VowChild *c, uint8_t *dst, size_t cap, size_t *n);
vow_status vow_child_read_stderr(VowChild *c, uint8_t *dst, size_t cap, size_t *n);
/* Frees the handle; a child never waited for is reaped in the background. */
void vow_child_free(VowChild *c);
size_t vow_proc_reaper_pending(void);
uint32_t vow_proc_pid(void);
VOW_NORETURN void vow_proc_exit(int32_t code);
vow_status vow_io_write(uint32_t fd, const uint8_t *data, size_t len);
vow_status vow_io_flush(void);
vow_status vow_io_read_stdin(uint8_t *dst, size_t cap, size_t *n);

/* ---- Environment ------------------------------------------------------- */
vow_status vow_env_get(const uint8_t *name, size_t len, vow_buf *out);
vow_status vow_env_set(const uint8_t *name, size_t len, const uint8_t *value, size_t value_len);
vow_status vow_env_remove(const uint8_t *name, size_t len);
vow_status vow_env_vars(vow_buf *out); /* "K=V\0" entries, sorted */
vow_status vow_env_args(vow_buf *out); /* "arg\0" entries, program first */
vow_status vow_env_cwd(vow_buf *out);
vow_status vow_env_set_cwd(const uint8_t *path, size_t len);

/* ---- Support for compiled code (plan U14) ------------------------------ */
/* A list (and a string buffer or builder: a list of bytes) is one cell whose
 * payload is vow_list. Elements are visited for counting through elem_visit,
 * which is NULL when elements hold no cells. Index and length checks are the
 * caller's: these functions assume valid arguments. Functions taking a
 * VowCell ** first make the list unique, copying it when shared. */
typedef void (*vow_elem_visit)(void *elem, void (*visit)(VowCell *child));
typedef struct vow_list {
    uint64_t len;
    uint64_t cap;
    uint8_t *data;
    uint32_t elem_size;
    uint32_t elem_align;
    vow_elem_visit elem_visit;
} vow_list;
/* A string value: buffer cell (NULL for a constant), first byte, length. */
typedef struct vow_str_value { VowCell *cell; const uint8_t *ptr; uint64_t len; } vow_str_value;
VowCell *vow_list_new(uint64_t cap, uint32_t elem_size, uint32_t elem_align, vow_elem_visit elem_visit);
void vow_list_unique(VowCell **cell);
void vow_list_push(VowCell **cell, const uint8_t *src);
void vow_list_pop(VowCell **cell, uint8_t *dst);
void vow_list_set(VowCell **cell, uint64_t i, const uint8_t *src);
void vow_list_insert(VowCell **cell, uint64_t i, const uint8_t *src);
void vow_list_remove(VowCell **cell, uint64_t i, uint8_t *dst);
void vow_list_truncate(VowCell **cell, int64_t n);
void vow_list_swap(VowCell **cell, uint64_t i, uint64_t j);
VowCell *vow_list_slice(VowCell *cell, uint64_t start, uint64_t end);
void vow_bytes_push(VowCell **cell, const uint8_t *src, uint64_t len);
int64_t vow_str_cmp(const uint8_t *a, uint64_t alen, const uint8_t *b, uint64_t blen);
VowCell *vow_str_bytes(const uint8_t *p, uint64_t len);
void vow_str_case(const uint8_t *p, uint64_t len, uint8_t upper, vow_str_value *out);
uint8_t vow_str_class(const uint8_t *p, uint64_t len, int64_t cls);
void vow_float_to_str(double x, uint8_t is32, vow_str_value *out);
void vow_float_fixed(double x, int64_t digits, vow_str_value *out);
double vow_str_to_float(const uint8_t *p, uint64_t len, uint8_t *ok);
double vow_float_math(uint32_t op, double x, double y);
void vow_read_stdin_line(vow_str_value *out);
void vow_read_stdin_all(vow_str_value *out);
/* Traces: the compiler embeds a table mapping code ranges to source
 * locations, and generated code keeps frame pointers. */
typedef struct vow_trace_range { const uint8_t *func; uint32_t start; uint32_t end; uint32_t loc; uint32_t pad; } vow_trace_range;
typedef struct vow_trace_loc { const uint8_t *func; uint32_t func_len; uint32_t line; const uint8_t *file; uint32_t file_len; uint32_t col; } vow_trace_loc;
typedef struct vow_trace_table { uint64_t n_ranges; const vow_trace_range *ranges; uint64_t n_locs; const vow_trace_loc *locs; } vow_trace_table;
void vow_rt_set_trace_table(const vow_trace_table *t);
/* Prints "panic: <message>" and the trace from frame pointer fp, exits 101.
 * kind: 0 msg; 1 integer overflow; 2 division by zero; 3 index a out of
 * bounds for length b; 4 slice a..b out of bounds for length c; 5 slice a..b
 * is not on a character boundary; 6 shift out of range; 7 value out of range
 * for msg; 8 float out of range for msg; 9 stack overflow. */
VOW_NORETURN void vow_rt_trap(uint32_t kind, int64_t a, int64_t b, int64_t c, const uint8_t *msg, uint64_t msg_len, const void *fp);
/* Flushes standard output; with VOW_LEAK_CHECK set and code 0, reports cells
 * still allocated and returns 3. Returns the exit code to use. */
int32_t vow_rt_finish(int32_t code);
/* For `vow test`: N when started as `<program> --vow-test N`, else -1. */
int64_t vow_rt_test_index(int32_t argc, const char *const *argv);

#ifdef __cplusplus
}
#endif
#endif /* VOW_PLATFORM_H */
