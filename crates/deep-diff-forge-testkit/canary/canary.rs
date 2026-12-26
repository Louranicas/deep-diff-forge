//! The testkit's canary (lane GDOOR ruling 1, Part L): a native executable that, when started,
//! appends one line (its arguments, space-separated) to the file named as the file the kernel
//! started with `.started` added and, where that is a loader, to the file named as the one
//! `argv[0]` names from the working directory with `.started` added, and exits 97. A member that
//! places it under a name a restart must never execute asserts that no such file exists.

use std::io::Write as _;

fn main() {
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // Beside the file the kernel started and, where that is a loader (an explicit-loader start
    // gives the loader as `/proc/self/exe`), beside the file `argv[0]` names from the working
    // directory: a canary run through a loader still leaves its record.
    let mut places: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(me) = std::env::current_exe() {
        places.push(me);
    }
    if let Some(first) = std::env::args_os().next()
        && let Ok(first) = std::fs::canonicalize(first)
        && !places.contains(&first)
    {
        places.push(first);
    }
    for place in places {
        let mut record = place.into_os_string();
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
