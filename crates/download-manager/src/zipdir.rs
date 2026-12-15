//! Reading a ZIP archive's table of contents from its last bytes, without the rest of the file.
//!
//! A ZIP keeps its list of files (the "central directory") at its end, after an "end of central directory" record.
//! With two small ranged requests (the last 64 KiB, then the directory itself) the app knows every file in the archive,
//! its size and where its bytes are; one file is then fetched alone (`manager/archive.rs`).
//!
//! Everything here comes from the server and is treated as hostile: every number is checked against the archive's
//! size and the limits below before it is used, names are never used as paths without
//! [`safe_parts`], and nothing is ever allocated from a size the archive gives without a cap.

use std::fmt;

/// The end record is at most this far from the end (22 bytes + a comment of at most 65535).
pub const TAIL_LEN: u64 = 22 + 65_535;
/// The largest directory read (about 500 000 files with short names).
pub const MAX_DIRECTORY: u64 = 64 * 1024 * 1024;
/// The most files listed.
pub const MAX_ENTRIES: u64 = 100_000;
/// A file's local header: 30 bytes before its name and extra field.
pub const LOCAL_HEADER_LEN: u64 = 30;
const MAX_NAME: usize = 1024;
const MAX_DEPTH: usize = 32;

const EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;

/// Why an archive cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZipError {
    /// No end record: not a ZIP (or a damaged one).
    NotZip,
    /// Spread over several files (`.z01`, `.z02`...).
    Split,
    /// More files, or a bigger list, than [`MAX_ENTRIES`] / [`MAX_DIRECTORY`].
    TooBig,
    /// A number points outside the archive, or a record is cut short.
    Damaged(&'static str),
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZipError::NotZip => f.write_str("this is not a ZIP archive"),
            ZipError::Split => f.write_str("this archive is split over several files"),
            ZipError::TooBig => f.write_str("this archive lists too many files to show"),
            ZipError::Damaged(why) => write!(f, "this archive is damaged ({why})"),
        }
    }
}

/// Where the directory is, from the end record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Directory {
    pub offset: u64,
    pub size: u64,
    pub entries: u64,
}

/// What the archive's last bytes say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tail {
    Found(Directory),
    /// A ZIP64 archive whose 64-bit end record is at this offset, before the bytes read: read 56 bytes there and give
    /// them to [`parse_zip64_end`].
    Zip64At(u64),
}

/// One file (or folder) of the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name in the archive, `/` between folders (as stored, for showing; see [`safe_parts`]).
    pub name: String,
    pub size: u64,
    pub compressed: u64,
    /// 0 stored, 8 deflate, others are not supported alone.
    pub method: u16,
    pub crc: u32,
    /// Where its local header starts.
    pub local_offset: u64,
    pub encrypted: bool,
    pub dir: bool,
}

