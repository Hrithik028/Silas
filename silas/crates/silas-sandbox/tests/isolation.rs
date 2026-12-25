//! Runs real commands through the same launcher the Windows sandbox uses.
//! With `SILAS_SANDBOX_TESTS=required` a computer that can't run them fails instead of skipping.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use silas_sandbox::{JobState, Local, Report, Request, Sandbox, State, MAX_TIMEOUT};

struct World {
    dir: tempfile::TempDir,
    sandbox: Arc<Sandbox>,
}

impl World {
    async fn new() -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("sandbox");
        let sandbox = Arc::new(Sandbox::new(folder.clone(), Some(Box::new(Local::new(&folder)))));
        assert_eq!(sandbox.status().await.state, State::NotSetUp);
        if let Err(error) = sandbox.set_up(&|| {}).await {
            assert!(std::env::var("SILAS_SANDBOX_TESTS").as_deref() != Ok("required"), "The sandbox tests can't run here: {error:#}");
            // Written straight to the terminal: the test runner hides what passing tests print.
            let _ = writeln!(std::io::stderr(), "SKIPPED: the sandbox tests can't run here: {error:#}");
            return None;
        }
        assert_eq!(sandbox.status().await.state, State::Ready);
        Some(Self { dir, sandbox })
    }

    /// Closed to everyone but the bot, like a Windows folder in the real sandbox.
    fn work(&self, bot: &str) -> PathBuf {
        let work = self.dir.path().join("files").join(bot);
        std::fs::create_dir_all(&work).unwrap();
        std::fs::set_permissions(&work, std::fs::Permissions::from_mode(0o700)).unwrap();
        work
    }

    fn request(&self, bot: &str, command: &str) -> Request {
        Request { bot_id: bot.into(), work: self.work(bot), command: command.into(), internet: false, timeout: Duration::from_secs(20) }
    }

    async fn run(&self, bot: &str, command: &str) -> Report {
        self.sandbox.run(&self.request(bot, command)).await.unwrap()
    }
}

macro_rules! world {
    () => {
        match World::new().await {
            Some(world) => world,
            None => return,
        }
    };
}

/// Processes on this computer whose command line holds `mark`.
fn processes(mark: &str) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .filter(|line| String::from_utf8_lossy(line).contains(mark) && !line.starts_with(b"bwrap"))
        .count()
}

async fn gone(mark: &str) {
    let start = Instant::now();
    while processes(mark) > 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "{mark} is still running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn appears(mark: &str) {
    let start = Instant::now();
    while processes(mark) == 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "{mark} never started");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn output_exit_codes_and_files_come_back() {
    let world = world!();
    let report = world.run("a", "echo out; echo \"err 'é' \\$HOME\" >&2; echo saved > note.txt; exit 3").await;
    assert_eq!(report.state, JobState::Exited(3));
    assert_eq!(report.output, "out\nerr 'é' $HOME\n");
    assert_eq!(std::fs::read_to_string(world.work("a").join("note.txt")).unwrap(), "saved\n");
    let killed = world.run("a", "kill -9 $$").await;
    assert_eq!(killed.state, JobState::Exited(137));
}

