/* SPDX-License-Identifier: MIT */
/*
 * What a container gives its program, for a program that runs on Unikraft:
 * arguments, environment, user, three separate streams, the terminal, signals
 * and an exit code.
 *
 * A serial console has none of that: it is one stream both ways, without an
 * end, and it changes line ends. So this library talks to the program that
 * started the virtual machine (vm-runtime) in frames, over a virtio port:
 *
 *     type (1 byte), length (4 bytes, little endian), payload
 *
 * To the guest:   H start: uid, gid, argc, then NUL-ended arguments and names
 *                 I input; an empty one is its end
 *                 S signal number
 *                 R answer to T: result, data
 * To the host:    O output, E errors
 *                 C bytes of input that were read, so that input that nobody
 *                   reads does not block the signals behind it
 *                 T terminal request: stream, ioctl number, data
 *                 X exit code
 */

#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/types.h>

#include <uk/alloc.h>
#include <uk/assert.h>
#include <uk/console.h>
#include <uk/console/driver.h>
#include <uk/file.h>
#include <uk/file/nops.h>
#include <uk/init.h>
#include <uk/isr/semaphore.h>
#include <uk/mutex.h>
#include <uk/posix-fd.h>
#include <uk/posix-fdtab.h>
#include <uk/prio.h>
#include <uk/sched.h>
#include <uk/semaphore.h>

/* How much input the host sends ahead; the same number is in vm-runtime. */
#define WINDOW		(64 * 1024)
#define FRAME_DATA	(16 * 1024)
#define HEADER		5
#define REPLY_DATA	64

/* Of posix-user, with patches/posix-user.patch. */
extern uid_t pu_uid;
extern gid_t pu_gid;

extern long uk_syscall_r_chdir(long path);
extern long uk_syscall_r_kill(long pid, long signum);

static const char VOLUME[] = "hostio";

static struct uk_console *port;
static struct uk_semaphore arrived;
static struct uk_semaphore started;

static struct uk_mutex send_lock = UK_MUTEX_INITIALIZER(send_lock);
static char send_buffer[HEADER + FRAME_DATA];

static struct uk_mutex input_lock = UK_MUTEX_INITIALIZER(input_lock);
static char input[WINDOW];
static size_t input_start, input_len;
static int input_ended;

static struct uk_mutex ask_lock = UK_MUTEX_INITIALIZER(ask_lock);
static struct uk_semaphore answered;
static char answer[REPLY_DATA];
static size_t answer_len;

static struct uk_init_ctx *init_ctx;

static uk_file_refcnt refs[3] = {
	UK_FILE_REFCNT_INITIALIZER(refs[0]),
	UK_FILE_REFCNT_INITIALIZER(refs[1]),
	UK_FILE_REFCNT_INITIALIZER(refs[2]),
};
static struct uk_file_state states[3] = {
	UK_FILE_STATE_EVENTS_INITIALIZER(states[0], 0),
	UK_FILE_STATE_EVENTS_INITIALIZER(states[1], UKFD_POLLOUT),
	UK_FILE_STATE_EVENTS_INITIALIZER(states[2], UKFD_POLLOUT),
};
static const struct uk_file files[3];

static void send(char type, const void *head, size_t head_len,
		 const void *data, size_t len)
{
	__u32 total = head_len + len;
	__ssz rc;

	UK_ASSERT(total <= FRAME_DATA);
	uk_mutex_lock(&send_lock);
	send_buffer[0] = type;
	memcpy(send_buffer + 1, &total, 4);
	if (head_len)
		memcpy(send_buffer + HEADER, head, head_len);
	if (len)
		memcpy(send_buffer + HEADER + head_len, data, len);
	/* The driver takes a frame as a whole, or none of it while the host
	 * has not read what is queued.
	 */
	for (;;) {
		rc = uk_console_out_direct(port, send_buffer, HEADER + total);
		if (likely(rc >= 0))
			break;
		uk_sched_thread_sleep(ukarch_time_usec_to_nsec(50));
	}
	uk_mutex_unlock(&send_lock);
}

/* The streams */

static int stream_of(const struct uk_file *f)
{
	return f - files;
}

static ssize_t hostio_read(const struct uk_file *f, const struct iovec *iov,
			   size_t iovcnt, size_t off, long flags __unused)
{
	size_t total = 0;
	__u32 credit;
	int ended;

	if (unlikely(off))
		return -ESPIPE;
	if (unlikely(stream_of(f) != 0))
		return -EBADF;

	uk_mutex_lock(&input_lock);
	for (size_t i = 0; i < iovcnt && input_len; i++) {
		size_t done = 0;

		while (done < iov[i].iov_len && input_len) {
			size_t n = MIN(iov[i].iov_len - done, input_len);

			n = MIN(n, WINDOW - input_start);
			memcpy((char *)iov[i].iov_base + done,
			       input + input_start, n);
			input_start = (input_start + n) % WINDOW;
			input_len -= n;
			done += n;
		}
		total += done;
	}
	ended = input_ended;
	if (!input_len && !ended)
		uk_file_event_clear(f, UKFD_POLLIN);
	uk_mutex_unlock(&input_lock);

	if (!total)
		return ended ? 0 : -EAGAIN;
	credit = total;
	send('C', &credit, sizeof(credit), NULL, 0);
	return total;
}