impl Entry {
    /// Can this file be fetched alone and unpacked here?
    pub fn supported(&self) -> bool {
        !self.dir && !self.encrypted && matches!(self.method, 0 | 8)
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

fn checked(dir: Directory, end: u64) -> Result<Directory, ZipError> {
    if dir.entries > MAX_ENTRIES || dir.size > MAX_DIRECTORY {
        return Err(ZipError::TooBig);
    }
    match dir.offset.checked_add(dir.size) {
        Some(e) if e <= end => Ok(dir),
        _ => Err(ZipError::Damaged("the list of files is outside the archive")),
    }
}

/// Find the end record in `tail`, the archive's last bytes (`tail_start` is where they start, `total` its size).
pub fn parse_tail(tail: &[u8], tail_start: u64, total: u64) -> Result<Tail, ZipError> {
    if tail.len() < 22 || tail_start.checked_add(tail.len() as u64) != Some(total) {
        return Err(ZipError::NotZip);
    }
    // From the end: the last record whose comment ends exactly at the end of the file.
    let at = (0..=tail.len() - 22)
        .rev()
        .find(|&i| u32_at(tail, i) == Some(EOCD_SIG) && i + 22 + usize::from(u16_at(tail, i + 20).unwrap_or(u16::MAX)) == tail.len())
        .ok_or(ZipError::NotZip)?;
    let eocd_offset = tail_start + at as u64;
    let r = |o| u16_at(tail, at + o).unwrap_or(0);
    let (disk, cd_disk, on_disk, entries) = (r(4), r(6), r(8), r(10));
    let size = u32_at(tail, at + 12).unwrap_or(0);
    let offset = u32_at(tail, at + 16).unwrap_or(0);
    // ZIP64: the real numbers are in the 64-bit record, found through the locator just before this one.
    let zip64 = entries == u16::MAX || on_disk == u16::MAX || size == u32::MAX || offset == u32::MAX;
    if at >= 20 && u32_at(tail, at - 20) == Some(ZIP64_LOCATOR_SIG) {
        let l = at - 20;
        let (disk64, end64, disks) =
            (u32_at(tail, l + 4).unwrap_or(1), u64_at(tail, l + 8).unwrap_or(u64::MAX), u32_at(tail, l + 16).unwrap_or(0));
        if disk64 != 0 || disks > 1 {
            return Err(ZipError::Split);
        }
        if end64.checked_add(56).is_none_or(|e| e > eocd_offset - 20) {
            return Err(ZipError::Damaged("the 64-bit end record is outside the archive"));
        }
        return Ok(Tail::Zip64At(end64));
    }
    if zip64 {
        return Err(ZipError::Damaged("a 64-bit archive without its locator"));
    }
    if disk != 0 || cd_disk != 0 || on_disk != entries {
        return Err(ZipError::Split);
    }
    checked(Directory { offset: offset.into(), size: size.into(), entries: entries.into() }, eocd_offset).map(Tail::Found)
}

/// The 64-bit end record (56 bytes at the offset [`Tail::Zip64At`] gave), for an archive of `total` bytes.
pub fn parse_zip64_end(rec: &[u8], at: u64) -> Result<Directory, ZipError> {
    if u32_at(rec, 0) != Some(ZIP64_EOCD_SIG) || rec.len() < 56 {
        return Err(ZipError::Damaged("no 64-bit end record where it should be"));
    }
    let (disk, cd_disk) = (u32_at(rec, 16).unwrap_or(1), u32_at(rec, 20).unwrap_or(1));
    let (on_disk, entries) = (u64_at(rec, 24).unwrap_or(0), u64_at(rec, 32).unwrap_or(0));
    if disk != 0 || cd_disk != 0 || on_disk != entries {
        return Err(ZipError::Split);
    }
    let dir = Directory { size: u64_at(rec, 40).unwrap_or(u64::MAX), offset: u64_at(rec, 48).unwrap_or(u64::MAX), entries };
    checked(dir, at)
}

/// Code page 437, the old DOS characters, for names stored without the UTF-8 flag (bytes 0x80-0xFF).
const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü',
    '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡',
    '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨',
    '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ',
    '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

fn decode_name(raw: &[u8], utf8: bool) -> String {
    if utf8 || raw.is_ascii() {
        return String::from_utf8_lossy(raw).into_owned();
    }
    // Many tools write UTF-8 without saying so: take it when it is valid, else the old DOS characters.
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|&b| if b < 0x80 { char::from(b) } else { CP437[usize::from(b - 0x80)] }).collect(),
    }
}

