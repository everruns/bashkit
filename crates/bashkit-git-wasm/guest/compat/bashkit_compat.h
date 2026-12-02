/*
 * Force-included into every git source file: POSIX declarations wasi-libc lacks.
 * Adapted from natify-sh/py-wasmhost examples/git/real/wasi_compat.h (MIT).
 */
#ifndef BASHKIT_COMPAT_H
#define BASHKIT_COMPAT_H
#include <sys/types.h>
#include <time.h>
#include <signal.h>
#include <stdio.h>

#ifndef SA_RESTART
#define SA_RESTART 0x10000000
#endif
#ifndef SIG_SETMASK
#define SIG_BLOCK 0
#define SIG_UNBLOCK 1
#define SIG_SETMASK 2
#endif
#ifndef ITIMER_REAL
#define ITIMER_REAL 0
#endif
#ifndef SO_KEEPALIVE
#define SO_KEEPALIVE 9
#endif
#define SYNC_FILE_RANGE_WAIT_BEFORE 1
#define SYNC_FILE_RANGE_WRITE 2
#define SYNC_FILE_RANGE_WAIT_AFTER 4

typedef struct { int si_signo; int si_code; int si_status; pid_t si_pid; } siginfo_t;
struct sigaction {
	union { void (*sa_handler)(int); void (*sa_sigaction)(int, siginfo_t *, void *); };
	sigset_t sa_mask;
	int sa_flags;
};
struct itimerval { struct timeval it_interval, it_value; };
int sigaction(int, const struct sigaction *, struct sigaction *);
int sigprocmask(int, const sigset_t *, sigset_t *);
int setitimer(int, const struct itimerval *, struct itimerval *);
int kill(pid_t, int);
pid_t fork(void);
pid_t waitpid(pid_t, int *, int);
pid_t wait(int *);
int pipe(int[2]);
int dup(int);
int dup2(int, int);
int execv(const char *, char *const[]);
int execvp(const char *, char *const[]);
int execve(const char *, char *const[], char *const[]);
int execl(const char *, const char *, ...);
int execlp(const char *, const char *, ...);
unsigned alarm(unsigned);
pid_t setsid(void);
pid_t getppid(void);
void flockfile(FILE *);
void funlockfile(FILE *);
int sync_file_range(int, long long, long long, unsigned);
char *getpass(const char *);

pid_t bashkit_spawnvpe(const char *, const char **, char **, const char *, int, int, int);
pid_t bashkit_fork_call(void (*)(void *), void *);
/* patches/0001 runs git's Windows spawn branch on WASI. */
#define mingw_spawnvpe bashkit_spawnvpe
#endif
