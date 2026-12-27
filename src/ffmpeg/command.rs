//! Pure ffmpeg argument builder: (probe info, settings, selection) → argv.
//! No I/O here, so every shape can be unit-tested.

use std::ffi::OsString;
use std::path::Path;

use crate::cover::EmbedCover;
use crate::crop::Crop;
use crate::ffmpeg::probe::ProbeInfo;
use crate::scan::Scan;
use crate::settings::{Container, EncodeSettings, RateControl, VideoCodec, av1_qindex};
use crate::subs::ExternalSub;
use crate::tracks::{
    AudioAction, AudioChoice, Selection, SubKind, is_audio_description, is_commentary, sub_kind,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeMode {
    /// `-hwaccel vaapi` with frames kept on the GPU.
    Hardware,
    /// CPU decode, then `hwupload` to the encoder.
    Software,
}

impl DecodeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hardware => "hardware decode",
            Self::Software => "software decode",
        }
    }
}

/// Everything one ffmpeg run needs.
#[derive(Clone, Debug)]
pub struct EncodeJob<'a> {
    pub probe: &'a ProbeInfo,
    pub settings: &'a EncodeSettings,
    pub selection: &'a Selection,
    pub output: &'a Path,
    pub device: &'a str,
    pub decode: DecodeMode,
    pub crop: Option<Crop>,
    /// The capability check found that `crop` works on VA-API frames.
    pub crop_on_gpu: bool,
    /// Deinterlace / inverse telecine plan.
    pub scan: Scan,
    /// Video bitrate from the target-size maths.
    pub video_kbps: Option<u32>,
    /// Encode only `(start, length)` seconds (size estimate / VMAF samples).
    pub segment: Option<(f64, f64)>,
    /// Video only, no audio/subtitles/metadata.
    pub video_only: bool,
    /// Write a raw Annex B HEVC stream (Dolby Vision pipeline).
    pub raw_hevc: bool,
    pub progress: bool,
    /// SRT files muxed in after the embedded subtitles (inputs 1, 2, …).
    pub externals: &'a [ExternalSub],
    /// Cover art files: MKV attachments, or MP4 `attached_pic` streams.
    pub covers: &'a [EmbedCover],
}

impl<'a> EncodeJob<'a> {
    pub fn new(
        probe: &'a ProbeInfo,
        settings: &'a EncodeSettings,
        selection: &'a Selection,
        output: &'a Path,
        device: &'a str,
    ) -> Self {
        Self {
            probe,
            settings,
            selection,
            output,
            device,
            decode: DecodeMode::Hardware,
            crop: None,
            crop_on_gpu: false,
            scan: Scan::Progressive,
            video_kbps: None,
            segment: None,
            video_only: false,
            raw_hevc: false,
            progress: true,
            externals: &[],
            covers: &[],
        }
    }
}

struct Args(Vec<OsString>);

impl Args {
    fn add(&mut self, items: &[&str]) {
        self.0.extend(items.iter().map(OsString::from));
    }
    fn kv(&mut self, k: impl Into<OsString>, v: impl Into<OsString>) {
        self.0.push(k.into());
        self.0.push(v.into());
    }
}

/// Split the free-text "extra arguments" with shell quoting rules (no shell involved).
pub fn split_extra(text: &str) -> Result<Vec<String>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    shlex::split(text).ok_or_else(|| "Unbalanced quotes in extra ffmpeg arguments".to_string())
}

/// Copyable, shell-quoted rendering of a command. Display only; never executed.
pub fn display_command(program: &str, args: &[OsString]) -> String {
    let mut parts = vec![program.to_string()];
    for a in args {
        let s = a.to_string_lossy();
        parts.push(
            shlex::try_quote(&s)
                .map(|q| q.into_owned())
                .unwrap_or_else(|_| s.into_owned()),
        );
    }
    parts.join(" ")
}

/// Height to scale to, if any (never upscale; compare with the cropped height).
pub fn scale_height(job: &EncodeJob) -> Option<u32> {
    let v = job.probe.video.as_ref()?;
    let src_h = job.crop.map_or(v.height, |c| c.h);
    job.settings.downscale.height().filter(|h| *h < src_h)
}

/// Decode mode actually used: CPU-only filters (inverse telecine, `bwdif`)
/// need frames in system memory.
/// Input options for a damaged source: drop packets the demuxer flags as
/// corrupt, rebuild missing timestamps, and keep decoding past errors.
const TOLERANT_INPUT: &[&str] = &[
    "-fflags",
    "+discardcorrupt+genpts",
    "-err_detect",
    "ignore_err",
];

pub fn effective_decode(job: &EncodeJob) -> DecodeMode {
    if job.scan.needs_cpu() {
        DecodeMode::Software
    } else {
        job.decode
    }
}

