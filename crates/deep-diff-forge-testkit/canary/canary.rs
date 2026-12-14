//! The testkit's canary (lane GDOOR ruling 1, Part L): a native executable that, wherever it is
//! started and under whatever name, appends one line (its arguments, space-separated) to the file
//! beside it named as it is with `.started` added, and exits 97. A member that places it under a
//! name a restart must never execute asserts that no such file exists.

use std::io::Write as _;

fn main() {
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if let Ok(me) = std::env::current_exe() {
        let mut record = me.into_os_string();
        record.push(".started");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(record)
        {
            let _ = writeln!(file, "{}", args.join(" "));
        }
    }
    std::process::exit(97);
}
