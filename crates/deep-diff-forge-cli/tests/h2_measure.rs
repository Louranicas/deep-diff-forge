//! CI-only, record-only measurement for lane GDOOR ruling 2 step 1 (H2: on Linux aarch64 every
//! required restart is refused). Not for merge. A harness-free test binary that always exits 0
//! and prints `GDOOR-H2-MEASURE` lines: for itself and for the built `deep-diff-forge` (a child
//! started as `deep-diff-forge mcp`, read through `/proc/PID`) the ELF type, every `PT_LOAD`, the
//! anchor's `maps` line and how many private executable file-backed mappings contain it, the load
//! bias, and each step of the restart's proof as `bound_image` and `image::prove` take them. The
//! proof's own module is included unchanged; the steps around it are this file's copy of
//! `bound_image`.

#[cfg(target_os = "linux")]
#[path = "../../deep-diff-forge-core/src/descriptors/image.rs"]
mod image;

fn main() {
    #[cfg(target_os = "linux")]
    linux::run();
    #[cfg(not(target_os = "linux"))]
    println!("GDOOR-H2-MEASURE: not Linux: nothing measured");
}

#[cfg(target_os = "linux")]
mod linux {
    use super::image;
    use nix::fcntl::{OFlag, open, openat};
    use nix::sys::stat::{Mode, fstat};
    use std::io::Read as _;
    use std::os::unix::fs::FileExt as _;

    fn say(who: &str, what: impl std::fmt::Display) {
        println!("GDOOR-H2-MEASURE: {who}: {what}");
    }

    #[inline(never)]
    fn anchor() -> u64 {
        std::hint::black_box(0x5a)
    }

    struct ReadAt(std::fs::File);
    impl image::At for ReadAt {
        fn at(&mut self, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
            self.0.read_at(buf, offset)
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct Load {
        flags: u32,
        offset: u64,
        vaddr: u64,
        filesz: u64,
        memsz: u64,
        align: u64,
    }

    fn flags(f: u32) -> String {
        format!(
            "{}{}{}",
            if f & 4 != 0 { "R" } else { "-" },
            if f & 2 != 0 { "W" } else { "-" },
            if f & 1 != 0 { "X" } else { "-" }
        )
    }

    /// The ELF type and every PT_LOAD, read plainly (not the proof's parser).
    fn elf(file: &std::fs::File) -> Option<(u16, Vec<Load>)> {
        let mut header = [0_u8; 64];
        file.read_exact_at(&mut header, 0).ok()?;
        let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let u64_at = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        if &header[..4] != b"\x7fELF" || header[4] != 2 || header[5] != 1 {
            return None;
        }
        let kind = u16_at(&header, 16);
        let (table, size, count) = (u64_at(&header, 32), u16_at(&header, 54), u16_at(&header, 56));
        let mut loads = Vec::new();
        for i in 0..u64::from(count) {
            let mut entry = vec![0_u8; usize::from(size)];
            file.read_exact_at(&mut entry, table + i * u64::from(size)).ok()?;
            if u32_at(&entry, 0) == 1 {
                loads.push(Load {
                    flags: u32_at(&entry, 4),
                    offset: u64_at(&entry, 8),
                    vaddr: u64_at(&entry, 16),
                    filesz: u64_at(&entry, 32),
                    memsz: u64_at(&entry, 40),
                    align: u64_at(&entry, 48),
                });
            }
        }
        Some((kind, loads))
    }

    struct Line {
        start: u64,
        end: u64,
        perms: String,
        offset: u64,
        inode: u64,
    }
    fn lines(maps: &[u8]) -> Vec<Line> {
        String::from_utf8_lossy(maps)
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                let (s, e) = f.first()?.split_once('-')?;
                Some(Line {
                    start: u64::from_str_radix(s, 16).ok()?,
                    end: u64::from_str_radix(e, 16).ok()?,
                    perms: (*f.get(1)?).to_owned(),
                    offset: u64::from_str_radix(f.get(2)?, 16).ok()?,
                    inode: f.get(4)?.parse().ok()?,
                })
            })
            .collect()
    }

