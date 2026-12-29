//! Tooltip and help text, kept in one place so it's easy to edit.

pub const PRESET: &str = "Starting point for the settings below. “Shrink for library” turns a big remux into a 2–5 GB HEVC 10-bit file that direct-plays on Apple TV. Save your own from the menu.";

pub const CODEC: &str = "Video format of the output. HEVC is the best default for Apple TV: small files, HDR10, plays everywhere. H.264 is bigger at the same quality but plays on anything. Copy keeps the video untouched and only changes tracks and container.";
pub const CODEC_AV1: &str = "AV1 is the most efficient, but older Apple TV 4K models (before 2022) can't decode it in hardware, so the NAS may have to transcode the video. Use HEVC for direct play.";

pub const SIZE_MODE: &str = "Target size: pick the file size; the bitrate is calculated for you. Constant quality: pick a quality level; the size depends on how hard the video is to compress.";
pub const TARGET_SIZE: &str = "Wanted output size. The encoder aims about 3% under it because hardware encoding is single-pass and can overshoot. 2–3 GB is fine for 1080p, 4–5 GB for 4K.";
pub const QUALITY: &str = "Lower = better quality and bigger file. 20–28 is typical; each step of about 6 roughly halves or doubles the size. AV1 uses a 0–63 scale where 28 is a good start.";
pub const TEN_BIT: &str = "10-bit keeps HDR and reduces banding in skies and dark scenes, at almost no size cost. Needed for HDR sources. Only HEVC and AV1 support it.";
pub const DOWNSCALE: &str = "Smaller resolution = much smaller file at the same quality. 4K → 1080p is a good trade when the target size is small or the screen is under ~65″. Never upscales.";
pub const CONTAINER: &str = "MKV holds every kind of audio and subtitle track and is best for Plex. MP4 is more widely supported by phones and browsers but drops subtitles and some audio formats.";
pub const APPLE_AUDIO: &str = "Converts audio Apple TV can't play natively (TrueHD, DTS, DTS-HD MA, Opus) so the NAS never has to transcode. Compatible tracks (AAC, AC-3, E-AC-3 incl. Atmos, FLAC) are copied as they are.";
pub const DOWNMIX: &str = "Converts every multichannel track (5.1, 7.1) to stereo AAC at 224 kb/s, whatever its codec. Small and plays everywhere, good for TV speakers or headphones, but surround and Atmos are lost. Stereo tracks follow the normal rules. You can still change each track below.";
pub const FALLBACK: &str = "What multichannel TrueHD/DTS becomes. E-AC-3 5.1 at 640 kb/s is small and plays everywhere, but 7.1 is folded to 5.1 and Atmos is lost. AAC 7.1 keeps all channels (lossy). FLAC 7.1 is lossless but large.";
pub const AUDIO_OFFSET: &str = "Fixes lip-sync when the source itself is out of sync. Positive = the sound comes later (use it when voices are heard before the lips move), negative = earlier. Same sign as the audio delay in mpv and VLC. Easiest: “Tune in mpv” opens the film on this track; press Ctrl + or Ctrl − (50 ms steps) until the lips match and the value fills in by itself. Copied tracks stay copies; nothing is re-encoded for this.";
pub const MPV_TUNE: &str = "Opens the film in mpv on this track. Ctrl + and Ctrl − shift the sound 50 ms at a time, and the delay here follows live. Close mpv when the lips match.";
pub const MPV_MISSING: &str = "Needs mpv: sudo dnf install mpv";
pub const AUDIO_ACTION: &str = "Copy keeps the track exactly as it is. Converting makes it smaller, or playable on Apple TV when the source is TrueHD or DTS.";

