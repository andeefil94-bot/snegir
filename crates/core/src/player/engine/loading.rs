//! Загрузка треков: скачивание, префетч следующего и запуск загруженного.

use std::thread;
use std::time::Instant;

use crate::api::{Api, Res, StreamUrl, Track};
use crate::audio::decode::Decoded;
use crate::audio::stream::Buf;
use crate::config::log;
use crate::player::{Audio, Cmd, Msg, PrefetchKey};

use super::Engine;

fn explicit_match(original: &Track, candidate: &Track) -> bool {
    candidate.explicit && candidate.id != original.id
        && !original.artist_list.is_empty() && original.artist_list.iter().all(|a| !a.id.is_empty())
        && original.artist_list.iter().map(|a| &a.id).eq(candidate.artist_list.iter().map(|a| &a.id))
        && !original.title.trim().is_empty()
        && original.title.trim().eq_ignore_ascii_case(candidate.title.trim())
        && original.version.trim().eq_ignore_ascii_case(candidate.version.trim())
        && original.duration_ms > 0 && candidate.duration_ms > 0
        && original.duration_ms.abs_diff(candidate.duration_ms) <= 3000
        && (original.kind.is_empty() || original.kind == "music")
        && (candidate.kind.is_empty() || candidate.kind == "music")
}

#[cfg(test)]
mod preference_tests {
    use super::*;

    #[test]
    fn only_a_matching_explicit_recording_is_selected() {
        let track = |id, artist, duration, explicit| crate::api::parse_track(&serde_json::json!({
            "id": id, "title": "Song", "durationMs": duration,
            "artists": [{"id": artist, "name": "Artist"}],
            "contentWarning": if explicit { "explicit" } else { "" }
        })).unwrap();
        let original = track(1, 42, 180_000, false);
        assert!(explicit_match(&original, &track(2, 42, 181_000, true)));
        assert!(!explicit_match(&original, &track(2, 43, 181_000, true)));
        assert!(!explicit_match(&original, &track(2, 42, 190_000, true)));
        assert!(!explicit_match(&original, &track(2, 42, 180_000, false)));
    }
}

pub(super) fn load_track(api: &Api, t: &Track, quality: u8) -> Res<Audio> {
    let link = api.stream_url(&t.id, quality)?;
    if !link.expects_flac() {
        return open_track(api, t, link);
    }
    open_track(api, t, link).or_else(|e| {
        log(format!("трек {}: FLAC не открылся ({e}), играет mp3", t.id));
        open_track(api, t, api.mp3_url(&t.id, quality)?)
    })
}

fn open_track(api: &Api, t: &Track, link: StreamUrl) -> Res<Audio> {
    let expect_flac = link.expects_flac();
    let (first, format) = (api.open_from(&link.url, 0)?, link.format.clone());
    let (again, id) = (api.clone(), t.id.clone());
    let buf = Buf::download(first, move |from| again.open_from(&again.stream_again(&id, &link)?, from))?;
    let dec = Decoded::open_stream(buf.reader(), expect_flac).map_err(|e| format!("не удалось декодировать: {e}"))?;
    Ok((buf, dec, format))
}

fn preferred_audio(api: &Api, t: &Track, quality: u8, prefer: bool, has_plus: bool, single: bool) -> (Track, Res<Audio>) {
    if prefer && has_plus && (t.kind.is_empty() || t.kind == "music") && api.stream_url(&t.id, quality).is_ok() {
        if let Ok(audio) = crate::player::zvuch::load(t, single) {
            return (t.clone(), Ok(audio));
        }
    }
    if prefer && !t.explicit && !t.artist_list.is_empty() && (t.kind.is_empty() || t.kind == "music") {
        let query = format!("{} {}", t.artists, t.title);
        if let Some(mut candidate) = api.search_explicit_candidates(&query).ok()
            .and_then(|tracks| tracks.into_iter().find(|c| explicit_match(t, c))) {
            if let Ok(audio) = load_track(api, &candidate, quality) {
                candidate.retain_source_from(t);
                return (candidate, Ok(audio));
            }
        }
    }
    (t.clone(), load_track(api, t, quality))
}

