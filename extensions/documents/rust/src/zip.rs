use crate::cli::{MIB, Options};
use crate::control::check_control;
use crate::error::{Failure, Result};
use crate::util::{py_len, py_repr_str, take_chars};
use base64::Engine;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{Cursor, Read};

const MAX_CENTRAL_DIRECTORY: u64 = 8 * MIB;
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
const MAX_EXTRACT_VERSION: u8 = 63;

const CP437_HIGH: [u16; 128] = [
    0xc7, 0xfc, 0xe9, 0xe2, 0xe4, 0xe0, 0xe5, 0xe7, 0xea, 0xeb, 0xe8, 0xef, 0xee, 0xec, 0xc4, 0xc5,
    0xc9, 0xe6, 0xc6, 0xf4, 0xf6, 0xf2, 0xfb, 0xf9, 0xff, 0xd6, 0xdc, 0xa2, 0xa3, 0xa5, 0x20a7,
    0x192, 0xe1, 0xed, 0xf3, 0xfa, 0xf1, 0xd1, 0xaa, 0xba, 0xbf, 0x2310, 0xac, 0xbd, 0xbc, 0xa1,
    0xab, 0xbb, 0x2591, 0x2592, 0x2593, 0x2502, 0x2524, 0x2561, 0x2562, 0x2556, 0x2555, 0x2563,
    0x2551, 0x2557, 0x255d, 0x255c, 0x255b, 0x2510, 0x2514, 0x2534, 0x252c, 0x251c, 0x2500, 0x253c,
    0x255e, 0x255f, 0x255a, 0x2554, 0x2569, 0x2566, 0x2560, 0x2550, 0x256c, 0x2567, 0x2568, 0x2564,
    0x2565, 0x2559, 0x2558, 0x2552, 0x2553, 0x256b, 0x256a, 0x2518, 0x250c, 0x2588, 0x2584, 0x258c,
    0x2590, 0x2580, 0x3b1, 0xdf, 0x393, 0x3c0, 0x3a3, 0x3c3, 0xb5, 0x3c4, 0x3a6, 0x398, 0x3a9,
    0x3b4, 0x221e, 0x3c6, 0x3b5, 0x2229, 0x2261, 0xb1, 0x2265, 0x2264, 0x2320, 0x2321, 0xf7,
    0x2248, 0xb0, 0x2219, 0xb7, 0x221a, 0x207f, 0xb2, 0x25a0, 0xa0,
];

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xedb88320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = make_crc_table();

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffffffffu32;
    for &byte in data {
        let idx = ((crc ^ byte as u32) & 0xff) as usize;
        crc = CRC_TABLE[idx] ^ (crc >> 8);
    }
    crc ^ 0xffffffff
}

fn decode_cp437(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            let cp = CP437_HIGH[(b - 0x80) as usize] as u32;
            out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
        }
    }
    out
}