pub const RATE_CONTROL: &str = "How the encoder spends bits. Automatic uses VBR for target size and CQP for constant quality. CBR wastes bits on easy scenes; QVBR is VBR with a quality floor. Only modes your driver accepts are listed.";
pub const BITRATE: &str = "Average video bitrate for the bitrate modes. As a guide: 1080p HEVC 4–8 Mb/s, 4K HEVC 12–20 Mb/s.";
pub const MAXRATE: &str = "Peak bitrate the encoder may use in hard scenes. 0 = automatic (1.5 × the average). Higher peaks look better in action scenes but can stutter on slow networks.";
pub const COMPRESSION: &str = "Encoder speed/quality trade-off passed as -compression_level. Lower is usually slower and slightly better; the effect depends on the driver and some ignore it.";
pub const GOP: &str = "Frames between keyframes. Default is about 2 seconds of video, which keeps seeking fast. Longer saves a little space but makes seeking slower.";
pub const BFRAMES: &str = "B-frames improve compression a bit. Leave on Automatic unless you know your driver handles a specific value; unsupported values are ignored or fail.";
pub const METADATA: &str = "Keeps chapters and global tags (film title, release info). Turn off to drop them. Track languages and titles are always kept.";
pub const EXTRA_ARGS: &str = "Extra ffmpeg arguments, added before the output file. Quote values with spaces like in a shell (it is never run through a shell). Mistakes here can make the encode fail.";
pub const COMMAND: &str = "The exact command that will run. Copy it to try it in a terminal.";

pub const MEDIA_INFO: &str = "What the source file contains, as ffprobe reports it: container, video, every audio and subtitle track, HDR metadata and attachments. The copy button puts it all on the clipboard as text.";

pub const ESTIMATE: &str = "Estimated output size from short sample encodes at 20%, 50% and 80% into the file. Grainy or high-motion scenes elsewhere can make the real size differ.";
pub const ESTIMATE_BITRATE: &str = "Calculated from the bitrate and the track sizes. Hardware VBR is single-pass, so the real size can be off by a few percent.";

pub const CROP: &str = "Cuts black bars so no bits are spent on them. Detection samples several scenes and keeps the largest picture area found, so scenes with a changing aspect ratio (IMAX) are never cut.";
pub const SCAN: &str = "Automatic looks at the picture (not just the file's flags) and picks what's needed: progressive video is left alone, interlaced TV/camera video is deinterlaced, and telecined NTSC film (29.97 fps made from 23.976) gets its original film frames back. Change it only if the result looks wrong: combing lines mean it needs deinterlacing; jerky film motion means inverse telecine.";
pub const DOUBLE_RATE: &str = "Interlaced video holds 50 (or 60) half-pictures per second. Doubling keeps all of that motion (50p/60p), which looks right for sport and TV; off gives 25p/30p, which is smaller but motion is less smooth.";
pub const CROP_GPU: &str = "The crop runs on the GPU, so it costs no speed.";
pub const CROP_CPU: &str = "Your driver can't crop on the GPU, so frames make a round trip through system memory. Expect roughly 20–40% slower encoding.";
pub const CROP_DV: &str =
    "Cropping is turned off for this job: the Dolby Vision metadata describes the full frame.";
pub const CROP_HDR10PLUS: &str =
    "Cropping is turned off for this job: the HDR10+ metadata describes the full frame.";

