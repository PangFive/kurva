use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a server that should give up, or speak up, is given.
const STARTUP_LIMIT: Duration = Duration::from_secs(10);

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("muara-startup-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn(dir: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_muara-local-server"))
        .arg("--data-dir")
        .arg(dir)
        .arg("--web-dir")
        .arg(dir)
        .arg("--port")
        .arg("0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn muara-local-server")
}

/// The child's exit status, or `None` once `limit` has passed and it was killed.
fn exit_within(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("poll muara-local-server") {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn read_all(pipe: Option<impl Read>) -> String {
    let mut text = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut text);
    }
    String::from_utf8_lossy(&text).into_owned()
}

#[test]
fn server_refuses_to_start_with_clear_error_when_store_is_unreadable() {
    let dir = scratch("unreadable");

    // Place a directory at `muara-store.json` so reading it fails with an I/O error (not NotFound).
    let store_path = dir.join("muara-store.json");
    std::fs::create_dir(&store_path).unwrap();

    let mut child = spawn(&dir);
    let status = exit_within(&mut child, STARTUP_LIMIT).expect("server kept running over an unreadable store");

    assert!(
        !status.success(),
        "server must exit non-zero when main store file cannot be read"
    );
    let combined = format!("{}\n{}", read_all(child.stdout.take()), read_all(child.stderr.take()));
    assert!(
        combined.contains("refusing to start") || combined.contains("cannot read store"),
        "expected clear startup refusal message, got:\n{combined}"
    );
    assert!(
        store_path.is_dir(),
        "unreadable main store path must remain untouched on startup failure"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_that_keeps_running_is_killed_at_the_limit() {
    let dir = scratch("keeps-running");
    let mut child = spawn(&dir);
    let started = Instant::now();
    assert!(exit_within(&mut child, Duration::from_secs(2)).is_none());
    assert!(started.elapsed() < STARTUP_LIMIT);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovery_from_a_corrupt_store_is_told_on_stderr() {
    let dir = scratch("corrupt");
    std::fs::write(dir.join("muara-store.json"), b"{not json").unwrap();

    let mut child = spawn(&dir);
    let stderr = child.stderr.take().expect("piped stderr");
    let (found, wait) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("CORRUPT STORE MOVED ASIDE") {
                let _ = found.send(());
            }
        }
    });
    let told = wait.recv_timeout(STARTUP_LIMIT);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    assert!(told.is_ok(), "no recovery notice on stderr");

    let _ = std::fs::remove_dir_all(&dir);
}
