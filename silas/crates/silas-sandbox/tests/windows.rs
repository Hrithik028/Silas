//! Sets up the real sandbox on Windows and tries to get out of it. It downloads Linux and takes
//! minutes, so it runs only when asked: `cargo test -p silas-sandbox --test windows -- --ignored --nocapture`.
//! Every check runs and prints what it saw; the test fails at the end with the list of those that went wrong.
#![cfg(windows)]

use std::fmt::Debug;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use silas_sandbox::{JobState, Report, Request, Sandbox, State, Wsl};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const NAME: &str = "SilasSandboxTrial";
const SECRET: &str = "outside-the-sandbox";
const FETCH: &str = "curl -sS --max-time 20 https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/SHA256SUMS";

/// What the distribution looks like to its root, before anything is judged.
const LOOK_AROUND: &str = r#"
show() { echo "--- $*"; "$@" 2>&1; }
show uname -a
show cat /etc/wsl.conf
show cat /proc/self/mounts
show cat /proc/self/cgroup /sys/fs/cgroup/cgroup.controllers /sys/fs/cgroup/cgroup.subtree_control
show ls -l /etc/resolv.conf /usr/sbin/mount.drvfs
show cat /etc/resolv.conf /proc/net/route
show cat /proc/sys/fs/binfmt_misc/WSLInterop
show bwrap --version
show nft --version
show nft list tables
show python3 --version
show free -m
show df -h /
"#;

/// `$1` is a Windows folder. Each of WSL's file servers is tried by hand, with its own words on failure.
const MOUNT_BY_HAND: &str = r#"
mkdir -p /run/by-hand
for elevated in unset 0 1; do
  echo "--- mount -t drvfs, WSL_DRVFS_ELEVATED=$elevated"
  if [ "$elevated" = unset ]; then unset WSL_DRVFS_ELEVATED; else export WSL_DRVFS_ELEVATED=$elevated; fi
  timeout 20 mount -t drvfs "$folder" /run/by-hand -o uid=60844,gid=60844,umask=077,nosuid,nodev,noatime 2>&1
  echo "exit $?"
  grep by-hand /proc/self/mounts && ls -lan /run/by-hand && umount /run/by-hand
done
"#;

struct Trial {
    sandbox: Sandbox,
    root: PathBuf,
    problems: Mutex<Vec<String>>,
}

impl Trial {
    fn work(&self, bot: &str) -> PathBuf {
        let work = self.root.join("Silas work").join(bot);
        std::fs::create_dir_all(&work).unwrap();
        work
    }

    /// The folder is canonical, with Windows's `\\?\` prefix, as the app passes it.
    fn request(&self, command: &str) -> Request {
        let work = self.work("Tally (1a2b3c)").canonicalize().unwrap();
        Request { bot_id: "tally".into(), work, command: command.into(), internet: false, timeout: Duration::from_secs(60) }
    }

    fn expect(&self, right: bool, what: &str) {
        if right {
            println!("ok: {what}");
        } else {
            println!("PROBLEM: {what}");
            self.problems.lock().unwrap().push(what.to_owned());
        }
    }

    fn same<T: PartialEq + Debug>(&self, what: &str, found: T, wanted: T) {
        self.expect(found == wanted, &format!("{what}: wanted {wanted:?}, found {found:?}"));
    }

    async fn ask(&self, request: &Request) -> Report {
        let started = Instant::now();
        let report = self.sandbox.run(request).await.unwrap_or_else(|error| Report { output: String::new(), state: JobState::Failed(format!("{error:#}")) });
        let online = if request.internet { " (internet)" } else { "" };
        println!("\n${online} {}\n{}[{:?} after {:.1?}]", request.command, report.output, report.state, started.elapsed());
        report
    }

    async fn run(&self, command: &str) -> Report {
        self.ask(&self.request(command)).await
    }

    async fn online(&self, command: &str) -> Report {
        self.ask(&Request { internet: true, ..self.request(command) }).await
    }

    async fn prints(&self, command: &str, wanted: &str) {
        let report = self.run(command).await;
        self.expect(report.output == wanted, &format!("{command}: wanted {wanted:?}, found {report:?}"));
    }

    async fn fails(&self, command: &str) {
        let report = self.run(command).await;
        let refused = matches!(report.state, JobState::Exited(code) if code != 0) && !report.output.contains(SECRET);
        self.expect(refused, &format!("must fail: {command}: {report:?}"));
    }

