//! Runs containers without a Linux kernel for the program: each one is a small
//! virtual machine with Unikraft (../../unikernel), and the program in it.
//!
//! QEMU runs inside of the container, as the container's user, with the
//! container's limits. The container's files are moved to `/rootfs`, and only
//! that directory is shared with the machine. So the program sees what it would
//! see in a container, but not QEMU, `/proc` or `/sys` of the host.
//!
//! The host and `hostio` in the machine talk in frames; see
//! ../../unikernel/hostio/hostio.c. Without `/dev/kvm`, QEMU translates the
//! program's code, which is much slower.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use anyhow::{Context, Result, bail};
use bashkit_runtimes::{Runtime, read_only_mount, root_of, start_host};
use serde_json::{Value, json};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGUSR1, SIGUSR2, SIGWINCH};

/// QEMU with its libraries and firmware, and the kernel; `VM_RUNTIME_DIR` changes it.
const MACHINE_DIR: &str = "/usr/local/lib/vm-runtime";
/// Where the container finds that directory.
const MACHINE: &str = "/.vm/machine";
/// Where the container's own files are.
const ROOT: &str = "/rootfs";

/// How much memory a machine gets, in MiB, if the container has no limit.
/// The host gives it only as it is used.
const MEMORY: u64 = 512;
/// What QEMU itself needs of a container's limit.
const QEMU_MEMORY: u64 = 96;

/// How much input is sent ahead; the same number is in hostio.c.
const WINDOW: usize = 64 * 1024;
/// More than a frame ever has.
const MAX_FRAME: usize = 1024 * 1024;

struct Vm;

impl Runtime for Vm {
    const NAME: &'static str = "vm-runtime";
    const HOST: &'static str = "/.vm/host";

    fn container(&self, bundle: &Path, spec: &mut Value) -> Result<bool> {
        let machine = std::env::var_os("VM_RUNTIME_DIR").unwrap_or_else(|| MACHINE_DIR.into());
        let machine = PathBuf::from(machine);
        if !machine.join("kernel").is_file() {
            bail!("no virtual machine in {}", machine.display());
        }
        let files = root_of(bundle, spec)?;
        let read_only = spec["root"]["readonly"].as_bool().unwrap_or(false);
        let root = bundle.join("vm-root");
        std::fs::create_dir_all(&root)?;

        let access = if read_only { "ro" } else { "rw" };
        let mut mounts = vec![json!({
            "destination": ROOT,
            "type": "bind",
            "source": files,
            "options": ["rbind", access],
        })];
        for mut mount in std::mem::take(spec["mounts"].as_array_mut().context("no mounts")?) {
            let to = mount["destination"].as_str().context("no destination")?;
            let of_host = ["proc", "dev", "sys"];
            let first = to.split('/').find(|part| !part.is_empty()).unwrap_or("");
            if !of_host.contains(&first) {
                mount["destination"] = json!(format!("{ROOT}{to}"));
            }
            mounts.push(mount);
        }
        mounts.push(read_only_mount(&std::env::current_exe()?, Self::HOST));
        mounts.push(read_only_mount(&machine, MACHINE));
        spec["mounts"] = json!(mounts);
        spec["root"] = json!({ "path": root, "readonly": true });
        allow_kvm(spec);
        let memory = memory_of(spec);
        start_machine(&mut spec["process"], &memory)?;
        Ok(true)
    }

    /// A second machine on the same files. It does not see the first one's processes.
    fn exec(&self, _bundle: &Path, spec: &Value, process: &mut Value) -> Result<bool> {
        start_machine(process, &memory_of(spec))?;
        Ok(true)
    }

    fn host(&self, args: &[OsString]) -> Result<i32> {
        let [memory, directory, program @ ..] = args else {
            bail!("not started by Docker");
        };
        run(memory, directory, program)
    }
}

fn main() {
    bashkit_runtimes::main(Vm)
}

fn start_machine(process: &mut Value, memory: &str) -> Result<()> {
    let directory = process["cwd"].as_str().unwrap_or("/").to_owned();
    // The directory is one of the program's files, not of the host's.
    process["cwd"] = json!("/");
    start_host(process, &[Vm::HOST, memory, &directory])
}

/// The machine's memory in MiB. It has to fit into the container's limit.
fn memory_of(spec: &Value) -> String {
    let limit = spec["linux"]["resources"]["memory"]["limit"].as_u64();
    let memory = match limit {
        Some(bytes) if bytes > 0 => (bytes >> 20).saturating_sub(QEMU_MEMORY).max(64),
        _ => MEMORY,
    };
    memory.to_string()
}

