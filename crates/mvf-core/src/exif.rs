use crate::types::MvfError;

/// Maximum number of IFDs visited before failing closed as a cycle/chain defense.
const MAX_VISITED_IFDS: usize = 32;
/// Maximum number of directory entries permitted inside a single IFD.
const MAX_IFD_ENTRIES: usize = 512;
/// Maximum total tags inspected across all IFDs in a single TIFF payload.
const MAX_TOTAL_TAGS: usize = 2_048;

const TAG_ORIENTATION: u16 = 0x0112;
const TAG_SUB_IFDS: u16 = 0x014A;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_GPS_IFD: u16 = 0x8825;
const TAG_INTEROP_IFD: u16 = 0xA005;

#[inline]
fn read_u16(data: &[u8], offset: usize, little_endian: bool) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = data.get(offset..end)?;
    let bytes = [slice[0], slice[1]];
    Some(if little_endian {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    })
}

#[inline]
fn read_u32(data: &[u8], offset: usize, little_endian: bool) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = data.get(offset..end)?;
    let bytes = [slice[0], slice[1], slice[2], slice[3]];
    Some(if little_endian {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}

/// Hand-rolled, zero-heap-allocation, cycle-safe TIFF/EXIF Orientation (`0x0112`) parser.
///
/// Expects `tiff` to start directly at byte 0 of the TIFF header (`II\x2A\x00` or `MM\x00\x2A`).
/// - For PNG `eXIf` chunks, pass the chunk payload directly.
/// - For JPEG `APP1` segments, strip the 6-byte `Exif\0\0` prefix first (see `parse_jpeg_app1_orientation`).
///
/// Returns `Ok(1..=8)` (defaulting to `1` when Orientation is absent or malformed without a cycle),
/// or `Err(MvfError::ExifCycle)` whenever an IFD next-pointer or sub-IFD pointer forms a cycle or
/// exceeds hard structural bounds.
pub fn parse_tiff_orientation(tiff: &[u8]) -> Result<u8, MvfError> {
    if tiff.len() < 8 {
        return Ok(1);
    }

    let little_endian = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(1),
    };

    let magic = match read_u16(tiff, 2, little_endian) {
        Some(m) => m,
        None => return Ok(1),
    };
    if magic != 0x002A {
        return Ok(1);
    }

    let ifd0_offset = match read_u32(tiff, 4, little_endian) {
        Some(off) if off != 0 => off,
        _ => return Ok(1),
    };

    // Fixed stack-allocated visited set and work stack (zero heap allocations).
    let mut visited = [0u32; MAX_VISITED_IFDS];
    let mut visited_len: usize = 0;

    // Each work item is (ifd_offset, is_ifd0). Only IFD0 defines primary image orientation.
    let mut stack = [(0u32, false); MAX_VISITED_IFDS];
    let mut stack_len: usize = 0;

    stack[stack_len] = (ifd0_offset, true);
    stack_len += 1;

    let mut orientation: u8 = 1;
    let mut found_orientation = false;
    let mut total_tags: usize = 0;

    while stack_len > 0 {
        stack_len -= 1;
        let (ifd_offset, is_ifd0) = stack[stack_len];

        // Cycle check against previously visited IFDs.
        let mut idx = 0;
        while idx < visited_len {
            if visited[idx] == ifd_offset {
                return Err(MvfError::ExifCycle);
            }
            idx += 1;
        }
        if visited_len >= MAX_VISITED_IFDS {
            return Err(MvfError::ExifCycle);
        }
        visited[visited_len] = ifd_offset;
        visited_len += 1;

        let base = ifd_offset as usize;
        let entry_count = match read_u16(tiff, base, little_endian) {
            Some(c) => c as usize,
            None => continue,
        };

        if entry_count > MAX_IFD_ENTRIES {
            return Err(MvfError::ExifCycle);
        }

        let entries_start = match base.checked_add(2) {
            Some(v) => v,
            None => continue,
        };

        let entries_bytes = match entry_count.checked_mul(12) {
            Some(v) => v,
            None => return Err(MvfError::ExifCycle),
        };

        let next_ifd_pos = match entries_start.checked_add(entries_bytes) {
            Some(v) => v,
            None => return Err(MvfError::ExifCycle),
        };

        for i in 0..entry_count {
            total_tags = total_tags.saturating_add(1);
            if total_tags > MAX_TOTAL_TAGS {
                return Err(MvfError::ExifCycle);
            }

            let entry_off = match i.checked_mul(12).and_then(|d| entries_start.checked_add(d)) {
                Some(off) => off,
                None => break,
            };

            let tag = match read_u16(tiff, entry_off, little_endian) {
                Some(t) => t,
                None => break,
            };
            let field_type = match read_u16(tiff, entry_off + 2, little_endian) {
                Some(ft) => ft,
                None => break,
            };
            let count = match read_u32(tiff, entry_off + 4, little_endian) {
                Some(c) => c,
                None => break,
            };

            // Primary image orientation lives strictly in IFD0, tag 0x0112, SHORT (3), count >= 1.
            if is_ifd0 && !found_orientation && tag == TAG_ORIENTATION && field_type == 3 && count >= 1
            {
                if let Some(val) = read_u16(tiff, entry_off + 8, little_endian) {
                    if (1..=8).contains(&val) {
                        orientation = val as u8;
                        found_orientation = true;
                    }
                }
            }

            // Follow sub-IFD pointer tags to detect hidden sub-IFD cycles.
            if matches!(
                tag,
                TAG_EXIF_IFD | TAG_GPS_IFD | TAG_INTEROP_IFD | TAG_SUB_IFDS
            ) && (field_type == 4 || field_type == 13)
                && count == 1
            {
                if let Some(sub_off) = read_u32(tiff, entry_off + 8, little_endian) {
                    if sub_off != 0 {
                        // Immediate cycle detection against visited offsets.
                        let mut v_idx = 0;
                        while v_idx < visited_len {
                            if visited[v_idx] == sub_off {
                                return Err(MvfError::ExifCycle);
                            }
                            v_idx += 1;
                        }
                        if (sub_off as usize) < tiff.len() {
                            if stack_len >= MAX_VISITED_IFDS {
                                return Err(MvfError::ExifCycle);
                            }
                            stack[stack_len] = (sub_off, false);
                            stack_len += 1;
                        }
                    }
                }
            }
        }

        // Follow the chained next-IFD pointer immediately after the entries table.
        if let Some(next_ifd) = read_u32(tiff, next_ifd_pos, little_endian) {
            if next_ifd != 0 {
                let mut v_idx = 0;
                while v_idx < visited_len {
                    if visited[v_idx] == next_ifd {
                        return Err(MvfError::ExifCycle);
                    }
                    v_idx += 1;
                }
                if (next_ifd as usize) < tiff.len() {
                    if stack_len >= MAX_VISITED_IFDS {
                        return Err(MvfError::ExifCycle);
                    }
                    stack[stack_len] = (next_ifd, false);
                    stack_len += 1;
                }
            }
        }
    }

    Ok(orientation)
}

/// Parses a JPEG `APP1` payload (`Exif\0\0` + TIFF header) using the cycle-safe parser.
/// Returns `Ok(None)` if the APP1 payload is not an EXIF block (e.g. XMP).
pub fn parse_jpeg_app1_orientation(payload: &[u8]) -> Result<Option<u8>, MvfError> {
    if !payload.starts_with(b"Exif\0\0") {
        return Ok(None);
    }
    let orient = parse_tiff_orientation(&payload[6..])?;
    Ok(Some(orient))
}
