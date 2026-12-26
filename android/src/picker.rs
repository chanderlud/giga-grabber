//! Android's file and folder pickers. They run in `MainActivity`, which answers
//! through the `native` functions below.

use crate::with_activity;
use giga_grabber::Picked;
use iced::Task;
use iced::futures::channel::oneshot::{self, Sender};
use jni::EnvUnowned;
use jni::errors::{LogErrorAndDefault, Result as JniResult};
use jni::objects::{JByteArray, JClass, JString};
use jni::strings::JNIStr;
use jni::{jni_sig, jni_str};
use std::path::PathBuf;
use std::sync::Mutex;

/// Whoever waits for the answer of an open picker.
type Waiting<T> = Mutex<Option<Sender<Picked<T>>>>;

static FOLDER: Waiting<PathBuf> = Mutex::new(None);
static TEXT_FILE: Waiting<Vec<u8>> = Mutex::new(None);

pub(crate) fn pick_folder() -> Task<Picked<PathBuf>> {
    pick(&FOLDER, jni_str!("pickFolder"))
}

pub(crate) fn pick_text_file() -> Task<Picked<Vec<u8>>> {
    pick(&TEXT_FILE, jni_str!("pickTextFile"))
}

fn pick<T: Send + 'static>(waiting: &Waiting<T>, method: &JNIStr) -> Task<Picked<T>> {
    let (sender, receiver) = oneshot::channel();
    // A picker that is still open loses its sender, which counts as cancelled.
    *waiting.lock().unwrap() = Some(sender);
    let opened = with_activity(|env, activity| {
        env.call_method(activity, method, jni_sig!("()V"), &[])?;
        Ok(())
    });
    if let Err(error) = opened {
        return Task::done(Err(format!("Failed to open the picker: {error}")));
    }
    Task::future(async { receiver.await.unwrap_or(Ok(None)) })
}

fn answer<T>(waiting: &Waiting<T>, picked: Picked<T>) {
    if let Some(sender) = waiting.lock().unwrap().take() {
        let _ = sender.send(picked);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_cflmstudios_gigagrabber_MainActivity_nativeFolderPicked<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
    error: JString<'local>,
) {
    env.with_env(|env| -> JniResult<()> {
        let picked = if !error.is_null() {
            Err(error.try_to_string(env)?)
        } else if path.is_null() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(path.try_to_string(env)?)))
        };
        answer(&FOLDER, picked);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_cflmstudios_gigagrabber_MainActivity_nativeTextFilePicked<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    contents: JByteArray<'local>,
    error: JString<'local>,
) {
    env.with_env(|env| -> JniResult<()> {
        let picked = if !error.is_null() {
            Err(error.try_to_string(env)?)
        } else if contents.is_null() {
            Ok(None)
        } else {
            Ok(Some(env.convert_byte_array(&contents)?))
        };
        answer(&TEXT_FILE, picked);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}