fn sanitize_filename(name: &str) -> String {
    if let Some(pos) = name.find('\0') {
        name[..pos].to_string()
    } else {
        name.to_string()
    }
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    data.get(offset..offset + 8)
        .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

#[derive(Clone)]
pub struct ZipEntry {
    pub orig_filename: String,
    pub filename: String,
    pub flag_bits: u16,
    pub compress_type: u16,
    pub crc: u32,
    pub compress_size: u64,
    pub file_size: u64,
    pub external_attr: u32,
    pub header_offset: i128,
    pub end_offset: Option<i128>,
}

struct EndRec {
    entries_total: u64,
    cd_size: u64,
    cd_offset: u64,
    location: i128,
}

fn bad_zip(reason: impl Into<String>) -> Failure {
    Failure::new(
        "invalid_archive",
        format!("unreadable ZIP: {}", reason.into()),
    )
}

fn endrec_from_basic(record: &[u8], location: i128) -> Option<EndRec> {
    if record.len() < 22 {
        return None;
    }
    Some(EndRec {
        entries_total: read_u16(record, 10)? as u64,
        cd_size: read_u32(record, 12)? as u64,
        cd_offset: read_u32(record, 16)? as u64,
        location,
    })
}

fn endrec64(data: &[u8], eocd_location: i128, mut endrec: EndRec) -> Result<EndRec> {
    let mut offset = eocd_location - 20;
    if offset < 0 {
        return Ok(endrec);
    }
    let locator_pos = offset as usize;
    let locator = match data.get(locator_pos..locator_pos + 20) {
        Some(v) => v,
        None => return Err(bad_zip("Unknown I/O error")),
    };
    if &locator[0..4] != b"PK\x06\x07" {
        return Ok(endrec);
    }
    let diskno = read_u32(locator, 4).unwrap_or(0);
    let reloff = read_u64(locator, 8).unwrap_or(0);
    let disks = read_u32(locator, 16).unwrap_or(0);
    if diskno != 0 || disks > 1 {
        return Err(bad_zip(
            "zipfiles that span multiple disks are not supported",
        ));
    }
    offset -= 56;
    if reloff as i128 > offset {
        return Err(bad_zip("Corrupt zip64 end of central directory locator"));
    }
    let read_record = |pos: i128| -> Result<&[u8]> {
        if pos < 0 {
            return Err(bad_zip("Unknown I/O error"));
        }
        let p = pos as usize;
        data.get(p..p + 56)
            .ok_or_else(|| bad_zip("Unknown I/O error"))
    };
    let reloff_i = reloff as i128;
    let mut extrasz = offset - reloff_i;
    let mut record_pos = reloff_i;
    let mut record = read_record(record_pos)?;
    if !record.starts_with(b"PK\x06\x06") && reloff_i != offset {
        record_pos = offset;
        extrasz = 0;
        record = read_record(record_pos)?;
    }
    if !record.starts_with(b"PK\x06\x06") {
        return Err(bad_zip("Zip64 end of central directory record not found"));
    }
    let sz = read_u64(record, 4).unwrap_or(0);
    let dircount2 = read_u64(record, 32).unwrap_or(0);
    let dirsize = read_u64(record, 40).unwrap_or(0);
    let diroffset = read_u64(record, 48).unwrap_or(0);
    let sum = diroffset
        .checked_add(dirsize)
        .ok_or_else(|| bad_zip("Corrupt zip64 end of central directory record"))?;
    if sum as i128 != reloff_i {
        return Err(bad_zip("Corrupt zip64 end of central directory record"));
    }
    let expected_size = 56i128 + extrasz;
    if sz as i128 + 12 != expected_size {
        return Err(bad_zip("Corrupt zip64 end of central directory record"));
    }
    endrec.entries_total = dircount2;
    endrec.cd_size = dirsize;
    endrec.cd_offset = diroffset;
    endrec.location = offset - extrasz;
    Ok(endrec)
}

fn find_endrec(data: &[u8]) -> Result<Option<EndRec>> {
    let filesize = data.len();
    if filesize >= 22 {
        let tail = &data[filesize - 22..];
        if &tail[0..4] == b"PK\x05\x06" && tail[20] == 0 && tail[21] == 0 {
            let loc = (filesize - 22) as i128;
            if let Some(endrec) = endrec_from_basic(tail, loc) {
                return endrec64(data, loc, endrec).map(Some);
            }
        }
    }
    let max_comment_start = filesize.saturating_sub(65535 + 22);
    let window = &data[max_comment_start..];
    let sig = b"PK\x05\x06";
    if let Some(pos) = window.windows(4).rposition(|w| w == sig) {
        if pos + 22 > window.len() {
            return Ok(None);
        }
        let rec = &window[pos..pos + 22];
        let location = (max_comment_start + pos) as i128;
        if let Some(endrec) = endrec_from_basic(rec, location) {
            return endrec64(data, location, endrec).map(Some);
        }
    }
    Ok(None)
}

pub struct Archive<'a> {
    data: &'a [u8],
    pub entries: Vec<ZipEntry>,
    by_name: HashMap<String, Vec<usize>>,
    max_member_bytes: u64,
    max_total_bytes: u64,
    max_ratio: u64,
    spent: u64,
}

