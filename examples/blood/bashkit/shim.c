/*
 * C11 shim between Blood's `bashkit` package and the libbashkit C ABI v1.
 *
 * Why it exists: libbashkit returns borrowed pointer + length views. Reading a
 * raw pointer in Blood needs `std.Unsafe`, which Blood refuses to packages
 * fetched as dependencies. Every function here therefore copies into a buffer
 * the caller owns, so the Blood side has no unsafe code.
 *
 * `bashkit.h` is a verbatim copy of crates/bashkit-capi/include/bashkit.h;
 * scripts/tests/test_blood_package.py fails when they differ.
 */
#include "bashkit.h"

#include <string.h>

static BashkitBytes view(const uint8_t *ptr, size_t len)
{
    BashkitBytes bytes = { len == 0 ? NULL : ptr, len };
    return bytes;
}

/* Copies at most `cap` bytes and returns how many were copied. */
static size_t copy_out(BashkitBytes bytes, uint8_t *out, size_t cap)
{
    size_t n = bytes.len < cap ? bytes.len : cap;
    if (n != 0) {
        memcpy(out, bytes.ptr, n);
    }
    return n;
}

/* Copies the error text into `out`, frees `error`, and passes `status` on. */
static uint32_t finish(BashkitStatus status, BashkitError *error,
                       uint8_t *out, size_t cap, size_t *out_len)
{
    *out_len = 0;
    if (error != NULL) {
        *out_len = copy_out(bashkit_error_message(error), out, cap);
        bashkit_error_free(error);
    }
    return status;
}

/* ABI and package version of the library that was actually loaded. */
uint32_t bashkit_blood_abi_version(void)
{
    return bashkit_abi_version();
}

size_t bashkit_blood_version(uint8_t *out, size_t cap)
{
    return copy_out(bashkit_version(), out, cap);
}

/* `use_defaults` keeps an empty config an error instead of a silent default. */
void *bashkit_blood_open(uint32_t use_defaults,
                         const uint8_t *config, size_t config_len,
                         uint32_t *status,
                         uint8_t *err, size_t err_cap, size_t *err_len)
{
    Bashkit *bash = NULL;
    BashkitError *error = NULL;
    BashkitStatus rc = use_defaults
        ? bashkit_create_default(&bash, &error)
        : bashkit_create_json(view(config, config_len), &bash, &error);
    *status = finish(rc, error, err, err_cap, err_len);
    return bash;
}

void bashkit_blood_free(void *bash)
{
    bashkit_free(bash);
}

void *bashkit_blood_execute(void *bash, const uint8_t *script, size_t script_len,
                            uint32_t *status,
                            uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitResult *result = NULL;
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_execute(bash, view(script, script_len), &result, &error);
    *status = finish(rc, error, err, err_cap, err_len);
    return result;
}

int32_t bashkit_blood_result_exit_code(void *result)
{
    return bashkit_result_exit_code(result);
}

uint32_t bashkit_blood_result_flags(void *result)
{
    return bashkit_result_flags(result);
}

/* `part` values match PART_* in ffi.blood. */
static BashkitBytes result_part(const BashkitResult *result, uint32_t part)
{
    switch (part) {
    case 1:
        return bashkit_result_stdout(result);
    case 2:
        return bashkit_result_stderr(result);
    case 3:
        return bashkit_result_final_env_json(result);
    default:
        return view(NULL, 0);
    }
}

size_t bashkit_blood_result_len(void *result, uint32_t part)
{
    return result_part(result, part).len;
}

size_t bashkit_blood_result_copy(void *result, uint32_t part, uint8_t *out, size_t cap)
{
    return copy_out(result_part(result, part), out, cap);
}

void bashkit_blood_result_free(void *result)
{
    bashkit_result_free(result);
}

void *bashkit_blood_read_file(void *bash, const uint8_t *path, size_t path_len,
                              uint32_t *status,
                              uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitBuffer *buffer = NULL;
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_read_file(bash, view(path, path_len), &buffer, &error);
    *status = finish(rc, error, err, err_cap, err_len);
    return buffer;
}

size_t bashkit_blood_buffer_len(void *buffer)
{
    return bashkit_buffer_bytes(buffer).len;
}

size_t bashkit_blood_buffer_copy(void *buffer, uint8_t *out, size_t cap)
{
    return copy_out(bashkit_buffer_bytes(buffer), out, cap);
}

void bashkit_blood_buffer_free(void *buffer)
{
    bashkit_buffer_free(buffer);
}

uint32_t bashkit_blood_write_file(void *bash, const uint8_t *path, size_t path_len,
                                  const uint8_t *content, size_t content_len,
                                  uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_write_file(bash, view(path, path_len),
                                          view(content, content_len), &error);
    return finish(rc, error, err, err_cap, err_len);
}

uint32_t bashkit_blood_mkdir(void *bash, const uint8_t *path, size_t path_len,
                             uint32_t recursive,
                             uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_mkdir(bash, view(path, path_len), recursive, &error);
    return finish(rc, error, err, err_cap, err_len);
}

uint32_t bashkit_blood_remove(void *bash, const uint8_t *path, size_t path_len,
                              uint32_t recursive,
                              uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_remove(bash, view(path, path_len), recursive, &error);
    return finish(rc, error, err, err_cap, err_len);
}

uint32_t bashkit_blood_mount(void *bash, const uint8_t *path, size_t path_len,
                             const uint8_t *host_root, size_t host_root_len,
                             uint32_t writable,
                             uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_mount(bash, view(path, path_len),
                                     view(host_root, host_root_len), writable, &error);
    return finish(rc, error, err, err_cap, err_len);
}

uint32_t bashkit_blood_unmount(void *bash, const uint8_t *path, size_t path_len,
                               uint8_t *err, size_t err_cap, size_t *err_len)
{
    BashkitError *error = NULL;
    BashkitStatus rc = bashkit_unmount(bash, view(path, path_len), &error);
    return finish(rc, error, err, err_cap, err_len);
}