/// Gives the container the host's `/dev/kvm`, if there is one.
fn allow_kvm(spec: &mut Value) {
    use std::os::unix::fs::MetadataExt;
    let Ok(device) = std::fs::metadata("/dev/kvm") else {
        return;
    };
    let (major, minor) = (libc::major(device.rdev()), libc::minor(device.rdev()));
    let linux = &mut spec["linux"];
    push(
        &mut linux["devices"],
        json!({"path": "/dev/kvm", "type": "c", "major": major, "minor": minor, "fileMode": 0o666}),
    );
    push(
        &mut linux["resources"]["devices"],
        json!({"allow": true, "type": "c", "major": major, "minor": minor, "access": "rw"}),
    );
}

fn push(list: &mut Value, item: Value) {
    match list.as_array_mut() {
        Some(items) => items.push(item),
        None => *list = json!([item]),
    }
}

/// Inside of the container: the machine, and the program's side of the world.
fn run(memory: &OsString, directory: &OsString, program: &[OsString]) -> Result<i32> {
    // Before any thread, so that none of them gets the signals.
    let mut signals = signal_hook::iterator::Signals::new([
        SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGUSR1, SIGUSR2, SIGWINCH,
    ])?;
    let (ours, theirs) = UnixStream::pair()?;
    let mut machine = start_qemu(memory, theirs)?;
    let messages = collect(machine.stderr.take().context("no messages")?);
    let to_guest = Arc::new(Mutex::new(ours.try_clone()?));

    send(&to_guest, b'H', &start_frame(directory, program));

    let credit = Arc::new((Mutex::new(WINDOW), Condvar::new()));
    thread::spawn({
        let (to_guest, credit) = (to_guest.clone(), credit.clone());
        move || send_input(&to_guest, &credit)
    });
    thread::spawn({
        let to_guest = to_guest.clone();
        move || {
            for signal in signals.forever() {
                // The machine may be busy, and `docker stop` should not wait for it.
                if [SIGHUP, SIGQUIT, SIGTERM].contains(&signal) {
                    std::process::exit(128 + signal);
                }
                send(&to_guest, b'S', &signal.to_le_bytes());
            }
        }
    });

    let code = serve(ours, &to_guest, &credit);
    let _ = machine.kill();
    machine.wait()?;
    let failure = match code? {
        Some(code @ 0..) => return Ok(code),
        // An error number of the kernel: it could not start the program.
        Some(error) => format!("cannot start {program:?}, error {}", -error),
        // No exit code at all, so the kernel or QEMU failed.
        None => "the machine failed".into(),
    };
    let messages = messages.join().unwrap_or_default();
    bail!("{failure}\n{}", String::from_utf8_lossy(&messages))
}