impl<'a> Archive<'a> {
    pub fn new(data: &'a [u8], opts: &Options) -> Result<Self> {
        let endrec = match find_endrec(data)? {
            Some(record) => record,
            None => {
                return Err(Failure::new("invalid_archive", "not a ZIP archive"));
            }
        };
        if endrec.cd_size > MAX_CENTRAL_DIRECTORY || endrec.entries_total > opts.max_entries {
            return Err(Failure::limit("ZIP central directory has too many entries"));
        }
        let concat = endrec.location - endrec.cd_size as i128 - endrec.cd_offset as i128;
        let start_dir = endrec.cd_offset as i128 + concat;
        if start_dir < 0 {
            return Err(bad_zip("Bad offset for central directory"));
        }
        let start_usize =
            usize::try_from(start_dir).map_err(|_| bad_zip("Bad offset for central directory"))?;
        let size_cd_usize =
            usize::try_from(endrec.cd_size).map_err(|_| bad_zip("Truncated central directory"))?;
        let end_cd = start_usize
            .checked_add(size_cd_usize)
            .ok_or_else(|| bad_zip("Truncated central directory"))?;
        if end_cd > data.len() {
            if size_cd_usize == 0 && start_usize <= data.len() {
            } else {
                return Err(bad_zip("Truncated central directory"));
            }
        }
        let central: &[u8] = if size_cd_usize == 0 {
            &[]
        } else {
            &data[start_usize..end_cd]
        };
        let mut entries: Vec<ZipEntry> = Vec::new();
        let mut total = 0usize;
        while total < size_cd_usize {
            if total + 46 > central.len() {
                return Err(bad_zip("Truncated central directory"));
            }
            let header = &central[total..total + 46];
            if &header[0..4] != b"PK\x01\x02" {
                return Err(bad_zip("Bad magic number for central directory"));
            }
            let extract_version = header[6];
            if extract_version > MAX_EXTRACT_VERSION {
                return Err(bad_zip(format!(
                    "zip file version {:.1}",
                    extract_version as f32 / 10.0
                )));
            }
            let flag_bits = read_u16(header, 8).unwrap_or(0);
            let compress_type = read_u16(header, 10).unwrap_or(0);
            let crc = read_u32(header, 16).unwrap_or(0);
            let mut compress_size = read_u32(header, 20).unwrap_or(0) as u64;
            let mut file_size = read_u32(header, 24).unwrap_or(0) as u64;
            let filename_len = read_u16(header, 28).unwrap_or(0) as usize;
            let extra_len = read_u16(header, 30).unwrap_or(0) as usize;
            let comment_len = read_u16(header, 32).unwrap_or(0) as usize;
            let external_attr = read_u32(header, 38).unwrap_or(0);
            let mut header_offset = read_u32(header, 42).unwrap_or(0) as u64;
            let entry_len = 46usize
                .checked_add(filename_len)
                .and_then(|v| v.checked_add(extra_len))
                .and_then(|v| v.checked_add(comment_len))
                .ok_or_else(|| bad_zip("Truncated central directory"))?;
            if total + entry_len > central.len() {
                return Err(bad_zip("Truncated central directory"));
            }
            let filename_bytes = &central[total + 46..total + 46 + filename_len];
            let extra_bytes =
                &central[total + 46 + filename_len..total + 46 + filename_len + extra_len];
            let decoded = if flag_bits & 0x800 != 0 {
                match std::str::from_utf8(filename_bytes) {
                    Ok(v) => v.to_string(),
                    Err(_) => return Err(bad_zip("invalid utf-8 filename")),
                }
            } else {
                decode_cp437(filename_bytes)
            };
            let orig_filename = decoded;
            let mut filename = sanitize_filename(&orig_filename);
            let orig_crc = crc32(filename_bytes);
            let mut extra = extra_bytes;
            while extra.len() >= 4 {
                let tp = read_u16(extra, 0).unwrap_or(0);
                let ln = read_u16(extra, 2).unwrap_or(0) as usize;
                if ln + 4 > extra.len() {
                    return Err(bad_zip(format!("Corrupt extra field {tp:04x} (size={ln})")));
                }
                let payload = &extra[4..4 + ln];
                if tp == 0x0001 {
                    let mut cursor = 0usize;
                    if file_size == 0xffff_ffff {
                        if payload.len() < cursor + 8 {
                            return Err(bad_zip("Corrupt zip64 extra field. File size not found."));
                        }
                        file_size = read_u64(payload, cursor).unwrap_or(0);
                        cursor += 8;
                    }
                    if compress_size == 0xffff_ffff {
                        if payload.len() < cursor + 8 {
                            return Err(bad_zip(
                                "Corrupt zip64 extra field. Compress size not found.",
                            ));
                        }
                        compress_size = read_u64(payload, cursor).unwrap_or(0);
                        cursor += 8;
                    }
                    if header_offset == 0xffff_ffff {
                        if payload.len() < cursor + 8 {
                            return Err(bad_zip(
                                "Corrupt zip64 extra field. Header offset not found.",
                            ));
                        }
                        header_offset = read_u64(payload, cursor).unwrap_or(0);
                    }
                } else if tp == 0x7075 {
                    if payload.len() < 5 {
                        return Err(bad_zip("Corrupt unicode path extra field (0x7075)"));
                    }
                    let version = payload[0];
                    let name_crc = read_u32(payload, 1).unwrap_or(0);
                    if version == 1 && name_crc == orig_crc {
                        match std::str::from_utf8(&payload[5..]) {
                            Ok(name) => {
                                if !name.is_empty() {
                                    filename = sanitize_filename(name);
                                }
                            }
                            Err(_) => {
                                return Err(bad_zip(
                                    "Corrupt unicode path extra field (0x7075): invalid utf-8 bytes",
                                ));
                            }
                        }
                    }
                }
                extra = &extra[ln + 4..];
            }
            let offset_adjusted = header_offset as i128 + concat;
            entries.push(ZipEntry {
                orig_filename,
                filename,
                flag_bits,
                compress_type,
                crc,
                compress_size,
                file_size,
                external_attr,
                header_offset: offset_adjusted,
                end_offset: None,
            });
            total += entry_len;
        }
        if entries.len() as u64 > opts.max_entries {
            return Err(Failure::limit(format!(
                "ZIP has more than {} entries",
                opts.max_entries
            )));
        }
        let mut sorted_indices: Vec<usize> = (0..entries.len()).collect();
        sorted_indices.sort_by_key(|&idx| entries[idx].header_offset);
        let mut end_offset = start_dir;
        for &idx in sorted_indices.iter().rev() {
            entries[idx].end_offset = Some(end_offset);
            end_offset = entries[idx].header_offset;
        }
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            by_name
                .entry(entry.orig_filename.clone())
                .or_default()
                .push(idx);
        }
        Ok(Self {
            data,
            entries,
            by_name,
            max_member_bytes: opts.max_member_bytes,
            max_total_bytes: opts.max_total_bytes,
            max_ratio: opts.max_ratio,
            spent: 0,
        })
    }

    pub fn has(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    pub fn read(&mut self, name: &str) -> Result<Vec<u8>> {
        check_control()?;
        let found = match self.by_name.get(name) {
            Some(v) => v,
            None => {
                return Err(Failure::new(
                    "not_found",
                    format!("no archive member named {}", py_repr_str(name)),
                ));
            }
        };
        if found.is_empty() {
            return Err(Failure::new(
                "not_found",
                format!("no archive member named {}", py_repr_str(name)),
            ));
        }
        if found.len() > 1 {
            return Err(Failure::new(
                "invalid_archive",
                format!("ambiguous: several members named {}", py_repr_str(name)),
            ));
        }
        let entry = self.entries[found[0]].clone();
        if entry.flag_bits & 1 != 0 {
            return Err(Failure::new(
                "unsupported_format",
                format!("member {} is encrypted", py_repr_str(name)),
            ));
        }
        if entry.compress_type != STORED && entry.compress_type != DEFLATED {
            return Err(Failure::new(
                "unsupported_format",
                format!("member {}: only stored and deflate", py_repr_str(name)),
            ));
        }
        let remaining_total = self.max_total_bytes as i128 - self.spent as i128;
        let cap = self.max_member_bytes as i128;
        let cap = cap.min(remaining_total);
        if entry.file_size as i128 > cap {
            return Err(Failure::limit(format!(
                "member {} exceeds the decompression budget",
                py_repr_str(name)
            )));
        }
        let ratio_limit = self.max_ratio as u128 * entry.compress_size.max(1) as u128;
        if entry.file_size > MIB && entry.file_size as u128 > ratio_limit {
            return Err(Failure::limit(format!(
                "member {} exceeds the {}:1 compression ratio",
                py_repr_str(name),
                self.max_ratio
            )));
        }
        if entry.flag_bits & 0x20 != 0 {
            return Err(Failure::new(
                "invalid_archive",
                format!(
                    "cannot read {}: compressed patched data (flag bit 5)",
                    py_repr_str(name)
                ),
            ));
        }
        if entry.flag_bits & 0x40 != 0 {
            return Err(Failure::new(
                "invalid_archive",
                format!("cannot read {}: strong encryption", py_repr_str(name)),
            ));
        }
        let out = self.read_payload(&entry, name)?;
        self.spent += out.len() as u64;
        Ok(out)
    }

    fn read_payload(&self, entry: &ZipEntry, name: &str) -> Result<Vec<u8>> {
        let fail = |reason: &str| -> Failure {
            Failure::new(
                "invalid_archive",
                format!("cannot read {}: {reason}", py_repr_str(name)),
            )
        };
        let header_offset = match usize::try_from(entry.header_offset) {
            Ok(v) => v,
            Err(_) => return Err(fail("Truncated file header")),
        };
        let header_end = match header_offset.checked_add(30) {
            Some(v) => v,
            None => return Err(fail("Truncated file header")),
        };
        let header = match self.data.get(header_offset..header_end) {
            Some(h) => h,
            None => return Err(fail("Truncated file header")),
        };
        if &header[0..4] != b"PK\x03\x04" {
            return Err(fail("Bad magic number for file header"));
        }
        let local_flags = read_u16(header, 6).unwrap_or(0);
        let fname_len = read_u16(header, 26).unwrap_or(0) as usize;
        let extra_len = read_u16(header, 28).unwrap_or(0) as usize;
        let fname_start = header_end;
        let fname_end = fname_start
            .checked_add(fname_len)
            .ok_or_else(|| fail("Truncated file header"))?;
        let fname = match self.data.get(fname_start..fname_end) {
            Some(v) => v,
            None => return Err(fail("Truncated file header")),
        };
        let fname_str = if local_flags & 0x800 != 0 {
            match std::str::from_utf8(fname) {
                Ok(v) => v.to_string(),
                Err(_) => return Err(fail("invalid utf-8 filename")),
            }
        } else {
            decode_cp437(fname)
        };
        if fname_str != entry.orig_filename {
            return Err(fail("File name in directory and header differ."));
        }
        let data_start = fname_end
            .checked_add(extra_len)
            .ok_or_else(|| fail("Truncated file header"))?;
        if let Some(boundary) = entry.end_offset {
            let end_of_data = data_start as i128 + entry.compress_size as i128;
            if end_of_data > boundary && boundary != entry.header_offset {
                return Err(fail("Overlapped entries"));
            }
        }
        if data_start > self.data.len() {
            if entry.file_size == 0 && entry.compress_size == 0 {
                let crc = crc32(&[]);
                if crc != entry.crc {
                    return Err(fail("Bad CRC-32"));
                }
                return Ok(Vec::new());
            }
            return Err(fail("Truncated file header"));
        }
        let available = &self.data[data_start..];
        let declared = entry.compress_size as usize;
        let compressed_len = declared.min(available.len());
        let compressed = &available[..compressed_len];
        let expected_size = match usize::try_from(entry.file_size) {
            Ok(v) => v,
            Err(_) => return Err(fail("EOF")),
        };
        let mut out = Vec::new();
        match entry.compress_type {
            STORED => {
                if compressed_len < expected_size {
                    return Err(fail("EOF"));
                }
                out.extend_from_slice(&compressed[..expected_size]);
            }
            DEFLATED => {
                let decoder = flate2::read::DeflateDecoder::new(Cursor::new(compressed));
                if entry.file_size == 0 {
                    let mut limited = decoder.take(1);
                    let mut probe = [0u8; 1];
                    if let Err(err) = limited.read(&mut probe) {
                        return Err(fail(&format!("zlib error: {err}")));
                    }
                } else {
                    let mut limited = decoder.take(entry.file_size);
                    if let Err(err) = limited.read_to_end(&mut out) {
                        return Err(fail(&format!("zlib error: {err}")));
                    }
                    if out.len() < expected_size {
                        return Err(fail("EOF"));
                    }
                }
            }
            _ => return Err(fail("unsupported compression")),
        }
        let actual_crc = crc32(&out);
        if actual_crc != entry.crc {
            return Err(fail("Bad CRC-32"));
        }
        Ok(out)
    }
}

