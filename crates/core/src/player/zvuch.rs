//! Поиск и воспроизведение на явно выбранном пользователем стороннем источнике.
//! Токен Яндекса этому источнику не передаётся.
use std::io::Read;
use std::time::Duration;
use htmlparser::{Token, Tokenizer};
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use crate::api::{Res, Track};
use crate::audio::{decode::Decoded, stream::Buf};
use super::Audio;

const MAX_PAGE: u64 = 1024 * 1024;
const MAX_AUDIO: u64 = 100 * 1024 * 1024;
const SITE: &str = "https://wwv.zvuch.com/search";

fn allowed_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|host| host == "wwv.zvuch.com" || host.ends_with(".zvuch.com"))
}

fn client() -> Res<Client> {
    Client::builder().connect_timeout(Duration::from_secs(4)).timeout(Duration::from_secs(12))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() < 4 && allowed_url(attempt.url()) { attempt.follow() } else { attempt.stop() }
        })).build().map_err(|e| format!("Zvuch: {e}"))
}

fn attrs(tag: &str) -> Vec<(String, String)> {
    Tokenizer::from(tag).filter_map(|token| match token {
        Ok(Token::Attribute { local, value: Some(value), .. }) => Some((local.as_str().to_string(), decode_entities(value.as_str()))),
        _ => None,
    }).collect()
}

fn decode_entities(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = rest.find(';').filter(|n| *n <= 12) else { out.push('&'); rest = &rest[1..]; continue };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'), "quot" => Some('"'), "apos" | "#39" => Some('\''), "lt" => Some('<'), "gt" => Some('>'),
            _ => entity.strip_prefix("#x").and_then(|n| u32::from_str_radix(n, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|n| n.parse().ok())).and_then(char::from_u32),
        };
        if let Some(ch) = decoded { out.push(ch); } else { out.push_str(&rest[..=end]); }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn same(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && a.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
        == b.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn is_single_version(candidate: &str, title: &str) -> bool {
    let prefix = format!("{} (single ", title.trim().to_lowercase());
    let candidate = candidate.trim().to_lowercase();
    candidate.strip_prefix(&prefix).and_then(|v| v.strip_suffix(')'))
        .is_some_and(|year| year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()))
}

fn match_url(html: &str, track: &Track, prefer_single: bool) -> Option<(String, bool)> {
    if track.artists.trim().is_empty() || track.title.trim().is_empty() || track.duration_ms == 0 {
        return None;
    }
    let mut exact = None;
    let mut single = None;
    let mut lead_only = None;
    let mut single_ambiguous = false;
    let mut lead_ambiguous = false;
    let mut pending = false;
    let mut pending_single = false;
    let mut pending_lead = false;
    let mut pending_id = String::new();
    for fragment in html.split("<li").skip(1).take(20_000) {
        let Some(end) = fragment.find('>') else { continue };
        if end > 4096 { pending = false; continue }
        let tag = format!("<li{}>", &fragment[..end]);
        let fields = attrs(&tag);
        let field = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).unwrap_or("");
        if field("class").split_whitespace().any(|c| c == "item") {
            let duration = field("data-duration").parse::<u64>().unwrap_or(0);
            pending_id = field("data-id").to_string();
            pending_single = track.version.trim().is_empty() && is_single_version(field("data-title"), &track.title);
            pending_lead = track.artist_list.len() > 1 && !same(field("data-artist"), &track.artists)
                && track.artist_list.first().is_some_and(|a| same(field("data-artist"), &a.name));
            let versioned = !track.version.trim().is_empty() && (same(field("data-title"), &format!("{} ({})", track.title, track.version))
                || same(field("data-title"), &format!("{} - {}", track.title, track.version)));
            pending = !pending_id.is_empty() && (same(field("data-artist"), &track.artists) || pending_lead)
                && ((track.version.trim().is_empty() && same(field("data-title"), &track.title)) || versioned || pending_single)
                && duration > 0 && duration.saturating_mul(1000).abs_diff(track.duration_ms) <= if pending_lead { 3000 } else { 5000 };
        }
        if !pending || !field("class").split_whitespace().any(|c| c == "play") { continue }
        pending = false;
        if field("data-id") != pending_id { continue }
        let url = field("data-url");
        let Ok(parsed) = reqwest::Url::parse(url) else { continue };
        if !allowed_url(&parsed) || parsed.host_str() == Some("wwv.zvuch.com") { continue }
        if pending_lead {
            if lead_only.as_deref().is_some_and(|existing| existing != url) { lead_ambiguous = true; } else { lead_only = Some(url.to_string()); }
        } else if pending_single {
            if single.as_deref().is_some_and(|existing| existing != url) { single_ambiguous = true; } else { single = Some(url.to_string()); }
        } else if exact.is_none() {
            // Равные по метаданным записи сортирует сам каталог; берём первый результат.
            exact = Some(url.to_string());
        }
    }
    if prefer_single && !single_ambiguous {
        if let Some(url) = single { return Some((url, true)); }
    }
    if let Some(url) = exact { return Some((url, false)); }
    if !lead_ambiguous { lead_only.map(|url| (url, false)) } else { None }
}

