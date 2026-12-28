//! Starts Giga Grabber on Android and connects it to the system.
#![cfg(target_os = "android")]

use giga_grabber::Host;
use iced::Padding;
use iced_android::AndroidApp;
use jni::errors::Result as JniResult;
use jni::objects::{JClass, JObject, JString};
use jni::refs::Global;
use jni::{Env, JavaVM, jni_sig, jni_str};
use log::{LevelFilter, error};
use std::path::PathBuf;
use std::sync::OnceLock;

mod picker;

static APP: OnceLock<AndroidApp> = OnceLock::new();
/// `MainActivity`. Its static methods work while there is no activity.
static ACTIVITY_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();

/// The first version that lets apps save files in the public Download folder
/// without a permission, Android 11.
const PUBLIC_DOWNLOADS: i32 = 30;

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(LevelFilter::Warn)
            .with_tag("giga-grabber"),
    );
    log_panics::init();

    let Some(private_folder) = app.internal_data_path() else {
        error!("Android gave the app no storage");
        return;
    };
    // A folder of the app that a computer can reach over USB
    let app_downloads = app
        .external_data_path()
        .unwrap_or_else(|| private_folder.clone())
        .join("Download");

    iced_android::init(app.clone());
    let _ = APP.set(app);
    if let Err(error) = with_activity(connect_to_java) {
        error!("Failed to connect to Java: {error}");
        return;
    }

    let has_public_downloads = AndroidApp::sdk_version() >= PUBLIC_DOWNLOADS;
    let downloads = if has_public_downloads {
        with_java(public_downloads).unwrap_or(app_downloads)
    } else {
        app_downloads
    };
    giga_grabber::set_folders(private_folder, downloads);

    let host = Host {
        open_url,
        pick_folder: has_public_downloads.then_some(picker::pick_folder),
        pick_text_file: Some(picker::pick_text_file),
        fonts: iced_android::fonts,
        insets: || iced_android::insets().map(Padding::from),
        scroll_to_focused: iced_android::scroll_to_focused,
        set_system_bars_dark: Some(iced_android::set_system_bars_dark),
        leave: Some(iced_android::move_to_background),
        report_transfers: Some(report_transfers),
        // The app itself keeps running here.
        system_downloads: None,
    };
    if let Err(error) = giga_grabber::run_gui(host) {
        error!("The app stopped: {error}");
    }
}

fn connect_to_java(env: &mut Env, activity: &JObject) -> JniResult<()> {
    let class = env.get_object_class(activity)?;
    let _ = ACTIVITY_CLASS.set(env.new_global_ref(class)?);

    let context = env
        .call_method(
            activity,
            jni_str!("getApplicationContext"),
            jni_sig!("()Landroid/content/Context;"),
            &[],
        )?
        .l()?;
    // HTTPS connections panic without this.
    rustls_platform_verifier::android::init_with_env(env, context)
}

/// A folder in the public Download folder, where file managers show it.
fn public_downloads(env: &mut Env, _app: &AndroidApp) -> JniResult<PathBuf> {
    let kind = env.new_string("Download")?;
    let folder = env
        .call_static_method(
            jni_str!("android/os/Environment"),
            jni_str!("getExternalStoragePublicDirectory"),
            jni_sig!("(Ljava/lang/String;)Ljava/io/File;"),
            &[(&kind).into()],
        )?
        .l()?;
    let path = env
        .call_method(
            &folder,
            jni_str!("getPath"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let path = env.cast_local::<JString>(path)?.try_to_string(env)?;
    Ok(PathBuf::from(path).join("Giga Grabber"))
}

fn report_transfers(description: Option<&str>) {
    let class = ACTIVITY_CLASS.get().expect("set before the app starts");
    let reported = with_java(|env, _app| {
        let description = match description {
            Some(description) => env.new_string(description)?,
            None => JString::null(),
        };
        env.call_static_method(
            class,
            jni_str!("reportTransfers"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[(&description).into()],
        )?;
        Ok(())
    });
    if let Err(error) = reported {
        error!("Failed to report running downloads: {error}");
    }
}

fn open_url(url: &str) -> Result<(), String> {
    with_activity(|env, activity| {
        let url = env.new_string(url)?;
        let uri = env
            .call_static_method(
                jni_str!("android/net/Uri"),
                jni_str!("parse"),
                jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[(&url).into()],
            )?
            .l()?;
        let action = env.new_string("android.intent.action.VIEW")?;
        let intent = env.new_object(
            jni_str!("android/content/Intent"),
            jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
            &[(&action).into(), (&uri).into()],
        )?;
        env.call_method(
            activity,
            jni_str!("startActivity"),
            jni_sig!("(Landroid/content/Intent;)V"),
            &[(&intent).into()],
        )?;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

/// Calls Java with the current activity.
fn with_activity<T>(call: impl FnOnce(&mut Env, &JObject) -> JniResult<T>) -> JniResult<T> {
    with_java(|env, app| {
        // SAFETY: android-activity keeps its reference to the activity valid.
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        call(env, &activity)
    })
}

/// Calls Java. A Java exception becomes an error.
fn with_java<T>(call: impl FnOnce(&mut Env, &AndroidApp) -> JniResult<T>) -> JniResult<T> {
    let app = APP.get().expect("android_main sets the app first");
    // SAFETY: the VM lives as long as the process.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| {
        let result = call(env, app);
        if env.exception_check() {
            env.exception_describe();
            env.exception_clear();
        }
        result
    })
}
