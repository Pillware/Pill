//! Rust jobs on a Web Worker with its own instance of this module, so no memory is shared.
//! # Responsibilities: one background worker that `run`s jobs one after another

// Standard library
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

// Current crate
#[cfg(target_arch = "wasm32")]
use super::http::Download;

/// A job a worker runs on its own instance of this module: bytes in, bytes or an error out. A
/// closure that captures nothing is one; anything else it needs travels in the input.
pub type WorkerJob = fn(&[u8]) -> Result<Vec<u8>, String>;

/// What a job reads after its header: bytes in memory, or a download the worker reads itself.
pub enum Input<'a> {
    Bytes(Cow<'a, [u8]>),
    #[cfg(target_arch = "wasm32")]
    Download(Download),
}

impl<'a> From<&'a [u8]> for Input<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self::Bytes(Cow::Borrowed(bytes))
    }
}

impl From<Vec<u8>> for Input<'_> {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(Cow::Owned(bytes))
    }
}

impl Input<'_> {
    /// The bytes, unless they are a download, which only a job or an async read reaches.
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            #[cfg(target_arch = "wasm32")]
            Self::Download(_) => None,
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl From<Download> for Input<'_> {
    fn from(download: Download) -> Self {
        Self::Download(download)
    }
}

/// A job's answer. A worker's stays in the browser's memory, and [`Self::read`] copies parts of it:
/// the module's own memory never shrinks, so what passes through it whole stays paid for.
pub enum Output {
    Bytes(Arc<Vec<u8>>),
    #[cfg(target_arch = "wasm32")]
    Browser(js_sys::Uint8Array),
}

impl From<Vec<u8>> for Output {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(Arc::new(bytes))
    }
}

impl From<Arc<Vec<u8>>> for Output {
    fn from(bytes: Arc<Vec<u8>>) -> Self {
        Self::Bytes(bytes)
    }
}

impl Output {
    /// Returns the number of bytes.
    pub fn len(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            #[cfg(target_arch = "wasm32")]
            Self::Browser(bytes) => bytes.length() as usize,
        }
    }

    /// Returns true when there are no bytes.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes of `range`. Panics when it runs past the end.
    pub fn read(&self, range: Range<usize>) -> Cow<'_, [u8]> {
        match self {
            Self::Bytes(bytes) => Cow::Borrowed(&bytes[range]),
            #[cfg(target_arch = "wasm32")]
            Self::Browser(bytes) => {
                assert!(range.end <= self.len(), "{range:?} of {} bytes", self.len());
                let part = bytes.subarray(range.start as u32, range.end as u32);
                Cow::Owned(part.to_vec())
            }
        }
    }

    /// Drops the bytes from `length` on.
    pub fn truncate(&mut self, length: usize) {
        match self {
            Self::Bytes(bytes) => Arc::make_mut(bytes).truncate(length),
            #[cfg(target_arch = "wasm32")]
            Self::Browser(bytes) => *bytes = bytes.subarray(0, length as u32),
        }
    }

    /// All the bytes, in the module's memory.
    pub fn into_vec(self) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => Arc::unwrap_or_clone(bytes),
            #[cfg(target_arch = "wasm32")]
            Self::Browser(bytes) => bytes.to_vec(),
        }
    }
}

/// Runs `job` on `header` and `input` joined, after the jobs queued before it: on the background
/// worker on the web, here on native and where the page allows no worker. Fails as the job does.
pub async fn run(job: WorkerJob, header: &[u8], input: &Input<'_>) -> Result<Output, String> {
    #[cfg(target_arch = "wasm32")]
    return background::run(job, header, input).await;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Input::Bytes(bytes) = input;
        job(&[header, &bytes[..]].concat()).map(Output::from)
    }
}

/// Memory in this instance for a job's input of `length` bytes, which the worker copies in.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn pill_worker_input(length: usize) -> *mut u8 {
    Box::leak(vec![0_u8; length].into_boxed_slice()).as_mut_ptr()
}

/// # Safety
/// `job` is a [`WorkerJob`] of this module; `input` came from [`pill_worker_input`] with `length`.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn pill_worker_run(
    job: usize,
    input: *mut u8,
    length: usize,
) -> *mut [usize; 3] {
    // SAFETY: the caller's contract above.
    let (job, input) = unsafe {
        (
            std::mem::transmute::<usize, WorkerJob>(job),
            Box::from_raw(std::ptr::slice_from_raw_parts_mut(input, length)),
        )
    };
    let (succeeded, bytes) = match job(&input) {
        Ok(bytes) => (1, bytes),
        Err(error) => (0, error.into_bytes()),
    };
    // The answer: `[succeeded, start, length]` of the output bytes or the error text.
    let bytes = Box::leak(bytes.into_boxed_slice());
    Box::into_raw(Box::new([succeeded, bytes.as_ptr() as usize, bytes.len()]))
}

