"""Runs one bot command inside a fresh, throwaway sandbox.

Reads one JSON request line on stdin and then keeps stdin open: when it closes, everything the
command started is killed. Writes JSON lines on stdout: {"output": base64}, then one of
{"exit": code, "why": null | "timeout" | "stopped"} or {"error": text}.

Security invariants: as root this file only prepares mounts, limits and firewall rules; the command
itself always runs as an unprivileged user with no capabilities, no_new_privs and a system call
filter, in its own mount, process, IPC and (unless internet was approved) network namespace.
"""
import base64
import ctypes
import json
import os
import platform
import resource
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

MIB = 1024 * 1024
MOUNTED_WORK = "/run/silas-work"
CGROUPS = "/sys/fs/cgroup"
ETC = [
    "alternatives", "ca-certificates", "ca-certificates.conf", "debian_version", "fonts", "ImageMagick-6", "ImageMagick-7",
    "ld.so.cache", "ld.so.conf", "ld.so.conf.d", "localtime", "lsb-release", "magic", "mime.types", "nodejs", "npm",
    "nsswitch.conf", "os-release", "protocols", "python3", "services", "ssl/certs", "ssl/openssl.cnf", "timezone",
]
# The person's computer, their home network, and every other address that is not on the public internet.
PRIVATE_IPV4 = [
    "0.0.0.0/8", "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8", "169.254.0.0/16", "172.16.0.0/12",
    "192.0.0.0/24", "192.168.0.0/16", "198.18.0.0/15", "224.0.0.0/3",
]

EPERM, ENOSYS, EAFNOSUPPORT = 1, 38, 97
AF_UNIX, AF_INET, AF_INET6, AF_NETLINK = 1, 2, 10, 16
SOCK_STREAM, SOCK_SEQPACKET = 1, 5
CLONE_NEWUSER = 0x10000000
SYSCALLS = {
    "x86_64": (0xC000003E, {
        "socket": 41, "socketpair": 53, "clone": 56, "ptrace": 101, "pivot_root": 155, "mount": 165, "umount2": 166,
        "add_key": 248, "request_key": 249, "keyctl": 250, "unshare": 272, "perf_event_open": 298, "setns": 308,
        "bpf": 321, "userfaultfd": 323,
    }),
    "aarch64": (0xC00000B7, {
        "socket": 198, "socketpair": 199, "clone": 220, "ptrace": 117, "pivot_root": 41, "mount": 40, "umount2": 39,
        "add_key": 217, "request_key": 218, "keyctl": 219, "unshare": 97, "perf_event_open": 241, "setns": 268,
        "bpf": 280, "userfaultfd": 282,
    }),
}
# These have the same number on every architecture. io_uring can open sockets the filter would not see.
SAME_EVERYWHERE = {
    "io_uring_setup": 425, "io_uring_enter": 426, "io_uring_register": 427, "open_tree": 428, "move_mount": 429,
    "fsopen": 430, "fsconfig": 431, "fsmount": 432, "fspick": 433, "clone3": 435, "mount_setattr": 442,
}
PRETEND_MISSING = {"io_uring_setup", "io_uring_enter", "io_uring_register", "clone3"}

send_lock = threading.Lock()


class Refused(Exception):
    pass


def send(message):
    with send_lock:
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()


