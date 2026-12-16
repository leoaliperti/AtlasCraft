//! What the adapters share about running a CLI.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::Child;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How long the CLI gets to end by itself after its input is closed.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How many of the last lines of stderr explain a failed exit.
const STDERR_LINES: usize = 8;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits for a process whose input was closed, and kills it if it stays.
pub(crate) fn end(child: &mut Child) {
    let deadline = Instant::now() + STOP_GRACE;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    if matches!(child.try_wait(), Ok(None)) {
        // Nothing more can be done if the process cannot be killed or waited for.
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub(crate) fn last_lines(stream: impl Read) -> String {
    let mut reader = BufReader::new(stream);
    let mut lines = VecDeque::new();
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line), Ok(read) if read > 0) {
        if lines.len() == STDERR_LINES {
            lines.pop_front();
        }
        lines.push_back(String::from_utf8_lossy(&line).into_owned());
        line.clear();
    }
    lines.into_iter().collect::<String>().trim().to_owned()
}
