//! `tee [-a] [FILE]...`: copies standard input to standard output and to each FILE (replacing
//! it, or adding to it with `-a`). A FILE it cannot open or write is reported, and the copying
//! goes on to the others.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::process::ExitCode;

use tools::{Out, Tool, specs};

fn main() -> ExitCode {
    let args = specs::TEE.args();
    let mut tool = Tool::new("tee");
    let mut files: Vec<(&str, File)> = Vec::new();
    for path in &args.operands {
        let opened = if args.has("a") {
            OpenOptions::new().append(true).create(true).open(path)
        } else {
            File::create(path)
        };
        match opened {
            Ok(f) => files.push((path, f)),
            Err(e) => tool.fail(path, &e),
        }
    }
    let mut out = Out::new("tee");
    let mut input = std::io::stdin().lock();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                tool.say("standard input", &tools::reason(&e));
                break;
            }
        };
        out.put(&buf[..n]);
        out.flush();
        let mut i = 0;
        while i < files.len() {
            if let Err(e) = files[i].1.write_all(&buf[..n]) {
                tool.fail(files[i].0, &e);
                files.remove(i);
            } else {
                i += 1;
            }
        }
    }
    tool.status()
}