/// # Safety
/// `answer` came from [`pill_worker_run`]; this frees it and its bytes, so call it once.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn pill_worker_free(answer: *mut [usize; 3]) {
    // SAFETY: the caller's contract above; the answer points at a leaked boxed slice.
    unsafe {
        let [_, start, length] = *Box::from_raw(answer);
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            start as *mut u8,
            length,
        )));
    }
}

#[cfg(target_arch = "wasm32")]
mod background {
    // Standard library
    use std::cell::RefCell;
    use std::collections::VecDeque;

    // External crates
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;

    // Current crate
    use super::{Input, Output, WorkerJob};
    use crate::telemetry::telemetry_target;

    /// What the worker runs: it instantiates the module it is sent with every import failing (a job
    /// calls no JavaScript), then answers each `[job, header, file]` with bytes or an error text.
    const SCRIPT: &str = r#""use strict";
let module, instance;
function instantiate() {
  const imports = {};
  for (const { module: from, name } of WebAssembly.Module.imports(module)) {
    (imports[from] ??= {})[name] = () => { throw new Error(`${name} is not available to a worker job`); };
  }
  instance = WebAssembly.instantiate(module, imports);
}
onmessage = async ({ data }) => {
  try {
    if (data instanceof WebAssembly.Module) {
      module = data;
      instantiate();
      await instance;
      postMessage(true);
      return;
    }
    const { memory, pill_worker_input, pill_worker_run, pill_worker_free } = (await instance).exports;
    const [job, header, file] = data;
    const body = file instanceof Blob ? new Uint8Array(await file.arrayBuffer()) : file;
    const size = header.length + body.length;
    const at = pill_worker_input(size);
    const input = new Uint8Array(memory.buffer, at, size);
    input.set(header);
    input.set(body, header.length);
    const answer = pill_worker_run(job, at, size);
    const [succeeded, start, length] = new Uint32Array(memory.buffer, answer, 3);
    const bytes = new Uint8Array(memory.buffer, start, length).slice();
    pill_worker_free(answer);
    if (succeeded) postMessage(bytes, [bytes.buffer]);
    else postMessage(new TextDecoder().decode(bytes));
  } catch (error) {
    instantiate();
    postMessage(String(error));
  }
};
"#;

    #[derive(Default)]
    struct Background {
        busy: bool,
        refused: bool,
        script_url: Option<String>,
        waiting: VecDeque<js_sys::Function>,
    }

    thread_local! {
        static BACKGROUND: RefCell<Background> = RefCell::default();
    }

    /// Why a job has no answer: it failed itself, or its worker did and runs nothing more.
    enum Failure {
        Job(String),
        Worker(String),
    }

    /// Runs one job on the worker, or on this thread where the page allows none.
    pub(super) async fn run(
        job: WorkerJob,
        header: &[u8],
        input: &Input<'_>,
    ) -> Result<Output, String> {
        let Some(worker) = acquire().await else {
            next_task().await;
            let answered = match input {
                Input::Bytes(bytes) => job(&[header, &bytes[..]].concat()),
                Input::Download(download) => match download.to_vec().await {
                    Ok(bytes) => job(&[header, &bytes[..]].concat()),
                    Err(error) => Err(error),
                },
            };
            release(None);
            return answered.map(Output::from);
        };
        match run_on(&worker, job, header, input).await {
            Err(Failure::Worker(error)) => {
                worker.terminate();
                release(None);
                Err(error)
            }
            Err(Failure::Job(error)) => {
                release(Some(worker));
                Err(error)
            }
            Ok(answer) => {
                release(Some(worker));
                Ok(answer)
            }
        }
    }

    /// The worker, once the jobs before this one are done; `None` where the page allows none.
    async fn acquire() -> Option<web_sys::Worker> {
        let busy =
            BACKGROUND.with_borrow_mut(|background| std::mem::replace(&mut background.busy, true));
        if busy {
            let handed = js_sys::Promise::new(&mut |resolve, _| {
                BACKGROUND.with_borrow_mut(|background| background.waiting.push_back(resolve));
            });
            let handed = JsFuture::from(handed).await.ok();
            if let Some(Ok(worker)) = handed.map(JsCast::dyn_into) {
                return Some(worker);
            }
        }
        if BACKGROUND.with_borrow(|background| background.refused) {
            return None;
        }
        match start().await {
            Ok(worker) => Some(worker),
            Err(error) => {
                crate::warn!(
                    target: telemetry_target::ENGINE,
                    reason = error.as_str(),
                    "no Web Worker starts on this page; its jobs block the frame thread"
                );
                BACKGROUND.with_borrow_mut(|background| background.refused = true);
                None
            }
        }
    }

