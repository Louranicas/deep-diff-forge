//! The restart's proof that the kernel's handle of this process's executable is the file that
//! backs its live code (lane GDOOR ruling 1, Part L; Vesper's answers 3, 3a and 3b on lane PDOOR,
//! "bounded live-image equivalence"): the one private, executable, file-backed mapping of
//! `/proc/thread-self/maps` that contains an out-of-line function of this module is found (its
//! path text is neither parsed nor used); the executable's ELF header and program-header table are
//! read by a small, bounded parser that never panics; and every loadable segment the program does
//! not write (`PT_LOAD` without `PF_W`) is compared byte for byte, in bounded chunks, between the
//! file and the live process. Writable segments are not compared: relocation and the program's own
//! writes make their live bytes differ from the file. One compared segment that begins at file
//! offset 0 must hold the whole ELF header and program-header table, and the executable segment
//! that holds the anchor must be compared; no number of segments or bytes is required beyond that
//! (lane GDOOR ruling 2, Vesper's answer 4: a linker may give one read-only executable segment).
//!
//! Everything here is pure over its inputs ([`At`] sources, a clock): the reading of procfs and
//! the handles are the caller's ([`super::bound_image`]), so each rule has its own member on given
//! bytes. A shortfall of any kind is [`Unproven`]; nothing is retried and nothing of the bytes,
//! addresses, identities or paths leaves this module.

use std::time::Duration;

/// The proof's one answer when it cannot hold: no detail leaves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unproven;

/// The bounds of one proof: exceeding one is [`Unproven`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ImageBounds {
    /// Bytes of one reading of `maps`.
    pub(super) maps_bytes: usize,
    /// Lines of one reading of `maps`.
    pub(super) maps_lines: usize,
    /// Program headers in the executable's table.
    pub(super) program_headers: u16,
    /// Bytes compared in all (the restart-image byte ceiling).
    pub(super) image_bytes: u64,
    /// Bytes read from each source at a time.
    pub(super) chunk: usize,
    /// Wall time of the whole proof, checked after each chunk.
    pub(super) time: Duration,
}

/// The restart-image byte ceiling: the lane's number (ruling 1, Part L).
/// Its basis, measured on 2026-12-14: the release build of the CLI holds 9,006,340 bytes in its
/// loadable segments the program does not write, the debug build the tests run 20,748,256; 64 MiB
/// is about 7 times the release build and 3 times the debug one.
pub(super) const IMAGE_BYTES: u64 = 64 << 20;

/// The proof's bounds; its time is the reading's five seconds.
pub(super) const IMAGE_BOUNDS: ImageBounds = ImageBounds {
    maps_bytes: 4 << 20,
    maps_lines: 65_536,
    program_headers: 256,
    image_bytes: IMAGE_BYTES,
    chunk: 64 << 10,
    time: Duration::from_secs(5),
};

/// One line of `maps`, its path text not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mapping {
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) offset: u64,
    /// The device field as `maps` prints it (major, minor). Recorded for a member's record only:
    /// it is no part of the proof (Vesper's answer 3b: on btrfs it differs from the handle's).
    pub(super) device: (u64, u64),
    pub(super) inode: u64,
    executable: bool,
    private: bool,
}

/// A source read at an offset: the executable's handle (a file offset) or the live process's
/// `mem` (an address).
pub(super) trait At {
    /// Read into `buf` at `offset`; the count read, 0 at the end.
    fn at(&mut self, buf: &mut [u8], offset: u64) -> std::io::Result<usize>;
}

/// `buf` filled from `source` at `offset`: a short read, an error or an offset past `u64` is
/// [`Unproven`].
fn fill(source: &mut impl At, buf: &mut [u8], offset: u64) -> Result<(), Unproven> {
    let mut done = 0;
    while done < buf.len() {
        let at = offset
            .checked_add(u64::try_from(done).map_err(|_| Unproven)?)
            .ok_or(Unproven)?;
        let rest = buf.get_mut(done..).ok_or(Unproven)?;
        match source.at(rest, at) {
            Ok(0) | Err(_) => return Err(Unproven),
            Ok(count) => done = done.checked_add(count).ok_or(Unproven)?,
        }
    }
    Ok(())
}

