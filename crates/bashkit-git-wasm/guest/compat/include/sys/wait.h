#ifndef BASHKIT_SYS_WAIT_H
#define BASHKIT_SYS_WAIT_H
#include <sys/types.h>

#define WNOHANG 1
#define WUNTRACED 2

/* Linux wait status encoding; the host returns it as is. */
#define WEXITSTATUS(s) (((s) & 0xff00) >> 8)
#define WTERMSIG(s) ((s) & 0x7f)
#define WIFEXITED(s) (!WTERMSIG(s))
#define WIFSIGNALED(s) (((signed char)(((s) & 0x7f) + 1) >> 1) > 0)
#define WIFSTOPPED(s) 0

pid_t waitpid(pid_t, int *, int);
pid_t wait(int *);
#endif