pub fn unsafe_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.split('/').any(|p| p == "..")
    {
        return true;
    }
    if !bytes.is_empty() && bytes[0].is_ascii_alphabetic() && bytes.get(1) == Some(&b':') {
        return true;
    }
    false
}

pub fn zip_list(archive: &Archive) -> (Value, Vec<String>) {
    let mut entries = Vec::new();
    let mut unsafe_count = 0usize;
    let mut duplicate_count = 0usize;
    let mut warnings = Vec::new();
    for entry in &archive.entries {
        let name = &entry.orig_filename;
        let mut flags: Vec<String> = Vec::new();
        if unsafe_name(name) {
            flags.push("unsafe_path".to_string());
            unsafe_count += 1;
        }
        if archive.by_name.get(name).map(|v| v.len()).unwrap_or(0) > 1 {
            flags.push("duplicate".to_string());
            duplicate_count += 1;
        }
        if ((entry.external_attr >> 16) & 0o170000) == 0o120000 {
            flags.push("symlink".to_string());
        }
        if entry.flag_bits & 1 != 0 {
            flags.push("encrypted".to_string());
        }
        let mut obj = Map::new();
        obj.insert("name".into(), Value::String(name.clone()));
        obj.insert("size".into(), Value::from(entry.file_size));
        obj.insert("compressed_size".into(), Value::from(entry.compress_size));
        obj.insert(
            "directory".into(),
            Value::Bool(entry.filename.ends_with('/')),
        );
        obj.insert(
            "flags".into(),
            Value::Array(flags.into_iter().map(Value::String).collect()),
        );
        entries.push(Value::Object(obj));
    }
    if unsafe_count > 0 {
        warnings.push(format!(
            "{unsafe_count} entries have unsafe paths; do not extract them"
        ));
    }
    if duplicate_count > 0 {
        warnings.push(format!(
            "{duplicate_count} entries share a name with another"
        ));
    }
    let mut data = Map::new();
    data.insert("entries".into(), Value::Array(entries));
    (Value::Object(data), warnings)
}

