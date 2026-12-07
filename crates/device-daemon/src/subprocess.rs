//! Running a helper program with a deadline, so a program that hangs cannot
//! hold up the Device daemon's blocking task for good.

use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// Waits for `child` to end, killing it after `timeout`; `what` names it in
/// the error.
pub(crate) fn wait_at_most(
    child: &mut Child,
    timeout: Duration,
    what: &str,
) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            // Gone already, or killed now; either way it is reaped.
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{what} did not end within {timeout:?}"),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Runs `command` with `input` on its standard input and collects what it
/// writes, killing it after `timeout`. Its output is read on threads of its
/// own, so a program that writes a lot is not stuck on a full pipe.
pub(crate) fn run_at_most(
    command: &mut Command,
    input: &[u8],
    timeout: Duration,
    what: &str,
) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            if let Some(stdin) = stdin.as_mut() {
                // A program that does not read all of it fails on its own.
                let _ = stdin.write_all(input);
            }
            drop(stdin);
        });
        let read_all = |pipe: Option<&mut dyn Read>| {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        };
        let out = scope.spawn(move || read_all(stdout.as_mut().map(|pipe| pipe as &mut dyn Read)));
        let err = scope.spawn(move || read_all(stderr.as_mut().map(|pipe| pipe as &mut dyn Read)));
        let status = wait_at_most(&mut child, timeout, what);
        // The program has ended or was killed: its pipes close.
        let _ = writer.join();
        let stdout = out.join().unwrap_or_default();
        let stderr = err.join().unwrap_or_default();
        Ok(Output {
            status: status?,
            stdout,
            stderr,
        })
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_program_reads_its_input_and_its_output_is_collected() {
        let output = run_at_most(
            Command::new("sh").args(["-c", "cat; echo done >&2"]),
            b"line\n",
            Duration::from_secs(10),
            "sh",
        )
        .unwrap();

        assert!(output.status.success());
        assert_eq!(output.stdout, b"line\n");
        assert_eq!(output.stderr, b"done\n");
    }

    #[test]
    fn a_program_that_does_not_end_in_time_is_killed() {
        let started = Instant::now();

        let error = run_at_most(
            Command::new("sh").args(["-c", "exec sleep 30"]),
            b"",
            Duration::from_millis(200),
            "sleep",
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("sleep did not end"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_program_that_writes_more_than_a_pipe_holds_is_not_stuck() {
        let output = run_at_most(
            Command::new("sh").args(["-c", "head -c 1000000 /dev/zero"]),
            b"",
            Duration::from_secs(10),
            "head",
        )
        .unwrap();

        assert_eq!(output.stdout.len(), 1_000_000);
    }
}