pub const DV_PRESERVE: &str = "Experimental. Extracts the Dolby Vision metadata (RPU) with dovi_tool, re-encodes the video, injects the RPU back and checks the result. Profile 7 is converted to 8.1, which Apple TV plays. Needs HEVC and no scaling. B-frames are turned off for this job so the raw stream can be muxed; that only matters if you set B-frames in Advanced (the AMD encoder doesn't use them by default).";
pub const HDR10PLUS_PRESERVE: &str = "Experimental. HDR10+ adds scene-by-scene brightness hints that help TVs dimmer than the film's mastering display; without it the TV uses the static HDR10 values, which still look right. The hardware encoder can't write HDR10+, so this extracts it with hdr10plus_tool, re-encodes the video, injects it back and checks the result. Needs HEVC 10-bit and no scaling. B-frames are turned off for this job; that only matters if you set them in Advanced (the AMD encoder doesn't use them by default). Only TVs that support HDR10+ (e.g. Samsung, Panasonic, some Philips and TCL) use it.";
pub const HDR10PLUS_MISSING: &str = "Install hdr10plus_tool to keep HDR10+. It is not packaged for Fedora; get it from https://github.com/quietvoid/hdr10plus_tool/releases and put it on your PATH. Without it the output keeps static HDR10, which every HDR TV plays.";
pub const DV_MISSING: &str = "Install dovi_tool to keep Dolby Vision. It is not packaged for Fedora; get it from https://github.com/quietvoid/dovi_tool/releases and put it on your PATH.";

pub const MATCH_SOURCE: &str = "The target size that keeps about the source's quality. The first number is a quick estimate: the source's video bitrate times how many more bits the chosen codec needs than the source's (AV1 → HEVC about 1.5×, H.264 → HEVC about 0.75×). Check measures it instead. Use sets the target.";
pub const MATCH_CHECK: &str = "Encode the sample segments at a few bitrates and score them with VMAF, to find the smallest size that still looks like the source (mean ≥ 95, worst segment ≥ 93). Runs on the CPU and tries up to 5 bitrates, so it takes a few minutes, longer for 4K.";
pub const VMAF: &str = "Scores sample encodes against the source with Netflix's VMAF. ≥ 95 = visually transparent, 90–95 = very good, 80–90 = good with visible loss on close inspection, below 80 = poor. The worst segment matters more than the average. Runs on the CPU, so it's slow; it never blocks encoding.";
pub const VMAF_HDR: &str =
    "VMAF models are trained on SDR video, so scores for HDR sources are approximate.";
pub const VMAF_MISSING: &str =
    "Your ffmpeg has no libvmaf filter, so quality checks are unavailable.";
pub const VMAF_AFTER: &str = "After each encode, scores a few segments of the finished file against the source at the same timestamps.";

pub const OUTPUT_DIR: &str =
    "Where the new files go. Empty = next to each input file. The input is never overwritten.";
pub const OUTPUT_FILE: &str = "Where this job's file goes. By default it's the output folder plus the file name suffix from Preferences; Save As picks another name or folder for this job only. The extension follows the container, and the input is never overwritten.";
pub const SUFFIX: &str = "Added to the file name, e.g. Movie-reencoded.mkv.";
pub const DEVICE: &str =
    "The GPU used for decoding and encoding. Automatic picks the first AMD render device.";
pub const LANGUAGES: &str = "Languages to keep, in order, separated by commas, e.g. “Norwegian, English, Original”. Original = the language of the first audio track. The first kept audio track becomes the default.";

pub const PGS: &str = "Image-based PGS subtitles: Plex usually burns them into the video when they're turned on, which forces a transcode. SRT is preferred.";

pub const JOB_MODE: &str = "Re-encode writes a new, smaller file (external subtitles are muxed in). To copy the video into a new file instead, pick Copy (remux only) as the codec. Fix tracks never re-encodes anything: it adds, syncs and removes subtitles, shifts out-of-sync audio and removes audio tracks you don't want, copying everything else as it is. Takes seconds to a few minutes, with no quality loss.";
pub const SUBS_TARGET: &str = "Write a new file remuxes into the output folder with the usual suffix and leaves the original alone. Replace the original remuxes into a copy next to the video, checks it, and then replaces the original, so it needs free space for one more copy. Subtitles next to the video only writes Movie.no.srt (Plex picks it up, takes seconds); the video isn't touched, so audio can't be delayed or removed that way.";
pub const EXTERNAL_SUBS: &str = "SRT files from outside the video. Language and kind are read from names like Movie.no.srt, Movie.en.forced.srt or Movie.en.sdh.srt; change them if they're wrong. Files next to the video are added automatically.";
pub const SUB_LANGUAGE: &str =
    "Language tag in the output and in the saved file name. Plex shows it in the subtitle menu.";