fn video_filter(job: &EncodeJob) -> Option<String> {
    let v = job.probe.video.as_ref()?;
    let out_fmt = if job.settings.output_ten_bit() {
        "p010"
    } else {
        "nv12"
    };
    let src_fmt = if v.bit_depth > 8 { "p010" } else { "nv12" };
    let scale = scale_height(job);
    let mut parts: Vec<String> = Vec::new();
    match effective_decode(job) {
        DecodeMode::Software => {
            // Deinterlace / IVTC first, before cropping and scaling.
            if let Some(f) = job.scan.cpu_filter() {
                parts.push(f);
            }
            if let Some(c) = job.crop {
                parts.push(c.filter());
            }
            parts.push(format!("format={out_fmt}"));
            parts.push("hwupload".into());
            if let Some(h) = scale {
                parts.push(format!("scale_vaapi=w=-2:h={h}"));
            }
        }
        DecodeMode::Hardware => {
            let mut fmt_done = false;
            // On VA-API frames `crop` only sets the frame's crop fields; the
            // encoders don't promise to honour them, so a GPU crop is always
            // followed by `scale_vaapi`, whose VPP pass applies it.
            let mut gpu_crop = None;
            if let Some(c) = job.crop {
                if job.crop_on_gpu {
                    parts.push(c.filter());
                    gpu_crop = Some(c);
                } else {
                    // Round trip through system memory; costs some speed.
                    parts.push(format!(
                        "hwdownload,format={src_fmt},{},format={out_fmt},hwupload",
                        c.filter()
                    ));
                    fmt_done = true;
                }
            }
            let convert = !fmt_done && src_fmt != out_fmt;
            let fmt = if convert {
                format!(":format={out_fmt}")
            } else {
                String::new()
            };
            match (scale, gpu_crop) {
                (Some(h), _) => parts.push(format!("scale_vaapi=w=-2:h={h}{fmt}")),
                (None, Some(c)) => parts.push(format!("scale_vaapi=w={}:h={}{fmt}", c.w, c.h)),
                (None, None) if convert => parts.push(format!("scale_vaapi=format={out_fmt}")),
                (None, None) => {}
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

fn rate_control(a: &mut Args, job: &EncodeJob) -> Result<(), String> {
    let s = job.settings;
    let rc = s.effective_rate_control();
    a.kv("-rc_mode", rc.ffmpeg_name());
    let quality = |a: &mut Args| match s.codec {
        VideoCodec::Av1 => a.kv("-global_quality", av1_qindex(s.qp).to_string()),
        _ if rc == RateControl::Qvbr => a.kv("-global_quality", s.qp.to_string()),
        _ => a.kv("-qp", s.qp.to_string()),
    };
    if rc == RateControl::Cqp {
        quality(a);
        return Ok(());
    }
    let from_target = s.bitrate_from_target();
    let kbps = if from_target {
        // Never fall back to the hidden manual bitrate: the target-size UI
        // doesn't show it, and it would miss the target by gigabytes.
        job.video_kbps.ok_or_else(|| {
            if job.probe.duration > 0.0 {
                "The target size is too small: the selected audio and subtitles leave no room for the video. Pick a larger target or convert the audio."
                    .to_string()
            } else {
                "The file's duration is unknown, so a target size can't be turned into a bitrate. Use constant quality instead."
                    .to_string()
            }
        })?
    } else {
        s.bitrate_kbps
    };
    let max = match rc {
        RateControl::Cbr => kbps,
        _ if !from_target && s.maxrate_kbps > 0 => s.maxrate_kbps.max(kbps),
        _ => kbps * 3 / 2,
    };
    if rc == RateControl::Qvbr {
        quality(a);
    }
    a.kv("-b:v", format!("{kbps}k"));
    a.kv("-maxrate", format!("{max}k"));
    a.kv("-bufsize", format!("{}k", max * 2));
    Ok(())
}

/// Disposition of an added subtitle: its kind, plus `default` for a resynced
/// copy of a default track (`default+forced` = shown on its own).
fn external_disposition(e: &ExternalSub) -> String {
    match (e.default, e.kind.disposition()) {
        (false, k) => k.to_string(),
        (true, "0") => "default".into(),
        (true, k) => format!("default+{k}"),
    }
}

fn disposition_flags(flags: &[&str]) -> String {
    if flags.is_empty() {
        "0".into()
    } else {
        flags.join("+")
    }
}

/// Build the ffmpeg argument list (without the program name).
/// Distinct non-zero audio offsets, in track order: one extra input each.
fn audio_offsets(audio: &[&AudioChoice]) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for c in audio {
        if c.offset_ms != 0 && !out.contains(&c.offset_ms) {
            out.push(c.offset_ms);
        }
    }
    out
}

pub fn build(job: &EncodeJob) -> Result<Vec<OsString>, String> {
    let p = job.probe;
    let s = job.settings;
    let v = p.video.as_ref().ok_or("No video stream")?;
    if job.output == p.path.as_path() {
        return Err("The output file would overwrite the input".into());
    }
    let encode = s.codec != VideoCodec::Copy;
    let mp4 = s.container == Container::Mp4 && !job.raw_hevc;
    let covers: &[EmbedCover] = if job.video_only || job.raw_hevc || job.segment.is_some() {
        &[]
    } else {
        job.covers
    };
    let mut a = Args(Vec::new());
    a.add(&["-hide_banner", "-y"]);
    if encode {
        if effective_decode(job) == DecodeMode::Hardware {
            a.add(&["-hwaccel", "vaapi", "-hwaccel_output_format", "vaapi"]);
        }
        a.kv("-vaapi_device", job.device);
    }
    if let Some((start, len)) = job.segment {
        a.kv("-ss", format!("{start:.3}"));
        a.kv("-t", format!("{len:.3}"));
    }
    let damaged = p.damage.is_some();
    if damaged {
        a.add(TOLERANT_INPUT);
    }
    a.kv("-i", &p.path);
    let externals: Vec<&ExternalSub> = if job.video_only || job.raw_hevc {
        Vec::new()
    } else {
        job.externals.iter().filter(|e| e.selected).collect()
    };
    for e in &externals {
        a.add(&["-f", "srt"]);
        a.kv("-i", &e.path);
    }
    let audio: Vec<_> = if job.video_only {
        Vec::new()
    } else {
        job.selection.selected_audio().collect()
    };
    // Lip-sync: the source again, shifted, once per distinct audio offset.
    // The shifted tracks are mapped from that input, so copied audio stays a copy.
    let offsets = audio_offsets(&audio);
    for ms in &offsets {
        if let Some((start, len)) = job.segment {
            a.kv("-ss", format!("{start:.3}"));
            a.kv("-t", format!("{len:.3}"));
        }
        a.kv("-itsoffset", format!("{:.3}", *ms as f64 / 1000.0));
        if damaged {
            a.add(TOLERANT_INPUT);
        }
        a.kv("-i", &p.path);
    }
    // MP4 cover art: the picture as an input, stream-copied as `attached_pic`.
    let cover_input = 1 + externals.len() + offsets.len();
    if mp4 {
        for c in covers {
            a.kv("-i", &c.file);
        }
    }

    if encode && let Some(vf) = video_filter(job) {
        // `-vf` would also hit the stream-copied cover, which ffmpeg refuses.
        let opt = if mp4 && !covers.is_empty() {
            "-filter:v:0"
        } else {
            "-vf"
        };
        a.kv(opt, vf);
    }

    a.kv("-map", format!("0:{}", v.index));
    let subs: Vec<_> = if job.video_only || mp4 {
        Vec::new()
    } else {
        job.selection.selected_subs().collect()
    };
    for c in &audio {
        let input = offsets
            .iter()
            .position(|ms| *ms == c.offset_ms)
            .map_or(0, |j| 1 + externals.len() + j);
        a.kv("-map", format!("{input}:{}", c.index));
    }
    for c in &subs {
        a.kv("-map", format!("0:{}", c.index));
    }
    for k in 1..=externals.len() {
        a.kv("-map", format!("{k}:0"));
    }
    let fonts = !job.video_only && !mp4 && p.attachments > 0;
    if fonts {
        // Fonts for ASS subtitles.
        a.add(&["-map", "0:t?"]);
    }
    if mp4 {
        for j in 0..covers.len() {
            a.kv("-map", format!("{}:0", cover_input + j));
        }
    }

    match s.codec.encoder() {
        None => a.add(&["-c:v", "copy"]),
        Some(enc) => {
            a.kv("-c:v", enc);
            rate_control(&mut a, job)?;
            match (s.codec, s.output_ten_bit()) {
                (VideoCodec::Hevc, true) => a.add(&["-profile:v:0", "main10"]),
                (VideoCodec::Hevc, false) => a.add(&["-profile:v:0", "main"]),
                (VideoCodec::Av1, _) => a.add(&["-profile:v:0", "main"]),
                _ => a.add(&["-profile:v:0", "high"]),
            }
            if let Some(level) = s.compression_level {
                a.kv("-compression_level", level.to_string());
            }
            let gop = s
                .gop
                .unwrap_or_else(|| (v.fps * job.scan.rate_factor() * 2.0).round().max(1.0) as u32);
            a.kv("-g", gop.to_string());
            if let Some(bf) = s.bframes {
                a.kv("-bf", bf.to_string());
            }
            // Keep colour signalling, except HDR tags on an 8-bit (non-HDR) output.
            if s.output_ten_bit() || !p.hdr.is_hdr() {
                if let Some(c) = &v.color_primaries {
                    a.kv("-color_primaries", c);
                }
                if let Some(c) = &v.color_transfer {
                    a.kv("-color_trc", c);
                }
                if let Some(c) = &v.color_space {
                    a.kv("-colorspace", c);
                }
                if let Some(c) = &v.color_range {
                    a.kv("-color_range", c);
                }
            }
        }
    }
    let hevc_out = s.codec == VideoCodec::Hevc || (!encode && v.codec == "hevc");
    if hevc_out && mp4 {
        // Apple players need the hvc1 tag for HEVC in MP4.
        a.add(&["-tag:v:0", "hvc1"]);
    }

    if job.video_only {
        a.add(&["-an", "-sn", "-dn"]);
    }
    if mp4 {
        for j in 0..covers.len() {
            a.kv(format!("-c:v:{}", 1 + j), "copy");
            a.kv(format!("-disposition:v:{}", 1 + j), "attached_pic");
        }
    }

    // Audio codecs, dispositions and tags, in output order.
    for (i, c) in audio.iter().enumerate() {
        let src = p
            .audio_by_index(c.index)
            .ok_or("Selected audio track not in probe")?;
        let spec = |k: &str| format!("-{k}:a:{i}");
        match c.action {
            AudioAction::Copy => a.kv(spec("c"), "copy"),
            AudioAction::Eac3 { kbps } => {
                a.kv(spec("c"), "eac3");
                a.kv(spec("b"), format!("{kbps}k"));
                if src.channels > 6 {
                    a.kv(spec("ac"), "6");
                }
            }
            AudioAction::Aac { kbps, stereo } => {
                a.kv(spec("c"), "aac");
                a.kv(spec("b"), format!("{kbps}k"));
                if stereo && src.channels > 2 {
                    a.kv(spec("ac"), "2");
                }
            }
            AudioAction::Flac => a.kv(spec("c"), "flac"),
        }
        // A negative offset puts the track's first packets before 0. Drop them;
        // left in, MKV would move every stream later (chapters and the
        // post-encode VMAF timestamps would no longer line up).
        if c.offset_ms < 0 {
            match c.action {
                AudioAction::Copy => a.kv(spec("copypriorss"), "0"),
                _ => a.kv(spec("filter"), "atrim=start=0"),
            }
        }
        // Keep the source's flags, except `default`, which goes to the chosen
        // main track only.
        let d = &src.disposition;
        let mut flags = Vec::new();
        if i == 0 {
            flags.push("default");
        }
        if is_commentary(src) {
            flags.push("comment");
        }
        if is_audio_description(src) {
            flags.push("visual_impaired");
        }
        for (on, name) in [
            (d.original, "original"),
            (d.dub, "dub"),
            (d.hearing_impaired, "hearing_impaired"),
            (d.clean_effects, "clean_effects"),
            (d.descriptions, "descriptions"),
        ] {
            if on {
                flags.push(name);
            }
        }
        a.kv(spec("disposition"), disposition_flags(&flags));
    }
    for (i, c) in subs.iter().enumerate() {
        let src = p
            .subtitle_by_index(c.index)
            .ok_or("Selected subtitle track not in probe")?;
        // MKV can't hold MP4 text subtitles; they become SRT. Everything else is copied.
        let codec = if src.codec == "mov_text" {
            "srt"
        } else {
            "copy"
        };
        a.kv(format!("-c:s:{i}"), codec);
        let kind = sub_kind(src);
        let d = &src.disposition;
        let mut flags: Vec<&str> = Vec::new();
        match kind {
            // `default+forced` is how players are told to show a forced track
            // on their own, so a forced track keeps its source `default`.
            SubKind::Forced => {
                if d.default {
                    flags.push("default");
                }
                flags.push("forced");
            }
            SubKind::Sdh => flags.push("hearing_impaired"),
            SubKind::Commentary => flags.push("comment"),
            SubKind::Full => {}
        }
        if kind != SubKind::Sdh && d.hearing_impaired {
            flags.push("hearing_impaired");
        }
        for (on, name) in [
            (d.descriptions, "descriptions"),
            (d.lyrics, "lyrics"),
            (d.karaoke, "karaoke"),
        ] {
            if on {
                flags.push(name);
            }
        }
        a.kv(format!("-disposition:s:{i}"), disposition_flags(&flags));
    }
    // External SRTs: MP4 holds text subtitles only as mov_text.
    for (j, e) in externals.iter().enumerate() {
        let i = subs.len() + j;
        a.kv(format!("-c:s:{i}"), if mp4 { "mov_text" } else { "srt" });
        a.kv(format!("-disposition:s:{i}"), external_disposition(e));
    }

    if !job.video_only {
        if s.keep_metadata {
            a.add(&["-map_metadata", "0", "-map_chapters", "0"]);
        } else {
            a.add(&["-map_metadata", "-1", "-map_chapters", "-1"]);
            // `-1` drops per-stream tags too, but the MKV muxer refuses an
            // attachment without its filename/mimetype tags, so keep those.
            if fonts {
                for i in 0..p.attachments {
                    a.kv(format!("-map_metadata:s:t:{i}"), format!("0:s:t:{i}"));
                }
            }
        }
        // Stats tags (BPS, NUMBER_OF_BYTES…) of re-encoded streams would be wrong;
        // an empty value deletes the copied tag.
        if encode {
            for k in &v.stat_tags {
                a.kv("-metadata:s:v:0", format!("{k}="));
            }
        }
        for (i, c) in audio.iter().enumerate() {
            if c.action != AudioAction::Copy
                && let Some(src) = p.audio_by_index(c.index)
            {
                for k in &src.stat_tags {
                    a.kv(format!("-metadata:s:a:{i}"), format!("{k}="));
                }
            }
        }
        let mut tags = |kind: &str, i: usize, lang: &Option<String>, title: &Option<String>| {
            if let Some(l) = lang {
                a.kv(format!("-metadata:s:{kind}:{i}"), format!("language={l}"));
            }
            if let Some(t) = title {
                a.kv(format!("-metadata:s:{kind}:{i}"), format!("title={t}"));
            }
        };
        for (i, c) in audio.iter().enumerate() {
            if let Some(src) = p.audio_by_index(c.index) {
                tags("a", i, &src.language, &src.title);
            }
        }
        for (i, c) in subs.iter().enumerate() {
            if let Some(src) = p.subtitle_by_index(c.index) {
                tags("s", i, &src.language, &src.title);
            }
        }
        for (j, e) in externals.iter().enumerate() {
            tags("s", subs.len() + j, &e.language, &None);
        }
    }
    if !mp4 {
        // Attachments made by `-attach` come after the copied fonts.
        let first = if fonts { p.attachments } else { 0 };
        attach_covers(&mut a, covers, first);
    }

    if mp4 {
        a.add(&["-movflags", "+faststart"]);
    }
    if damaged {
        // Don't give up when many frames fail to decode around a hole.
        a.add(&["-max_error_rate", "1"]);
    }
    if job.progress {
        a.add(&["-progress", "pipe:1", "-nostats"]);
    }
    for extra in split_extra(&s.extra_args)? {
        a.0.push(extra.into());
    }
    if job.raw_hevc {
        a.add(&["-f", "hevc"]);
    }
    a.0.push(job.output.into());
    Ok(a.0)
}

/// Mux step of the metadata-injection pipelines (Dolby Vision, HDR10+): video
/// from the injected raw HEVC, everything else from the source (input 0).
pub fn build_raw_mux(job: &EncodeJob, raw_video: &Path) -> Result<Vec<OsString>, String> {
    let fps = job
        .probe
        .video
        .as_ref()
        .map(|v| v.fps_rational.clone())
        .unwrap_or_else(|| "24/1".into());
    let mut copy_settings = job.settings.clone();
    copy_settings.codec = VideoCodec::Copy;
    // Extra arguments are meant for the encode; filters or encoder options
    // would make this stream-copy mux fail after the whole encode.
    copy_settings.extra_args.clear();
    let inner = EncodeJob {
        settings: &copy_settings,
        crop: None,
        ..job.clone()
    };
    let mut args = build(&inner)?;
    // Insert the raw stream after the last input (the source, then any external
    // subtitles) and remap the video to it.
    let inputs = args.iter().filter(|x| *x == "-i").count();
    let src_pos = args.iter().rposition(|x| x == "-i").ok_or("no input")? + 2;
    // A raw stream has no timestamps; generate them (B-frames reorder frames).
    let extra: Vec<OsString> = ["-fflags", "+genpts", "-f", "hevc", "-framerate"]
        .iter()
        .map(OsString::from)
        .chain([OsString::from(&fps), "-i".into(), raw_video.into()])
        .collect();
    args.splice(src_pos..src_pos, extra);
    let v_index = job.probe.video.as_ref().map(|v| v.index).unwrap_or(0);
    if let Some(m) = args.iter().position(|x| *x == *format!("0:{v_index}")) {
        args[m] = format!("{inputs}:v:0").into();
    }
    Ok(args)
}

/// Fix-tracks remux: every stream of the source copied as it is, plus the
/// external SRTs, with audio tracks shifted by `delays` (stream index, ms).
/// Global metadata, chapters and attachments come along. Source cover
/// streams in `cover.drop` aren't copied; `cover.embed` pictures go in as
/// MKV attachments (the Matroska muxer would turn a copied cover into an
/// ordinary video track) or MP4 `attached_pic` streams.
#[cfg(test)]
pub fn build_fix(
    p: &ProbeInfo,
    externals: &[ExternalSub],
    delays: &[(usize, i64)],
    cover: &crate::cover::Plan,
    container: Container,
    output: &Path,
) -> Result<Vec<OsString>, String> {
    build_fix_dropping(p, externals, &[], delays, cover, container, output)
}

/// [`build_fix`], leaving out the audio and subtitle streams in `drop_tracks`
/// (removed, or subtitles replaced by a resynced copy among `externals`).
/// If that takes the default audio track, the first one left becomes default.
pub fn build_fix_dropping(
    p: &ProbeInfo,
    externals: &[ExternalSub],
    drop_tracks: &[usize],
    delays: &[(usize, i64)],
    cover: &crate::cover::Plan,
    container: Container,
    output: &Path,
) -> Result<Vec<OsString>, String> {
    let drop_tracks: Vec<usize> = drop_tracks
        .iter()
        .copied()
        .filter(|i| p.subtitle_by_index(*i).is_some() || p.audio_by_index(*i).is_some())
        .collect();
    let audio: Vec<_> = p
        .audio
        .iter()
        .filter(|t| !drop_tracks.contains(&t.index))
        .collect();
    if audio.is_empty() && !p.audio.is_empty() {
        return Err("Keep at least one audio track".into());
    }
    let dropped = |i: usize| cover.drop.contains(&i) || drop_tracks.contains(&i);
    let covers = &cover.embed;
    if output == p.path.as_path() {
        return Err("The output file would overwrite the input".into());
    }
    let ext: Vec<&ExternalSub> = externals.iter().filter(|e| e.selected).collect();
    let delays: Vec<(usize, i64)> = delays
        .iter()
        .copied()
        .filter(|(i, ms)| *ms != 0 && audio.iter().any(|t| t.index == *i))
        .collect();
    // Covers taken out and put back unchanged (an MKV remux turns them back
    // into attachments) aren't a change on their own.
    let cover_change = covers.iter().any(|c| c.source.is_none())
        || cover
            .drop
            .iter()
            .any(|i| !covers.iter().any(|c| c.source == Some(*i)));
    if ext.is_empty() && delays.is_empty() && !cover_change && drop_tracks.is_empty() {
        return Err("Nothing to fix: no subtitle files, audio delay or cover art change".into());
    }
    let mov = output
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mov"));
    // The `mov` muxer takes an `attached_pic` stream and silently writes nothing.
    if mov && container == Container::Mp4 && !covers.is_empty() {
        return Err(MOV_COVER.into());
    }
    let mut a = Args(Vec::new());
    a.add(&["-hide_banner", "-y", "-i"]);
    a.0.push(p.path.as_os_str().into());
    for e in &ext {
        a.add(&["-f", "srt", "-i"]);
        a.0.push(e.path.as_os_str().into());
    }
    // The source again, shifted, once per distinct offset (as in `build`).
    let mut offsets: Vec<i64> = Vec::new();
    for (_, ms) in &delays {
        if !offsets.contains(ms) {
            offsets.push(*ms);
        }
    }
    for ms in &offsets {
        a.kv("-itsoffset", format!("{:.3}", *ms as f64 / 1000.0));
        a.kv("-i", &p.path);
    }
    let mp4 = container == Container::Mp4;
    let cover_input = 1 + ext.len() + offsets.len();
    if mp4 {
        for c in covers {
            a.kv("-i", &c.file);
        }
    }
    let delay_of = |i: usize| delays.iter().find(|(k, _)| *k == i).map(|(_, ms)| *ms);
    // Data streams are left out: MP4 timecode (`tmcd`) and MOV chapter-text
    // tracks can't be written back as data and stop the muxer, and an MP4's
    // chapter track would come back as a stray data track on every run
    // (`-map_chapters` writes the chapters themselves).
    if delays.is_empty() {
        a.add(&["-map", "0", "-map", "-0:d?"]);
        for i in cover.drop.iter().chain(&drop_tracks) {
            a.kv("-map", format!("-0:{i}"));
        }
    } else {
        // A hand-built probe has no stream list: video, audio, subtitles.
        let streams: Vec<(usize, String)> = if p.streams.is_empty() {
            let v = p.video.iter().map(|v| (v.index, "video".to_string()));
            let au = p.audio.iter().map(|t| (t.index, "audio".to_string()));
            let su = p
                .subtitles
                .iter()
                .map(|t| (t.index, "subtitle".to_string()));
            v.chain(au).chain(su).collect()
        } else {
            p.streams.clone()
        };
        // Stream by stream in file order, so every stream keeps its place;
        // a shifted audio track comes from its time-shifted input.
        for (i, kind) in &streams {
            match kind.as_str() {
                "data" => {}
                _ if dropped(*i) => {}
                "audio" => {
                    let input = delay_of(*i)
                        .and_then(|ms| offsets.iter().position(|o| *o == ms))
                        .map_or(0, |j| 1 + ext.len() + j);
                    a.kv("-map", format!("{input}:{i}"));
                }
                _ => a.kv("-map", format!("0:{i}")),
            }
        }
    }
    for k in 1..=ext.len() {
        a.kv("-map", format!("{k}:0"));
    }
    if mp4 {
        for j in 0..covers.len() {
            a.kv("-map", format!("{}:0", cover_input + j));
        }
    }
    a.add(&["-c", "copy", "-map_metadata", "0", "-map_chapters", "0"]);
    if mp4 {
        // New covers come after the copied video and cover streams.
        let video_streams = if p.streams.is_empty() {
            usize::from(p.video.is_some())
        } else {
            p.streams
                .iter()
                .filter(|(i, k)| (k == "video" || k == "cover") && !dropped(*i))
                .count()
        };
        for j in 0..covers.len() {
            a.kv(
                format!("-disposition:v:{}", video_streams + j),
                "attached_pic",
            );
        }
    } else {
        // Attachments made by `-attach` come after the copied ones.
        attach_covers(&mut a, covers, p.attachments);
    }
    // Packets shifted before 0 are dropped, as in `build`.
    for (i, t) in audio.iter().enumerate() {
        if delay_of(t.index).is_some_and(|ms| ms < 0) {
            a.kv(format!("-copypriorss:a:{i}"), "0");
        }
    }
    let lost_default = p
        .audio
        .iter()
        .any(|t| t.disposition.default && drop_tracks.contains(&t.index));
    if lost_default && !audio.iter().any(|t| t.disposition.default) {
        // `+` adds to the track's own flags instead of replacing them.
        a.kv("-disposition:a:0", "+default");
    }
    // Without any `-disposition`, ffmpeg itself turns the first of several
    // subtitle tracks on when none is default. Saying so for each kept track
    // stops that; `-` takes away one flag and leaves the track's others alone.
    let kept_subs: Vec<_> = p.subtitles.iter().filter(|s| !dropped(s.index)).collect();
    for (i, t) in kept_subs.iter().enumerate() {
        if !t.disposition.default {
            a.kv(format!("-disposition:s:{i}"), "-default");
        }
    }
    let first = kept_subs.len();
    for (j, e) in ext.iter().enumerate() {
        let i = first + j;
        a.kv(format!("-c:s:{i}"), if mp4 { "mov_text" } else { "srt" });
        a.kv(format!("-disposition:s:{i}"), external_disposition(e));
        if let Some(l) = &e.language {
            a.kv(format!("-metadata:s:s:{i}"), format!("language={l}"));
        }
        if let Some(t) = &e.title {
            a.kv(format!("-metadata:s:s:{i}"), format!("title={t}"));
        }
    }
    if mp4 {
        a.add(&["-movflags", "+faststart"]);
    } else {
        // Don't let the muxer make a subtitle track default on its own: players
        // would then show subtitles nobody asked for.
        a.add(&["-default_mode", "infer_no_subs"]);
    }
    // Name the muxer: from a `.part.m4v` name ffmpeg would pick `ipod`, which
    // refuses HEVC and chapter tracks. `.mov` from the file being written, so
    // a new `.mp4` from a `.mov` source is a real MP4.
    let muxer = match container {
        Container::Mkv => "matroska",
        Container::Mp4 if mov => "mov",
        Container::Mp4 => "mp4",
    };
    a.add(&["-progress", "pipe:1", "-nostats", "-f", muxer]);
    a.0.push(output.into());
    Ok(a.0)
}

pub const MOV_COVER: &str =
    "A .mov file can't hold cover art. Pick “Write a new file” (it becomes an MP4) to add a cover.";

/// Copy cover art stream `index` of the source to an image file, unchanged.
pub fn build_cover_extract(p: &ProbeInfo, index: usize, file: &Path) -> Vec<OsString> {
    let mut a = Args(Vec::new());
    a.add(&["-hide_banner", "-y", "-v", "error", "-i"]);
    a.0.push(p.path.as_os_str().into());
    a.kv("-map", format!("0:{index}"));
    a.add(&["-c", "copy", "-f", "image2", "-update", "1"]);
    a.0.push(file.into());
    a.0
}

/// `-attach` each cover as MKV attachment `first`, `first + 1`, …, with the
/// filename and mimetype tags the Matroska muxer requires.
fn attach_covers(a: &mut Args, covers: &[EmbedCover], first: usize) {
    for (j, c) in covers.iter().enumerate() {
        let k = first + j;
        a.kv("-attach", c.file.as_path());
        a.kv(format!("-metadata:s:t:{k}"), format!("mimetype={}", c.mime));
        a.kv(format!("-metadata:s:t:{k}"), format!("filename={}", c.name));
    }
}

/// Size of the encoded picture after cropping and downscaling (`scale_vaapi=w=-2`).
pub fn output_dimensions(
    p: &ProbeInfo,
    s: &EncodeSettings,
    crop: Option<Crop>,
) -> Option<(u32, u32)> {
    let v = p.video.as_ref()?;
    let (w, h) = crop.map_or((v.width, v.height), |c| (c.w, c.h));
    match s.downscale.height().filter(|t| *t < h) {
        Some(t) => Some((
            ((w as f64 * t as f64 / h as f64 / 2.0).round() as u32) * 2,
            t,
        )),
        None => Some((w, h)),
    }
}

/// Does ffmpeg's stderr look like the hardware decoder couldn't handle the input?
pub fn is_hw_decode_failure(stderr: &str) -> bool {
    let s = stderr.to_lowercase();
    [
        "failed to get hw surface",
        "hwaccel initialisation returned error",
        "failed setup for format vaapi",
        "no support for codec",
        "impossible to convert between the formats",
        "failed to create decode",
        "error while decoding stream",
        "device does not support the vaapi",
    ]
    .iter()
    .any(|p| s.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cover::{self, CoverAction, CoverChoice, EmbedCover, Plan};
    use crate::ffmpeg::probe::tests::sample_4k;
    use crate::settings::{Downscale, SizeMode};
    use crate::tracks::auto_select;

    fn langs() -> Vec<String> {
        vec!["nor".into(), "eng".into()]
    }

    fn args_for(s: &EncodeSettings, tweak: impl FnOnce(&mut EncodeJob)) -> Vec<String> {
        let p = sample_4k();
        let (sel, _, _) = auto_select(&p, &langs(), s);
        let out = Path::new("/out/movie-reencoded.mkv");
        let mut job = EncodeJob::new(&p, s, &sel, out, "/dev/dri/renderD128");
        job.video_kbps = Some(4000);
        tweak(&mut job);
        build(&job)
            .unwrap()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect()
    }

    /// Target-size jobs need the bitrate the window computes.
    fn kbps(mut j: EncodeJob) -> EncodeJob {
        j.video_kbps = Some(4000);
        j
    }

    fn has(args: &[String], seq: &[&str]) -> bool {
        args.windows(seq.len())
            .any(|w| w.iter().zip(seq).all(|(a, b)| a == b))
    }

    #[test]
    fn dropped_metadata_keeps_attachment_tags() {
        let mut p = sample_4k();
        p.attachments = 2;
        let s = EncodeSettings {
            keep_metadata: false,
            ..Default::default()
        };
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let out = Path::new("/out/movie-reencoded.mkv");
        let mut job = EncodeJob::new(&p, &s, &sel, out, "/dev/dri/renderD128");
        job.video_kbps = Some(4000);
        let a: Vec<String> = build(&job)
            .unwrap()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert!(has(&a, &["-map", "0:t?"]));
        assert!(has(&a, &["-map_metadata", "-1"]));
        assert!(has(&a, &["-map_metadata:s:t:0", "0:s:t:0"]));
        assert!(has(&a, &["-map_metadata:s:t:1", "0:s:t:1"]));
        // Kept metadata copies them anyway; no per-stream maps needed.
        let a = args_for(&EncodeSettings::default(), |_| {});
        assert!(!a.iter().any(|x| x.starts_with("-map_metadata:s:t")));
    }

    #[test]
    fn default_shape_hevc_target_size() {
        let a = args_for(&EncodeSettings::default(), |_| {});
        assert!(has(
            &a,
            &[
                "-hwaccel",
                "vaapi",
                "-hwaccel_output_format",
                "vaapi",
                "-vaapi_device",
                "/dev/dri/renderD128"
            ]
        ));
        assert!(has(
            &a,
            &[
                "-c:v",
                "hevc_vaapi",
                "-rc_mode",
                "VBR",
                "-b:v",
                "4000k",
                "-maxrate",
                "6000k",
                "-bufsize",
                "12000k"
            ]
        ));
        assert!(has(&a, &["-profile:v:0", "main10"]));
        // 10-bit source to 10-bit output: no format conversion, no filter.
        assert!(!a.contains(&"-vf".to_string()));
        assert!(has(&a, &["-g", "48"]));
        assert!(has(
            &a,
            &[
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-colorspace",
                "bt2020nc"
            ]
        ));
        assert!(has(&a, &["-progress", "pipe:1", "-nostats"]));
        assert_eq!(a.last().unwrap(), "/out/movie-reencoded.mkv");
        assert!(has(&a, &["-map_metadata", "0", "-map_chapters", "0"]));
    }

    #[test]
    fn track_maps_dispositions_and_tags() {
        let a = args_for(&EncodeSettings::default(), |_| {});
        // Video, Norwegian DTS (default), English E-AC-3 Atmos, English SRT full + forced.
        let maps: Vec<&String> = a
            .iter()
            .zip(a.iter().skip(1))
            .filter(|(k, _)| *k == "-map")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(maps, ["0:0", "0:4", "0:2", "0:6", "0:9"]);
        assert!(has(&a, &["-c:a:0", "eac3", "-b:a:0", "640k"]));
        assert!(has(&a, &["-disposition:a:0", "default"]));
        assert!(has(&a, &["-c:a:1", "copy", "-disposition:a:1", "0"]));
        assert!(has(&a, &["-c:s:0", "copy", "-disposition:s:0", "0"]));
        // Stale stats tags are cleared on the re-encoded video and converted audio only.
        assert!(has(&a, &["-metadata:s:v:0", "BPS-eng="]));
        assert!(has(&a, &["-metadata:s:v:0", "NUMBER_OF_BYTES-eng="]));
        assert!(!a.contains(&"-map_metadata:s:v:0".to_string()));
        assert!(has(&a, &["-c:s:1", "copy", "-disposition:s:1", "forced"]));
        assert!(has(&a, &["-metadata:s:a:0", "language=nob"]));
        assert!(has(&a, &["-metadata:s:a:1", "title=DD+ Atmos"]));
        assert!(has(&a, &["-metadata:s:s:1", "title=Forced"]));
        assert!(!a.contains(&"0:a?".to_string()));
    }

    #[test]
    fn mov_text_becomes_srt_in_mkv() {
        let mut p = sample_4k();
        p.subtitles[0].codec = "mov_text".into();
        let s = EncodeSettings::default();
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let out = Path::new("/o.mkv");
        let a: Vec<String> = build(&kbps(EncodeJob::new(&p, &s, &sel, out, "/d")))
            .unwrap()
            .into_iter()
            .map(|x| x.into_string().unwrap())
            .collect();
        assert!(has(&a, &["-c:s:0", "srt"]));
        assert!(has(&a, &["-c:s:1", "copy"]));
    }

    #[test]
    fn downmix_from_7_1() {
        let p = sample_4k();
        let s = EncodeSettings::default();
        let (mut sel, _, _) = auto_select(&p, &langs(), &s);
        for c in &mut sel.audio {
            c.selected = c.index == 1;
        }
        let out = Path::new("/o.mkv");
        let a: Vec<String> = build(&kbps(EncodeJob::new(
            &p,
            &s,
            &sel,
            out,
            "/dev/dri/renderD128",
        )))
        .unwrap()
        .into_iter()
        .map(|x| x.into_string().unwrap())
        .collect();
        assert!(has(
            &a,
            &["-c:a:0", "eac3", "-b:a:0", "640k", "-ac:a:0", "6"]
        ));
        assert!(has(&a, &["-metadata:s:a:0", "BPS-eng="]));
        sel.audio.iter_mut().find(|c| c.index == 1).unwrap().action = AudioAction::Aac {
            kbps: 256,
            stereo: true,
        };
        let a: Vec<String> = build(&kbps(EncodeJob::new(&p, &s, &sel, out, "/d")))
            .unwrap()
            .into_iter()
            .map(|x| x.into_string().unwrap())
            .collect();
        assert!(has(
            &a,
            &["-c:a:0", "aac", "-b:a:0", "256k", "-ac:a:0", "2"]
        ));
    }

    #[test]
    fn each_codec() {
        let mut s = EncodeSettings {
            size_mode: SizeMode::ConstantQuality,
            ..Default::default()
        };
        let a = args_for(&s, |_| {});
        assert!(has(&a, &["-rc_mode", "CQP", "-qp", "25"]));
        s.codec = VideoCodec::H264;
        s.qp = 23;
        let a = args_for(&s, |_| {});
        assert!(has(
            &a,
            &[
                "-c:v",
                "h264_vaapi",
                "-rc_mode",
                "CQP",
                "-qp",
                "23",
                "-profile:v:0",
                "high"
            ]
        ));
        // HDR source to 8-bit: convert on the GPU, drop the HDR colour tags.
        assert!(has(&a, &["-vf", "scale_vaapi=format=nv12"]));
        assert!(!a.contains(&"-color_trc".to_string()));
        s.codec = VideoCodec::Av1;
        s.qp = 28;
        let a = args_for(&s, |_| {});
        assert!(has(
            &a,
            &[
                "-c:v",
                "av1_vaapi",
                "-rc_mode",
                "CQP",
                "-global_quality",
                "112",
                "-profile:v:0",
                "main"
            ]
        ));
    }

    #[test]
    fn copy_mode_is_a_remux() {
        let s = EncodeSettings {
            codec: VideoCodec::Copy,
            ..Default::default()
        };
        let a = args_for(&s, |_| {});
        assert!(!a.contains(&"-hwaccel".to_string()) && !a.contains(&"-vaapi_device".to_string()));
        assert!(has(&a, &["-c:v", "copy"]));
        assert!(!a.contains(&"-vf".to_string()) && !a.contains(&"-rc_mode".to_string()));
        assert!(!a.contains(&"-map_metadata:s:v:0".to_string()));
    }

    #[test]
    fn each_rate_control_mode() {
        let mut s = EncodeSettings {
            size_mode: SizeMode::ConstantQuality,
            bitrate_kbps: 5000,
            ..Default::default()
        };
        s.rate_control = RateControl::Cbr;
        let a = args_for(&s, |_| {});
        assert!(has(
            &a,
            &[
                "-rc_mode", "CBR", "-b:v", "5000k", "-maxrate", "5000k", "-bufsize", "10000k"
            ]
        ));
        s.rate_control = RateControl::Vbr;
        s.maxrate_kbps = 9000;
        let a = args_for(&s, |_| {});
        assert!(has(
            &a,
            &["-rc_mode", "VBR", "-b:v", "5000k", "-maxrate", "9000k"]
        ));
        s.rate_control = RateControl::Qvbr;
        let a = args_for(&s, |_| {});
        assert!(has(
            &a,
            &["-rc_mode", "QVBR", "-global_quality", "25", "-b:v", "5000k"]
        ));
        s.rate_control = RateControl::Cqp;
        let a = args_for(&s, |_| {});
        assert!(has(&a, &["-rc_mode", "CQP", "-qp", "25"]) && !a.contains(&"-b:v".to_string()));
        // Target size with an explicit VBR override still uses the computed bitrate.
        let t = EncodeSettings {
            rate_control: RateControl::Vbr,
            ..Default::default()
        };
        assert!(has(&args_for(&t, |_| {}), &["-b:v", "4000k"]));
    }

    #[test]
    fn scaling_and_bit_depth() {
        let s = EncodeSettings {
            downscale: Downscale::P1080,
            ..Default::default()
        };
        let a = args_for(&s, |_| {});
        assert!(has(&a, &["-vf", "scale_vaapi=w=-2:h=1080"]));
        let s8 = EncodeSettings {
            downscale: Downscale::P1080,
            ten_bit: false,
            ..Default::default()
        };
        assert!(has(
            &args_for(&s8, |_| {}),
            &["-vf", "scale_vaapi=w=-2:h=1080:format=nv12"]
        ));
        assert!(has(&args_for(&s8, |_| {}), &["-profile:v:0", "main"]));
        // Never upscale: 2160p on a 2160p source is a no-op.
        let same = EncodeSettings {
            downscale: Downscale::P2160,
            ..Default::default()
        };
        assert!(!args_for(&same, |_| {}).contains(&"-vf".to_string()));
    }

    #[test]
    fn software_decode_fallback() {
        let s = EncodeSettings {
            downscale: Downscale::P1080,
            ..Default::default()
        };
        let a = args_for(&s, |j| j.decode = DecodeMode::Software);
        assert!(!a.contains(&"-hwaccel".to_string()));
        assert!(has(&a, &["-vaapi_device", "/dev/dri/renderD128", "-i"]));
        assert!(has(
            &a,
            &["-vf", "format=p010,hwupload,scale_vaapi=w=-2:h=1080"]
        ));
        let s8 = EncodeSettings {
            ten_bit: false,
            codec: VideoCodec::H264,
            ..Default::default()
        };
        assert!(has(
            &args_for(&s8, |j| j.decode = DecodeMode::Software),
            &["-vf", "format=nv12,hwupload"]
        ));
    }

    #[test]
    fn damaged_source_gets_tolerant_input_options() {
        let s = EncodeSettings::default();
        let mut p = sample_4k();
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let out = Path::new("/out/movie-reencoded.mkv");
        let args = |p: &ProbeInfo| -> Vec<String> {
            let mut job = EncodeJob::new(p, &s, &sel, out, "/dev/dri/renderD128");
            job.video_kbps = Some(4000);
            build(&job)
                .unwrap()
                .into_iter()
                .map(|a| a.into_string().unwrap())
                .collect()
        };
        let clean = args(&p);
        assert!(!clean.contains(&"+discardcorrupt+genpts".to_string()));
        assert!(!clean.contains(&"-max_error_rate".to_string()));
        p.damage = Some(crate::damage::Damage {
            header_duration: 100.0,
            data_end: 100.0,
            errors: 1,
            ..Default::default()
        });
        let a = args(&p);
        assert!(has(
            &a,
            &[
                "-fflags",
                "+discardcorrupt+genpts",
                "-err_detect",
                "ignore_err",
                "-i"
            ]
        ));
        assert!(has(&a, &["-max_error_rate", "1"]));
        // Copy (remux) gets the same input options: rebuilt timestamps help there too.
        let copy = EncodeSettings {
            codec: VideoCodec::Copy,
            ..Default::default()
        };
        let job = EncodeJob::new(&p, &copy, &sel, out, "/dev/dri/renderD128");
        let c: Vec<String> = build(&job)
            .unwrap()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert!(has(&c, &["-err_detect", "ignore_err", "-i"]));
    }

    #[test]
    fn deinterlace_on_cpu_switches_to_software_decode() {
        let s = EncodeSettings {
            deinterlace_double_rate: false,
            ..Default::default()
        };
        let a = args_for(&s, |j| {
            j.scan = Scan::Deinterlace {
                tff: false,
                double_rate: false,
            }
        });
        assert!(!a.contains(&"-hwaccel".to_string()));
        assert!(has(
            &a,
            &[
                "-vf",
                "bwdif=mode=send_frame:parity=bff:deint=all,format=p010,hwupload"
            ]
        ));
        assert!(has(&a, &["-g", "48"]));
    }

    #[test]
    fn inverse_telecine_runs_before_crop() {
        let crop = Some(Crop {
            w: 3840,
            h: 1608,
            x: 0,
            y: 276,
        });
        let a = args_for(&EncodeSettings::default(), |j| {
            j.scan = Scan::Telecine { tff: true };
            j.crop = crop;
        });
        assert!(!a.contains(&"-hwaccel".to_string()));
        assert!(has(
            &a,
            &[
                "-vf",
                "fieldmatch=order=tff:combmatch=full,yadif=deint=interlaced,decimate,crop=3840:1608:0:276,format=p010,hwupload"
            ]
        ));
        assert!(has(&a, &["-g", "38"]));
    }

    #[test]
    fn cropping_paths() {
        let crop = Some(Crop {
            w: 3840,
            h: 1608,
            x: 0,
            y: 276,
        });
        let s = EncodeSettings {
            downscale: Downscale::P1080,
            ..Default::default()
        };
        let a = args_for(&s, |j| j.crop = crop);
        assert!(has(
            &a,
            &[
                "-vf",
                "hwdownload,format=p010,crop=3840:1608:0:276,format=p010,hwupload,scale_vaapi=w=-2:h=1080"
            ]
        ));
        let a = args_for(&s, |j| {
            j.crop = crop;
            j.crop_on_gpu = true;
        });
        assert!(has(
            &a,
            &["-vf", "crop=3840:1608:0:276,scale_vaapi=w=-2:h=1080"]
        ));
        let a = args_for(&s, |j| {
            j.crop = crop;
            j.decode = DecodeMode::Software;
        });
        assert!(has(
            &a,
            &[
                "-vf",
                "crop=3840:1608:0:276,format=p010,hwupload,scale_vaapi=w=-2:h=1080"
            ]
        ));
    }

    #[test]
    fn mp4_drops_subtitles_and_adds_faststart() {
        let s = EncodeSettings {
            container: Container::Mp4,
            ..Default::default()
        };
        let a = args_for(&s, |j| j.output = Path::new("/out/x.mp4"));
        assert!(!a.contains(&"-c:s:0".to_string()));
        assert!(!a.contains(&"0:6".to_string()));
        assert!(has(&a, &["-movflags", "+faststart"]));
        assert!(has(&a, &["-tag:v:0", "hvc1"]));
    }

    #[test]
    fn hevc_remux_to_mp4_gets_hvc1() {
        let s = EncodeSettings {
            codec: VideoCodec::Copy,
            container: Container::Mp4,
            ..Default::default()
        };
        let a = args_for(&s, |j| j.output = Path::new("/out/x.mp4"));
        assert!(has(&a, &["-c:v", "copy"]));
        assert!(has(&a, &["-tag:v:0", "hvc1"]));
    }

    #[test]
    fn extra_arguments_are_split_not_shelled() {
        let s = EncodeSettings {
            extra_args: r#"-metadata title="My Film" -async_depth 4"#.into(),
            ..Default::default()
        };
        let a = args_for(&s, |_| {});
        assert!(has(
            &a,
            &[
                "-metadata",
                "title=My Film",
                "-async_depth",
                "4",
                "/out/movie-reencoded.mkv"
            ]
        ));
        assert!(split_extra("-x 'unbalanced").is_err());
        assert_eq!(split_extra("  ").unwrap(), Vec::<String>::new());
        let shown = display_command(
            "ffmpeg",
            &[OsString::from("-i"), OsString::from("my file.mkv")],
        );
        assert_eq!(shown, "ffmpeg -i 'my file.mkv'");
    }

    #[test]
    fn segments_and_video_only() {
        let s = EncodeSettings {
            size_mode: SizeMode::ConstantQuality,
            ..Default::default()
        };
        let a = args_for(&s, |j| {
            j.segment = Some((1440.0, 8.0));
            j.video_only = true;
            j.progress = false;
        });
        assert!(has(&a, &["-ss", "1440.000", "-t", "8.000", "-i"]));
        assert!(has(&a, &["-an", "-sn", "-dn"]));
        assert!(!a.contains(&"0:4".to_string()) && !a.contains(&"-progress".to_string()));
        assert!(!a.contains(&"-map_metadata".to_string()));
    }

    #[test]
    fn refuses_to_overwrite_input() {
        let p = sample_4k();
        let s = EncodeSettings::default();
        let sel = Selection::default();
        let job = EncodeJob::new(&p, &s, &sel, &p.path, "/d");
        assert!(build(&job).is_err());
    }

    #[test]
    fn dv_raw_and_mux() {
        let p = sample_4k();
        let s = EncodeSettings::default();
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let out = Path::new("/tmp/v.hevc");
        let mut job = EncodeJob::new(&p, &s, &sel, out, "/d");
        job.video_kbps = Some(4000);
        job.video_only = true;
        job.raw_hevc = true;
        let a: Vec<String> = build(&job)
            .unwrap()
            .into_iter()
            .map(|x| x.into_string().unwrap())
            .collect();
        assert!(has(&a, &["-f", "hevc", "/tmp/v.hevc"]));
        let final_out = Path::new("/out/x.mkv");
        let mux_job = EncodeJob::new(&p, &s, &sel, final_out, "/d");
        let m: Vec<String> = build_raw_mux(&mux_job, Path::new("/tmp/v_dv.hevc"))
            .unwrap()
            .into_iter()
            .map(|x| x.into_string().unwrap())
            .collect();
        assert!(has(
            &m,
            &[
                "-f",
                "hevc",
                "-framerate",
                "24000/1001",
                "-i",
                "/tmp/v_dv.hevc"
            ]
        ));
        assert!(has(&m, &["-map", "1:v:0", "-map", "0:4"]));
        assert!(has(&m, &["-c:v", "copy"]));
        assert!(!m.contains(&"-hwaccel".to_string()));
    }

    #[test]
    fn detects_hw_decode_failures() {
        assert!(is_hw_decode_failure(
            "[hevc @ 0x1] Failed setup for format vaapi: hwaccel initialisation returned error."
        ));
        assert!(!is_hw_decode_failure(
            "Conversion failed! No space left on device"
        ));
        // An encoder size limit is not a decode problem.
        assert!(!is_hw_decode_failure(
            "[hevc_vaapi @ 0x5] Hardware does not support encoding at size 320x240 (constraints: width 384-8192 height 128-4352)."
        ));
    }

    #[test]
    fn output_size_after_crop_and_scale() {
        let p = sample_4k();
        let s = EncodeSettings {
            downscale: Downscale::P1080,
            ..Default::default()
        };
        assert_eq!(output_dimensions(&p, &s, None), Some((1920, 1080)));
        let crop = Some(Crop {
            w: 3840,
            h: 1608,
            x: 0,
            y: 276,
        });
        assert_eq!(output_dimensions(&p, &s, crop), Some((2580, 1080)));
        assert_eq!(
            output_dimensions(&p, &EncodeSettings::default(), crop),
            Some((3840, 1608))
        );
    }

    #[test]
    fn target_mode_without_a_bitrate_refuses() {
        let p = sample_4k();
        let s = EncodeSettings::default();
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let out = Path::new("/out/movie-reencoded.mkv");
        let job = EncodeJob::new(&p, &s, &sel, out, "/dev/dri/renderD128");
        assert!(job.video_kbps.is_none());
        let e = build(&job).unwrap_err();
        assert!(e.contains("target size is too small"), "{e}");
        let mut p0 = p.clone();
        p0.duration = 0.0;
        let job = EncodeJob::new(&p0, &s, &sel, out, "/dev/dri/renderD128");
        assert!(build(&job).unwrap_err().contains("duration is unknown"));
    }

    #[test]
    fn gpu_crop_is_always_applied_by_scale_vaapi() {
        let crop = Some(Crop {
            w: 3840,
            h: 1608,
            x: 0,
            y: 276,
        });
        let a = args_for(&EncodeSettings::default(), |j| {
            j.crop = crop;
            j.crop_on_gpu = true;
        });
        assert!(has(
            &a,
            &["-vf", "crop=3840:1608:0:276,scale_vaapi=w=3840:h=1608"]
        ));
    }

    #[test]
    fn dv_mux_ignores_extra_args_and_generates_timestamps() {
        let p = sample_4k();
        let s = EncodeSettings {
            extra_args: "-vf eq=contrast=1.1".into(),
            ..Default::default()
        };
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let job = EncodeJob::new(&p, &s, &sel, Path::new("/out/x.mkv"), "/d");
        let m: Vec<String> = build_raw_mux(&job, Path::new("/tmp/v_dv.hevc"))
            .unwrap()
            .into_iter()
            .map(|x| x.into_string().unwrap())
            .collect();
        assert!(!m.contains(&"eq=contrast=1.1".to_string()));
        assert!(has(&m, &["-fflags", "+genpts", "-f", "hevc"]));
    }

    #[test]
    fn dispositions_keep_source_flags() {
        let mut p = sample_4k();
        // Forced English subtitles flagged default+forced; English audio flagged original.
        p.subtitles
            .iter_mut()
            .find(|s| s.index == 9)
            .unwrap()
            .disposition
            .default = true;
        p.audio
            .iter_mut()
            .find(|a| a.index == 2)
            .unwrap()
            .disposition
            .original = true;
        let s = EncodeSettings::default();
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let out = Path::new("/out/movie-reencoded.mkv");
        let mut job = EncodeJob::new(&p, &s, &sel, out, "/dev/dri/renderD128");
        job.video_kbps = Some(4000);
        let a: Vec<String> = build(&job)
            .unwrap()
            .into_iter()
            .map(|x| x.into_string().unwrap())
            .collect();
        assert!(a.iter().any(|x| x == "default+forced"), "{a:?}");
        assert!(a.iter().any(|x| x.contains("original")), "{a:?}");
    }

    fn ext(path: &str, lang: Option<&str>, kind: crate::subs::ExtKind) -> ExternalSub {
        ExternalSub {
            path: path.into(),
            language: lang.map(Into::into),
            kind,
            selected: true,
            sync: false,
            offset_ms: 0,
            auto: false,
            bytes: 0,
            title: None,
            default: false,
        }
    }

    fn strings(v: Vec<OsString>) -> Vec<String> {
        v.into_iter().map(|x| x.into_string().unwrap()).collect()
    }

    #[test]
    fn external_subtitles_are_extra_inputs_after_embedded_ones() {
        use crate::subs::ExtKind;
        let mut unused = ext("/s/off.srt", Some("swe"), ExtKind::Full);
        unused.selected = false;
        // `args_for` builds its own job, so the slice has to outlive it.
        let externals: &'static [ExternalSub] = Vec::leak(vec![
            ext("/s/F.no.srt", Some("nor"), ExtKind::Full),
            unused,
            ext("/s/F.en.forced.srt", Some("eng"), ExtKind::Forced),
        ]);
        let a = args_for(&EncodeSettings::default(), |j| j.externals = externals);
        assert!(has(
            &a,
            &[
                "-f",
                "srt",
                "-i",
                "/s/F.no.srt",
                "-f",
                "srt",
                "-i",
                "/s/F.en.forced.srt"
            ]
        ));
        assert!(!a.contains(&"/s/off.srt".to_string()));
        let embedded = a.iter().filter(|x| x.starts_with("-c:s:")).count() - 2;
        let (i, k) = (embedded, embedded + 1);
        assert!(has(&a, &["-map", "1:0", "-map", "2:0"]));
        assert!(has(
            &a,
            &[
                &format!("-c:s:{i}"),
                "srt",
                &format!("-disposition:s:{i}"),
                "0"
            ]
        ));
        assert!(has(
            &a,
            &[
                &format!("-c:s:{k}"),
                "srt",
                &format!("-disposition:s:{k}"),
                "forced"
            ]
        ));
        assert!(has(&a, &[&format!("-metadata:s:s:{i}"), "language=nor"]));
        assert!(has(&a, &[&format!("-metadata:s:s:{k}"), "language=eng"]));
        // The external inputs come after the source and before the output options.
        let src = a.iter().position(|x| x == "/s/F.no.srt").unwrap();
        assert!(a.iter().position(|x| x == "-c:v").unwrap() > src);
    }

    #[test]
    fn external_subtitles_in_mp4_become_mov_text() {
        use crate::subs::ExtKind;
        let externals: &'static [ExternalSub] =
            Vec::leak(vec![ext("/s/F.no.srt", Some("nor"), ExtKind::Full)]);
        let s = EncodeSettings {
            container: Container::Mp4,
            ..Default::default()
        };
        let a = args_for(&s, |j| j.externals = externals);
        // Embedded subtitles are dropped for MP4, so the external one is s:0.
        assert!(has(&a, &["-map", "1:0"]));
        assert!(has(&a, &["-c:s:0", "mov_text"]));
        // Video-only runs (estimates, VMAF, raw DV) never read them.
        let a = args_for(&EncodeSettings::default(), |j| {
            j.externals = externals;
            j.video_only = true;
        });
        assert!(!a.contains(&"/s/F.no.srt".to_string()));
    }

    #[test]
    fn dv_mux_with_external_subtitles_numbers_inputs_right() {
        use crate::subs::ExtKind;
        let p = sample_4k();
        let s = EncodeSettings::default();
        let (sel, _, _) = auto_select(&p, &langs(), &s);
        let externals = vec![ext("/s/F.no.srt", Some("nor"), ExtKind::Full)];
        let mut job = EncodeJob::new(&p, &s, &sel, Path::new("/out/x.mkv"), "/d");
        job.externals = &externals;
        let m = strings(build_raw_mux(&job, Path::new("/tmp/v_dv.hevc")).unwrap());
        // Source = 0, subtitle = 1, raw video = 2.
        assert!(has(&m, &["-i", "/s/F.no.srt", "-fflags", "+genpts"]));
        assert!(has(&m, &["-map", "2:v:0"]));
        assert!(has(&m, &["-map", "1:0"]));
        let raw = m.iter().position(|x| x == "/tmp/v_dv.hevc").unwrap();
        assert_eq!(m.iter().take(raw).filter(|x| *x == "-i").count(), 3);
    }

    #[test]
    fn embed_copies_everything_and_appends_subtitles() {
        use crate::subs::ExtKind;
        let p = sample_4k();
        let embedded = p.subtitles.len();
        let externals = vec![
            ext("/s/F.no.srt", Some("nor"), ExtKind::Full),
            ext("/s/F.en.sdh.srt", None, ExtKind::Sdh),
        ];
        let out = Path::new("/lib/F.part.mkv");
        let a =
            strings(build_fix(&p, &externals, &[], &Plan::default(), Container::Mkv, out).unwrap());
        assert!(has(
            &a,
            &[
                "-map", "0", "-map", "-0:d?", "-map", "1:0", "-map", "2:0", "-c", "copy"
            ]
        ));
        assert!(has(&a, &["-map_metadata", "0", "-map_chapters", "0"]));
        let i = embedded;
        assert!(has(
            &a,
            &[
                &format!("-c:s:{i}"),
                "srt",
                &format!("-disposition:s:{i}"),
                "0"
            ]
        ));
        assert!(has(&a, &[&format!("-metadata:s:s:{i}"), "language=nor"]));
        let k = embedded + 1;
        assert!(has(
            &a,
            &[&format!("-disposition:s:{k}"), "hearing_impaired"]
        ));
        assert!(!a.contains(&format!("-metadata:s:s:{k}")));
        assert!(has(&a, &["-default_mode", "infer_no_subs"]));
        assert!(has(&a, &["-f", "matroska", "/lib/F.part.mkv"]));
        assert_eq!(a.last().unwrap(), "/lib/F.part.mkv");
        let a =
            strings(build_fix(&p, &externals, &[], &Plan::default(), Container::Mp4, out).unwrap());
        assert!(has(&a, &[&format!("-c:s:{i}"), "mov_text"]));
        assert!(has(&a, &["-movflags", "+faststart"]));
        assert!(has(&a, &["-f", "mp4"]));
        assert!(
            build_fix(
                &p,
                &externals,
                &[],
                &Plan::default(),
                Container::Mkv,
                &p.path
            )
            .is_err()
        );
        assert!(build_fix(&p, &[], &[], &Plan::default(), Container::Mkv, out).is_err());
    }

    #[test]
    fn fix_drops_removed_and_resynced_subtitles() {
        use crate::subs::ExtKind;
        let p = sample_4k();
        assert!(p.subtitles.len() >= 2);
        let (s0, s1) = (p.subtitles[0].index, p.subtitles[1].index);
        let out = Path::new("/lib/F.part.mkv");
        // Removing a track alone is a fix.
        let a = strings(
            build_fix_dropping(&p, &[], &[s0], &[], &Plan::default(), Container::Mkv, out).unwrap(),
        );
        assert!(has(
            &a,
            &["-map", "0", "-map", "-0:d?", "-map", &format!("-0:{s0}")]
        ));
        // A resynced copy replaces its track: added after the kept ones.
        let synced = vec![ext("/t/emb.srt", Some("nor"), ExtKind::Full)];
        let a = strings(
            build_fix_dropping(
                &p,
                &synced,
                &[s0, s1],
                &[],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(has(&a, &["-map", &format!("-0:{s1}")]));
        let i = p.subtitles.len() - 2;
        assert!(has(&a, &[&format!("-c:s:{i}"), "srt"]));
        assert!(has(&a, &[&format!("-metadata:s:s:{i}"), "language=nor"]));
        assert!(has(&a, &[&format!("-disposition:s:{i}"), "0"]));
        // A copy of a titled default+forced track keeps both.
        let mut forced = ext("/t/emb.srt", Some("eng"), ExtKind::Forced);
        forced.title = Some("Signs & Songs".into());
        forced.default = true;
        let a = strings(
            build_fix_dropping(
                &p,
                &[forced],
                &[s0, s1],
                &[],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(has(&a, &[&format!("-disposition:s:{i}"), "default+forced"]));
        assert!(has(
            &a,
            &[&format!("-metadata:s:s:{i}"), "title=Signs & Songs"]
        ));
        // With an audio delay the streams are mapped one by one; dropped ones are skipped.
        let a2 = p.audio[0].index;
        let a = strings(
            build_fix_dropping(
                &p,
                &[],
                &[s0],
                &[(a2, 200)],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(!has(&a, &["-map", &format!("0:{s0}")]));
        assert!(has(&a, &["-map", &format!("0:{s1}")]));
        // Removing the default audio track hands the flag to the next one, and
        // a delayed track's options follow its new place.
        let mut q = p.clone();
        for (k, t) in q.audio.iter_mut().enumerate() {
            t.disposition.default = k == 0;
        }
        let fix = |drop: &[usize], delays: &[(usize, i64)]| {
            build_fix_dropping(&q, &[], drop, delays, &Plan::default(), Container::Mkv, out)
                .map(strings)
        };
        let (d, n) = (q.audio[0].index, q.audio[1].index);
        let a = fix(&[d], &[]).unwrap();
        assert!(has(&a, &["-map", &format!("-0:{d}")]));
        assert!(has(&a, &["-disposition:a:0", "+default"]));
        let a = fix(&[d], &[(n, -100), (d, 50)]).unwrap();
        assert!(!has(&a, &["-map", &format!("0:{d}")]));
        assert!(has(&a, &["-copypriorss:a:0", "0"]));
        assert!(!a.contains(&"0.050".to_string()));
        assert!(
            !fix(&[n], &[])
                .unwrap()
                .contains(&"-disposition:a:0".to_string())
        );
        // Kept subtitles that aren't default are told to stay that way, or
        // ffmpeg would turn the first one on.
        let mut plain = q.clone();
        for t in &mut plain.subtitles {
            t.disposition.default = false;
        }
        plain.subtitles[1].disposition.default = true;
        let a = strings(
            build_fix_dropping(
                &plain,
                &[],
                &[n],
                &[],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(has(&a, &["-disposition:s:0", "-default"]));
        assert!(!a.contains(&"-disposition:s:1".to_string()));
        // ...but one audio track has to stay.
        let all: Vec<usize> = q.audio.iter().map(|t| t.index).collect();
        assert!(fix(&all, &[]).is_err());
        let mut sel = crate::tracks::Selection::default();
        for i in &all {
            sel.set_fix_audio(&q, *i, false);
        }
        assert_eq!(sel.fix_audio_removed, all[..all.len() - 1]);
        // An index that isn't an audio or subtitle track is ignored.
        assert!(
            build_fix_dropping(&p, &[], &[9999], &[], &Plan::default(), Container::Mkv, out)
                .is_err()
        );
    }

    #[test]
    fn fix_shifts_audio_in_place_without_reencoding() {
        use crate::subs::ExtKind;
        let p = sample_4k();
        let src = p.path.to_string_lossy().into_owned();
        let out = Path::new("/lib/F.part.mkv");
        let (a2, a3) = (p.audio[1].index, p.audio[2].index);
        // Audio only: no subtitle files needed.
        let a = strings(
            build_fix(
                &p,
                &[],
                &[(a2, -100), (a3, 0)],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(has(&a, &["-itsoffset", "-0.100", "-i", &src]));
        assert_eq!(a.iter().filter(|x| *x == "-itsoffset").count(), 1);
        // Every audio track keeps its place; only the shifted one comes from input 1.
        let maps: Vec<&String> = a
            .iter()
            .zip(a.iter().skip(1))
            .filter(|(k, _)| *k == "-map")
            .map(|(_, v)| v)
            .collect();
        // File order, data streams left out.
        let want: Vec<String> = p
            .streams
            .iter()
            .filter(|(_, k)| k != "data")
            .map(|(i, _)| format!("{}:{i}", if *i == a2 { 1 } else { 0 }))
            .collect();
        assert!(!p.streams.is_empty());
        assert_eq!(maps, want.iter().collect::<Vec<_>>());
        assert!(has(&a, &["-c", "copy"]));
        assert!(has(&a, &["-copypriorss:a:1", "0"]));
        assert!(!a.iter().any(|x| x.starts_with("-filter")));

        // With subtitle files: they come before the shifted input.
        let externals = vec![ext("/s/F.no.srt", Some("nor"), ExtKind::Full)];
        let a = strings(
            build_fix(
                &p,
                &externals,
                &[(a2, 250)],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(has(&a, &["-itsoffset", "0.250", "-i", &src]));
        assert!(has(&a, &["-map", &format!("2:{a2}")]));
        let last_sub = p.subtitles.last().unwrap().index;
        assert!(has(&a, &["-map", &format!("0:{last_sub}"), "-map", "1:0"]));
        assert!(!a.iter().any(|x| x.starts_with("-copypriorss")));
        // A hand-built probe without a stream list: video, audio, subtitles.
        let mut bare = p.clone();
        bare.streams.clear();
        let a = strings(
            build_fix(
                &bare,
                &[],
                &[(a2, 250)],
                &Plan::default(),
                Container::Mkv,
                out,
            )
            .unwrap(),
        );
        assert!(has(
            &a,
            &["-map", "0:0", "-map", &format!("0:{}", p.audio[0].index)]
        ));
        assert!(has(&a, &["-map", &format!("1:{a2}")]));
        // A new .mp4 from a .mov source is written as MP4, in place stays mov.
        let mut mov = p.clone();
        mov.path = "/lib/C.mov".into();
        let a = strings(
            build_fix(
                &mov,
                &externals,
                &[],
                &Plan::default(),
                Container::Mp4,
                Path::new("/o/C-x.mp4"),
            )
            .unwrap(),
        );
        assert!(has(&a, &["-f", "mp4", "/o/C-x.mp4"]));
        let a = strings(
            build_fix(
                &mov,
                &externals,
                &[],
                &Plan::default(),
                Container::Mp4,
                Path::new("/lib/C.part.mov"),
            )
            .unwrap(),
        );
        assert!(has(&a, &["-f", "mov"]));
        // A zero delay alone is nothing to do.
        assert!(build_fix(&p, &[], &[(a2, 0)], &Plan::default(), Container::Mkv, out).is_err());
    }

    #[test]
    fn fix_puts_cover_art_back_as_an_mkv_attachment() {
        use crate::ffmpeg::probe::Cover;
        let mut p = sample_4k();
        p.attachments = 1;
        p.streams.push((20, "attachment".into()));
        p.streams.push((21, "cover".into()));
        p.covers.push(Cover {
            index: 21,
            codec: "mjpeg".into(),
            filename: Some("cover.jpg".into()),
            mimetype: Some("image/jpeg".into()),
        });
        let externals = [ext("/s/F.no.srt", Some("nor"), crate::subs::ExtKind::Full)];
        let keep = CoverChoice::default();
        let dir = Path::new("/tmp/j");
        let plan = cover::plan(&p, &keep, Container::Mkv, true, dir);
        let out = Path::new("/lib/F.part.mkv");
        let cover_args = |a: &[String], file: &str| {
            has(a, &["-attach", file])
                && has(a, &["-metadata:s:t:1", "mimetype=image/jpeg"])
                && has(a, &["-metadata:s:t:1", "filename=cover.jpg"])
        };
        // No delay: everything, minus data streams and the cover stream.
        let a = strings(build_fix(&p, &externals, &[], &plan, Container::Mkv, out).unwrap());
        assert!(has(&a, &["-map", "0", "-map", "-0:d?", "-map", "-0:21"]));
        assert!(cover_args(&a, "/tmp/j/0-cover.jpg"));
        // With a delay: the cover stream isn't mapped, the font attachment is.
        let a2 = p.audio[1].index;
        let a = strings(build_fix(&p, &[], &[(a2, 100)], &plan, Container::Mkv, out).unwrap());
        assert!(!has(&a, &["-map", "0:21"]) && has(&a, &["-map", "0:20"]));
        assert!(cover_args(&a, "/tmp/j/0-cover.jpg"));
        // MP4 keeps covers as a flagged stream on its own; not extracted.
        let mp4 = cover::plan(&p, &keep, Container::Mp4, true, dir);
        let a = strings(build_fix(&p, &externals, &[], &mp4, Container::Mp4, out).unwrap());
        assert!(!a.iter().any(|x| x == "-attach" || x == "-0:21"));
        // A new cover alone is something to fix; the old one is left out.
        let new = CoverChoice {
            action: CoverAction::Replace("/pics/a.png".into()),
            ..Default::default()
        };
        let plan = cover::plan(&p, &new, Container::Mkv, true, dir);
        let a = strings(build_fix(&p, &[], &[], &plan, Container::Mkv, out).unwrap());
        assert!(has(&a, &["-map", "-0:21"]) && cover_args(&a, "/tmp/j/cover.jpg"));
        // MP4: the picture is an input, copied as attached_pic after the video
        // streams that are kept (the film; the old cover is dropped).
        let plan = cover::plan(&p, &new, Container::Mp4, true, dir);
        let a = strings(build_fix(&p, &[], &[], &plan, Container::Mp4, out).unwrap());
        assert!(has(&a, &["-i", "/tmp/j/cover.jpg"]));
        assert!(has(&a, &["-map", "1:0"]));
        assert!(has(&a, &["-disposition:v:1", "attached_pic"]));
        assert!(!a.iter().any(|x| x == "-attach"));
        // Removing it is something to fix too.
        let rm = CoverChoice {
            action: CoverAction::Remove,
            ..Default::default()
        };
        let plan = cover::plan(&p, &rm, Container::Mkv, true, dir);
        let a = strings(build_fix(&p, &[], &[], &plan, Container::Mkv, out).unwrap());
        assert!(has(&a, &["-map", "-0:21"]) && !a.iter().any(|x| x == "-attach"));
        // Keeping the cover in an MKV takes it out and puts it back: no change.
        let plan = cover::plan(&p, &keep, Container::Mkv, true, dir);
        assert!(build_fix(&p, &[], &[], &plan, Container::Mkv, out).is_err());
        // The mov muxer drops a new cover without a word: refused.
        let plan = cover::plan(&p, &new, Container::Mp4, true, dir);
        let mov = Path::new("/lib/F.part.mov");
        assert_eq!(
            build_fix(&p, &[], &[], &plan, Container::Mp4, mov),
            Err(MOV_COVER.to_string())
        );
        // Removing one from a .mov works.
        let plan = cover::plan(&p, &rm, Container::Mp4, true, dir);
        assert!(build_fix(&p, &[], &[], &plan, Container::Mp4, mov).is_ok());
        // Probe: an attached_pic video stream is a cover, not the video.
        let q = crate::ffmpeg::probe::parse(
            r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"h264","width":64,"height":64},
            {"index":1,"codec_type":"video","codec_name":"png","disposition":{"attached_pic":1},
             "tags":{"filename":"folder.png"}}],"format":{"duration":"2"}}"#,
        )
        .unwrap();
        assert_eq!(q.video.as_ref().unwrap().index, 0);
        assert_eq!(q.streams[1], (1, "cover".to_string()));
        assert_eq!(q.covers[0].file_name(), "folder.png");
        assert_eq!(q.covers[0].mime(), "image/png");
    }

    #[test]
    fn audio_offsets_add_shifted_inputs_and_keep_copies() {
        let p = sample_4k();
        let src = p.path.to_string_lossy().into_owned();
        let s = EncodeSettings::default();
        let (mut sel, _, _) = auto_select(&p, &langs(), &s);
        // Selected: Norwegian DTS (0:4, converted) then English E-AC-3 (0:2, copied).
        for c in &mut sel.audio {
            c.offset_ms = match c.index {
                4 => 250,
                2 => -120,
                _ => 0,
            };
        }
        let externals = [ext("/s/F.no.srt", Some("nob"), crate::subs::ExtKind::Full)];
        let out = Path::new("/out/x.mkv");
        let mut job = EncodeJob::new(&p, &s, &sel, out, "/d");
        job.video_kbps = Some(4000);
        job.externals = &externals;
        let a = strings(build(&job).unwrap());
        // Source, external SRT, then one shifted copy of the source per offset.
        assert!(has(&a, &["-f", "srt", "-i", "/s/F.no.srt"]));
        assert!(has(&a, &["-itsoffset", "0.250", "-i", &src]));
        assert!(has(&a, &["-itsoffset", "-0.120", "-i", &src]));
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 4);
        assert!(has(&a, &["-map", "0:0", "-map", "2:4", "-map", "3:2"]));
        assert!(has(&a, &["-map", "1:0"]));
        // Copied audio stays a copy; metadata and chapters still come from input 0.
        assert!(has(&a, &["-c:a:1", "copy"]));
        assert!(has(&a, &["-map_metadata", "0", "-map_chapters", "0"]));
        // Only the early (negative) track drops what lands before 0.
        assert!(has(&a, &["-copypriorss:a:1", "0"]));
        assert!(!a.iter().any(|x| x.starts_with("-filter:a:0")));
        // A converted track with a negative offset is trimmed instead.
        let mut conv = sel.clone();
        for c in &mut conv.audio {
            if c.index == 4 {
                c.offset_ms = -80;
            }
        }
        let cj = EncodeJob {
            selection: &conv,
            ..job.clone()
        };
        let a = strings(build(&cj).unwrap());
        assert!(has(&a, &["-c:a:0", "eac3"]));
        assert!(has(&a, &["-filter:a:0", "atrim=start=0"]));

        // Two tracks with the same offset share one input; zero adds none.
        let mut same = sel.clone();
        for c in &mut same.audio {
            c.offset_ms = if c.selected { 300 } else { 0 };
        }
        let job = EncodeJob {
            selection: &same,
            ..job
        };
        let a = strings(build(&job).unwrap());
        assert_eq!(a.iter().filter(|x| *x == "-itsoffset").count(), 1);
        assert!(has(&a, &["-map", "2:4", "-map", "2:2"]));

        // Dolby Vision mux: the raw stream comes after the shifted input.
        let m = strings(build_raw_mux(&job, Path::new("/tmp/v_dv.hevc")).unwrap());
        assert!(has(&m, &["-map", "3:v:0", "-map", "2:4"]));
        assert!(has(&m, &["-itsoffset", "0.300", "-i", &src, "-fflags"]));

        // Video-only sample encodes ignore offsets.
        let mut v = job.clone();
        v.video_only = true;
        assert!(!strings(build(&v).unwrap()).contains(&"-itsoffset".to_string()));
    }

    #[test]
    fn audio_offset_inputs_follow_the_segment() {
        let p = sample_4k();
        let s = EncodeSettings::default();
        let (mut sel, _, _) = auto_select(&p, &langs(), &s);
        for c in &mut sel.audio {
            c.offset_ms = 500;
        }
        let out = Path::new("/out/x.mkv");
        let mut job = EncodeJob::new(&p, &s, &sel, out, "/d");
        job.video_kbps = Some(4000);
        job.segment = Some((60.0, 8.0));
        let a = strings(build(&job).unwrap());
        assert_eq!(a.iter().filter(|x| *x == "-ss").count(), 2);
        assert!(has(
            &a,
            &["-ss", "60.000", "-t", "8.000", "-itsoffset", "0.500"]
        ));
    }

    fn jpg(file: &str) -> EmbedCover {
        EmbedCover {
            file: file.into(),
            mime: "image/jpeg".into(),
            name: "cover.jpg".into(),
            source: None,
        }
    }

    /// `args_for`, with cover art.
    fn args_with_covers(
        s: &EncodeSettings,
        covers: &[EmbedCover],
        video_only: bool,
    ) -> Vec<String> {
        let p = sample_4k();
        let (sel, _, _) = auto_select(&p, &langs(), s);
        let out = Path::new("/out/movie-reencoded.mkv");
        let mut job = EncodeJob::new(&p, s, &sel, out, "/dev/dri/renderD128");
        job.video_kbps = Some(4000);
        job.covers = covers;
        job.video_only = video_only;
        strings(build(&job).unwrap())
    }

    #[test]
    fn encode_attaches_cover_art_to_mkv() {
        let covers = [jpg("/t/cover.jpg")];
        let s = EncodeSettings::default();
        let a = args_with_covers(&s, &covers, false);
        assert!(has(&a, &["-attach", "/t/cover.jpg"]));
        // sample_4k has no fonts, so the cover is attachment 0.
        assert!(has(&a, &["-metadata:s:t:0", "mimetype=image/jpeg"]));
        assert!(has(&a, &["-metadata:s:t:0", "filename=cover.jpg"]));
        assert!(!a.iter().any(|x| x == "attached_pic"));
        // Samples for the estimate and VMAF never carry it.
        let a = args_with_covers(&s, &covers, true);
        assert!(!a.iter().any(|x| x == "-attach"));
    }

    #[test]
    fn encode_puts_cover_art_in_mp4_as_attached_pic() {
        let covers = [jpg("/t/cover.jpg")];
        let s = EncodeSettings {
            container: Container::Mp4,
            downscale: Downscale::P1080,
            ..Default::default()
        };
        let a = args_with_covers(&s, &covers, false);
        assert!(has(&a, &["-i", "/t/cover.jpg"]));
        let last_input = a.iter().rposition(|x| x == "-i").unwrap();
        assert_eq!(a[last_input + 1], "/t/cover.jpg");
        assert!(has(&a, &["-map", "1:0"]));
        assert!(has(
            &a,
            &["-c:v:1", "copy", "-disposition:v:1", "attached_pic"]
        ));
        // Filters, profile and tag must not reach the copied picture.
        assert!(a.iter().any(|x| x == "-filter:v:0") && !a.iter().any(|x| x == "-vf"));
        assert!(has(&a, &["-profile:v:0", "main10"]));
        assert!(has(&a, &["-tag:v:0", "hvc1"]));
        assert!(!a.iter().any(|x| x == "-attach"));
        // Without a cover the filter stays `-vf`.
        let a = args_for(&s, |_| {});
        assert!(a.iter().any(|x| x == "-vf"));
    }
}