def syscall_filter(internet):
    """A seccomp program. AF_VSOCK matters most: Hyper-V sockets reach Windows from any network namespace."""
    machine = platform.machine()
    if machine not in SYSCALLS:
        raise Refused(f"This processor ({machine}) is not supported.")
    arch, numbers = SYSCALLS[machine]
    numbers = {**numbers, **SAME_EVERYWHERE}
    program = []

    def op(code, k, jt=0, jf=0):
        program.append(struct.pack("=HBBI", code, jt, jf, k))

    def load(offset):
        op(0x20, offset)

    def give(verdict):
        op(0x06, verdict)

    allow, kill = 0x7FFF0000, 0x80000000

    def fail(errno):
        return 0x00050000 | errno

    load(4)
    op(0x15, arch, 1, 0)
    give(kill)
    load(0)
    if machine == "x86_64":
        op(0x35, 0x40000000, 0, 1)
        give(fail(ENOSYS))
    for name, number in numbers.items():
        if name not in ("socket", "socketpair", "clone"):
            op(0x15, number, 0, 1)
            give(fail(ENOSYS if name in PRETEND_MISSING else EPERM))
    op(0x15, numbers["clone"], 0, 4)
    load(16)
    op(0x45, CLONE_NEWUSER, 0, 1)
    give(fail(EPERM))
    give(allow)
    # With internet the network namespace, and so every abstract unix socket in it, is shared. Only pairs that
    # stay connected are allowed: datagram ones, which SOCK_RAW also makes, can send to any abstract address.
    families = [AF_INET, AF_INET6, AF_NETLINK] + ([] if internet else [AF_UNIX])
    op(0x15, numbers["socket"], 0, len(families) + 3)
    load(16)
    for position, family in enumerate(families):
        op(0x15, family, len(families) - position, 0)
    give(fail(EAFNOSUPPORT))
    give(allow)
    if internet:
        op(0x15, numbers["socketpair"], 0, 5)
        load(24)
        op(0x54, 0xF)
        op(0x15, SOCK_STREAM, 2, 0)
        op(0x15, SOCK_SEQPACKET, 1, 0)
        give(fail(EPERM))
    give(allow)
    return b"".join(program)


def open_bytes(data):
    file = tempfile.TemporaryFile()
    file.write(data)
    file.seek(0)
    return file


def nameservers():
    found = []
    with open("/etc/resolv.conf") as file:
        for line in file:
            parts = line.split()
            if len(parts) > 1 and parts[0] == "nameserver":
                try:
                    socket.inet_pton(socket.AF_INET, parts[1])
                    found.append(parts[1])
                except OSError:
                    pass
    return found


def firewall_rules(uid, dns, verb):
    """Every WSL distribution shares these rules. `skuid` matches nothing for a packet whose socket its program has
    already closed, so the rules name the sandbox user and never "everyone else", or they would cut others off."""
    lookups = f"ip daddr {{ {', '.join(sorted(set(dns)))} }} meta l4proto {{ tcp, udp }} th dport 53 accept" if dns else ""
    return f"""
table inet silas_sandbox
delete table inet silas_sandbox
table inet silas_sandbox {{
  chain sandbox {{
    {lookups}
    meta nfproto ipv6 {verb}
    ip daddr {{ {', '.join(PRIVATE_IPV4)} }} {verb}
  }}
  chain out {{
    type filter hook output priority -10; policy accept;
    meta skuid {uid} jump sandbox
  }}
}}
"""


def protect_home_network(uid):
    """Blocks the sandbox user from this computer and private networks. Internet is refused without it."""
    problem = "nft is missing"
    for verb in ("reject", "drop"):
        try:
            done = subprocess.run(["nft", "-f", "-"], input=firewall_rules(uid, nameservers(), verb), capture_output=True, text=True)
        except FileNotFoundError:
            break
        if done.returncode == 0:
            return
        problem = done.stderr.strip()[:300]
    raise Refused(f"Internet isn't available in the sandbox because the home network can't be shielded from it ({problem}).")


def mount_windows_folder(path, uid):
    """Shares one Windows folder with this launcher's own mount namespace, and nothing else sees it."""
    os.unshare(os.CLONE_NEWNS)
    subprocess.run(["mount", "--make-rprivate", "/"], check=True, capture_output=True)
    os.makedirs(MOUNTED_WORK, mode=0o700, exist_ok=True)
    options = f"uid={uid},gid={uid},umask=077,nosuid,nodev,noatime"
    problems = []
    # Which of WSL's two file servers runs depends on whether Silas started as administrator.
    for elevated in (None, "0", "1"):
        env = {**os.environ, **({"WSL_DRVFS_ELEVATED": elevated} if elevated else {})}
        try:
            done = subprocess.run(
                ["mount", "-t", "drvfs", path, MOUNTED_WORK, "-o", options], capture_output=True, text=True, errors="replace", env=env, timeout=15
            )
        except subprocess.TimeoutExpired:
            problems.append("Windows did not answer")
            continue
        if done.returncode == 0 and os.path.ismount(MOUNTED_WORK):
            return MOUNTED_WORK
        problems.append((done.stderr or done.stdout).strip()[:200] or f"mount ended with {done.returncode}")
    raise Refused(f"The bot's work folder could not be opened in the sandbox: {'; '.join(dict.fromkeys(problems))}")