/// One `maps` line's first five fields; anything else is `None`.
fn mapping(line: &[u8]) -> Option<Mapping> {
    let line = std::str::from_utf8(line).ok()?;
    let mut fields = line.split(' ').filter(|field| !field.is_empty());
    let (range, perms, offset, device, inode) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    let hex = |text: &str| {
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u64::from_str_radix(text, 16).ok())
            .flatten()
    };
    let (start, end) = range.split_once('-')?;
    let (major, minor) = device.split_once(':')?;
    let perms = perms.as_bytes();
    let found = Mapping {
        start: hex(start)?,
        end: hex(end)?,
        offset: hex(offset)?,
        device: (hex(major)?, hex(minor)?),
        inode: (!inode.is_empty() && inode.bytes().all(|b| b.is_ascii_digit()))
            .then(|| inode.parse().ok())
            .flatten()?,
        executable: *perms.get(2)? == b'x',
        private: *perms.get(3)? == b'p',
    };
    (perms.len() == 4 && found.start < found.end).then_some(found)
}

/// The one mapping of `maps` that contains `anchor`, if it is private, executable and file
/// backed (a nonzero inode), every line of `maps` is well formed and `maps` is inside `bounds`.
pub(super) fn anchor_mapping(
    maps: &[u8],
    anchor: u64,
    bounds: &ImageBounds,
) -> Result<Mapping, Unproven> {
    if maps.len() > bounds.maps_bytes || maps.last() != Some(&b'\n') {
        return Err(Unproven);
    }
    let mut found = None;
    for (count, line) in maps.split(|b| *b == b'\n').enumerate() {
        if count >= bounds.maps_lines {
            return Err(Unproven);
        }
        if line.is_empty() {
            continue;
        }
        let line = mapping(line).ok_or(Unproven)?;
        if line.start <= anchor && anchor < line.end {
            if found.is_some() {
                return Err(Unproven);
            }
            found = Some(line);
        }
    }
    let found = found.ok_or(Unproven)?;
    if found.executable && found.private && found.inode != 0 {
        Ok(found)
    } else {
        Err(Unproven)
    }
}

/// `PT_LOAD`, `PF_X`, `PF_W`, `ET_EXEC`, `ET_DYN`.
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
/// The ELF header and one program header of the 64-bit class.
const HEADER: usize = 64;
const PROGRAM_HEADER: usize = 56;

/// One loadable segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Load {
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