fn start_qemu(memory: &OsString, port: UnixStream) -> Result<Child> {
    let at = |name: &str| format!("{MACHINE}/{name}");
    // The loader comes along, since the container has no C library.
    let mut qemu = Command::new(at("lib/ld-musl-x86_64.so.1"));
    let kvm = std::fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/kvm");
    let accelerator = if kvm.is_ok() { "kvm" } else { "tcg" };
    qemu.env_clear()
        .args(["--library-path", &at("lib"), &at("qemu")])
        .args(["-L", &at("firmware")])
        .args([
            "-nodefaults",
            "-no-user-config",
            "-display",
            "none",
            "-no-reboot",
        ])
        .args(["-accel", accelerator, "-cpu", "max", "-machine", "pc"])
        .arg("-m")
        .arg(memory)
        .args(["-kernel", &at("kernel")])
        .args(["-append", "vfs.fstab=[ \"root:/:9pfs:::\" ] --"])
        // The kernel's messages, for when it fails.
        .args(["-serial", "file:/dev/stderr"])
        .args([
            "-chardev",
            &format!("socket,id=port,fd={}", port.as_raw_fd()),
        ])
        .args(["-device", "virtio-serial-pci,max_ports=1"])
        .args(["-device", "virtconsole,chardev=port"])
        .args([
            "-fsdev",
            &format!("local,id=root,path={ROOT},security_model=none,multidevs=remap"),
        ])
        .args(["-device", "virtio-9p-pci,fsdev=root,mount_tag=root"])
        // Ctrl-C is for the program, which gets it from us, and not for QEMU.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // TEMPORARY: a way in while looking for a hang.
    if Path::new(ROOT).join("d/debug").exists() {
        qemu.args(["-gdb", &format!("unix:{ROOT}/d/gdb,server=on,wait=off")]);
        qemu.args(["-monitor", &format!("unix:{ROOT}/d/mon,server=on,wait=off")]);
    }
    let fd = port.as_raw_fd();
    // SAFETY: only calls that are allowed between fork and exec.
    unsafe {
        qemu.pre_exec(move || {
            // The machine keeps this one, and never outlives us.
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    qemu.spawn().context("cannot start QEMU")
}

/// The last of what QEMU and the kernel say.
fn collect(mut from: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut last = Vec::new();
        let mut part = [0; 4096];
        while let Ok(n @ 1..) = from.read(&mut part) {
            last.extend_from_slice(&part[..n]);
            if last.len() > 64 * 1024 {
                last.drain(..32 * 1024);
            }
        }
        last
    })
}

fn start_frame(directory: &OsString, program: &[OsString]) -> Vec<u8> {
    // SAFETY: these cannot fail.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let mut frame = Vec::new();
    for number in [uid, gid, program.len() as u32] {
        frame.extend_from_slice(&number.to_le_bytes());
    }
    let mut add = |parts: &[&[u8]]| {
        frame.extend(parts.concat());
        frame.push(0);
    };
    for arg in program {
        add(&[arg.as_bytes()]);
    }
    for (name, value) in std::env::vars_os().filter(|(name, _)| name != "PWD") {
        add(&[name.as_bytes(), b"=", value.as_bytes()]);
    }
    // The kernel changes to it before it starts the program.
    add(&[b"PWD=", directory.as_bytes()]);
    frame
}

/// Without the guest there is nobody to tell, and `serve` ends.
fn send(to_guest: &Mutex<UnixStream>, kind: u8, data: &[u8]) {
    let mut frame = Vec::with_capacity(data.len() + 5);
    frame.push(kind);
    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
    frame.extend_from_slice(data);
    let _ = to_guest.lock().unwrap().write_all(&frame);
}

fn send_input(to_guest: &Mutex<UnixStream>, credit: &(Mutex<usize>, Condvar)) {
    let mut buffer = vec![0; WINDOW / 2];
    loop {
        let mut left = credit.0.lock().unwrap();
        while *left == 0 {
            left = credit.1.wait(left).unwrap();
        }
        let most = (*left).min(buffer.len());
        drop(left);
        let n = std::io::stdin().read(&mut buffer[..most]).unwrap_or(0);
        *credit.0.lock().unwrap() -= n;
        send(to_guest, b'I', &buffer[..n]);
        if n == 0 {
            return;
        }
    }
}

/// Does what the guest asks, until it has an exit code or is gone.
fn serve(
    mut from_guest: UnixStream,
    to_guest: &Mutex<UnixStream>,
    credit: &(Mutex<usize>, Condvar),
) -> Result<Option<i32>> {
    // Not `std::io::stdout`, which would hold back unfinished lines.
    // SAFETY: the descriptors are new.
    let stream = |fd| unsafe { std::fs::File::from(OwnedFd::from_raw_fd(libc::dup(fd))) };
    let (mut output, mut errors) = (stream(1), stream(2));
    let mut data = Vec::new();
    loop {
        let mut header = [0; 5];
        if from_guest.read_exact(&mut header).is_err() {
            return Ok(None);
        }
        let len = u32::from_le_bytes(header[1..].try_into()?) as usize;
        if len > MAX_FRAME {
            bail!("the machine sent a frame of {len} bytes");
        }
        data.resize(len, 0);
        if from_guest.read_exact(&mut data).is_err() {
            return Ok(None);
        }
        match header[0] {
            // Nobody may be left to read it. The program goes on, as with `docker logs`.
            b'O' => drop(output.write_all(&data)),
            b'E' => drop(errors.write_all(&data)),
            b'C' => {
                let read = u32::from_le_bytes(data[..].try_into()?) as usize;
                let mut left = credit.0.lock().unwrap();
                // Never more than the window, whatever the guest says.
                *left = (*left + read).min(WINDOW);
                credit.1.notify_one();
            }
            b'T' => send(to_guest, b'R', &terminal(&data)?),
            b'X' => return Ok(Some(i32::from_le_bytes(data[..].try_into()?))),
            kind => bail!("the machine sent an unknown frame {kind}"),
        }
    }
}

/// An ioctl on one of our streams: only those that `hostio` passes on.
fn terminal(ask: &[u8]) -> Result<Vec<u8>> {
    let (head, input) = ask.split_at_checked(5).context("a short terminal frame")?;
    let request = u32::from_le_bytes(head[1..].try_into()?);
    let known = [
        libc::TCGETS,
        libc::TCSETS,
        libc::TCSETSW,
        libc::TCSETSF,
        libc::TIOCGWINSZ,
    ];
    if head[0] > 2 || !known.iter().any(|k| *k as u32 == request) {
        bail!(
            "the machine asked for ioctl {request:#x} on stream {}",
            head[0]
        );
    }
    // More than any of them reads or writes.
    let mut data = [0; 60];
    let n = input.len().min(data.len());
    data[..n].copy_from_slice(&input[..n]);
    // SAFETY: the buffer is large enough for each of the known requests.
    let mut result = unsafe { libc::ioctl(head[0].into(), request as _, data.as_mut_ptr()) };
    if result < 0 {
        result = -std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
    }
    Ok([&result.to_le_bytes()[..], &data].concat())
}
