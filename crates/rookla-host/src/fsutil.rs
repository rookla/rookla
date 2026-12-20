//! File system helpers.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long `rename` waits for another program to let go of the files.
const RENAME_WAIT: Duration = Duration::from_secs(3);

/// `std::fs::rename`, but patient on Windows: a virus scanner or the search
/// indexer opens files right after they were written, and until it closes
/// them Windows refuses to move them or the folder they are in.
pub(crate) fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let (from, to) = (from.as_ref(), to.as_ref());
    retry(RENAME_WAIT, || std::fs::rename(from, to))
}

/// Repeats `op` while it fails because files are in use, for up to `wait`.
fn retry(wait: Duration, mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let deadline = Instant::now() + wait;
    let mut pause = Duration::from_millis(10);
    loop {
        match op() {
            Err(e) if in_use(&e) && Instant::now() < deadline => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(200));
            }
            result => return result,
        }
    }
}

/// ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION or ERROR_LOCK_VIOLATION.
/// Elsewhere open files don't block a rename, so waiting wouldn't help.
fn in_use(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_errors_fail_at_once() {
        let mut calls = 0;
        let result = retry(Duration::from_secs(60), || {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(calls, 1);
    }

    #[cfg(windows)]
    #[test]
    fn waits_for_files_in_use() {
        let mut calls = 0;
        retry(Duration::from_secs(60), || {
            calls += 1;
            if calls < 3 {
                Err(io::Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(calls, 3);

        // Gives up with the error when the files stay in use.
        let result = retry(Duration::ZERO, || Err(io::Error::from_raw_os_error(5)));
        assert_eq!(result.unwrap_err().raw_os_error(), Some(5));
    }
}