pub const SUB_KIND: &str = "Full = all dialogue. SDH = also describes sounds, for the hearing impaired. Forced = only foreign-language parts, shown automatically.";
pub const SUB_SYNC: &str = "Lines the subtitles up with the video using alass. It compares against an embedded text subtitle when the video has one, otherwise the speech in the main audio track. Fixes constant offsets, 25 vs 23.976 fps timing and cuts. The original file isn't changed.";
pub const FIX_AUDIO_KEEP: &str = "Untick to leave this audio track out of the remuxed file. The rest are copied as they are, so nothing is re-encoded and the file shrinks by the size of the track. If you remove the default track, the first one left becomes the default. At least one audio track has to stay.";
pub const EMBEDDED_SUBS: &str = "The subtitle tracks already in the file. Untick a track to leave it out of the remuxed file. Resync lines a text track up with the video again using alass; the synced copy replaces the original track and goes last in the list. Nothing is re-encoded.";
pub const RESYNC: &str = "Sync this track to the video with alass, against another embedded text subtitle or else the main audio. Fixes constant offsets, frame-rate drift and cuts. It can't help when the subtitles belong to a different cut or release of the film; then remove the track and add a matching one.";
pub const RESYNC_IMAGE: &str =
    "Picture subtitles (PGS, VobSub) can't be resynced: alass only reads text subtitles.";
pub const SUB_SYNC_MISSING: &str = "Install alass to sync subtitles automatically: the Install alass button under Checks downloads the official build into ~/.local/share/encoder/bin. The ? next to it shows how to install it by hand.";
pub const SUB_SYNC_MISSING_MANUAL: &str = "Install alass to sync subtitles automatically. The ? next to the alass check under Checks shows how.";
/// The "?" next to the "alass isn't installed" check. Plain text, selectable.
pub const ALASS_MANUAL: &str = "alass lines subtitles up with the video. To install it by hand:

Native install
1. Download alass-linux64 from
   https://github.com/kaegi/alass/releases (v2.0.0)
2. Save it as ~/.local/share/encoder/bin/alass
   (or as alass anywhere on your PATH, e.g. ~/.local/bin)
3. chmod +x ~/.local/share/encoder/bin/alass
Or: cargo install alass-cli (encodeR also looks in ~/.cargo/bin)

Flatpak
alass is bundled in the Flatpak from 0.6.1 on: rebuild it with
scripts/install.sh --install-flatpak
Or put the downloaded file, made executable, at
~/.var/app/no.oyzmo.EncodeR/data/encoder/bin/alass

Restart encodeR afterwards.";
pub const SUB_OFFSET: &str = "Moves every subtitle by this much, after syncing. Positive = later (subtitles show up too early), negative = earlier.";

pub const COVER: &str = "The picture players show for the file: GNOME Files thumbnails, VLC, Kodi. Plex ignores embedded art for movies; use “Also save as poster” for Plex. A new picture is converted to a JPEG of at most 1000 pixels on the long side (never enlarged).";
pub const SAVE_POSTER: &str = "Writes the cover as a JPEG with the video's name next to it (Movie.mkv → Movie.jpg). Plex picks that up as the poster when “Use local assets” is on, instead of its downloaded one. A different poster already there is kept first, as Movie.jpg.orig (then .orig2, …).";
pub const POSTER_CROP: &str = "Cuts a wide picture (a screenshot, a banner) to the 2:3 shape of a film poster, keeping the middle. Leave it off for pictures that are already poster-shaped or should stay whole.";
pub const ENCODE_AGAIN: &str = "Put this job back in the queue with the same settings. You'll be asked before the existing output file is replaced. Changing any setting also puts a finished job back in the queue.";
