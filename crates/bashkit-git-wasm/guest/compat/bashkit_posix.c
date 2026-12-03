/*
 * Processes and pipes over the host's `bashkit_proc` imports. The host owns the
 * fd table, runs each child as a new instance of this module and returns Linux
 * wait statuses. Strings travel as NUL-terminated entries back to back.
 */
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#define IMPORT(name) __attribute__((__import_module__("bashkit_proc"), __import_name__(name)))

IMPORT("pipe") uint32_t bk_pipe(int32_t *rd, int32_t *wr);
IMPORT("dup") uint32_t bk_dup(int32_t fd, int32_t *out);
IMPORT("dup2") uint32_t bk_dup2(int32_t from, int32_t to);
IMPORT("spawn") uint32_t bk_spawn(const char *path, uint32_t path_len,
				  const char *argv, uint32_t argv_len,
				  const char *envp, uint32_t envp_len,
				  int32_t fd0, int32_t fd1, int32_t fd2,
				  const char *cwd, uint32_t cwd_len, int32_t *pid);
IMPORT("fork_call") uint32_t bk_fork_call(void (*fn)(void *), void *arg, int32_t *pid);
IMPORT("waitpid") uint32_t bk_waitpid(int32_t pid, int32_t options, int32_t *status, int32_t *ret_pid);

static int fail(uint32_t err)
{
	errno = (int)err;
	return -1;
}

int pipe(int fds[2])
{
	int32_t r, w;
	uint32_t err = bk_pipe(&r, &w);
	if (err)
		return fail(err);
	fds[0] = r;
	fds[1] = w;
	return 0;
}

int dup(int fd)
{
	int32_t out;
	uint32_t err = bk_dup(fd, &out);
	return err ? fail(err) : out;
}

int dup2(int from, int to)
{
	uint32_t err = bk_dup2(from, to);
	return err ? fail(err) : to;
}

/* git kills children it started only when it dies; the host reaps them with the parent. */
int kill(pid_t pid, int sig)
{
	(void)pid; (void)sig;
	return 0;
}

pid_t waitpid(pid_t pid, int *status, int options)
{
	int32_t st = 0, ret = 0;
	uint32_t err = bk_waitpid(pid, options, &st, &ret);
	if (err)
		return fail(err);
	if (status)
		*status = st;
	return ret;
}

pid_t wait(int *status)
{
	return waitpid(-1, status, 0);
}

static char *join(const char *const v[], uint32_t *len)
{
	size_t n = 0;
	for (size_t i = 0; v && v[i]; i++)
		n += strlen(v[i]) + 1;
	char *out = malloc(n ? n : 1);
	if (!out)
		return NULL;
	char *p = out;
	for (size_t i = 0; v && v[i]; i++) {
		size_t l = strlen(v[i]) + 1;
		memcpy(p, v[i], l);
		p += l;
	}
	*len = n;
	return out;
}

static int overridden(const char *entry, char **delta)
{
	size_t n = strcspn(entry, "=");
	for (size_t i = 0; delta && delta[i]; i++)
		if (strcspn(delta[i], "=") == n && !strncmp(entry, delta[i], n))
			return 1;
	return 0;
}

/*
 * git's Windows spawn contract (mingw_spawnvpe), used by run-command.c on WASI:
 * `delta` entries set NAME=value or unset NAME; the host resolves `cmd`.
 */
pid_t bashkit_spawnvpe(const char *cmd, const char **argv, char **delta,
		       const char *dir, int fhin, int fhout, int fherr)
{
	extern char **environ;
	char cwd[4096];

	if (!getcwd(cwd, sizeof(cwd)))
		return -1;
	if (dir && *dir) {
		size_t n = *dir == '/' ? 0 : strlen(cwd);
		if (n + strlen(dir) + 2 > sizeof(cwd))
			return fail(ENAMETOOLONG);
		if (n && cwd[n - 1] != '/')
			cwd[n++] = '/';
		strcpy(cwd + n, dir);
	}

	size_t count = 0;
	for (size_t i = 0; environ && environ[i]; i++)
		count++;
	for (size_t i = 0; delta && delta[i]; i++)
		count++;
	const char **env = malloc((count + 1) * sizeof(*env));
	if (!env)
		return fail(ENOMEM);
	size_t k = 0;
	for (size_t i = 0; environ && environ[i]; i++)
		if (!overridden(environ[i], delta))
			env[k++] = environ[i];
	for (size_t i = 0; delta && delta[i]; i++)
		if (strchr(delta[i], '='))
			env[k++] = delta[i];
	env[k] = NULL;

	uint32_t argv_len, env_len;
	char *a = join(argv, &argv_len);
	char *e = join(env, &env_len);
	free(env);
	if (!a || !e) {
		free(a);
		free(e);
		return fail(ENOMEM);
	}
	int32_t pid = 0;
	uint32_t err = bk_spawn(cmd, strlen(cmd), a, argv_len, e, env_len,
				fhin, fhout, fherr, cwd, strlen(cwd), &pid);
	free(a);
	free(e);
	return err ? fail(err) : pid;
}

/* fork() for one function call: the host runs fn(arg) in a copy of this process. */
pid_t bashkit_fork_call(void (*fn)(void *), void *arg)
{
	int32_t pid = 0;
	uint32_t err = bk_fork_call(fn, arg, &pid);
	return err ? fail(err) : pid;
}

/* WASI has no inherited working directory: the host passes it in the environment. */
__attribute__((constructor)) static void bashkit_initial_cwd(void)
{
	const char *cwd = getenv("__BASHKIT_CWD");
	if (cwd && *cwd)
		chdir(cwd);
	unsetenv("__BASHKIT_CWD");
}
