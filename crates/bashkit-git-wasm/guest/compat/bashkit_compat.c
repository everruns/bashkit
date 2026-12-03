/*
 * POSIX functions wasi-libc lacks: signals do nothing, there is one user, no
 * sockets. Processes are in bashkit_posix.c.
 * Adapted from natify-sh/py-wasmhost examples/git/real/wasi_compat.c (MIT).
 */
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <pwd.h>
#include <grp.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <termios.h>
#include <unistd.h>

#include "bashkit_compat.h"

#define NOSYS do { errno = ENOSYS; return -1; } while (0)

pid_t fork(void) { NOSYS; }
int execv(const char *p, char *const a[]) { (void)p; (void)a; NOSYS; }
int execvp(const char *p, char *const a[]) { (void)p; (void)a; NOSYS; }
int execve(const char *p, char *const a[], char *const e[]) { (void)p; (void)a; (void)e; NOSYS; }
int execl(const char *p, const char *a, ...) { (void)p; (void)a; NOSYS; }
int execlp(const char *p, const char *a, ...) { (void)p; (void)a; NOSYS; }
pid_t setsid(void) { NOSYS; }
unsigned alarm(unsigned s) { (void)s; return 0; }
int sigaction(int s, const struct sigaction *a, struct sigaction *o)
{
	(void)s; (void)a;
	if (o)
		memset(o, 0, sizeof(*o));
	return 0;
}
int sigprocmask(int h, const sigset_t *s, sigset_t *o) { (void)h; (void)s; (void)o; return 0; }
int setitimer(int w, const struct itimerval *n, struct itimerval *o) { (void)w; (void)n; (void)o; return 0; }
int sigemptyset(sigset_t *s) { memset(s, 0, sizeof *s); return 0; }
int sigfillset(sigset_t *s) { memset(s, 0xff, sizeof *s); return 0; }
int sigaddset(sigset_t *s, int n) { (void)s; (void)n; return 0; }
uid_t getuid(void) { return 0; }
uid_t geteuid(void) { return 0; }
gid_t getgid(void) { return 0; }
gid_t getegid(void) { return 0; }
pid_t getppid(void) { return 1; }
pid_t getpgid(pid_t p) { (void)p; return 1; }

int mkstemp(char *t)
{
	static const char c[] = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
	size_t l = strlen(t);
	if (l < 6 || strcmp(t + l - 6, "XXXXXX")) {
		errno = EINVAL;
		return -1;
	}
	for (int tries = 0; tries < 100; tries++) {
		unsigned char r[6];
		if (getentropy(r, sizeof(r)))
			return -1;
		for (int i = 0; i < 6; i++)
			t[l - 6 + i] = c[r[i] % (sizeof(c) - 1)];
		int fd = open(t, O_RDWR | O_CREAT | O_EXCL, 0600);
		if (fd >= 0 || errno != EEXIST)
			return fd;
	}
	return -1;
}
int tcgetattr(int fd, struct termios *t) { (void)fd; (void)t; errno = ENOTTY; return -1; }
int tcsetattr(int fd, int a, const struct termios *t) { (void)fd; (void)a; (void)t; errno = ENOTTY; return -1; }
pid_t tcgetpgrp(int fd) { (void)fd; errno = ENOTTY; return -1; }
char *getpass(const char *p) { (void)p; errno = ENOTTY; return NULL; }

/* The host passes the configured name as the passwd gecos, git's lowest-priority name source. */
struct passwd *getpwuid(uid_t u)
{
	static struct passwd pw;
	const char *user = getenv("USER");
	const char *home = getenv("HOME");
	const char *gecos = getenv("__BASHKIT_GECOS");
	pw.pw_name = (char *)(user && *user ? user : "user");
	pw.pw_passwd = (char *)"x";
	pw.pw_uid = u;
	pw.pw_gid = 0;
	pw.pw_gecos = (char *)(gecos && *gecos ? gecos : "");
	pw.pw_dir = (char *)(home && *home ? home : "/");
	pw.pw_shell = (char *)"/bin/sh";
	return &pw;
}
struct passwd *getpwnam(const char *n) { (void)n; return NULL; }
struct group *getgrgid(gid_t g) { (void)g; return NULL; }
struct group *getgrnam(const char *n) { (void)n; return NULL; }

int getaddrinfo(const char *h, const char *s, const struct addrinfo *hi, struct addrinfo **r)
{ (void)h; (void)s; (void)hi; (void)r; return EAI_FAIL; }
void freeaddrinfo(struct addrinfo *a) { (void)a; }
int getnameinfo(const struct sockaddr *a, socklen_t l, char *h, socklen_t hl, char *s, socklen_t sl, int f)
{ (void)a; (void)l; (void)h; (void)hl; (void)s; (void)sl; (void)f; return EAI_FAIL; }
const char *gai_strerror(int e) { (void)e; return "name resolution is not available"; }
struct hostent *gethostbyname(const char *n) { (void)n; return NULL; }
int socket(int d, int t, int p) { (void)d; (void)t; (void)p; NOSYS; }
int connect(int fd, const struct sockaddr *a, socklen_t l) { (void)fd; (void)a; (void)l; NOSYS; }
int setsockopt(int fd, int lv, int n, const void *v, socklen_t l) { (void)fd; (void)lv; (void)n; (void)v; (void)l; NOSYS; }

void flockfile(FILE *f) { (void)f; }
void funlockfile(FILE *f) { (void)f; }
mode_t umask(mode_t m) { (void)m; return 022; }
int sync_file_range(int fd, long long o, long long n, unsigned f) { (void)fd; (void)o; (void)n; (void)f; return 0; }
int gethostname(char *n, size_t l) { strncpy(n, "bashkit", l); return 0; }

/* WASI has no file modes, and a failed chmod is fatal to git; built with chmod renamed to these. */
int git_wasi_chmod(const char *p, mode_t m) { (void)p; (void)m; return 0; }
int git_wasi_fchmod(int fd, mode_t m) { (void)fd; (void)m; return 0; }