static ssize_t hostio_write(const struct uk_file *f, const struct iovec *iov,
			    size_t iovcnt, size_t off, long flags __unused)
{
	int stream = stream_of(f);
	ssize_t total = 0;

	if (unlikely(off))
		return -ESPIPE;

	for (size_t i = 0; i < iovcnt; i++) {
		size_t done = 0;

		while (done < iov[i].iov_len) {
			size_t n = MIN(iov[i].iov_len - done,
				       (size_t)FRAME_DATA);

			send(stream == 2 ? 'E' : 'O', NULL, 0,
			     (const char *)iov[i].iov_base + done, n);
			done += n;
		}
		total += done;
	}
	return total;
}

/* The host has the terminal, so it answers. What the stream is not, it says
 * too: ENOTTY for a pipe or a file.
 */
static int ask_terminal(int stream, __u32 request, void *data,
			size_t in, size_t out)
{
	struct __packed {
		__u8 stream;
		__u32 request;
	} head = { stream, request };
	__s32 result;

	uk_mutex_lock(&ask_lock);
	send('T', &head, sizeof(head), data, in);
	uk_semaphore_down(&answered);
	memcpy(&result, answer, sizeof(result));
	if (result >= 0 && out)
		memcpy(data, answer + sizeof(result),
		       MIN(out, answer_len - sizeof(result)));
	uk_mutex_unlock(&ask_lock);
	return result;
}

/* The kernel's termios has 19 control characters, unlike the C library's. */
#define TERMIOS_SIZE	36

static int hostio_ctl(const struct uk_file *f, int fam, int req,
		      uintptr_t arg1, uintptr_t arg2 __unused,
		      uintptr_t arg3 __unused)
{
	int stream = stream_of(f);

	if (fam != UKFILE_CTL_IOCTL)
		return -ENOSYS;
	switch (req) {
	case TCGETS:
		return ask_terminal(stream, req, (void *)arg1, 0, TERMIOS_SIZE);
	case TCSETS:
	case TCSETSW:
	case TCSETSF:
		return ask_terminal(stream, req, (void *)arg1, TERMIOS_SIZE, 0);
	case TIOCGWINSZ:
		return ask_terminal(stream, req, (void *)arg1, 0,
				    sizeof(struct winsize));
	case FIONREAD:
		if (stream != 0)
			return -EINVAL;
		*(int *)arg1 = input_len;
		return 0;
	default:
		return -ENOTTY;
	}
}

static int hostio_getstat(const struct uk_file *f, unsigned int mask __unused,
			  struct uk_statx *arg)
{
	struct winsize size;
	int terminal = ask_terminal(stream_of(f), TIOCGWINSZ, &size, 0,
				    sizeof(size)) == 0;

	arg->stx_mask = UK_STATX_TYPE | UK_STATX_MODE | UK_STATX_NLINK |
			UK_STATX_INO | UK_STATX_SIZE;
	arg->stx_mode = (terminal ? S_IFCHR : S_IFIFO) | 0600;
	arg->stx_nlink = 1;
	arg->stx_ino = 1 + stream_of(f);
	arg->stx_size = 0;
	arg->stx_dev_major = 0;
	arg->stx_dev_minor = 5;
	arg->stx_rdev_major = 0;
	arg->stx_rdev_minor = 0;
	arg->stx_blksize = 0x1000;
	return 0;
}

static const struct uk_file_ops ops = {
	.read = hostio_read,
	.write = hostio_write,
	.mem = uk_file_nop_mem,
	.getstat = hostio_getstat,
	.setstat = uk_file_nop_setstat,
	.ctl = hostio_ctl,
};

static void hostio_release(const struct uk_file *f __unused, int what __unused)
{
	/* The files are static. */
}

#define STREAM(n) {							\
	.vol = VOLUME, .ops = &ops, .refcnt = &refs[n],			\
	.state = &states[n], ._release = hostio_release,		\
}
static const struct uk_file files[3] = { STREAM(0), STREAM(1), STREAM(2) };

/* Frames from the host */

static void start(char *data, size_t len)
{
	char *at = data + 12, *end = data + len;
	__u32 argc;
	char **argv;

	UK_ASSERT(len > 12 && end[-1] == '\0');
	memcpy(&pu_uid, data, 4);
	memcpy(&pu_gid, data + 4, 4);
	memcpy(&argc, data + 8, 4);
	UK_ASSERT(argc < len);
	argv = uk_calloc(uk_alloc_get_default(), argc + 2, sizeof(*argv));
	UK_ASSERT(argv);
	/* The first is the kernel's name, as on its command line. */
	argv[0] = "kernel";
	for (__u32 i = 1; i <= argc; i++) {
		UK_ASSERT(at < end);
		argv[i] = at;
		at += strlen(at) + 1;
	}
	while (at < end) {
		size_t entry = strlen(at) + 1;

		if (strchr(at, '='))
			putenv(at);
		at += entry;
	}
	init_ctx->cmdline.argc = argc + 1;
	init_ctx->cmdline.argv = argv;
	uk_semaphore_up(&started);
}

