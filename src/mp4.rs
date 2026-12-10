//! MP4 subtitle defaults. ffmpeg's MP4 muxer marks the first subtitle track
//! "enabled" whenever none is flagged default, and players (Plex, Apple TV)
//! read that as "show these subtitles". There is no muxer option against
//! it, so the finished file is patched: the enabled bit in the `tkhd` box of
//! each subtitle track that isn't meant to be default is cleared, in place.
//! One byte per track; nothing moves.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// `tkhd` flag: the track is enabled (read back as the `default` disposition).
const TRACK_ENABLED: u8 = 0x01;

/// Handler types the MP4/MOV demuxer reads as subtitle tracks.
const SUBTITLE_HANDLERS: [&[u8; 4]; 5] = [b"sbtl", b"subt", b"text", b"clcp", b"subp"];

/// One box: type, payload start and end (offsets into the slice it came from).
struct Box4 {
    kind: [u8; 4],
    body: usize,
    end: usize,
}

/// The boxes directly inside `data[start..end]`; stops at the first one that
/// doesn't fit (a damaged or truncated file is left alone, not guessed at).
fn children(data: &[u8], start: usize, end: usize) -> Vec<Box4> {
    let mut out = Vec::new();
    let mut at = start;
    while at + 8 <= end {
        let size32 = u32::from_be_bytes(data[at..at + 4].try_into().expect("4 bytes")) as usize;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().expect("4 bytes");
        let (size, header) = match size32 {
            0 => (end - at, 8),
            1 if at + 16 <= end => {
                let s = u64::from_be_bytes(data[at + 8..at + 16].try_into().expect("8 bytes"));
                (usize::try_from(s).unwrap_or(usize::MAX), 16)
            }
            1 => break,
            s => (s, 8),
        };
        if size < header || at.checked_add(size).is_none_or(|e| e > end) {
            break;
        }
        out.push(Box4 {
            kind,
            body: at + header,
            end: at + size,
        });
        at += size;
    }
    out
}

fn child<'a>(boxes: &'a [Box4], kind: &[u8; 4]) -> Option<&'a Box4> {
    boxes.iter().find(|b| &b.kind == kind)
}

/// Byte edits for a `moov` box's contents (`moov` = the whole box): for each
/// subtitle track, in file order, whose position isn't in `keep`, clear the
/// enabled flag. Returns (offset into `moov`, new byte).
pub fn patches(moov: &[u8], keep: &[usize]) -> Vec<(usize, u8)> {
    let mut out = Vec::new();
    let top = children(moov, 0, moov.len());
    let Some(m) = child(&top, b"moov") else {
        return out;
    };
    let mut n = 0;
    for trak in children(moov, m.body, m.end)
        .iter()
        .filter(|b| &b.kind == b"trak")
    {
        let parts = children(moov, trak.body, trak.end);
        let handler = child(&parts, b"mdia").and_then(|mdia| {
            let inner = children(moov, mdia.body, mdia.end);
            let h = child(&inner, b"hdlr")?;
            // version+flags (4), pre_defined (4), handler_type (4)
            moov.get(h.body + 8..h.body + 12)
        });
        let Some(handler) = handler else { continue };
        if !SUBTITLE_HANDLERS.iter().any(|s| s.as_slice() == handler) {
            continue;
        }
        let pos = n;
        n += 1;
        if keep.contains(&pos) {
            continue;
        }
        // tkhd: version (1), flags (3); the enabled bit is in the last flag byte.
        if let Some(t) = child(&parts, b"tkhd").filter(|t| t.body + 4 <= t.end) {
            let at = t.body + 3;
            if moov[at] & TRACK_ENABLED != 0 {
                out.push((at, moov[at] & !TRACK_ENABLED));
            }
        }
    }
    out
}

/// Fix-tracks remux: positions of the subtitle tracks that stay enabled.
/// The kept embedded tracks (stream order, before any added ones) the source
/// marks default keep that flag, as `-c copy` does in MKV; so do added
/// tracks marked default (a resynced copy of a default track).
pub fn fix_keep(
    p: &crate::ffmpeg::probe::ProbeInfo,
    dropped: &[usize],
    added: &[crate::subs::ExternalSub],
) -> Vec<usize> {
    let kept: Vec<_> = p
        .subtitles
        .iter()
        .filter(|s| !dropped.contains(&s.index))
        .collect();
    let first = kept.len();
    kept.iter()
        .enumerate()
        .filter(|(_, s)| s.disposition.default)
        .map(|(k, _)| k)
        .chain(
            added
                .iter()
                .filter(|e| e.selected)
                .enumerate()
                .filter(|(_, e)| e.default)
                .map(|(j, _)| first + j),
        )
        .collect()
}

