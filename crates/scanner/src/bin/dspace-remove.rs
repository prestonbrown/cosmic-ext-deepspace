//! Removes items permanently with administrator rights, for deepspace.
//! Started through pkexec; reads the items on stdin, one JSON line each,
//! and answers one line per item. Every safety check runs here again.

#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
#[path = "../say.rs"]
mod say;

use std::io::{stdin, stdout, BufWriter};
use std::path::PathBuf;

/// Home folder of the user who asked pkexec, from the password database.
fn caller_home() -> Result<PathBuf, String> {
    let uid: u32 = std::env::var("PKEXEC_UID")
        .map_err(|_| "dspace-remove only runs through pkexec".to_string())?
        .parse()
        .map_err(|_| "PKEXEC_UID is not a user id".to_string())?;
    scanner::remove::home_of(uid).ok_or(format!("no home folder for user id {uid}"))
}

fn main() {
    let home = match caller_home() {
        Ok(h) => h,
        Err(e) => {
            say!("dspace-remove: {e}");
            std::process::exit(2);
        }
    };
    let out = BufWriter::new(stdout().lock());
    if let Err(e) = scanner::elevated::serve(stdin().lock(), out, &home) {
        say!("dspace-remove: {e}");
        std::process::exit(1);
    }
}