    fn read_all(dir: &impl std::os::fd::AsFd, name: &str) -> Option<Vec<u8>> {
        let fd = openat(dir, name, OFlag::O_RDONLY | OFlag::O_CLOEXEC, Mode::empty()).ok()?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    /// The proof's steps for the process whose procfs directory is `dir`, at `anchor` (an address
    /// in its executable code), each step's answer printed under `who`.
    fn steps(who: &str, dir: &str, anchor: Option<u64>) {
        let held = match open(dir, OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC, Mode::empty()) {
            Ok(held) => held,
            Err(e) => return say(who, format!("step open {dir}: REFUSED {e}")),
        };
        let kind = nix::sys::statfs::fstatfs(&held).map(|s| s.filesystem_type() == nix::sys::statfs::PROC_SUPER_MAGIC);
        say(who, format!("step procfs magic: {kind:?}"));
        let Some(maps) = read_all(&held, "maps") else {
            return say(who, "step maps read: REFUSED");
        };
        say(who, format!("step maps read: ok, {} bytes, {} lines", maps.len(), maps.split(|b| *b == b'\n').count()));
        let kept = openat(&held, "exe", OFlag::O_PATH | OFlag::O_CLOEXEC | OFlag::O_NOCTTY, Mode::empty());
        let read = openat(&held, "exe", OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOCTTY, Mode::empty());
        let (kept, read) = match (kept, read) {
            (Ok(k), Ok(r)) => (k, r),
            (k, r) => return say(who, format!("step exe handles: REFUSED kept {:?} read {:?}", k.err(), r.err())),
        };
        let (ks, rs) = (fstat(&kept).unwrap(), fstat(&read).unwrap());
        say(who, format!("step exe handles agree: {}", (ks.st_dev, ks.st_ino) == (rs.st_dev, rs.st_ino)));
        let read = std::fs::File::from(read);
        let Some((kind, loads)) = elf(&read) else {
            return say(who, "elf: not a little-endian ELF64");
        };
        say(who, format!("elf type {kind} ({}), file size {}, {} PT_LOAD", match kind { 2 => "ET_EXEC", 3 => "ET_DYN", _ => "other" }, rs.st_size, loads.len()));
        for (i, l) in loads.iter().enumerate() {
            say(who, format!("PT_LOAD[{i}] {} offset 0x{:x} vaddr 0x{:x} filesz 0x{:x} memsz 0x{:x} align 0x{:x}", flags(l.flags), l.offset, l.vaddr, l.filesz, l.memsz, l.align));
        }
        let all = lines(&maps);
        for l in all.iter().filter(|l| l.inode == rs.st_ino) {
            say(who, format!("mapping of the exe inode: {} offset 0x{:x} size 0x{:x}", l.perms, l.offset, l.end - l.start));
        }
        // The anchor: given (this process) or, for a child, an address inside its first PF_X
        // segment's mapping of the exe inode.
        let anchor = anchor.or_else(|| {
            let x = loads.iter().find(|l| l.flags & 1 != 0)?;
            let m = all.iter().find(|m| m.inode == rs.st_ino && m.perms.as_bytes().get(2) == Some(&b'x'))?;
            let bias = m.start.wrapping_add(x.offset).wrapping_sub(x.vaddr).wrapping_sub(m.offset);
            let lo = bias.wrapping_add(x.vaddr).max(m.start);
            Some(lo + ((bias.wrapping_add(x.vaddr + x.filesz)).min(m.end) - lo) / 2)
        });
        let Some(anchor) = anchor else {
            return say(who, "anchor: none found");
        };
        let containing: Vec<&Line> = all.iter().filter(|l| l.start <= anchor && anchor < l.end).collect();
        let counted = containing.iter().filter(|l| l.inode != 0 && l.perms.as_bytes().get(2) == Some(&b'x') && l.perms.as_bytes().get(3) == Some(&b'p')).count();
        for l in &containing {
            say(who, format!("anchor's maps line: {} offset 0x{:x} inode-equal-exe {}", l.perms, l.offset, l.inode == rs.st_ino));
        }
        say(who, format!("mappings containing the anchor: {}, of them private executable file-backed: {counted}", containing.len()));
        let bounds = image::IMAGE_BOUNDS;
        let mapping = match image::anchor_mapping(&maps, anchor, &bounds) {
            Ok(m) => m,
            Err(_) => return say(who, "step anchor mapping (image::anchor_mapping): REFUSED"),
        };
        say(who, "step anchor mapping: ok");
        say(who, format!("step inode equal (handle vs mapping): {}", rs.st_ino == mapping.inode));
        // The proof's segment selection, by this file's reading.
        let span = mapping.end - mapping.start;
        let mut biases = Vec::new();
        for (i, l) in loads.iter().enumerate() {
            if l.flags & 1 == 0 || l.offset >= mapping.offset + span || l.offset + l.filesz <= mapping.offset {
                continue;
            }
            let bias = (i128::from(mapping.start) + i128::from(l.offset) - i128::from(l.vaddr) - i128::from(mapping.offset)) as u64;
            let holds = bias + l.vaddr <= anchor && anchor < bias + l.vaddr + l.filesz;
            say(who, format!("PF_X segment {i} meets the anchor's mapping: bias 0x{bias:x}, holds the anchor {holds}"));
            biases.push((i, bias, holds));
        }
        let compared: Vec<usize> = loads.iter().enumerate().filter(|(_, l)| l.flags & 2 == 0 && l.filesz > 0).map(|(i, _)| i).collect();
        let total: u64 = compared.iter().map(|i| loads[*i].filesz).sum();
        say(who, format!("segments to compare (no PF_W, filesz > 0): {compared:?}, count {}, bytes {total}; the proof needs the anchor's among them and a count of at least 2", compared.len()));
        let mem = match openat(&held, "mem", OFlag::O_RDONLY | OFlag::O_CLOEXEC, Mode::empty()) {
            Ok(m) => std::fs::File::from(m),
            Err(e) => return say(who, format!("step mem open: REFUSED {e}")),
        };
        if let Some(&(_, bias, _)) = biases.first() {
            for i in &compared {
                let l = loads[*i];
                let mut done = 0_u64;
                let mut verdict = String::from("equal");
                let (mut a, mut b) = (vec![0_u8; 65536], vec![0_u8; 65536]);
                while done < l.filesz {
                    let step = (l.filesz - done).min(65536) as usize;
                    let fa = read.read_exact_at(&mut a[..step], l.offset + done);
                    let fb = mem.read_exact_at(&mut b[..step], bias + l.vaddr + done);
                    if fa.is_err() || fb.is_err() {
                        verdict = format!("short or failed read at 0x{done:x}: file {:?} mem {:?}", fa.err().map(|e| e.kind()), fb.err().map(|e| e.kind()));
                        break;
                    }
                    if a[..step] != b[..step] {
                        let at = a[..step].iter().zip(&b[..step]).position(|(x, y)| x != y).unwrap();
                        let differ = a[..step].iter().zip(&b[..step]).filter(|(x, y)| x != y).count();
                        verdict = format!("DIFFERS first at segment offset 0x{:x} ({differ} bytes differ in that chunk)", done + at as u64);
                        break;
                    }
                    done += step as u64;
                }
                say(who, format!("comparison of segment {i} ({}): {verdict}", flags(l.flags)));
            }
        }
        let len = rs.st_size as u64;
        let start = std::time::Instant::now();
        let proved = image::prove(&mapping, anchor, &mut ReadAt(read.try_clone().unwrap()), len, &mut ReadAt(mem.try_clone().unwrap()), &bounds, &mut || start.elapsed());
        say(who, format!("step image::prove: {}", match proved { Ok(n) => format!("ok, {n} bytes compared in {:?}", start.elapsed()), Err(_) => "REFUSED".to_owned() }));
        let again = read_all(&held, "maps");
        say(who, format!("step maps re-read, the anchor's mapping unchanged: {}", again.map(|m| image::anchor_mapping(&m, anchor, &bounds) == Ok(mapping)).unwrap_or(false)));
        drop(kept);
    }

    fn tool(who: &str, args: &[&str]) {
        match std::process::Command::new(args[0]).args(&args[1..]).output() {
            Ok(out) => {
                for line in String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()) {
                    say(who, format!("{} | {line}", args[..args.len() - 1].join(" ")));
                }
            }
            Err(e) => say(who, format!("{}: not run: {e}", args[0])),
        }
    }