/// Clear the subtitle "enabled" flags of the MP4/MOV file at `path`, except
/// for subtitle tracks at positions `keep` (0-based, in stream order).
/// Returns how many tracks changed.
pub fn clear_subtitle_defaults(path: &Path, keep: &[usize]) -> std::io::Result<usize> {
    let mut f = File::options().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let mut at = 0u64;
    // Find `moov` among the top-level boxes by their headers alone.
    while at + 8 <= len {
        f.seek(SeekFrom::Start(at))?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8])?;
        let size32 = u32::from_be_bytes(h[..4].try_into().expect("4 bytes")) as u64;
        let size = match size32 {
            0 => len - at,
            1 => {
                f.read_exact(&mut h[8..])?;
                u64::from_be_bytes(h[8..].try_into().expect("8 bytes"))
            }
            s => s,
        };
        if size < 8 || at + size > len {
            break;
        }
        if &h[4..8] == b"moov" {
            let mut moov = vec![0u8; usize::try_from(size).map_err(std::io::Error::other)?];
            f.seek(SeekFrom::Start(at))?;
            f.read_exact(&mut moov)?;
            let edits = patches(&moov, keep);
            for (off, byte) in &edits {
                f.seek(SeekFrom::Start(at + *off as u64))?;
                f.write_all(&[*byte])?;
            }
            f.sync_all()?;
            return Ok(edits.len());
        }
        at += size;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn trak(handler: &[u8; 4], flags: u8) -> Vec<u8> {
        let mut tkhd = vec![0, 0, 0, flags];
        tkhd.extend_from_slice(&[0; 80]);
        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0; 13]);
        let mdia = bx(b"mdia", &bx(b"hdlr", &hdlr));
        let mut body = bx(b"tkhd", &tkhd);
        body.extend(mdia);
        bx(b"trak", &body)
    }

    fn moov(traks: &[Vec<u8>]) -> Vec<u8> {
        let mut body = bx(b"mvhd", &[0; 100]);
        for t in traks {
            body.extend_from_slice(t);
        }
        bx(b"moov", &body)
    }

    #[test]
    fn clears_enabled_subtitle_tracks_only() {
        // video, audio, two subtitle tracks; the first subtitle auto-enabled.
        let m = moov(&[
            trak(b"vide", 3),
            trak(b"soun", 3),
            trak(b"sbtl", 3),
            trak(b"sbtl", 2),
        ]);
        let p = patches(&m, &[]);
        assert_eq!(p.len(), 1);
        let (at, byte) = p[0];
        assert_eq!(byte, 2, "the in-movie flag stays");
        assert_eq!(m[at], 3);
        // A forced+default track the job keeps enabled is left alone.
        assert!(patches(&m, &[0]).is_empty());
        // Both enabled, keep the second.
        let m = moov(&[trak(b"text", 1), trak(b"sbtl", 1)]);
        assert_eq!(patches(&m, &[1]).len(), 1);
    }

    #[test]
    fn fix_keeps_default_tracks() {
        use crate::ffmpeg::probe::{Disposition, ProbeInfo, SubtitleStream};
        let sub = |index, forced, default| SubtitleStream {
            index,
            codec: "mov_text".into(),
            disposition: Disposition {
                forced,
                default,
                ..Default::default()
            },
            ..Default::default()
        };
        let p = ProbeInfo {
            subtitles: vec![sub(2, false, true), sub(3, true, true), sub(4, true, false)],
            ..Default::default()
        };
        // A default full track stays default too, not only forced ones.
        assert_eq!(fix_keep(&p, &[], &[]), vec![0, 1]);
        // Track 2 removed: the forced one moves up.
        assert_eq!(fix_keep(&p, &[2], &[]), vec![0]);
        assert_eq!(fix_keep(&p, &[3], &[]), vec![0]);
        // Track 3 resynced: its default copy is added after the two kept ones.
        let mut copy = crate::subs::resync_source(&p, 3, "/t/3.srt".into()).unwrap();
        assert!(copy.default);
        assert_eq!(fix_keep(&p, &[3], std::slice::from_ref(&copy)), vec![0, 2]);
        copy.default = false;
        assert_eq!(fix_keep(&p, &[3], &[copy]), vec![0]);
    }

    #[test]
    fn damaged_boxes_change_nothing() {
        let mut m = moov(&[trak(b"sbtl", 3)]);
        m.truncate(m.len() - 10);
        assert!(patches(&m, &[]).is_empty());
        assert!(patches(b"not an mp4 at all", &[]).is_empty());
    }

    #[test]
    fn patches_a_real_file_in_place() {
        let dir = std::env::temp_dir().join(format!("encoder-mp4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("t.mp4");
        let mut data = bx(b"ftyp", b"isom\0\0\0\0");
        let m = moov(&[trak(b"vide", 3), trak(b"sbtl", 3)]);
        data.extend_from_slice(&m);
        data.extend(bx(b"mdat", &[7; 32]));
        std::fs::write(&f, &data).unwrap();
        assert_eq!(clear_subtitle_defaults(&f, &[]).unwrap(), 1);
        let after = std::fs::read(&f).unwrap();
        assert_eq!(after.len(), data.len());
        assert_eq!(after.iter().zip(&data).filter(|(a, b)| a != b).count(), 1);
        assert_eq!(clear_subtitle_defaults(&f, &[]).unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
