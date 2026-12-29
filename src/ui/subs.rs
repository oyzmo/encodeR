//! Editor groups for external subtitles and the job mode.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::ffmpeg::probe::ProbeInfo;
use crate::help;
use crate::queue::Job;
use crate::settings::VideoCodec;
use crate::subs::{EmbeddedAction, ExtKind, ExternalSub, JobMode, SubsTarget};
use crate::tracks;
use crate::ui::widgets::{combo_row, spin_row, switch_row};
use crate::window::App;

/// The "Re-encode" / "Fix tracks" switch at the top of the job page, and where
/// fix-tracks jobs put the result.
pub fn mode_box(app: &Rc<App>, id: u64, job: &Job) -> gtk::Box {
    let vb = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let toggles = adw::ToggleGroup::builder()
        .homogeneous(true)
        .hexpand(true)
        .tooltip_text(help::JOB_MODE)
        .build();
    toggles.add_css_class("mode-switch");
    for (name, label) in [("encode", "Re-encode"), ("fix", "Fix tracks")] {
        toggles.add(adw::Toggle::builder().name(name).label(label).build());
    }
    let fix = job.mode.fix_only();
    toggles.set_active_name(Some(if fix { "fix" } else { "encode" }));
    let target = match job.mode {
        JobMode::Fix(t) => t,
        JobMode::Encode => app.state.borrow().prefs.subs_target,
    };
    {
        let a = app.clone();
        toggles.connect_active_name_notify(move |t| {
            let mode = if t.active_name().as_deref() == Some("fix") {
                JobMode::Fix(target)
            } else {
                JobMode::Encode
            };
            let a = a.clone();
            glib::idle_add_local_once(move || a.set_mode(id, mode));
        });
    }
    vb.append(&toggles);
    let hint = gtk::Label::builder()
        .label(if fix {
            "Nothing is re-encoded; video quality stays the same"
        } else if job.settings.codec == VideoCodec::Copy {
            "Remux only: writes a new file with the video copied as it is"
        } else {
            "Writes a new, smaller file; the original stays"
        })
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    hint.add_css_class("dim-label");
    vb.append(&hint);
    if fix {
        let g = adw::PreferencesGroup::new();
        g.set_margin_top(6);
        let labels: Vec<String> = SubsTarget::ALL
            .iter()
            .map(|t| t.label().to_string())
            .collect();
        let pos = SubsTarget::ALL
            .iter()
            .position(|t| *t == target)
            .unwrap_or(0);
        let t = combo_row("Result", help::SUBS_TARGET, &labels, pos);
        t.set_subtitle(match target {
            SubsTarget::Sidecar => "Movie.no.srt next to the video; the video isn't touched",
            SubsTarget::Embed => "Remuxed, checked, then it replaces the original",
            SubsTarget::NewFile => "Remuxed into the output folder; the original stays",
        });
        let a = app.clone();
        t.connect_selected_notify(move |r| {
            let mode = JobMode::Fix(SubsTarget::ALL[r.selected() as usize]);
            let a = a.clone();
            glib::idle_add_local_once(move || a.set_mode(id, mode));
        });
        g.add(&t);
        vb.append(&g);
    }
    vb
}

fn summary(e: &ExternalSub, alass: bool) -> String {
    let mut parts = vec![e.language_name(), e.kind.short().to_string()];
    parts.push(
        if e.sync && alass {
            "synced to the video"
        } else {
            "not synced"
        }
        .into(),
    );
    if e.offset_ms != 0 {
        parts.push(format!("{:+.2} s", e.offset_ms as f64 / 1000.0));
    }
    parts.join(" · ")
}

/// Edit external subtitle `k` of job `id`, then rebuild the editor (labels change).
fn edit_ext(app: &Rc<App>, id: u64, k: usize, f: impl FnOnce(&mut ExternalSub) + 'static) {
    let a = app.clone();
    glib::idle_add_local_once(move || {
        a.edit(id, |j| {
            if let Some(e) = j.externals.get_mut(k) {
                f(e);
            }
            j.externals_changed();
        });
        a.reopen_pgs(id);
        a.rebuild_editor();
    });
}