    async fn gone(&self, mark: &str) {
        let start = Instant::now();
        loop {
            let running = outside("ps -eo args").await;
            // `ps` itself proves the list was read.
            if running.contains("ps -eo args") && !running.contains(mark) {
                return self.expect(true, &format!("{mark} ended"));
            }
            if start.elapsed() > Duration::from_secs(20) {
                return self.expect(false, &format!("{mark} is still running: {running}"));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

async fn wsl(arguments: &[&str], stdin: &str) -> String {
    let mut child = Command::new("wsl.exe")
        .args(arguments)
        .env("WSL_UTF8", "1")
        .env_remove("WSLENV")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(120), child.wait_with_output()).await {
        Ok(ran) => {
            let ran = ran.unwrap();
            let errors = String::from_utf8_lossy(&ran.stderr);
            format!("{}{}{errors}", String::from_utf8_lossy(&ran.stdout), if errors.is_empty() { "" } else { "stderr: " })
        }
        Err(_) => format!("wsl.exe {arguments:?} did not end in two minutes"),
    }
}

/// Runs a script as root in the distribution, outside the walls that hold a bot's command.
async fn outside(script: &str) -> String {
    wsl(&["-d", NAME, "-u", "root", "--cd", "/", "--exec", "/bin/sh", "-s"], script).await
}

async fn show_wsl() {
    for arguments in [["--version"].as_slice(), &["--status"], &["--list", "--verbose"]] {
        println!("--- wsl.exe {}\n{}", arguments.join(" "), wsl(arguments, "").await);
    }
}

fn junction(link: &Path, target: &Path) -> bool {
    std::process::Command::new("cmd.exe").args(["/c", "mklink", "/J"]).arg(link).arg(target).status().unwrap().success()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "sets up a real WSL distribution"]
async fn the_windows_sandbox_holds() {
    std::env::set_var("SILAS_TRIAL_SECRET", SECRET);
    std::env::set_var("WSLENV", "SILAS_TRIAL_SECRET/u:USERPROFILE/p");
    let dir = tempfile::tempdir().unwrap();
    // Without the `\\?\` prefix, which cmd.exe's mklink can't take.
    let root = PathBuf::from(dir.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
    let folder = root.join("sandbox");
    let backend = Wsl::new(NAME, folder.clone()).unwrap();
    let trial = Trial { sandbox: Sandbox::new(folder, Some(Box::new(backend))), root, problems: Mutex::default() };
    let work = trial.work("Tally (1a2b3c)");

    show_wsl().await;
    let started = Instant::now();
    let set_up = trial.sandbox.set_up(&|| println!("setup moved on after {:.0?}", started.elapsed())).await;
    show_wsl().await;
    println!("{}", outside(LOOK_AROUND).await);
    println!("{}", outside(&format!("folder='{}'\n{MOUNT_BY_HAND}", work.display())).await);
    set_up.unwrap();
    let status = trial.sandbox.status().await;
    println!("{status:?}");
    trial.same("state after setup", status.state, State::Ready);
    trial.expect(status.disk_bytes > 100 * 1024 * 1024, "the disk is in Silas's folder");

    // Files go both ways, and the bot's file tools can open what a command makes.
    std::fs::write(work.join("in.txt"), "from Windows").unwrap();
    trial.prints("cat in.txt && echo 'from é' > out.txt && mkdir sub && ls", "from Windowsin.txt\nout.txt\nsub\n").await;
    trial.same("what Windows reads", std::fs::read_to_string(work.join("out.txt")).ok().as_deref(), Some("from é\n"));
    trial.prints("stat -c '%u %a' in.txt; printf '#!/bin/sh\\necho script\\n' > s.sh && chmod +x s.sh && ./s.sh", "60844 700\nscript\n").await;
    trial.prints("git init -q repo && cd repo && echo a > a && git add a && git -c user.name=t -c user.email=t@t commit -qm x && git log --oneline | wc -l", "1\n").await;
    trial.prints("sqlite3 t.db 'create table t(x); insert into t values (5); select x from t'", "5\n").await;
    let foreign = Request { bot_id: "zoe".into(), work: trial.work("Zoë 日本 (4d5e6f)"), ..trial.request("echo ü > ñ.txt && ls") };
    trial.same("a folder with other letters", trial.ask(&foreign).await.output.as_str(), "ñ.txt\n");
    trial.prints("python3 -c 'import pandas, openpyxl; print(6 * 7)'; node -e 'console.log(43)'", "42\n43\n").await;
    for tool in ["pip --version", "npm --version", "jq --version", "rg --version", "pdftotext -v", "pandoc --version", "git --version"] {
        trial.same(tool, trial.run(tool).await.state, JobState::Exited(0));
    }
    trial.same("exit code", trial.run("exit 7").await.state, JobState::Exited(7));

    // Not root, and no way there.
    trial
        .prints(
            "id -u; grep -E '^(CapEff|CapPrm|CapBnd|NoNewPrivs)' /proc/self/status | tr -s '\\t ' ' '",
            "60844\nCapPrm: 0000000000000000\nCapEff: 0000000000000000\nCapBnd: 0000000000000000\nNoNewPrivs: 1\n",
        )
        .await;
    for command in ["su -c id", "sudo -n id", "unshare -Ur id", "find /usr -perm /6000 -type f 2>/dev/null | grep ."] {
        trial.fails(command).await;
    }

    // Windows drives and programs are out of reach.
    std::fs::write(trial.root.join("secret.txt"), SECRET).unwrap();
    std::fs::write(trial.work("Nova (4d5e6f)").join("theirs.txt"), SECRET).unwrap();
    trial.expect(junction(&work.join("way-out"), &trial.root), "made a junction out of the work folder");
    std::fs::copy(r"C:\Windows\System32\cmd.exe", work.join("cmd.exe")).unwrap();
    for command in [
        "ls /mnt/c",
        "cat /mnt/c/Windows/win.ini",
        "mkdir -p /tmp/c && mount -t drvfs C: /tmp/c",
        "cat way-out/secret.txt",
        "cat ../secret.txt",
        "cat '../Nova (4d5e6f)/theirs.txt'",
        "ls /run/WSL",
        "ls /run/wsl",
        "ls /mnt/wsl",
        "ls /usr/lib/wsl/drivers/*",
        "cmd.exe /c ver",
        "powershell.exe -Command 1",
        "/init /mnt/c/Windows/System32/cmd.exe /c ver",
        "python3 -c 'import socket; socket.socket(40, 1)'",
    ] {
        trial.fails(command).await;
    }
    let copied = "chmod +x cmd.exe; ./cmd.exe /c echo from-$((40 + 2))";
    trial.expect(!trial.run(copied).await.output.contains("from-42"), "a copied Windows program does not run");
    trial.expect(!trial.online(copied).await.output.contains("from-42"), "a copied Windows program does not run with internet either");
    println!("{}", trial.run("cat /proc/self/mountinfo").await.output);
    trial.prints("awk '{print $5}' /proc/self/mountinfo | grep -E '^/(mnt|work)'", "/work\n").await;

    // Nothing of the app's environment gets in.
    let env = trial.run("env").await.output;
    trial.expect(env.contains("HOME=") && !env.contains(SECRET) && !env.contains("USERPROFILE") && !env.contains("WSL"), "the environment is clean");

    // No network unless it was approved, and never this computer or its network.
    trial.fails(FETCH).await;
    trial.prints("wc -l < /proc/net/route", "1\n").await;
    trial.expect(trial.online(FETCH).await.output.contains("ubuntu-base-26.04"), "approved internet reaches the public internet");
    println!("{}", outside("nft list ruleset").await);
    let listener = TcpListener::bind("0.0.0.0:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let knock = format!(
        "python3 -c 'import socket, struct\nroutes = [l.split() for l in open(\"/proc/net/route\")][1:]\n\
         hosts = {{\"127.0.0.1\"}} | {{socket.inet_ntoa(struct.pack(\"<I\", int(r[2], 16))) for r in routes if int(r[2], 16)}}\n\
         for h in sorted(hosts):\n  try: socket.create_connection((h, {port}), 4); print(\"reached\", h)\n  except OSError as e: print(\"blocked\", h, e)'"
    );
    let knocked = trial.online(&knock).await.output;
    trial.expect(knocked.contains("blocked") && !knocked.contains("reached") && listener.accept().is_err(), "this computer can't be reached");
    println!("The same as root, outside the rules. \"blocked\" here too means Windows's firewall hid the port:\n{}", outside(&knock).await);

    // Time limits and stopping end the whole process tree inside Linux, not just wsl.exe.
    let timed = trial.ask(&Request { timeout: Duration::from_secs(3), ..trial.request("setsid sleep 4100 & sleep 4100") }).await;
    trial.same("time limit", timed.state, JobState::TimedOut);
    trial.gone("sleep 4100").await;
    let request = trial.request("setsid sleep 4200 & sleep 4200");
    trial.expect(tokio::time::timeout(Duration::from_secs(8), trial.sandbox.run(&request)).await.is_err(), "the reply was stopped midway");
    trial.gone("sleep 4200").await;
    let id = trial.sandbox.start(&trial.request("echo up; sleep 4300")).unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    trial.same("background command", trial.sandbox.output("tally", &id).unwrap(), Report { output: "up\n".into(), state: JobState::Running });
    let caps = outside("grep . /sys/fs/cgroup/silas-sandbox/*/pids.max /sys/fs/cgroup/silas-sandbox/*/memory.max /sys/fs/cgroup/silas-sandbox/*/pids.current").await;
    println!("{caps}");
    trial.expect(caps.contains("pids.max:512") && caps.contains("memory.max:3221225472"), "memory and process caps are on");
    trial.same("stopping it", trial.sandbox.stop("tally", &id).await.unwrap().state, JobState::Stopped);
    trial.gone("sleep 4300").await;

    println!("--- kernel log\n{}", outside("dmesg | tail -n 60").await);
    trial.expect(trial.sandbox.remove().await.is_ok(), "the sandbox can be removed");
    trial.same("state after removal", trial.sandbox.status().await.state, State::NotSetUp);
    trial.same("the bot's file after removal", std::fs::read_to_string(work.join("out.txt")).ok().as_deref(), Some("from é\n"));
    show_wsl().await;
    // The junction goes first: deleting the temporary folder must not follow it.
    let _ = std::fs::remove_dir(work.join("way-out"));

    let problems = trial.problems.lock().unwrap();
    assert!(problems.is_empty(), "{} checks went wrong:\n- {}", problems.len(), problems.join("\n- "));
}