def make_cgroup(limits):
    """One group for the command with a memory and process cap; None where cgroup v2 is not available."""
    parent = f"{CGROUPS}/silas-sandbox"
    group = f"{parent}/{os.getpid()}"
    try:
        for folder in (CGROUPS, parent):
            os.makedirs(folder, exist_ok=True)
            with open(f"{folder}/cgroup.subtree_control", "w") as file:
                file.write("+memory +pids")
        os.makedirs(group, exist_ok=True)
        for name, value in (("memory.max", limits["memory_mb"] * MIB), ("pids.max", limits["processes"])):
            with open(f"{group}/{name}", "w") as file:
                file.write(str(value))
        return group
    except OSError:
        return None


def adopt_orphans():
    """Processes whose parent dies become this launcher's children, so none can slip away from `kill_tree`."""
    PR_SET_CHILD_SUBREAPER = 36
    if ctypes.CDLL(None).prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        raise Refused("The sandbox can't keep track of what a command starts.")


def children():
    me = str(os.getpid())
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open(f"/proc/{pid}/stat") as file:
                state, parent = file.read().rpartition(")")[2].split()[:2]
        except OSError:
            continue
        if parent == me and state != "Z":
            yield int(pid)


def kill_tree():
    """Killing the first process of a sandbox makes the kernel kill all the others in it. bwrap's own
    --die-with-parent misses a kill that comes while it is still starting, hence the repeated look."""
    quiet = 0
    while quiet < 3:
        found = list(children())
        for pid in found:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        quiet = 0 if found else quiet + 1
        time.sleep(0.01)


def limit(name, value):
    _, hard = resource.getrlimit(name)
    if hard != resource.RLIM_INFINITY:
        value = min(value, hard)
    resource.setrlimit(name, (value, value))


def bubblewrap(request, root, uid, work, home, filter_fd, passwd_fd, group_fd):
    internet = request["internet"]
    args = [
        "bwrap", "--die-with-parent", "--new-session", "--unshare-pid", "--unshare-ipc", "--unshare-uts", "--unshare-cgroup-try",
        "--hostname", "sandbox", "--clearenv", "--seccomp", str(filter_fd),
    ]
    if not internet:
        args += ["--unshare-net"]
    if root:
        args += ["--cap-drop", "ALL", "--cap-add", "CAP_SETUID", "--cap-add", "CAP_SETGID", "--cap-add", "CAP_SETPCAP"]
    else:
        args += ["--unshare-user", "--uid", str(uid), "--gid", str(uid), "--cap-drop", "ALL"]
    env = {
        "PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/home/bot/.local/bin",
        "HOME": "/home/bot", "USER": "bot", "LOGNAME": "bot", "SHELL": "/bin/bash", "LANG": "C.UTF-8", "TERM": "dumb", "TMPDIR": "/tmp",
        "NO_COLOR": "1", "PYTHONUNBUFFERED": "1", "PIP_USER": "1", "PIP_BREAK_SYSTEM_PACKAGES": "1",
        "PIP_DISABLE_PIP_VERSION_CHECK": "1", "NPM_CONFIG_PREFIX": "/home/bot/.local", "NPM_CONFIG_UPDATE_NOTIFIER": "false",
    }
    for name, value in env.items():
        args += ["--setenv", name, value]
    args += ["--ro-bind", "/usr", "/usr"]
    for name in ("bin", "sbin", "lib", "lib64"):
        path = f"/{name}"
        if os.path.islink(path):
            args += ["--symlink", os.readlink(path), path]
        elif os.path.isdir(path):
            args += ["--ro-bind", path, path]
    # A parent folder bwrap makes by itself is closed to everyone but root.
    for folder in ("/etc", "/etc/ssl", "/home", "/var"):
        args += ["--perms", "0755", "--dir", folder]
    for name in ETC:
        args += ["--ro-bind-try", os.path.realpath(f"/etc/{name}"), f"/etc/{name}"]
    args += ["--perms", "0644", "--ro-bind-data", str(passwd_fd), "/etc/passwd"]
    args += ["--perms", "0644", "--ro-bind-data", str(group_fd), "/etc/group"]
    if internet:
        args += ["--ro-bind-try", os.path.realpath("/etc/resolv.conf"), "/etc/resolv.conf"]
    size = str(request["limits"]["tmp_mb"] * MIB)
    args += ["--proc", "/proc", "--dev", "/dev"]
    for folder in ("/dev/shm", "/tmp"):
        args += ["--perms", "1777", "--size", size, "--tmpfs", folder]
    args += ["--symlink", "/tmp", "/var/tmp"]
    args += ["--bind", home, "/home/bot", "--bind", work, "/work", "--chdir", "/", "--remount-ro", "/", "--"]
    if root:
        args += [
            "setpriv", "--reuid", str(uid), "--regid", str(uid), "--clear-groups", "--inh-caps=-all", "--ambient-caps=-all",
            "--bounding-set=-all", "--no-new-privs", "--",
        ]
    # The bot's folder is closed to everyone else, even to root without capabilities, so only the bot's account can enter it.
    return args + ["env", "--chdir=/work", "bash", "-c", request["command"]]


