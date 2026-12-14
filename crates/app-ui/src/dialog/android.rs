//! Android Storage Access Framework. Provider I/O stays off both UI threads.

use jni::{
    jni_sig, jni_str,
    objects::{JByteArray, JClass, JObject, JString},
    refs::Global,
    Env, JValue, JavaVM,
};
use std::{
    io::{self, BufReader, Read},
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

pub(crate) type Selection = Result<Option<PathBuf>, String>;

pub(crate) fn start(ctx: egui::Context) -> SelectionJob {
    start_job(ctx).map_err(|error| error.to_string())
}

type SelectionJob = Result<Receiver<Selection>, String>;
type WorkerResult<T> = Result<T, Box<dyn std::error::Error>>;
const CHUNK_BYTES: usize = 64 * 1024;

fn start_job(ctx: egui::Context) -> WorkerResult<Receiver<Selection>> {
    let vm = JavaVM::singleton()?;
    let class = vm.with_local_frame(12, |env| {
        let result = load_activity_class(env);
        env.exception_clear();
        result
    })?;
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new().name("drin-document-import".into()).spawn(move || {
        let result = vm.attach_current_thread_for_scope(|env| {
            let result = pick_and_copy(env, &class);
            env.exception_clear();
            result
        });
        let _ = send.send(result.map_err(|error| error.to_string()));
        ctx.request_repaint();
    })?;
    Ok(receive)
}

fn load_activity_class(env: &mut Env<'_>) -> jni::errors::Result<Global<JClass<'static>>> {
    let thread = env
        .call_static_method(
            jni_str!("java/lang/Thread"),
            jni_str!("currentThread"),
            jni_sig!(() -> java.lang.Thread),
            &[],
        )?
        .l()?;
    let loader =
        env.call_method(&thread, jni_str!("getContextClassLoader"), jni_sig!(() -> java.lang.ClassLoader), &[])?.l()?;
    let name = env.new_string("app.drin.editor.DrinActivity")?;
    let class = env
        .call_method(&loader, jni_str!("loadClass"), jni_sig!((JString) -> JClass), &[JValue::Object(&name)])?
        .l()?;
    let class = env.cast_local::<JClass>(class)?;
    env.new_global_ref(class)
}

fn pick_and_copy(env: &mut Env<'_>, class: &Global<JClass<'static>>) -> WorkerResult<Option<PathBuf>> {
    let selected = env
        .call_static_method(class, jni_str!("pickDocument"), jni_sig!(() -> app.drin.editor.SelectedDocument), &[])?
        .l()?;
    if selected.is_null() {
        return Ok(None);
    }
    let name = env.call_method(&selected, jni_str!("displayName"), jni_sig!(() -> JString), &[])?.l()?;
    let name = if name.is_null() { None } else { Some(env.cast_local::<JString>(name)?.try_to_string(env)?) };
    let dir = app_io::paths::android_documents_dir()?;
    let bytes = env.new_byte_array(CHUNK_BYTES)?;
    let input = env.call_method(&selected, jni_str!("openInput"), jni_sig!(() -> java.io.InputStream), &[])?.l()?;
    if input.is_null() {
        return Err("Selected document could not be opened.".into());
    }
    let reader = BufReader::with_capacity(CHUNK_BYTES, ProviderReader { env, input: &input, bytes });
    let result = app_io::import::document(&dir, name.as_deref(), reader);
    // A provider may have thrown during read. Clear it before releasing the stream.
    env.exception_clear();
    let _ = env.call_method(&input, jni_str!("close"), jni_sig!(() -> void), &[]);
    Ok(Some(result?))
}

struct ProviderReader<'a, 'local> {
    env: &'a mut Env<'local>,
    input: &'a JObject<'local>,
    bytes: JByteArray<'local>,
}

impl Read for ProviderReader<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let limit = buf.len().min(CHUNK_BYTES);
        if limit == 0 {
            return Ok(0);
        }
        let count = self
            .env
            .call_method(
                self.input,
                jni_str!("read"),
                jni_sig!(([byte], int, int) -> int),
                &[JValue::Object(&self.bytes), JValue::Int(0), JValue::Int(limit as i32)],
            )
            .and_then(|value| value.i())
            .map_err(io::Error::other)?;
        match count {
            -1 => Ok(0),
            1.. if count as usize <= limit => {
                let count = count as usize;
                self.bytes
                    .get_region(self.env, 0, bytemuck::cast_slice_mut(&mut buf[..count]))
                    .map_err(io::Error::other)?;
                Ok(count)
            }
            _ => Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid byte count from document provider")),
        }
    }
}