#[tokio::test(flavor = "multi_thread")]
async fn command_text_is_never_reinterpreted() {
    let world = world!();
    let report = world.run("a", "cat <<'END'\n\"}{'\\n $(id) `id` %PATH% ^& | ; é\n{\"exit\": 0}\nEND").await;
    assert_eq!(report.output, "\"}{'\\n $(id) `id` %PATH% ^& | ; é\n{\"exit\": 0}\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_bots_own_folder_is_visible() {
    let world = world!();
    std::fs::write(world.dir.path().join("secret.txt"), "outside").unwrap();
    std::fs::write(world.work("other").join("theirs.txt"), "other bot").unwrap();
    let secret = world.dir.path().join("secret.txt");
    let theirs = world.work("other").join("theirs.txt");
    std::os::unix::fs::symlink(&secret, world.work("a").join("link")).unwrap();
    let (secret, theirs) = (secret.display(), theirs.display());
    for command in [
        format!("cat {secret}"),
        format!("cat {theirs}"),
        "cat link".into(),
        format!("ln -s {secret} mine && cat mine"),
        "cat ../other/theirs.txt".into(),
        format!("cat /proc/1/root{secret}"),
        "ls /root".into(),
        "ls /mnt".into(),
        "cat /etc/shadow".into(),
        "ls /run".into(),
        "ls /sys".into(),
    ] {
        let report = world.run("a", &command).await;
        assert!(matches!(report.state, JobState::Exited(code) if code != 0), "{command}: {report:?}");
        assert!(!report.output.contains("outside") && !report.output.contains("other bot"), "{command}");
    }
    let listing = world.run("a", "ls /home /home/bot; ls /").await;
    assert_eq!(listing.output.lines().next(), Some("/home:"));
    assert!(!listing.output.contains("other"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folders_a_command_needs_are_open_to_it() {
    let world = world!();
    let closed = world.run("a", "find / -path /proc -prune -o -path /usr -prune -o -type d ! -executable -print 2>/dev/null").await;
    assert_eq!(closed.output, "");
    let certificates = world.run("a", "python3 -c 'import os, ssl; print(len(os.listdir(ssl.get_default_verify_paths().openssl_capath)) > 0)'").await;
    assert_eq!(certificates.output, "True\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_bot_keeps_its_own_home_until_a_reset() {
    let world = world!();
    world.run("a", "echo tool > ~/kept").await;
    assert_eq!(world.run("a", "cat ~/kept").await.output, "tool\n");
    assert_ne!(world.run("b", "cat ~/kept").await.state, JobState::Exited(0));
    world.run("a", "echo mine > work.txt").await;
    world.sandbox.set_up(&|| {}).await.unwrap();
    assert_ne!(world.run("a", "cat ~/kept").await.state, JobState::Exited(0));
    assert_eq!(world.run("a", "cat work.txt").await.output, "mine\n");
    world.sandbox.remove().await.unwrap();
    assert_eq!(world.sandbox.status().await.state, State::NotSetUp);
    assert!(world.sandbox.run(&world.request("a", "true")).await.is_err());
    assert!(world.work("a").join("work.txt").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_is_not_root_and_cannot_become_root() {
    let world = world!();
    let status = world.run("a", "id -u; grep -E '^(Cap|NoNewPrivs|Seccomp:)' /proc/self/status").await.output;
    let mut lines = status.lines();
    assert_ne!(lines.next(), Some("0"));
    for line in lines {
        let value = line.split_whitespace().nth(1).unwrap();
        match line.split(':').next().unwrap() {
            "NoNewPrivs" => assert_eq!(value, "1"),
            "Seccomp" => assert_eq!(value, "2"),
            _ => assert_eq!(value, "0000000000000000", "{line}"),
        }
    }
    for command in [
        "su -c id",
        "sudo -n id",
        "unshare -Ur id",
        "unshare -m true",
        "mount -t tmpfs x /tmp",
        "touch /usr/bin/x",
        "touch /etc/x",
        "touch /x",
        "python3 -c 'import os; os.setuid(0)'",
        "cp /bin/sh /work/s && chmod 4755 /work/s && chown 0 /work/s",
        "echo 1 > /proc/sys/kernel/sysrq",
    ] {
        let report = world.run("a", command).await;
        assert!(matches!(report.state, JobState::Exited(code) if code != 0), "{command}: {report:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sockets_that_reach_the_host_without_a_network_are_closed() {
    let world = world!();
    const VSOCK: &str = "python3 -c 'import socket; socket.socket(40, 1)'";
    let report = world.run("a", VSOCK).await;
    assert_eq!(report.state, JobState::Exited(1));
    assert!(report.output.contains("Errno 97"), "{}", report.output);
    let uring = world.run("a", "python3 -c 'import ctypes; l = ctypes.CDLL(None, use_errno=True); print(l.syscall(425, 1, 0), ctypes.get_errno())'").await;
    assert_eq!(uring.output, "-1 38\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn there_is_no_network_unless_it_was_approved() {
    let world = world!();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connect = format!("python3 -c 'import socket; socket.create_connection((\"127.0.0.1\", {port}), 3)'");
    assert_eq!(world.run("a", &connect).await.state, JobState::Exited(1));
    assert_eq!(world.run("a", "wc -l < /proc/net/route").await.output, "1\n");
    assert_eq!(world.run("a", "python3 -c 'import socket; s = socket.create_server((\"127.0.0.1\", 0)); socket.create_connection(s.getsockname(), 2); print(\"own\")'").await.output, "own\n");

    let online = Request { internet: true, ..world.request("a", &connect) };
    let report = world.sandbox.run(&online).await.unwrap();
    match &report.state {
        // Internet needs root for the firewall rule; without it the launcher must refuse.
        JobState::Failed(why) => assert!(why.starts_with("Internet isn't available"), "{why}"),
        state => {
            assert_eq!(*state, JobState::Exited(1), "{}", report.output);
            let socket = Request { internet: true, ..world.request("a", "python3 -c 'import socket; socket.socket(socket.AF_UNIX)'") };
            assert!(world.sandbox.run(&socket).await.unwrap().output.contains("Errno 97"));
            for kind in ["DGRAM", "RAW"] {
                let pair = Request { internet: true, ..world.request("a", &format!("python3 -c 'import socket; socket.socketpair(socket.AF_UNIX, socket.SOCK_{kind})'")) };
                assert!(world.sandbox.run(&pair).await.unwrap().output.contains("Errno 1]"), "{kind}");
            }
            let children = Request { internet: true, ..world.request("a", "python3 -c 'import subprocess; print(subprocess.check_output([\"echo\", \"ok\"]))'") };
            assert_eq!(world.sandbox.run(&children).await.unwrap().output, "b'ok\\n'\n");
        }
    }
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "nothing reached this computer");
    tokio::task::spawn_blocking(others_keep_their_connections).await.unwrap();
}

/// The firewall is shared with every other program: one that sends and closes at once must still deliver everything.
fn others_keep_their_connections() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut reader = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let mut writer = listener.accept().unwrap().0;
    writer.set_nonblocking(true).unwrap();
    let mut sent = 0;
    while let Ok(count) = writer.write(&[b'x'; 65536]) {
        sent += count;
    }
    drop(writer);
    std::thread::sleep(Duration::from_millis(300));
    reader.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut received = Vec::new();
    reader.read_to_end(&mut received).expect("the connection of another program was cut off");
    assert_eq!(received.len(), sent);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_the_apps_environment_is_passed_on() {
    let world = world!();
    let output = world.run("a", "env").await.output;
    let mut names: Vec<&str> = output.lines().filter_map(|line| line.split('=').next()).collect();
    names.sort_unstable();
    for name in &names {
        let own = ["PWD", "SHLVL", "_", "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "TERM", "TMPDIR", "NO_COLOR", "PYTHONUNBUFFERED"];
        assert!(own.contains(name) || name.starts_with("PIP_") || name.starts_with("NPM_CONFIG_"), "{name}");
    }
    assert!(output.contains("HOME=/home/bot"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_takes_too_long_dies_with_everything_it_started() {
    let world = world!();
    let command = "echo begun; setsid sleep 4100 & (sleep 4100 &) ; sleep 4100";
    let started = Instant::now();
    let report = world.sandbox.run(&Request { timeout: Duration::from_secs(2), ..world.request("a", command) }).await.unwrap();
    assert_eq!(report, Report { output: "begun\n".into(), state: JobState::TimedOut });
    assert!(started.elapsed() < Duration::from_secs(8));
    gone("sleep\u{0}4100").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_reply_ends_the_command() {
    let world = world!();
    let (sandbox, request) = (world.sandbox.clone(), world.request("a", "setsid sleep 4200 & sleep 4200"));
    let reply = tokio::spawn(async move { sandbox.run(&request).await });
    appears("sleep\u{0}4200").await;
    reply.abort();
    gone("sleep\u{0}4200").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn background_commands_are_followed_and_stopped_by_their_own_bot() {
    let world = world!();
    let id = world.sandbox.start(&Request { timeout: MAX_TIMEOUT, ..world.request("a", "echo ready; sleep 4300") }).unwrap();
    appears("sleep\u{0}4300").await;
    assert_eq!(world.sandbox.output("a", &id).unwrap(), Report { output: "ready\n".into(), state: JobState::Running });
    assert!(world.sandbox.output("b", &id).is_err() && world.sandbox.stop("b", &id).await.is_err());
    assert_eq!(world.sandbox.stop("a", &id).await.unwrap(), Report { output: "ready\n".into(), state: JobState::Stopped });
    gone("sleep\u{0}4300").await;

    for delay in 0..40 {
        let id = world.sandbox.start(&world.request("a", "sleep 4350")).unwrap();
        tokio::time::sleep(Duration::from_millis(delay * 5)).await;
        world.sandbox.stop("a", &id).await.unwrap();
    }
    gone("sleep\u{0}4350").await;

    let left: Vec<String> = (0..4).map(|_| world.sandbox.start(&world.request("a", "sleep 4400")).unwrap()).collect();
    assert!(world.sandbox.start(&world.request("a", "true")).is_err(), "at most four at once");
    world.sandbox.remove().await.unwrap();
    assert!(left.iter().all(|id| world.sandbox.output("a", id).unwrap().state == JobState::Stopped));
    gone("sleep\u{0}4400").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn runaway_commands_hit_their_limits() {
    let world = world!();
    let flood = world.run("a", "head -c 40000000 /dev/zero | tr '\\0' x; echo; echo last").await;
    assert_eq!(flood.state, JobState::Exited(0));
    assert!(flood.output.len() < 16 * 1024 && flood.output.contains("left out"));
    let memory = world.run("a", "python3 -c 'x = bytearray(6 * 1024 ** 3)'").await;
    assert_ne!(memory.state, JobState::Exited(0));
    let file = world.run("a", "truncate -s 3G big").await;
    assert_ne!(file.state, JobState::Exited(0));
    let forks = world.run("a", "python3 -c 'import os, time\nn = 0\ntry:\n  while n < 2000:\n    if os.fork() == 0: time.sleep(60)\n    n += 1\nexcept OSError: pass\nprint(n < 600)\nos._exit(0)'").await;
    assert_eq!(forks.output, "True\n");
}


#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs root and a direct internet connection"]
async fn approved_internet_reaches_the_public_internet() {
    let world = world!();
    let command = "curl -sS --max-time 20 https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/SHA256SUMS";
    let report = world.sandbox.run(&Request { internet: true, ..world.request("a", command) }).await.unwrap();
    assert!(report.output.contains("ubuntu-base-26.04"), "{report:?}");
}