    pub(super) fn run() {
        say("host", format!("arch {} os {}", std::env::consts::ARCH, std::env::consts::OS));
        tool("host", &["uname", "-r"]);
        let me = std::fs::read_link("/proc/self/exe").unwrap_or_default();
        let ddf = std::path::PathBuf::from(env!("CARGO_BIN_EXE_deep-diff-forge"));
        for (who, path) in [("test-binary", &me), ("deep-diff-forge", &ddf)] {
            let p = path.to_string_lossy().into_owned();
            tool(who, &["readelf", "-lW", &p]);
            tool(who, &["readelf", "-p", ".comment", &p]);
        }
        let a = anchor as fn() -> u64;
        steps("test-binary", "/proc/thread-self", Some(a as usize as u64));
        match std::process::Command::new(&ddf)
            .arg("mcp")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let dir = format!("/proc/{}", child.id());
                steps("deep-diff-forge", &dir, None);
                drop(child.stdin.take());
                let _ = child.wait();
            }
            Err(e) => say("deep-diff-forge", format!("not started: {e}")),
        }
        // The product's own answer with a handed descriptor: restart or the refusal.
        let out = std::process::Command::new("bash")
            .args(["-c", "exec 7</dev/null; \"$0\" council prepare /nonexistent-gdoor/request.json /nonexistent-gdoor/run", &ddf.to_string_lossy()])
            .output();
        match out {
            Ok(out) => say("deep-diff-forge", format!("council with fd 7 handed: exit {:?}, stderr {:?}", out.status.code(), String::from_utf8_lossy(&out.stderr).trim())),
            Err(e) => say("deep-diff-forge", format!("council not run: {e}")),
        }
        say("host", "done (this binary always exits 0)");
    }
}