    /// Hands `worker` to the longest-waiting job. Without one it ends, which frees its memory.
    fn release(worker: Option<web_sys::Worker>) {
        let next = BACKGROUND.with_borrow_mut(|background| {
            let next = background.waiting.pop_front();
            background.busy = next.is_some();
            next
        });
        match (next, worker) {
            (Some(resolve), worker) => {
                let _ = resolve.call1(&JsValue::NULL, &worker.into());
            }
            (None, Some(worker)) => worker.terminate(),
            (None, None) => {}
        }
    }

    /// Lets the page draw before the work that follows.
    async fn next_task() {
        let passed = js_sys::Promise::new(&mut |resolve, _| {
            if let Some(window) = web_sys::window() {
                let _ = window.set_timeout_with_callback(&resolve);
            }
        });
        let _ = JsFuture::from(passed).await;
    }

    /// Runs one job on `worker`.
    async fn run_on(
        worker: &web_sys::Worker,
        job: WorkerJob,
        header: &[u8],
        input: &Input<'_>,
    ) -> Result<Output, Failure> {
        let transfer = js_sys::Array::new();
        let body: JsValue = match input {
            Input::Bytes(bytes) => {
                let bytes = js_sys::Uint8Array::from(&bytes[..]);
                transfer.push(&bytes.buffer());
                bytes.into()
            }
            Input::Download(download) => download.blob().into(),
        };
        let header = js_sys::Uint8Array::from(header);
        let message = js_sys::Array::of3(&JsValue::from(job as usize), &header, &body);
        ask(worker, &message, &transfer)
            .await?
            .dyn_into()
            .map(Output::Browser)
            .map_err(|_| Failure::Worker("the worker answered without bytes".to_owned()))
    }

    /// Posts `message` to `worker` and waits for its reply; a text reply is the job's error.
    async fn ask(
        worker: &web_sys::Worker,
        message: &JsValue,
        transfer: &js_sys::Array,
    ) -> Result<JsValue, Failure> {
        let reply = js_sys::Promise::new(&mut |resolve, reject| {
            worker.set_onmessage(Some(&resolve));
            worker.set_onerror(Some(&reject));
        });
        let replied = match worker.post_message_with_transfer(message, transfer) {
            Ok(()) => JsFuture::from(reply).await,
            Err(error) => Err(error),
        };
        let data = replied
            .map_err(|error| {
                Failure::Worker(match error.dyn_ref::<web_sys::ErrorEvent>() {
                    Some(error) => format!("the worker failed: {}", error.message()),
                    None => format!("the worker failed: {error:?}"),
                })
            })?
            .unchecked_into::<web_sys::MessageEvent>()
            .data();
        match data.as_string() {
            Some(error) => Err(Failure::Job(error)),
            None => Ok(data),
        }
    }

    /// The worker, once it has instantiated this module.
    async fn start() -> Result<web_sys::Worker, String> {
        let failed = |error: JsValue| format!("{error:?}");
        let url = script_url().map_err(failed)?;
        let worker = web_sys::Worker::new(&url).map_err(failed)?;
        match ask(&worker, &wasm_bindgen::module(), &js_sys::Array::new()).await {
            Ok(_) => Ok(worker),
            Err(Failure::Job(error) | Failure::Worker(error)) => {
                worker.terminate();
                Err(error)
            }
        }
    }

    /// The address of [`SCRIPT`], the same one for every worker of the page.
    fn script_url() -> Result<String, JsValue> {
        BACKGROUND.with_borrow_mut(|background| {
            if let Some(url) = &background.script_url {
                return Ok(url.clone());
            }
            let options = web_sys::BlobPropertyBag::new();
            options.set_type("text/javascript");
            let parts = js_sys::Array::of1(&SCRIPT.into());
            let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options)?;
            let url = web_sys::Url::create_object_url_with_blob(&blob)?;
            background.script_url = Some(url.clone());
            Ok(url)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::futures::block_on;

    #[test]
    fn run_native_job_gets_header_then_input() {
        let echo = |input: &[u8]| Ok(input.to_vec());
        let answer = block_on(run(echo, &[1, 2], &Input::from(&[3, 4][..])));
        assert_eq!(answer.map(Output::into_vec), Ok(vec![1, 2, 3, 4]));
    }

    #[test]
    fn output_truncated_to_3_reads_1_to_3() {
        let mut output = Output::from(vec![1, 2, 3, 4]);
        output.truncate(3);
        assert_eq!(output.len(), 3);
        assert_eq!(output.read(1..3)[..], [2, 3]);
        assert_eq!(output.into_vec(), [1, 2, 3]);
    }
}
