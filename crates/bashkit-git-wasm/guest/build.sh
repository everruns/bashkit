#!/usr/bin/env bash
# Builds git.wasm: upstream git for wasm32-wasip1, run by Bashkit's `git` builtin,
# and writes ../artifacts/git.wasm.xz and ../artifacts/MANIFEST (commit both).
#   crates/bashkit-git-wasm/guest/build.sh [WORK_DIR]
# Needs curl, make, xz and binaryen's wasm-opt.
# Processes go through the host's `bashkit_proc` imports (compat/bashkit_posix.c);
# the build flags follow rivet-dev/agentos's git build for wasm32-wasip1.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mkdir -p "${1:-$here/../../../target/git-wasi}" && cd "${1:-$here/../../../target/git-wasi}" && pwd)
jobs=${MAKE_JOBS:-6}

GIT_VERSION=2.55.0
GIT_SHA256=457fdb04dc8728e007d4688695e6912e6f680727920f2a40bf11eacc17505357
WASI_SDK_VERSION=25
WASI_SDK_SHA256=52640dde13599bf127a95499e61d6d640256119456d1af8897ab6725bcf3d89c
ZLIB_VERSION=1.3.1
ZLIB_SHA256=9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23

fetch() {
	local url=$1 out=$2 sum=$3
	[ -f "$out" ] || curl --retry 3 -fsSL -o "$out" "$url"
	echo "$sum  $out" | sha256sum -c --quiet - || { echo "checksum mismatch: $out" >&2; exit 1; }
}

cd "$work"
fetch "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-$WASI_SDK_VERSION/wasi-sdk-$WASI_SDK_VERSION.0-x86_64-linux.tar.gz" \
	wasi-sdk-$WASI_SDK_VERSION.tar.gz $WASI_SDK_SHA256
fetch "https://www.kernel.org/pub/software/scm/git/git-$GIT_VERSION.tar.xz" git-$GIT_VERSION.tar.xz $GIT_SHA256
fetch "https://github.com/madler/zlib/releases/download/v$ZLIB_VERSION/zlib-$ZLIB_VERSION.tar.gz" zlib-$ZLIB_VERSION.tar.gz $ZLIB_SHA256

sdk=$work/wasi-sdk-$WASI_SDK_VERSION.0-x86_64-linux
[ -d "$sdk" ] || tar xzf wasi-sdk-$WASI_SDK_VERSION.tar.gz
cc="$sdk/bin/clang --target=wasm32-wasip1 --sysroot=$sdk/share/wasi-sysroot"

if [ ! -f zlib/libz.a ]; then
	rm -rf zlib "zlib-$ZLIB_VERSION" && tar xzf zlib-$ZLIB_VERSION.tar.gz && mkdir zlib
	for f in adler32 compress crc32 deflate infback inffast inflate inftrees trees uncompr zutil; do
		$cc -O2 -DHAVE_UNISTD_H -c "zlib-$ZLIB_VERSION/$f.c" -o "zlib/$f.o"
	done
	cp "zlib-$ZLIB_VERSION/zlib.h" "zlib-$ZLIB_VERSION/zconf.h" zlib/
	"$sdk/bin/llvm-ar" rcs zlib/libz.a zlib/*.o
fi

compat=$here/compat
mkdir -p obj
for f in bashkit_compat bashkit_posix; do
	$cc -O2 -D_WASI_EMULATED_SIGNAL -I"$compat/include" -I"$compat" -c "$compat/$f.c" -o "obj/$f.o"
done

src=$work/src/git-$GIT_VERSION
rm -rf "$work/src" && mkdir -p "$work/src" && tar xf git-$GIT_VERSION.tar.xz -C "$work/src"
for p in "$here"/patches/*.patch; do
	patch -s -p1 -d "$src" < "$p"
done

cat > "$src/config.mak" <<EOF
CC = $cc
AR = $sdk/bin/llvm-ar
RANLIB = $sdk/bin/llvm-ranlib
uname_S = WASI
uname_M = wasm32
uname_O = WASI
prefix = /usr
NO_RUST = 1
NO_CURL = 1
NO_EXPAT = 1
NO_OPENSSL = 1
NO_GETTEXT = 1
NO_PERL = 1
NO_PYTHON = 1
NO_TCLTK = 1
NO_ICONV = 1
NO_PTHREADS = 1
NO_UNIX_SOCKETS = 1
NO_REGEX = NeedsStartEnd
NO_MMAP = 1
NO_NSEC = 1
NO_MKDTEMP = 1
NO_POSIX_GOODIES = 1
NO_INSTALL_HARDLINKS = 1
NO_UNCOMPRESS2 =
HAVE_SYSINFO =
HAVE_CLOCK_GETTIME = 1
HAVE_CLOCK_MONOTONIC = 1
CSPRNG_METHOD = getentropy
SKIP_DASHED_BUILT_INS = 1
FSMONITOR_DAEMON_BACKEND =
FSMONITOR_OS_SETTINGS =
CFLAGS = -O2 -I$compat/include -include $compat/bashkit_compat.h -Dchmod=git_wasi_chmod -Dfchmod=git_wasi_fchmod -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_GETPID -I$work/zlib -Wno-incompatible-pointer-types -Wno-implicit-function-declaration
LDFLAGS = -L$work/zlib -Wl,-z,stack-size=8388608 -Wl,--stack-first -Wl,--export=__stack_pointer -Wl,--export-table
EXTLIBS = $work/obj/bashkit_compat.o $work/obj/bashkit_posix.o -lwasi-emulated-mman -lwasi-emulated-signal -lwasi-emulated-process-clocks -lwasi-emulated-getpid
EOF

make -C "$src" -j"$jobs" git
mkdir -p "$work/out"
wasm-opt -O2 --strip-debug --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int "$src/git" -o "$work/out/git.wasm"
ls -l "$src/git" "$work/out/git.wasm"

artifacts=$here/../artifacts
mkdir -p "$artifacts"
xz -9e -T1 -c "$work/out/git.wasm" > "$artifacts/git.wasm.xz"
{
	echo "git=$GIT_VERSION"
	echo "wasi_sdk=$WASI_SDK_VERSION"
	echo "zlib=$ZLIB_VERSION"
	echo "wasm_opt=$(wasm-opt --version | awk '{print $3}')"
	(cd "$artifacts" && sha256sum git.wasm.xz)
} > "$artifacts/MANIFEST"
cat "$artifacts/MANIFEST"