/// Every file of the directory (`dir`, the bytes [`Directory`] points to).
pub fn parse_directory(buf: &[u8], expected: u64, archive_size: u64) -> Result<Vec<Entry>, ZipError> {
    let mut out = Vec::with_capacity(expected.min(MAX_ENTRIES) as usize);
    let mut at = 0usize;
    while out.len() as u64 != expected {
        if u32_at(buf, at) != Some(CENTRAL_SIG) {
            return Err(ZipError::Damaged("the list of files is cut short"));
        }
        let h = |o| u16_at(buf, at + o).ok_or(ZipError::Damaged("a file's record is cut short"));
        let w = |o| u32_at(buf, at + o).ok_or(ZipError::Damaged("a file's record is cut short"));
        let (flags, method) = (h(8)?, h(10)?);
        let crc = w(16)?;
        let (mut compressed, mut size) = (u64::from(w(20)?), u64::from(w(24)?));
        let (name_len, extra_len, comment_len) = (usize::from(h(28)?), usize::from(h(30)?), usize::from(h(32)?));
        let disk = h(34)?;
        let mut local_offset = u64::from(w(42)?);
        let name_at = at + 46;
        let raw_name = buf.get(name_at..name_at + name_len).ok_or(ZipError::Damaged("a file's name is cut short"))?;
        let extra = buf.get(name_at + name_len..name_at + name_len + extra_len).ok_or(ZipError::Damaged("a file's record is cut short"))?;
        // ZIP64 extra field: the 64-bit values of the fields set to 0xFFFFFFFF, in this order.
        let mut e = 0usize;
        while e + 4 <= extra.len() {
            let (id, len) = (u16_at(extra, e).unwrap_or(0), usize::from(u16_at(extra, e + 2).unwrap_or(0)));
            let data = extra.get(e + 4..e + 4 + len).ok_or(ZipError::Damaged("a file's extra field is cut short"))?;
            if id == 0x0001 {
                let mut p = 0usize;
                let mut next = |v: &mut u64| -> Result<(), ZipError> {
                    if *v == u64::from(u32::MAX) {
                        *v = u64_at(data, p).ok_or(ZipError::Damaged("a 64-bit size is missing"))?;
                        p += 8;
                    }
                    Ok(())
                };
                next(&mut size)?;
                next(&mut compressed)?;
                next(&mut local_offset)?;
            }
            e += 4 + len;
        }
        if disk != 0 && disk != u16::MAX {
            return Err(ZipError::Split);
        }
        if name_len == 0 || name_len > MAX_NAME {
            return Err(ZipError::Damaged("a file has no name, or a name too long"));
        }
        let start_ok = local_offset.checked_add(LOCAL_HEADER_LEN + compressed).is_some_and(|e| e <= archive_size);
        if !start_ok {
            return Err(ZipError::Damaged("a file's bytes are outside the archive"));
        }
        let name = decode_name(raw_name, flags & 0x0800 != 0).replace('\\', "/");
        let dir = name.ends_with('/');
        out.push(Entry { name, size, compressed, method, crc, local_offset, encrypted: flags & 0x0001 != 0, dir });
        at = name_at + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// Where a file's bytes start, from the 30 bytes of its local header at `local_offset`. The name and extra field
/// lengths are the local ones, which may differ from the directory's.
pub fn data_offset(header: &[u8], local_offset: u64) -> Result<u64, ZipError> {
    if u32_at(header, 0) != Some(LOCAL_SIG) {
        return Err(ZipError::Damaged("no file where the list says one is"));
    }
    let name_len = u64::from(u16_at(header, 26).ok_or(ZipError::Damaged("a file's header is cut short"))?);
    let extra_len = u64::from(u16_at(header, 28).ok_or(ZipError::Damaged("a file's header is cut short"))?);
    Ok(local_offset + LOCAL_HEADER_LEN + name_len + extra_len)
}

/// The folders and the file name of an entry, each made safe to be a single name on this computer, or `None` when the
/// name tries to leave its folder (`..`, an absolute path, a drive) or is too deep. Never a path from the archive as
/// it is.
pub fn safe_parts(name: &str) -> Option<Vec<String>> {
    if name.starts_with('/') || name.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut parts = Vec::new();
    for raw in name.split('/') {
        match raw {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        let clean = path_safety::sanitize_filename(raw);
        if clean.is_empty() || path_safety::check_component(&clean).is_err() {
            return None;
        }
        parts.push(clean);
    }
    (!parts.is_empty() && parts.len() <= MAX_DEPTH).then_some(parts)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A ZIP written here, byte by byte: `(name, data, deflate)` for each file. Returns the archive.
    pub fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in files {
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let body = if *deflate {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let n = name.as_bytes();
            let common = |v: &mut Vec<u8>| {
                v.extend_from_slice(&20u16.to_le_bytes());
                v.extend_from_slice(&0x0800u16.to_le_bytes());
                v.extend_from_slice(&method.to_le_bytes());
                v.extend_from_slice(&[0; 4]);
                v.extend_from_slice(&crc.sum().to_le_bytes());
                v.extend_from_slice(&(body.len() as u32).to_le_bytes());
                v.extend_from_slice(&(data.len() as u32).to_le_bytes());
                v.extend_from_slice(&(n.len() as u16).to_le_bytes());
                v.extend_from_slice(&0u16.to_le_bytes());
            };
            out.extend_from_slice(&LOCAL_SIG.to_le_bytes());
            common(&mut out);
            out.extend_from_slice(n);
            out.extend_from_slice(&body);
            central.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            common(&mut central);
            central.extend_from_slice(&[0; 6]); // comment length, disk, internal attributes
            central.extend_from_slice(&0u32.to_le_bytes()); // external attributes
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(n);
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn read_all(z: &[u8]) -> Result<Vec<Entry>, ZipError> {
        let total = z.len() as u64;
        let start = total.saturating_sub(TAIL_LEN);
        match parse_tail(&z[start as usize..], start, total)? {
            Tail::Found(d) => parse_directory(&z[d.offset as usize..(d.offset + d.size) as usize], d.entries, total),
            Tail::Zip64At(at) => {
                let d = parse_zip64_end(&z[at as usize..at as usize + 56], at)?;
                parse_directory(&z[d.offset as usize..(d.offset + d.size) as usize], d.entries, total)
            }
        }
    }

    #[test]
    fn lists_every_file_with_its_size_and_where_its_bytes_are() {
        let big = vec![7u8; 100_000];
        let z = zip(&[("docs/readme.txt", b"hello", false), ("data/big.bin", &big, true), ("data/", b"", false)]);
        let e = read_all(&z).unwrap();
        assert_eq!(e.len(), 3);
        assert_eq!((e[0].name.as_str(), e[0].size, e[0].compressed, e[0].method), ("docs/readme.txt", 5, 5, 0));
        assert_eq!((e[1].size, e[1].method), (100_000, 8));
        assert!(e[1].compressed < 1000, "deflated");
        assert!(e[2].dir && !e[2].supported());
        assert!(e[0].supported() && e[1].supported());
        let header = &z[e[1].local_offset as usize..e[1].local_offset as usize + 30];
        let at = data_offset(header, e[1].local_offset).unwrap();
        let mut inflated = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::DeflateDecoder::new(&z[at as usize..(at + e[1].compressed) as usize]), &mut inflated)
            .unwrap();
        assert_eq!(inflated, big);
    }

    #[test]
    fn finds_the_end_behind_a_comment_and_refuses_what_is_not_a_zip() {
        let mut z = zip(&[("a.txt", b"x", false)]);
        let n = z.len();
        z[n - 2..].copy_from_slice(&5u16.to_le_bytes());
        z.extend_from_slice(b"hello");
        assert_eq!(read_all(&z).unwrap().len(), 1);
        assert_eq!(read_all(b"just some text that is long enough to be read").unwrap_err(), ZipError::NotZip);
        assert_eq!(parse_tail(&z[1..], 0, z.len() as u64).unwrap_err(), ZipError::NotZip, "the bytes must end the file");
    }

    #[test]
    fn numbers_pointing_outside_the_archive_are_refused() {
        let z = zip(&[("a.txt", b"hello", false)]);
        let n = z.len();
        let mut bad = z.clone();
        bad[n - 6..n - 2].copy_from_slice(&(n as u32).to_le_bytes()); // the directory starts after the end
        assert!(matches!(read_all(&bad), Err(ZipError::Damaged(_))));
        let mut many = z.clone();
        many[n - 12..n - 10].copy_from_slice(&5u16.to_le_bytes());
        many[n - 14..n - 12].copy_from_slice(&5u16.to_le_bytes()); // says 5 files, holds 1
        assert!(matches!(read_all(&many), Err(ZipError::Damaged(_))));
        let mut split = z.clone();
        split[n - 18..n - 16].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(read_all(&split).unwrap_err(), ZipError::Split);
        let mut huge = z;
        huge[n - 10..n - 6].copy_from_slice(&u32::MAX.to_le_bytes());
        huge[n - 6..n - 2].copy_from_slice(&0u32.to_le_bytes());
        assert!(read_all(&huge).is_err(), "a directory bigger than the cap is never read");
    }

    #[test]
    fn a_file_whose_bytes_would_be_outside_the_archive_is_refused() {
        let z = zip(&[("a.txt", b"hello", false)]);
        let total = z.len() as u64;
        let d = match parse_tail(&z, 0, total).unwrap() {
            Tail::Found(d) => d,
            Tail::Zip64At(_) => unreachable!(),
        };
        let mut dir = z[d.offset as usize..(d.offset + d.size) as usize].to_vec();
        dir[20..24].copy_from_slice(&u32::MAX.to_le_bytes()); // compressed size: 4 GB
        assert!(matches!(parse_directory(&dir, 1, total), Err(ZipError::Damaged(_))));
    }

    #[test]
    fn names_never_leave_their_folder() {
        assert_eq!(safe_parts("docs/readme.txt"), Some(vec!["docs".into(), "readme.txt".into()]));
        assert_eq!(safe_parts("./a//b.txt"), Some(vec!["a".into(), "b.txt".into()]));
        for bad in ["../evil.exe", "a/../../evil", "/etc/passwd", "C:/Windows/x.dll", "c:evil", "", "/", "a/.."] {
            assert_eq!(safe_parts(bad), None, "{bad}");
        }
        let deep = vec!["d"; 40].join("/");
        assert_eq!(safe_parts(&deep), None);
        let p = safe_parts("con/aux.txt");
        assert!(p.is_none() || p.unwrap().iter().all(|x| path_safety::check_component(x).is_ok()), "reserved names never pass");
    }

    #[test]
    fn old_dos_names_are_read_and_utf8_names_kept() {
        assert_eq!(decode_name(&[b'c', b'a', b'f', 0x82], false), "café");
        assert_eq!(decode_name("日本.txt".as_bytes(), false), "日本.txt");
        assert_eq!(decode_name("日本.txt".as_bytes(), true), "日本.txt");
    }

    #[test]
    fn a_zip64_archive_is_read_through_its_locator() {
        // One stored file, then a ZIP64 end record, its locator and an end record full of 0xFF.
        let mut z = zip(&[("big.bin", b"abc", false)]);
        let n = z.len();
        let (cd_size, cd_offset) = (u32_at(&z, n - 10).unwrap() as u64, u32_at(&z, n - 6).unwrap() as u64);
        z.truncate(n - 22);
        let rec_at = z.len() as u64;
        z.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
        z.extend_from_slice(&44u64.to_le_bytes());
        z.extend_from_slice(&[45, 0, 45, 0]);
        z.extend_from_slice(&[0; 8]);
        z.extend_from_slice(&1u64.to_le_bytes());
        z.extend_from_slice(&1u64.to_le_bytes());
        z.extend_from_slice(&cd_size.to_le_bytes());
        z.extend_from_slice(&cd_offset.to_le_bytes());
        z.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&rec_at.to_le_bytes());
        z.extend_from_slice(&1u32.to_le_bytes());
        z.extend_from_slice(&EOCD_SIG.to_le_bytes());
        z.extend_from_slice(&[0xFF; 16]);
        z.extend_from_slice(&0u16.to_le_bytes());
        let e = read_all(&z).unwrap();
        assert_eq!((e.len(), e[0].name.as_str(), e[0].size), (1, "big.bin", 3));
    }
}
