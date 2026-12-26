//! Starts Giga Grabber on Android and connects it to the system.
#![cfg(target_os = "android")]

use giga_grabber::Host;
use iced::Padding;
use iced_android::AndroidApp;
use jni::errors::Result as JniResult;
use jni::objects::JObject;
use jni::{Env, JavaVM, jni_sig, jni_str};
use log::{LevelFilter, error};
use std::sync::OnceLock;

static APP: OnceLock<AndroidApp> = OnceLock::new();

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
    // A computer can reach this folder over USB. It needs no permission.
    let shared_folder = app
        .external_data_path()
        .unwrap_or_else(|| private_folder.clone());
    giga_grabber::set_folders(private_folder, shared_folder.join("Download"));

    iced_android::init(app.clone());
    let _ = APP.set(app);
    if let Err(error) = with_activity(init_certificate_checks) {
        error!("Failed to set up certificate checks: {error}");
        return;
    }

    let host = Host {
        open_url,
        fonts: iced_android::fonts,
        insets: || iced_android::insets().map(Padding::from),
        scroll_to_focused: iced_android::scroll_to_focused,
        set_system_bars_dark: Some(iced_android::set_system_bars_dark),
        leave: Some(iced_android::move_to_background),
    };
    if let Err(error) = giga_grabber::run_gui(host) {
        error!("The app stopped: {error}");
    }
}

/// HTTPS connections panic without this.
fn init_certificate_checks(env: &mut Env, activity: &JObject) -> JniResult<()> {
    let context = env
        .call_method(
            activity,
            jni_str!("getApplicationContext"),
            jni_sig!("()Landroid/content/Context;"),
            &[],
        )?
        .l()?;
    rustls_platform_verifier::android::init_with_env(env, context)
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

/// Calls Java with the current activity. A Java exception becomes an error.
fn with_activity<T>(call: impl FnOnce(&mut Env, &JObject) -> JniResult<T>) -> JniResult<T> {
    let app = APP.get().expect("android_main sets the app first");
    // SAFETY: android-activity keeps the VM and its reference to the activity valid.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        let result = call(env, &activity);
        if env.exception_check() {
            env.exception_describe();
            env.exception_clear();
        }
        result
    })
}