static void take_input(const char *data, size_t len)
{
	uk_mutex_lock(&input_lock);
	if (!len)
		input_ended = 1;
	/* The host keeps to the window. */
	UK_ASSERT(input_len + len <= WINDOW);
	while (len) {
		size_t at = (input_start + input_len) % WINDOW;
		size_t n = MIN(len, WINDOW - at);

		memcpy(input + at, data, n);
		input_len += n;
		data += n;
		len -= n;
	}
	uk_file_event_set(&files[0], UKFD_POLLIN);
	uk_mutex_unlock(&input_lock);
}

static void receive_all(char *data, size_t len)
{
	size_t done = 0;

	while (done < len) {
		__ssz rc = uk_console_in_direct(port, data + done, len - done);

		UK_ASSERT(rc >= 0);
		if (!rc)
			uk_semaphore_down(&arrived);
		done += rc;
	}
}

static __noreturn void receive(void *arg __unused)
{
	for (;;) {
		char header[HEADER];
		__u32 len, signum;
		char *data;

		receive_all(header, HEADER);
		memcpy(&len, header + 1, 4);
		data = uk_malloc(uk_alloc_get_default(), len + 1);
		UK_ASSERT(data);
		receive_all(data, len);
		switch (header[0]) {
		case 'H':
			start(data, len);
			/* Arguments and names stay where they are. */
			continue;
		case 'I':
			take_input(data, len);
			break;
		case 'S':
			UK_ASSERT(len == 4);
			memcpy(&signum, data, 4);
			uk_syscall_r_kill(1, signum);
			break;
		case 'R':
			UK_ASSERT(len >= 4 && len <= REPLY_DATA);
			memcpy(answer, data, len);
			answer_len = len;
			uk_semaphore_up(&answered);
			break;
		default:
			UK_CRASH("hostio: unknown frame %d\n", header[0]);
		}
		uk_free(uk_alloc_get_default(), data);
	}
}

static __isr void on_input(struct uk_console *dev __unused, void *arg __unused)
{
	uk_semaphore_up_isr(&arrived);
}

static int hostio_init(struct uk_init_ctx *ictx)
{
	static const char *const names[] = { "stdin", "stdout", "stderr" };
	int rc;

	for (int i = 0; !port && i < uk_console_count(); i++) {
		port = uk_console_get(i);
		if (port->dclass != UK_CONSOLE_CLASS_HVC)
			port = NULL;
	}
	if (unlikely(!port))
		UK_CRASH("hostio: there is no virtio port\n");
	/* The kernel's own messages stay on the serial console. */
	port->flags &= ~(UK_CONSOLE_FLAG_STDOUT | UK_CONSOLE_FLAG_STDIN |
			 UK_CONSOLE_FLAG_EMERG_STDOUT);

	init_ctx = ictx;
	uk_semaphore_init(&arrived, 0);
	uk_semaphore_init(&started, 0);
	uk_semaphore_init(&answered, 0);
	rc = uk_console_async_register_callback(port, on_input, NULL,
						UK_CONSOLE_ASYNC_EVENT_IN);
	if (unlikely(rc))
		return rc;
	if (unlikely(!uk_sched_thread_create(uk_sched_current(), receive,
					     NULL, "hostio")))
		return -ENOMEM;
	uk_semaphore_down(&started);

	for (int i = 0; i < 3; i++) {
		rc = uk_fdtab_open_named(&files[i],
					 (i ? O_WRONLY : O_RDONLY) |
					 UKFD_O_NOSEEK,
					 names[i], strlen(names[i]));
		if (unlikely(rc != i))
			return rc < 0 ? rc : -EBADF;
	}
	return 0;
}

/* The program starts in the container's working directory. */
static int hostio_chdir(struct uk_init_ctx *ictx __unused)
{
	const char *directory = getenv("PWD");
	long rc = directory ? uk_syscall_r_chdir((long)directory) : 0;

	if (unlikely(rc))
		uk_pr_err("hostio: cannot change to %s: %ld\n", directory, rc);
	return rc;
}

/* The host ends the virtual machine once it has the code. All output is in
 * front of it, and files are written through, so nothing is left to do.
 */
static void hostio_exit(struct uk_term_ctx *tctx)
{
	__s32 code = tctx->exit_code;

	send('X', &code, sizeof(code), NULL, 0);
	uk_sched_thread_sleep(ukarch_time_sec_to_nsec(10));
}

uk_rootfs_initcall_prio(hostio_init, 0x0, UK_PRIO_EARLIEST);
uk_sys_initcall(hostio_chdir, 0x0);
/* After posix-process, which sets the code, and before the unmount. */
uk_late_initcall_prio(0x0, hostio_exit, UK_PRIO_EARLIEST);