/// Fix-tracks jobs: the subtitle tracks already in the file, each kept,
/// removed or resynced.
pub fn embedded_group(
    app: &Rc<App>,
    id: u64,
    job: &Job,
    probe: &ProbeInfo,
    alass: bool,
) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title("Subtitles in the File");
    g.set_tooltip_text(Some(help::EMBEDDED_SUBS));
    if probe.subtitles.is_empty() {
        g.set_description(Some("Add subtitle files below"));
        g.add(
            &adw::ActionRow::builder()
                .title("No subtitle tracks")
                .build(),
        );
        return g;
    }
    g.set_description(Some(
        "Untick to remove a track; resync lines it up with the video again",
    ));
    for sub in &probe.subtitles {
        let index = sub.index;
        let action = job.selection.fix_action(index);
        let text = tracks::is_text_subtitle(&sub.codec);
        let mut title = format!(
            "{} · {}",
            tracks::language_name(sub.language.as_deref()),
            tracks::sub_kind_label(tracks::sub_kind(sub))
        );
        if let Some(t) = &sub.title {
            title = format!("{title} — {t}");
        }
        let state = match action {
            EmbeddedAction::Keep => "Kept as it is",
            EmbeddedAction::Remove => "Removed from the file",
            EmbeddedAction::Resync if !text => "Picture subtitles can't be resynced; kept as it is",
            EmbeddedAction::Resync if !alass => "Resync needs alass; kept as it is",
            EmbeddedAction::Resync if crate::subs::loses_styling(&sub.codec) => {
                "Resynced to the video as plain SRT (styling is lost); the copy goes last"
            }
            EmbeddedAction::Resync => "Resynced to the video; the synced copy goes last",
        };
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&title))
            .subtitle(format!(
                "{} · track {index} · {state}",
                tracks::codec_name(&sub.codec, "")
            ))
            .build();
        let check = gtk::CheckButton::new();
        check.set_active(action != EmbeddedAction::Remove);
        check.set_valign(gtk::Align::Center);
        check.set_tooltip_text(Some("Keep this track"));
        {
            let a = app.clone();
            check.connect_toggled(move |c| {
                let v = if c.is_active() {
                    EmbeddedAction::Keep
                } else {
                    EmbeddedAction::Remove
                };
                edit_embedded(&a, id, index, v);
            });
        }
        row.add_prefix(&check);
        let resync = gtk::ToggleButton::builder()
            .label("Resync")
            .active(action == EmbeddedAction::Resync)
            // Always usable while on, so a Resync that can't run can be undone.
            .sensitive(
                action == EmbeddedAction::Resync
                    || (text && alass && action != EmbeddedAction::Remove),
            )
            .valign(gtk::Align::Center)
            .build();
        // Insensitive buttons show no tooltip: explain on the row instead.
        let why = if !text {
            help::RESYNC_IMAGE
        } else if !alass {
            help::SUB_SYNC_MISSING_MANUAL
        } else {
            help::RESYNC
        };
        resync.set_tooltip_text(Some(why));
        row.set_tooltip_text(Some(why));
        {
            let a = app.clone();
            resync.connect_toggled(move |b| {
                let v = if b.is_active() {
                    EmbeddedAction::Resync
                } else {
                    EmbeddedAction::Keep
                };
                edit_embedded(&a, id, index, v);
            });
        }
        row.add_suffix(&resync);
        g.add(&row);
    }
    g
}

fn edit_embedded(app: &Rc<App>, id: u64, index: usize, action: EmbeddedAction) {
    let a = app.clone();
    glib::idle_add_local_once(move || {
        a.edit(id, |j| j.selection.set_fix_action(index, action));
        a.rebuild_editor();
    });
}

