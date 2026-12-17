use super::{App, AppWindow, with_ctx};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::{
    cell::RefCell,
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

static GENERATION: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
thread_local! { static VIDEO: RefCell<Option<Child>> = const { RefCell::new(None) }; }

pub(super) fn activity(active: bool) {
    ACTIVE.store(active, Relaxed);
}

pub(super) fn stop() {
    GENERATION.fetch_add(1, Relaxed);
    if let Some(mut child) = VIDEO.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub(super) fn clear(ui: &AppWindow) {
    stop();
    let app = ui.global::<App>();
    app.set_wave_background_on(false);
    app.set_wave_background(Image::default());
}

fn decoder(path: &Path) -> std::io::Result<Child> {
    let bundled = std::env::current_exe().ok().and_then(|p| p.parent().map(|dir| dir.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })));
    let executable = bundled.filter(|p| p.is_file()).unwrap_or_else(|| "ffmpeg".into());
    let mut cmd = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-stream_loop",
        "-1",
        "-threads",
        "2",
        "-i",
    ])
    .arg(path)
    .args([
        "-an",
        "-sn",
        "-vf",
        "fps=15,scale=768:432:force_original_aspect_ratio=increase,crop=768:432",
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "pipe:1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
}

pub(super) fn restore(ui: &AppWindow, path: &str) {
    if !path.is_empty() {
        set(ui, path);
    }
}

pub(super) fn set(ui: &AppWindow, path: &str) {
    let file = Path::new(path);
    let error = |msg: &str| with_ctx(|c| c.toast(msg));
    if !file.is_file() {
        return error("Файл фона не найден");
    }
    let ext = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut stream = match ext.as_str() {
        "gif" | "mp4" | "webm" | "mov" | "mkv" => {
            let Ok(mut child) = decoder(file) else {
                return error("Для GIF и видео нужен FFmpeg в PATH");
            };
            stop();
            let pipe = child.stdout.take();
            VIDEO.set(Some(child));
            pipe
        }
        "png" | "jpg" | "jpeg" | "webp" => {
            stop();
            None
        }
        _ => return error("Формат фона не поддерживается"),
    };
    let id = GENERATION.load(Relaxed);
    let weak = ui.as_weak();
    let path = path.to_owned();
    thread::spawn(move || {
        let pending = Arc::new(AtomicBool::new(false));
        let mut first = true;
        while GENERATION.load(Relaxed) == id {
            if !first && (!ACTIVE.load(Relaxed) || pending.load(Relaxed)) {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            let frame = if let Some(pipe) = &mut stream {
                let mut bytes = vec![0u8; 768 * 432 * 4];
                pipe.read_exact(&mut bytes)
                    .ok()
                    .map(|_| SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&bytes, 768, 432))
            } else {
                image::open(&path).ok().map(|im| {
                    let im = im.thumbnail(2560, 1440).into_rgba8();
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        im.as_raw(),
                        im.width(),
                        im.height(),
                    )
                })
            };
            let failed = frame.is_none();
            let save = first.then(|| path.clone());
            let flag = pending.clone();
            flag.store(true, Relaxed);
            if weak
                .upgrade_in_event_loop(move |ui| {
                    flag.store(false, Relaxed);
                    if GENERATION.load(Relaxed) != id {
                        return;
                    }
                    let Some(frame) = frame else {
                        clear(&ui);
                        with_ctx(|c| c.toast("Не удалось прочитать фон. Выберите другой файл"));
                        return;
                    };
                    let app = ui.global::<App>();
                    app.set_wave_background(Image::from_rgba8(frame));
                    if let Some(path) = save {
                        app.set_wave_background_on(true);
                        with_ctx(|c| {
                            let mut st = c.st.borrow_mut();
                            if st.cfg.wave_background != path {
                                st.cfg.wave_background = path;
                                st.cfg.save();
                            }
                        });
                    }
                })
                .is_err()
                || failed
                || stream.is_none()
            {
                break;
            }
            first = false;
            thread::sleep(Duration::from_millis(66));
        }
    });
}