/// Native-endian numbers out of `bytes` at `at`; `None` past the end.
fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(if cfg!(target_endian = "little") {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if cfg!(target_endian = "little") {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}
fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    let raw: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(if cfg!(target_endian = "little") {
        u64::from_le_bytes(raw)
    } else {
        u64::from_be_bytes(raw)
    })
}

/// The executable's type, its loadable segments and the end of its headers (the ELF header and
/// the program-header table: `e_phoff + e_phnum * e_phentsize`, or the header's own 64 bytes if
/// that is less), from its ELF header and program-header table: the native class (64-bit only)
/// and byte order, version 1, `ET_EXEC` or `ET_DYN`, a table inside the file and inside `bounds`,
/// segments that each lie inside the file, are no larger in the file than in memory, rise in
/// address without overlapping, and at least one executable.
fn parse(
    file: &mut impl At,
    len: u64,
    bounds: &ImageBounds,
) -> Result<(u16, Vec<Load>, u64), Unproven> {
    if !cfg!(target_pointer_width = "64") {
        return Err(Unproven);
    }
    let mut header = [0_u8; HEADER];
    if len < HEADER as u64 {
        return Err(Unproven);
    }
    fill(file, &mut header, 0)?;
    let order = if cfg!(target_endian = "little") { 1 } else { 2 };
    let kind = u16_at(&header, 16).ok_or(Unproven)?;
    let table = u64_at(&header, 32).ok_or(Unproven)?;
    let entry_size = u16_at(&header, 54).ok_or(Unproven)?;
    let entries = u16_at(&header, 56).ok_or(Unproven)?;
    let well_formed = header.get(..4) == Some(b"\x7fELF".as_slice())
        && header.get(4) == Some(&2)
        && header.get(5) == Some(&order)
        && header.get(6) == Some(&1)
        && u32_at(&header, 20) == Some(1)
        && (kind == ET_EXEC || kind == ET_DYN)
        && usize::from(entry_size) == PROGRAM_HEADER
        && entries != 0
        && entries <= bounds.program_headers;
    if !well_formed {
        return Err(Unproven);
    }
    let size = usize::from(entries)
        .checked_mul(PROGRAM_HEADER)
        .ok_or(Unproven)?;
    let table_end = table
        .checked_add(u64::try_from(size).map_err(|_| Unproven)?)
        .ok_or(Unproven)?;
    if table_end > len {
        return Err(Unproven);
    }
    let mut headers = vec![0_u8; size];
    fill(file, &mut headers, table)?;
    let mut loads: Vec<Load> = Vec::new();
    for entry in headers.as_chunks::<PROGRAM_HEADER>().0 {
        if u32_at(entry, 0).ok_or(Unproven)? != PT_LOAD {
            continue;
        }
        let load = Load {
            flags: u32_at(entry, 4).ok_or(Unproven)?,
            offset: u64_at(entry, 8).ok_or(Unproven)?,
            vaddr: u64_at(entry, 16).ok_or(Unproven)?,
            filesz: u64_at(entry, 32).ok_or(Unproven)?,
            memsz: u64_at(entry, 40).ok_or(Unproven)?,
        };
        let in_file = load.offset.checked_add(load.filesz).ok_or(Unproven)? <= len;
        let end = load.vaddr.checked_add(load.memsz).ok_or(Unproven)?;
        let after_the_last = loads.last().is_none_or(|last| {
            last.vaddr
                .checked_add(last.memsz)
                .is_some_and(|last_end| last_end <= load.vaddr)
        });
        if !in_file || load.filesz > load.memsz || end < load.vaddr || !after_the_last {
            return Err(Unproven);
        }
        loads.push(load);
    }
    if loads.iter().any(|load| load.flags & PF_X != 0) {
        Ok((kind, loads, table_end.max(HEADER as u64)))
    } else {
        Err(Unproven)
    }
}

/// The proof: the executable `file` (`len` bytes) is the file behind `mapping`, the one that holds
/// `anchor`, in the live process `mem`. Its load bias comes from the executable segment that
/// corresponds to `mapping` (exactly one; `0` for `ET_EXEC`), which must hold `anchor`; then every
/// nonempty segment without `PF_W` is compared exactly, no more than `bounds.image_bytes` in all,
/// `elapsed` checked after each chunk. Among the compared segments must be the anchor's and one
/// that begins at file offset 0 and holds the whole of the headers (Vesper's answer 4, conditions 1
/// to 5: no minimum count of segments or bytes). Returns the bytes compared.
pub(super) fn prove(
    mapping: &Mapping,
    anchor: u64,
    file: &mut impl At,
    len: u64,
    mem: &mut impl At,
    bounds: &ImageBounds,
    elapsed: &mut dyn FnMut() -> Duration,
) -> Result<u64, Unproven> {
    let (kind, loads, headers) = parse(file, len, bounds)?;
    let span = mapping.end.checked_sub(mapping.start).ok_or(Unproven)?;
    let mapped_end = mapping.offset.checked_add(span).ok_or(Unproven)?;
    let mut bias = None;
    let mut anchor_load = None;
    for (index, load) in loads.iter().enumerate() {
        let load_end = load.offset.checked_add(load.filesz).ok_or(Unproven)?;
        if load.flags & PF_X == 0 || load.offset >= mapped_end || load_end <= mapping.offset {
            continue;
        }
        let here = i128::from(mapping.start) + i128::from(load.offset)
            - i128::from(load.vaddr)
            - i128::from(mapping.offset);
        let here = u64::try_from(here).map_err(|_| Unproven)?;
        let first = here.checked_add(load.vaddr).ok_or(Unproven)?;
        let last = first.checked_add(load.filesz).ok_or(Unproven)?;
        if anchor_load.is_some() || !(first <= anchor && anchor < last) {
            return Err(Unproven);
        }
        bias = Some(here);
        anchor_load = Some(index);
    }
    let (Some(bias), Some(anchor_load)) = (bias, anchor_load) else {
        return Err(Unproven);
    };
    if kind == ET_EXEC && bias != 0 {
        return Err(Unproven);
    }
    let compared: Vec<(usize, &Load)> = loads
        .iter()
        .enumerate()
        .filter(|(_, load)| load.flags & PF_W == 0 && load.filesz > 0)
        .collect();
    let mut total: u64 = 0;
    for (_, load) in &compared {
        total = total.checked_add(load.filesz).ok_or(Unproven)?;
    }
    if !compared.iter().any(|(index, _)| *index == anchor_load)
        || !compared
            .iter()
            .any(|(_, load)| load.offset == 0 && load.filesz >= headers)
        || total == 0
        || total > bounds.image_bytes
    {
        return Err(Unproven);
    }
    let chunk = bounds.chunk.max(1);
    let (mut theirs, mut ours) = (vec![0_u8; chunk], vec![0_u8; chunk]);
    for (_, load) in compared {
        let live = bias.checked_add(load.vaddr).ok_or(Unproven)?;
        let mut done: u64 = 0;
        while done < load.filesz {
            let step =
                usize::try_from((load.filesz - done).min(chunk as u64)).map_err(|_| Unproven)?;
            let (file_part, live_part) = (
                theirs.get_mut(..step).ok_or(Unproven)?,
                ours.get_mut(..step).ok_or(Unproven)?,
            );
            fill(
                file,
                file_part,
                load.offset.checked_add(done).ok_or(Unproven)?,
            )?;
            fill(mem, live_part, live.checked_add(done).ok_or(Unproven)?)?;
            if file_part != live_part || elapsed() > bounds.time {
                return Err(Unproven);
            }
            done += step as u64;
        }
    }
    Ok(total)
}

/// The executable's load layout as one line (a test's record only, read on the hosted runners:
/// lane GDOOR ruling 2): its type, then each `PT_LOAD` as index, `R`/`W`/`X`, file offset and file
/// size, then the indexes compared and the end of the headers. `None` where [`parse`] refuses.
#[cfg(test)]
pub(super) fn layout(file: &mut impl At, len: u64, bounds: &ImageBounds) -> Option<String> {
    use std::fmt::Write as _;
    let (kind, loads, headers) = parse(file, len, bounds).ok()?;
    let mut line = String::from(if kind == ET_EXEC { "ET_EXEC" } else { "ET_DYN" });
    let mut compared = Vec::new();
    for (index, load) in loads.iter().enumerate() {
        let read = if load.flags & 4 == 0 { '-' } else { 'R' };
        let write = if load.flags & PF_W == 0 { '-' } else { 'W' };
        let run = if load.flags & PF_X == 0 { '-' } else { 'X' };
        write!(
            line,
            " [{index}]{read}{write}{run}@{:#x}+{:#x}",
            load.offset, load.filesz
        )
        .ok()?;
        if load.flags & PF_W == 0 && load.filesz > 0 {
            compared.push(index.to_string());
        }
    }
    write!(
        line,
        " compared=[{}] headers-end={headers:#x}",
        compared.join(",")
    )
    .ok()?;
    Some(line)
}
