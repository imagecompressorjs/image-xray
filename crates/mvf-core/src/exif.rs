use crate::types::MvfError;

/// Maximum number of primary-chain IFDs visited before failing closed as a cycle/chain defense.
const MAX_VISITED_IFDS: usize = 32;
/// Maximum number of directory entries scanned inside a single IFD.
const MAX_IFD_ENTRIES: usize = 512;

const TAG_ORIENTATION: u16 = 0x0112;
const TAG_GPS_IFD_POINTER: u16 = 0x8825;

/// Header-only EXIF summary extracted strictly from the primary TIFF IFD chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExifSummary {
    pub orientation: u8,
    pub has_gps_ifd: bool,
    pub has_embedded_thumbnail: bool,
}

impl Default for ExifSummary {
    fn default() -> Self {
        Self {
            orientation: 1,
            has_gps_ifd: false,
            has_embedded_thumbnail: false,
        }
    }
}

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

/// Hand-rolled, zero-heap-allocation, cycle-safe TIFF/EXIF primary-chain parser.
///
/// Expects `tiff` to start directly at byte 0 of the TIFF header (`II\x2A\x00` or `MM\x00\x2A`).
/// - For PNG `eXIf` chunks, pass the chunk payload directly.
/// - For JPEG `APP1` segments, strip the 6-byte `Exif\0\0` prefix first (see `parse_jpeg_app1_summary`).
///
/// Walks the primary linked TIFF IFD chain (`IFD0 -> IFD1 -> ... -> 0`) with fixed stack-allocated
/// `visited` offset tracking (max `MAX_VISITED_IFDS`), extracting Orientation (`0x0112`) and
/// recording presence of `GPSInfoIFDPointer` (`0x8825`) strictly from `IFD0` without chasing
/// sub-IFD pointers (`ExifIFD`, `GPSIFD`, `InteropIFD`, `SubIFDs`) whose trailers frequently
/// omit `next_ifd = 0` in real-world camera firmware.
///
/// Also records `has_embedded_thumbnail = true` when a valid `IFD1` header exists in the primary
/// chain within the TIFF slice.
pub fn parse_tiff_summary(tiff: &[u8]) -> Result<ExifSummary, MvfError> {
    if tiff.len() < 8 {
        return Ok(ExifSummary::default());
    }

    let little_endian = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(ExifSummary::default()),
    };

    let magic = match read_u16(tiff, 2, little_endian) {
        Some(m) => m,
        None => return Ok(ExifSummary::default()),
    };
    if magic != 0x002A {
        return Ok(ExifSummary::default());
    }

    let ifd0_offset = match read_u32(tiff, 4, little_endian) {
        Some(off) if off != 0 => off,
        _ => return Ok(ExifSummary::default()),
    };

    // Fixed stack-allocated visited set for the primary IFD chain (zero heap allocations).
    let mut visited = [0u32; MAX_VISITED_IFDS];
    let mut visited_len: usize = 0;

    let mut cur_offset = ifd0_offset;
    let mut ifd_index: usize = 0;
    let mut summary = ExifSummary::default();
    let mut found_orientation = false;

    while cur_offset != 0 {
        // Strict cycle detection: any previously visited primary-chain offset is a true loop.
        let mut idx = 0;
        while idx < visited_len {
            if visited[idx] == cur_offset {
                return Err(MvfError::ExifCycle);
            }
            idx += 1;
        }
        if visited_len >= MAX_VISITED_IFDS {
            return Err(MvfError::ExifCycle);
        }
        visited[visited_len] = cur_offset;
        visited_len += 1;

        let base = cur_offset as usize;
        if base >= tiff.len() {
            // Out-of-bounds trailing pointer (truncated EXIF), not a cycle.
            break;
        }

        let entry_count = match read_u16(tiff, base, little_endian) {
            Some(c) => c as usize,
            None => break,
        };
        if entry_count > MAX_IFD_ENTRIES {
            // Corrupt/truncated non-cyclic IFD entry count; stop scanning safely.
            break;
        }

        let entries_start = match base.checked_add(2) {
            Some(v) => v,
            None => break,
        };
        let entries_bytes = match entry_count.checked_mul(12) {
            Some(v) => v,
            None => break,
        };
        let next_ifd_pos = match entries_start.checked_add(entries_bytes) {
            Some(v) => v,
            None => break,
        };

        if ifd_index == 1 && entry_count > 0 && next_ifd_pos <= tiff.len() {
            // Primary TIFF chain contains a valid IFD1 header (embedded EXIF thumbnail).
            summary.has_embedded_thumbnail = true;
        }

        // Primary image orientation and GPS pointer flag live strictly in IFD0.
        if ifd_index == 0 {
            for i in 0..entry_count {
                let entry_off = match i.checked_mul(12).and_then(|d| entries_start.checked_add(d)) {
                    Some(off) => off,
                    None => break,
                };
                let tag = match read_u16(tiff, entry_off, little_endian) {
                    Some(t) => t,
                    None => break,
                };
                if tag == TAG_GPS_IFD_POINTER {
                    // Record GPS IFD presence strictly by tag ID without walking the sub-IFD.
                    summary.has_gps_ifd = true;
                    continue;
                }
                if tag == TAG_ORIENTATION && !found_orientation {
                    let field_type = match read_u16(tiff, entry_off + 2, little_endian) {
                        Some(ft) => ft,
                        None => break,
                    };
                    let count = match read_u32(tiff, entry_off + 4, little_endian) {
                        Some(c) => c,
                        None => break,
                    };
                    if field_type == 3 && count >= 1 {
                        if let Some(val) = read_u16(tiff, entry_off + 8, little_endian) {
                            if (1..=8).contains(&val) {
                                summary.orientation = val as u8;
                                found_orientation = true;
                            }
                        }
                    }
                }
            }
        }

        // Advance along the primary linked IFD chain (IFD0 -> IFD1 -> ... -> 0).
        cur_offset = match read_u32(tiff, next_ifd_pos, little_endian) {
            Some(next) => next,
            None => break,
        };
        ifd_index = ifd_index.saturating_add(1);
    }

    Ok(summary)
}

/// Cycle-safe TIFF/EXIF Orientation (`0x0112`) parser returning `Ok(1..=8)`.
pub fn parse_tiff_orientation(tiff: &[u8]) -> Result<u8, MvfError> {
    parse_tiff_summary(tiff).map(|s| s.orientation)
}

/// Parses a JPEG `APP1` payload (`Exif\0\0` + TIFF header) using the cycle-safe parser.
/// Returns `Ok(None)` if the APP1 payload is not an EXIF block (e.g. XMP).
pub fn parse_jpeg_app1_summary(payload: &[u8]) -> Result<Option<ExifSummary>, MvfError> {
    if !payload.starts_with(b"Exif\0\0") {
        return Ok(None);
    }
    let summary = parse_tiff_summary(&payload[6..])?;
    Ok(Some(summary))
}

/// Parses a JPEG `APP1` payload (`Exif\0\0` + TIFF header) and returns only its Orientation.
pub fn parse_jpeg_app1_orientation(payload: &[u8]) -> Result<Option<u8>, MvfError> {
    parse_jpeg_app1_summary(payload).map(|opt| opt.map(|s| s.orientation))
}