/// The job's SRT files: include, language, kind, sync and offset per file.
pub fn externals_group(app: &Rc<App>, id: u64, job: &Job, alass: bool) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(if job.mode.fix_only() {
        "Subtitle Files"
    } else {
        "External Subtitles"
    });
    g.set_description(Some(match (job.mode.fix_only(), alass) {
        (true, true) => "Synced to the video, then saved next to it or embedded",
        (true, false) => "Install alass to sync them automatically",
        (false, true) => "SRT files added to the output, synced to the video first",
        (false, false) => {
            "SRT files added to the output. Install alass to sync them automatically."
        }
    }));
    g.set_tooltip_text(Some(help::EXTERNAL_SUBS));
    let add = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Add subtitle files…")
        .valign(gtk::Align::Center)
        .build();
    add.add_css_class("flat");
    {
        let a = app.clone();
        add.connect_clicked(move |_| a.pick_subtitles(id));
    }
    g.set_header_suffix(Some(&add));
    if job.externals.is_empty() {
        g.add(
            &adw::ActionRow::builder()
                .title("No subtitle files")
                .subtitle("Drop .srt files on the window, or use the + button")
                .build(),
        );
        return g;
    }
    let langs = tracks::language_choices();
    let mut lang_labels = vec!["Unknown".to_string()];
    lang_labels.extend(langs.iter().map(|(c, n)| format!("{n} ({c})")));
    for (k, e) in job.externals.iter().enumerate() {
        let row = adw::ExpanderRow::builder()
            .title(glib::markup_escape_text(&e.file_name()))
            .subtitle(summary(e, alass))
            .build();
        row.set_tooltip_text(Some(&e.path.display().to_string()));
        let check = gtk::CheckButton::new();
        check.set_active(e.selected);
        check.set_valign(gtk::Align::Center);
        check.set_tooltip_text(Some("Include this file"));
        {
            let a = app.clone();
            check.connect_toggled(move |c| {
                let v = c.is_active();
                edit_ext(&a, id, k, move |e| e.selected = v);
            });
        }
        row.add_prefix(&check);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Remove from the job (the file isn't deleted)")
            .valign(gtk::Align::Center)
            .build();
        remove.add_css_class("flat");
        {
            let a = app.clone();
            remove.connect_clicked(move |_| {
                let a = a.clone();
                glib::idle_add_local_once(move || {
                    a.edit(id, |j| {
                        if k < j.externals.len() {
                            j.externals.remove(k);
                        }
                        j.externals_changed();
                    });
                    a.reopen_pgs(id);
                    a.rebuild_editor();
                });
            });
        }
        row.add_suffix(&remove);

        let current = e
            .language
            .as_deref()
            .and_then(|l| langs.iter().position(|(c, _)| *c == tracks::canonical(l)))
            .map_or(0, |i| i + 1);
        let lang = combo_row("Language", help::SUB_LANGUAGE, &lang_labels, current);
        lang.set_enable_search(true);
        {
            let a = app.clone();
            let codes: Vec<&'static str> = langs.iter().map(|(c, _)| *c).collect();
            lang.connect_selected_notify(move |r| {
                let code = (r.selected() as usize)
                    .checked_sub(1)
                    .and_then(|i| codes.get(i))
                    .map(|c| c.to_string());
                edit_ext(&a, id, k, move |e| e.language = code);
            });
        }
        row.add_row(&lang);

        let kinds: Vec<String> = ExtKind::ALL.iter().map(|k| k.label().to_string()).collect();
        let kind = combo_row(
            "Kind",
            help::SUB_KIND,
            &kinds,
            ExtKind::ALL.iter().position(|x| *x == e.kind).unwrap_or(0),
        );
        {
            let a = app.clone();
            kind.connect_selected_notify(move |r| {
                let v = ExtKind::ALL[r.selected() as usize];
                edit_ext(&a, id, k, move |e| e.kind = v);
            });
        }
        row.add_row(&kind);

        let sync = switch_row(
            "Sync to the video",
            if alass { "" } else { "alass isn't installed" },
            if alass {
                help::SUB_SYNC
            } else if crate::alass::installable() {
                help::SUB_SYNC_MISSING
            } else {
                help::SUB_SYNC_MISSING_MANUAL
            },
            e.sync,
        );
        sync.set_sensitive(alass);
        {
            let a = app.clone();
            sync.connect_active_notify(move |r| {
                let v = r.is_active();
                edit_ext(&a, id, k, move |e| e.sync = v);
            });
        }
        row.add_row(&sync);

        let offset = spin_row(
            "Offset (seconds)",
            help::SUB_OFFSET,
            -600.0,
            600.0,
            0.1,
            e.offset_ms as f64 / 1000.0,
            2,
        );
        {
            let a = app.clone();
            offset.connect_value_notify(move |r| {
                let ms = (r.value() * 1000.0).round() as i64;
                // Only the summary changes; no rebuild while the user types.
                a.edit(id, |j| {
                    if let Some(e) = j.externals.get_mut(k) {
                        e.offset_ms = ms;
                    }
                });
            });
        }
        row.add_row(&offset);
        g.add(&row);
    }
    g
}
