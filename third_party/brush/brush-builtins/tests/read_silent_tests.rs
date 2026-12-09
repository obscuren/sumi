//! Sumi patch 11: `read -s` never reads a secret that may show. Input that is a terminal
//! whose echo can't be turned off is refused (status 2, a message, nothing read and nothing
//! assigned); input that is no terminal is read as before. On Sumi the echo goes off through
//! the embedder's job-control hook (`brush_core`'s `sys::sumi_echo` tests).

#![cfg(test)]
#![allow(clippy::panic_in_result_fn)]

use std::io::Read as _;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use brush_builtins::{BuiltinSet, ShellBuilderExt as _};
use brush_core::openfiles::{OpenFile, OpenFiles, Stream};

/// A terminal's input as an embedder gives it, whose settings the host can't reach (it has no
/// descriptor): it holds `secret\n` and counts what is read from it.
#[derive(Clone)]
struct Typed {
    left: Arc<Mutex<Vec<u8>>>,
}

impl std::io::Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut left = self
            .left
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = buf.len().min(left.len());
        buf[..n].copy_from_slice(&left[..n]);
        left.drain(..n);
        drop(left);
        Ok(n)
    }
}

impl std::io::Write for Typed {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Stream for Typed {
    fn clone_box(&self) -> Box<dyn Stream> {
        Box::new(self.clone())
    }

    #[cfg(unix)]
    fn try_clone_to_owned(&self) -> Result<std::os::fd::OwnedFd, brush_core::Error> {
        Err(brush_core::ErrorKind::CannotConvertToNativeFd.into())
    }

    #[cfg(unix)]
    fn try_borrow_as_fd(&self) -> Result<std::os::fd::BorrowedFd<'_>, brush_core::Error> {
        Err(brush_core::ErrorKind::CannotConvertToNativeFd.into())
    }

    fn is_terminal(&self) -> bool {
        true
    }
}

/// Runs `script` with `typed` as its stdin: its status, its stderr, `$pw`, and what is left
/// unread of `typed`.
async fn run(script: &str) -> Result<(u8, String, Option<String>, Vec<u8>)> {
    let left = Arc::new(Mutex::new(b"secret\n".to_vec()));
    let mut shell = brush_core::Shell::builder()
        .default_builtins(BuiltinSet::BashMode)
        .build()
        .await?;
    let _ = shell.open_files_mut().set_fd(
        OpenFiles::STDIN_FD,
        OpenFile::Stream(Box::new(Typed { left: left.clone() })),
    );
    let (mut err_reader, err_writer) = std::io::pipe()?;
    let _ = shell
        .open_files_mut()
        .set_fd(OpenFiles::STDERR_FD, err_writer.into());
    let params = shell.default_exec_params();
    let _ = shell
        .run_string(script, &brush_core::SourceInfo::default(), &params)
        .await?;
    let _ = shell.open_files_mut().remove_fd(OpenFiles::STDERR_FD);
    drop(params);
    let mut err = String::new();
    err_reader.read_to_string(&mut err)?;
    let pw = shell.env_str("pw").map(|v| v.into_owned());
    let left = left
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Ok((shell.last_exit_status(), err, pw, left))
}

#[tokio::test]
async fn read_s_refuses_a_terminal_whose_echo_stays_on() -> Result<()> {
    let (status, err, pw, left) = run("read -s -p 'Password: ' pw").await?;
    assert_eq!(status, 2, "{err}");
    assert!(
        err.starts_with("read: -s: cannot turn echo off here"),
        "{err}"
    );
    // No prompt, nothing read, nothing assigned.
    assert!(!err.contains("Password: "), "{err}");
    assert_eq!(left, b"secret\n");
    assert_eq!(pw, None);
    Ok(())
}

#[tokio::test]
async fn without_s_a_terminal_is_read_as_before() -> Result<()> {
    let (status, err, pw, left) = run("read pw").await?;
    assert_eq!(status, 0, "{err}");
    assert_eq!(pw.as_deref(), Some("secret"));
    assert!(left.is_empty());
    Ok(())
}

#[tokio::test]
async fn read_s_from_what_is_no_terminal_reads() -> Result<()> {
    let (status, err, pw, _) = run("read -s pw <<< hidden").await?;
    assert_eq!(status, 0, "{err}");
    assert_eq!(pw.as_deref(), Some("hidden"));
    Ok(())
}