fn open(client: &Client, url: &str, from: u64) -> Res<Response> {
    let parsed = reqwest::Url::parse(url).map_err(|_| "Zvuch: неверный адрес".to_string())?;
    if !allowed_url(&parsed) { return Err("Zvuch: неподдерживаемый адрес".into()) }
    let send = |target: reqwest::Url| {
        let mut request = client.get(target).header(reqwest::header::ACCEPT_ENCODING, "identity").timeout(Duration::from_secs(8));
        if from > 0 { request = request.header(reqwest::header::RANGE, format!("bytes={from}-")); }
        request.send()
    };
    let response = send(parsed.clone()).or_else(|original| {
        let alternative = match parsed.host_str() {
            Some("dl3s4.zvuch.com") => "dl3s5.zvuch.com",
            Some("dl3s5.zvuch.com") => "dl3s4.zvuch.com",
            _ => return Err(original),
        };
        let mut fallback = parsed;
        if fallback.set_host(Some(alternative)).is_err() { return Err(original) }
        send(fallback)
    }).map_err(|e| format!("Zvuch: {e}"))?;
    if !response.status().is_success() || (from > 0 && response.status() != reqwest::StatusCode::PARTIAL_CONTENT) {
        return Err(format!("Zvuch: HTTP {}", response.status()));
    }
    Ok(response)
}