impl Engine {
    pub(super) fn start_current(&mut self) {
        self.gen += 1;
        self.loaded = false;
        self.wave.listen = None;
        self.current_buf = None;
        let Some(t) = self.q.current.clone() else { return };
        if self.prefetch.as_ref().is_some_and(|(key, _, _)| key.matches(&t.id)) {
            let (_, track, audio) = self.prefetch.take().unwrap();
            self.q.current = Some(track);
            self.start_resolved(Some(Ok(audio)));
            return;
        }
        if crate::player::PREFER_EXPLICIT.load(std::sync::atomic::Ordering::Relaxed)
            && crate::api::allow_explicit() && !t.artist_list.is_empty()
            && (t.kind.is_empty() || t.kind == "music") {
            if let Some(api) = self.api.clone() {
                self.prefetch = None;
                self.prefetching = None;
                let gen = self.gen;
                let tx = self.tx.clone();
                let quality = crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed);
                let has_plus = self.sh().has_plus;
                let zvuch_single = crate::player::ZVUCH_SINGLE.load(std::sync::atomic::Ordering::Relaxed);
                {
                    let mut s = self.sh();
                    s.track = Some(t.clone());
                    s.track_generation = gen;
                    s.position = 0.0;
                    s.duration = t.duration_ms as f32 / 1000.0;
                    s.loading = true;
                }
                thread::spawn(move || {
                    let (chosen, res) = preferred_audio(&api, &t, quality, true, has_plus, zvuch_single);
                    let _ = tx.send(Msg::Preferred { gen, original: t, track: chosen, zvuch_single, res });
                });
                return;
            }
        }
        self.start_resolved(None);
    }

    pub(super) fn start_resolved(&mut self, ready: Option<crate::api::Res<Audio>>) {
        let Some(t) = self.q.current.clone() else { return };
        self.wave.begin_listen(&self.q.source, &self.uid, &t, false, false);
        self.feedback("trackStarted", Some(&t), None);
        {
            let mut s = self.sh();
            s.track_generation = self.gen;
            s.disliked = self.dislikes.lock().unwrap().contains(&t.id);
            s.track = Some(t.clone());
            s.position = 0.0;
            s.duration = t.duration_ms as f32 / 1000.0;
            s.loading = true;
        }
        if let Some(res) = ready {
            match res {
                Ok(audio) => self.play_loaded(audio),
                Err(e) => self.on_load_error(e),
            }
            return;
        }
        if self.prefetch.as_ref().is_some_and(|(key, _, _)| key.matches(&t.id)) {
            let (_, _, b) = self.prefetch.take().unwrap();
            self.play_loaded(b);
            return;
        }
        if self.prefetching.as_ref().is_some_and(|key| key.matches(&t.id)) {
            return;
        }
        self.prefetching = None;
        self.prefetch = None;
        self.start_download();
    }

    pub(super) fn start_download(&mut self) {
        let (Some(api), Some(t)) = (self.api.clone(), self.q.current.clone()) else { return };
        let gen = self.gen;
        let tx = self.tx.clone();
        let quality = crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed);
        thread::spawn(move || {
            let res = load_track(&api, &t, quality);
            let _ = tx.send(Msg::Audio { gen, res });
        });
    }

    pub(super) fn prefetch_next(&mut self) {
        let near_end = {
            let s = self.shared.lock().unwrap();
            s.duration > 0.0 && s.duration - s.position <= 45.0
        };
        if !near_end {
            return;
        }
        let Some(next) = self.q.queue.front().cloned() else { return };
        let have = self.prefetch.as_ref().is_some_and(|(key, _, _)| key.matches(&next.id));
        if have || self.prefetching.as_ref().is_some_and(|key| key.matches(&next.id)) {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        let key = PrefetchKey::current(&next.id);
        self.prefetch_request = self.prefetch_request.wrapping_add(1);
        let request = self.prefetch_request;
        self.prefetching = Some(key.clone());
        let tx = self.tx.clone();
        let has_plus = self.sh().has_plus;
        thread::spawn(move || {
            let (track, res) = preferred_audio(&api, &next, key.quality, key.prefer_explicit, has_plus, key.zvuch_single);
            let _ = tx.send(Msg::Prefetch { request, key, track, res });
        });
    }

    pub(super) fn play_loaded(&mut self, (buf, src, format): Audio) {
        let Some(t) = self.q.current.clone() else { return };
        if !self.ensure_audio() {
            self.error("Не найдено аудиоустройство");
            self.sh().loading = false;
            return;
        }
        let fade_in = std::mem::take(&mut self.fade_in);
        let src = self.source(src, fade_in);
        let vol = self.gain();
        let paused = self.paused;
        if let Some(sink) = self.sink() {
            sink.clear();
            sink.set_volume(vol);
            sink.append(src);
            if paused {
                sink.pause()
            } else {
                sink.play()
            }
        }
        self.current_buf = Some(buf);
        self.sh().format = format;
        self.loaded = true;
        self.held_pos = None;
        self.sh().loading = false;
        if let Some(l) = self.wave.listen.as_mut().filter(|_| !paused) {
            l.go();
        }
        self.wave.remember_wave(&self.q.source, &self.uid, &t, &self.bg);
        self.progress_at = Instant::now();
        let resume = self.resume_at.take().filter(|(id, pos)| *id == t.id && *pos > 1.0).map(|(_, pos)| pos);
        if let Some(pos) = resume.or_else(|| self.progress_of(&t)) {
            self.cmd(Cmd::Seek(pos));
        }
        self.publish_soon();
        self.prefetch_next();
    }

    pub(super) fn on_load_error(&mut self, e: String) {
        self.errors_in_row += 1;
        let name = self.q.current.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        self.error(format!("«{name}» не загрузился: {e}"));
        self.wave.listen = None;
        if self.errors_in_row < 5 {
            self.q.current = None;
            self.stop_audio();
            self.play_from_queue();
        } else {
            self.sh().loading = false;
        }
    }
}
