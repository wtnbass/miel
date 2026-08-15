#![cfg(unix)]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const PROCESS_TIMEOUT: Duration = Duration::from_secs(10);

struct PtyProcess {
    child: Child,
    input: File,
    output: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
}

impl PtyProcess {
    fn spawn(command: &Path, workdir: &Path, state_home: &Path) -> io::Result<Self> {
        let mut master = 0;
        let mut slave = 0;
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut size = libc::winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty は有効な出力 pointer と初期 winsize を受け取り、
        // 成功時にはこの process が所有する二つの file descriptor を返す。
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                #[cfg(target_os = "macos")]
                std::ptr::null_mut(),
                #[cfg(not(target_os = "macos"))]
                std::ptr::null(),
                #[cfg(target_os = "macos")]
                &mut size,
                #[cfg(not(target_os = "macos"))]
                &size,
            )
        } == -1
        {
            return Err(io::Error::last_os_error());
        }

        let mut child_command = Command::new(command);
        child_command
            .current_dir(workdir)
            .env("TERM", "xterm-256color")
            .env("XDG_STATE_HOME", state_home);
        // SAFETY: pre_exec 内では async-signal-safe な libc call だけを使う。
        // slave を標準入出力へ複製し、child 側に master を残さない。
        unsafe {
            child_command.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(slave, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                for target in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
                    if libc::dup2(slave, target) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
                libc::close(master);
                if slave > libc::STDERR_FILENO {
                    libc::close(slave);
                }
                Ok(())
            });
        }

        let mut child = match child_command.spawn() {
            Ok(child) => child,
            Err(error) => {
                // SAFETY: spawn 失敗時も親が所有する両 descriptor を閉じる。
                unsafe {
                    libc::close(master);
                    libc::close(slave);
                }
                return Err(error);
            }
        };
        // SAFETY: spawn 成功後、slave は親では不要。master の所有権を File へ移す。
        unsafe {
            libc::close(slave);
        }
        let input = unsafe { File::from_raw_fd(master) };
        let mut output_file = match input.try_clone() {
            Ok(file) => file,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let (tx, output) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(read) = output_file.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                if tx.send(buffer[..read].to_vec()).is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            child,
            input,
            output,
            reader: Some(reader),
        })
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.input.write_all(bytes)?;
        self.input.flush()
    }

    fn wait_for_output(&self, needle: &str, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut received = Vec::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(remaining) {
                Ok(chunk) => {
                    received.extend_from_slice(&chunk);
                    if String::from_utf8_lossy(&received).contains(needle) {
                        return Ok(());
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "PTY output did not contain {needle:?}: {}",
                String::from_utf8_lossy(&received)
            ),
        ))
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                self.child.kill()?;
                let _ = self.child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "PTY child did not exit before timeout",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for PtyProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn init_repository(path: &Path) {
    let repo = git2::Repository::init(path).unwrap();
    fs::write(path.join("a.txt"), "one\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("a.txt")).unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = git2::Signature::now("test", "test@example.com").unwrap();
    repo.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
        .unwrap();
    fs::write(path.join("a.txt"), "two\n").unwrap();
}

fn find_state(state_home: &Path) -> Option<PathBuf> {
    // 新レイアウトの sessions/<head>-<id>/state.json を舐めて最新を返す。
    let repo_dir = fs::read_dir(state_home.join("miel"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.join("sessions").is_dir())?;
    fs::read_dir(repo_dir.join("sessions"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("state.json"))
        .find(|path| path.is_file())
}

fn wait_for_comment_body(state_home: &Path, expected: &str) {
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(path) = find_state(state_home)
            && let Ok(text) = fs::read_to_string(path)
            && let Ok(state) = serde_json::from_str::<serde_json::Value>(&text)
            && state["comments"][0]["body"] == expected
        {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("comment body {expected:?} was not persisted before timeout");
}

#[test]
fn raw_control_keys_persist_multiline_comment() {
    let repository = tempfile::tempdir().unwrap();
    let state_home = tempfile::tempdir().unwrap();
    init_repository(repository.path());

    let mut process = PtyProcess::spawn(
        Path::new(env!("CARGO_BIN_EXE_miel")),
        repository.path(),
        state_home.path(),
    )
    .unwrap();
    process.wait_for_output("a.txt", PROCESS_TIMEOUT).unwrap();

    // j: diff 行へ移動、c: コメント開始、Ctrl+h: b を削除、
    // Ctrl+j: 改行、Enter: 保存。
    process.write(b"jcab\x08c\x0ade\x0d").unwrap();
    wait_for_comment_body(state_home.path(), "ac\nde");

    process.write(b"q").unwrap();
    let status = process.wait(PROCESS_TIMEOUT).unwrap();
    assert!(status.success(), "miel exited with {status}");
}