pub fn zip_read(archive: &mut Archive, member: &str, max_chars: usize) -> Result<(Value, bool)> {
    let data = archive.read(member)?;
    let utf8_text = std::str::from_utf8(&data).ok().and_then(|text| {
        if text.contains('\0') {
            None
        } else if let Some(stripped) = text.strip_prefix('\u{feff}') {
            Some(stripped.to_string())
        } else {
            Some(text.to_string())
        }
    });
    if let Some(text) = utf8_text {
        let truncated = py_len(&text) > max_chars;
        let content = take_chars(&text, max_chars);
        let mut obj = Map::new();
        obj.insert("name".into(), Value::String(member.to_string()));
        obj.insert("size".into(), Value::from(data.len()));
        obj.insert("encoding".into(), Value::String("utf-8".into()));
        obj.insert("content".into(), Value::String(content));
        return Ok((Value::Object(obj), truncated));
    }
    let limit = max_chars / 4 * 3;
    let slice_end = limit.min(data.len());
    let content = base64::engine::general_purpose::STANDARD.encode(&data[..slice_end]);
    let truncated = data.len() > limit;
    let mut obj = Map::new();
    obj.insert("name".into(), Value::String(member.to_string()));
    obj.insert("size".into(), Value::from(data.len()));
    obj.insert("encoding".into(), Value::String("base64".into()));
    obj.insert("content".into(), Value::String(content));
    Ok((Value::Object(obj), truncated))
}
