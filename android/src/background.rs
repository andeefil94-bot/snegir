//! Фон, выбранный системным проводником Android.
use crate::{sys, App, Prof};
use jni::objects::{JByteArray, JClass, JValue};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ACTIVE: AtomicBool = AtomicBool::new(true);
static PENDING: AtomicBool = AtomicBool::new(false);

pub fn set_active(on: bool) { ACTIVE.store(on, Ordering::Relaxed); }

fn call(method: &str, signature: &str, elapsed: Option<i64>) -> Option<Option<Vec<u8>>> {
    sys::with_env(|env, activity| {
        let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let name = env.new_string("io.github.andeefil94.snegir.BackgroundPicker")?;
        let class = JClass::from(env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?);
        if let Some(ms) = elapsed {
            let bytes = env.call_static_method(class, method, signature, &[JValue::Object(activity), JValue::Long(ms)])?.l()?;
            if bytes.is_null() { Ok(None) } else { Ok(Some(env.convert_byte_array(JByteArray::from(bytes))?)) }
        } else {
            env.call_static_method(class, method, signature, &[JValue::Object(activity)])?;
            Ok(None)
        }
    })
}

pub fn bind(ui: &App) {
    ui.global::<Prof>().on_background_pick(|| { call("pick", "(Landroid/app/Activity;)V", None); });
    let weak = ui.as_weak();
    ui.global::<Prof>().on_background_clear(move || {
        call("clear", "(Landroid/app/Activity;)V", None);
        if let Some(ui) = weak.upgrade() { ui.set_custom_background_on(false); }
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let start = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(180));
            if !ACTIVE.load(Ordering::Relaxed) || PENDING.swap(true, Ordering::Relaxed) { continue; }
            let frame = call("frame", "(Landroid/app/Activity;J)[B", Some(start.elapsed().as_millis() as i64)).flatten()
                .and_then(|bytes| image::load_from_memory(&bytes).ok()).map(|im| {
                    let im = im.into_rgba8();
                    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(im.as_raw(), im.width(), im.height()))
                });
            if weak.upgrade_in_event_loop(move |ui| {
                PENDING.store(false, Ordering::Relaxed);
                if let Some(frame) = frame { ui.set_custom_background(frame); ui.set_custom_background_on(true); }
                else { ui.set_custom_background_on(false); }
            }).is_err() { break; }
        }
    });
}