def run(request):
    root = os.geteuid() == 0
    limits = request["limits"]
    uid = request["uid"] if root else os.getuid()
    if uid == 0:
        raise Refused("A bot's command can't run as root.")
    if not shutil.which("bwrap"):
        raise Refused("Bubblewrap is missing from the sandbox. Set the sandbox up again.")
    if request["internet"]:
        if not root:
            raise Refused("Internet isn't available in this sandbox.")
        protect_home_network(uid)

    home = request["home"]
    os.makedirs(home, mode=0o700, exist_ok=True)
    work = request["work"]
    if request["windows_work"]:
        work = mount_windows_folder(work, uid)
    elif root:
        os.chown(work, uid, uid)
    if root:
        os.chown(home, uid, uid)
    group = make_cgroup(limits) if root else None

    files = [
        open_bytes(syscall_filter(request["internet"])),
        open_bytes(f"root:x:0:0:root:/nonexistent:/usr/sbin/nologin\nbot:x:{uid}:{uid}:bot:/home/bot:/bin/bash\n".encode()),
        open_bytes(f"root:x:0:\nbot:x:{uid}:\n".encode()),
    ]
    fds = [file.fileno() for file in files]

    def confine():
        if group:
            with open(f"{group}/cgroup.procs", "w") as file:
                file.write(str(os.getpid()))
        limit(resource.RLIMIT_CORE, 0)
        limit(resource.RLIMIT_NOFILE, 4096)
        limit(resource.RLIMIT_NPROC, limits["processes"])
        limit(resource.RLIMIT_FSIZE, limits["file_mb"] * MIB)
        limit(resource.RLIMIT_DATA, limits["memory_mb"] * MIB)

    adopt_orphans()
    command = bubblewrap(request, root, uid, work, home, *fds)
    child = subprocess.Popen(
        command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, pass_fds=fds, preexec_fn=confine, bufsize=0
    )
    why = []

    def end(reason):
        if child.poll() is None:
            why.append(reason)
            kill_tree()

    def watch_stdin():
        while sys.stdin.buffer.read(4096):
            pass
        end("stopped")

    threading.Thread(target=watch_stdin, daemon=True).start()
    timer = threading.Timer(request["timeout_seconds"], end, ["timeout"])
    timer.daemon = True
    timer.start()

    left = limits["output_mb"] * MIB
    try:
        while True:
            chunk = os.read(child.stdout.fileno(), 65536)
            if not chunk:
                break
            if left > 0:
                send({"output": base64.b64encode(chunk[:left]).decode()})
                left -= len(chunk)
    except BrokenPipeError:
        end("stopped")
    code = child.wait()
    timer.cancel()
    kill_tree()
    if group:
        try:
            os.rmdir(group)
        except OSError:
            pass
    send({"exit": 128 - code if code < 0 else code, "why": why[0] if why else None})


def main():
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        run(json.loads(sys.stdin.buffer.readline()))
    except Refused as refusal:
        send({"error": str(refusal)})
    except BrokenPipeError:
        pass
    except Exception as problem:
        send({"error": f"The sandbox could not start the command: {type(problem).__name__}: {problem}"})
    sys.stdout.flush()
    # The stdin watcher may still be blocked in a read, which would hold up a normal exit.
    os._exit(0)


main()