pub(super) fn load(track: &Track, prefer_single: bool) -> Res<Audio> {
    if track.artists.trim().is_empty() || track.title.trim().is_empty() {
        return Err("Zvuch: недостаточно данных".into());
    }
    let client = client()?;
    let search = |query: &str| -> Res<Option<(String, bool)>> {
        let response = client.get(SITE).query(&[("q", query)])
            .timeout(Duration::from_secs(4)).send().map_err(|e| format!("Zvuch: {e}"))?;
        if !response.status().is_success() { return Err(format!("Zvuch: HTTP {}", response.status())) }
        let mut bytes = Vec::new();
        response.take(MAX_PAGE + 1).read_to_end(&mut bytes).map_err(|e| format!("Zvuch: {e}"))?;
        if bytes.len() as u64 > MAX_PAGE { return Err("Zvuch: слишком большая страница".into()) }
        let html = std::str::from_utf8(&bytes).map_err(|_| "Zvuch: неверный текст".to_string())?;
        Ok(match_url(html, track, prefer_single))
    };
    let mut found = search(&format!("{} {} {}", track.artists, track.title, track.version))?;
    if found.is_none() && track.artist_list.len() > 1 {
        if let Some(first) = track.artist_list.first() { found = search(&format!("{} {} {}", first.name, track.title, track.version))?; }
    }
    if found.is_none() { found = search(&track.title)?; }
    let (url, single) = found.ok_or("Zvuch: точное совпадение не найдено")?;
    let first = open(&client, &url, 0)?;
    if first.content_length().is_none_or(|len| len == 0 || len > MAX_AUDIO) {
        return Err("Zvuch: неподдерживаемый размер файла".into());
    }
    let buf = Buf::download(first, move |from| open(&client, &url, from))?;
    let dec = Decoded::open_stream(buf.reader(), false).map_err(|e| format!("Zvuch: {e}"))?;
    Ok((buf, dec, if single { "Zvuch · Single" } else { "MP3 · Zvuch" }.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_exact_artist_title_duration_and_safe_host() {
        let track = crate::api::parse_track(&serde_json::json!({"id": 1, "title": "Аспирин", "durationMs": 167020,
            "artists": [{"id": 1, "name": "Lida"}]})).unwrap();
        let page = r#"<li class="item" data-id="123" data-artist="Lida" data-title="Аспирин" data-duration="167"><li class="play" data-id="123" data-url="https://dl3s5.zvuch.com/audio"></li>"#;
        assert_eq!(match_url(page, &track, false), Some(("https://dl3s5.zvuch.com/audio".into(), false)));
        assert!(match_url(&page.replace("Lida", "Other"), &track, false).is_none());
        assert!(match_url(&page.replace("167", "180"), &track, false).is_none());
        assert!(match_url(&page.replace("dl3s5.zvuch.com", "zvuch.com.evil.test"), &track, false).is_none());
        assert!(match_url(&(page.to_string() + page), &track, false).is_some());
        assert_eq!(match_url(&(page.to_string() + &page.replace("/audio", "/different")), &track, false), Some(("https://dl3s5.zvuch.com/audio".into(), false)));
        assert_eq!(decode_entities("A &amp; B &#x41; &#65;"), "A & B A A");
        let mut remix = track.clone();
        remix.version = "Remix".into();
        assert!(match_url(&page.replace("Аспирин\"", "Аспирин (Remix)\""), &remix, false).is_some());
        assert!(match_url(page, &remix, false).is_none());
        let mut collab = track.clone();
        collab.artist_list.push(crate::api::Named { id: "2".into(), name: "Guest".into(), cover: None, cutout: None, various: false, decomposed: vec![] });
        collab.artists = "Lida, Guest".into();
        assert!(match_url(page, &collab, false).is_some());
        let single = page.replace("Аспирин\"", "Аспирин (Single 2019)\"").replace("/audio", "/single");
        assert_eq!(match_url(&(page.to_string() + &single), &track, true), Some(("https://dl3s5.zvuch.com/single".into(), true)));
    }

    #[test]
    #[ignore = "проверка доступности внешнего сервиса"]
    fn aspirin_external_stream_decodes() {
        let track = crate::api::parse_track(&serde_json::json!({"id": 60441408, "title": "Аспирин", "durationMs": 167020,
            "artists": [{"id": 7714432, "name": "Lida"}]})).unwrap();
        let (_, mut decoded, format) = load(&track, false).expect("поиск и открытие потока Zvuch");
        assert_eq!(format, "MP3 · Zvuch");
        assert!(decoded.next().is_some());
        let (_, mut decoded, format) = load(&track, true).expect("поиск и открытие сингла Zvuch");
        assert_eq!(format, "Zvuch · Single");
        assert!(decoded.next().is_some());
    }

    #[test]
    #[ignore = "проверка доступности внешнего сервиса"]
    fn pablo_collaboration_is_found_by_lead_artist() {
        let track = crate::api::parse_track(&serde_json::json!({"id": 1, "title": "Пабло", "durationMs": 234000,
            "artists": [{"id": 1, "name": "163ONMYNECK"}, {"id": 2, "name": "Polyana"}, {"id": 3, "name": "Booldozer"}]})).unwrap();
        let (_, mut decoded, _) = load(&track, true).expect("поиск совместного трека на Zvuch");
        assert!(decoded.next().is_some());
    }

    #[test]
    #[ignore = "проверка доступности внешнего сервиса"]
    fn anacondaz_duplicate_results_are_playable() {
        let track = crate::api::parse_track(&serde_json::json!({"id": 1, "title": "Мама, я люблю", "durationMs": 225000,
            "artists": [{"id": 1, "name": "Anacondaz"}]})).unwrap();
        let (_, mut decoded, _) = load(&track, true).expect("поиск Anacondaz на Zvuch");
        assert!(decoded.next().is_some());
    }
}
