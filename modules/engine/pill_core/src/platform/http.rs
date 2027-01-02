//! Downloading a file over HTTP: the browser's `fetch` on the web; native has no HTTP client.
//! # Responsibilities: `get` a URL's body as bytes, or `download` it for workers to read

/// A body the browser keeps outside the module's memory. [`worker`](super::worker) jobs read it there.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct Download(web_sys::Blob);

#[cfg(target_arch = "wasm32")]
impl Download {
    /// The bytes, copied into the module's memory.
    pub async fn to_vec(&self) -> Result<Vec<u8>, String> {
        let buffer = wasm_bindgen_futures::JsFuture::from(self.0.array_buffer())
            .await
            .map_err(|error| format!("a downloaded body: {error:?}"))?;
        Ok(js_sys::Uint8Array::new(&buffer).to_vec())
    }

    pub(super) fn blob(&self) -> &web_sys::Blob {
        &self.0
    }
}

/// [`download`], copied into the module's memory.
#[cfg(target_arch = "wasm32")]
pub async fn get(url: &str) -> Result<Vec<u8>, String> {
    download(url).await?.to_vec().await
}

/// Downloads the body at `url`, relative to the page; a cross-origin URL needs the server's
/// `access-control-allow-origin`. Errors name the URL and what failed: window, fetch, status, body, silence.
#[cfg(target_arch = "wasm32")]
pub async fn download(url: &str) -> Result<Download, String> {
    // Step 1: Ask for the response, then for the body one chunk at a time.
    let window = web_sys::window().ok_or_else(|| format!("{url}: the page has no window"))?;
    let connection = Connection::new().map_err(|error| format!("{url}: {error:?}"))?;
    let mut body = None;
    let next = async || {
        if body.is_none() {
            body = connection.open(&window, url).await?;
        }
        match &body {
            Some(body) => read_chunk(body).await,
            None => Ok(None),
        }
    };
    let chunks = collect(next, async || silence(&window).await)
        .await
        .map_err(|error| format!("{url}: {error}"))?;

    // Step 2: Join the chunks where they are, outside the module's memory.
    let chunks: js_sys::Array = chunks.iter().collect();
    web_sys::Blob::new_with_u8_array_sequence(&chunks)
        .map(Download)
        .map_err(|error| format!("{url}: {error:?}"))
}

/// One request, closed when this drops.
#[cfg(target_arch = "wasm32")]
struct Connection(web_sys::AbortController);

#[cfg(target_arch = "wasm32")]
impl Connection {
    fn new() -> Result<Self, wasm_bindgen::JsValue> {
        web_sys::AbortController::new().map(Self)
    }

    /// Sends the request; a failed fetch or a bad status is an error. An empty answer has no body.
    async fn open(
        &self,
        window: &web_sys::Window,
        url: &str,
    ) -> Result<Option<web_sys::ReadableStreamDefaultReader>, String> {
        use wasm_bindgen::JsCast;

        let options = web_sys::RequestInit::new();
        options.set_signal(Some(&self.0.signal()));
        let fetched = window.fetch_with_str_and_init(url, &options);
        let response: web_sys::Response = wasm_bindgen_futures::JsFuture::from(fetched)
            .await
            .map_err(|error| format!("{error:?}"))?
            .dyn_into()
            .map_err(|_| "the fetch did not answer with a response".to_owned())?;
        if !response.ok() {
            return Err(format!("HTTP {}", response.status()));
        }
        response
            .body()
            .map(|body| web_sys::ReadableStreamDefaultReader::new(&body))
            .transpose()
            .map_err(|error| format!("{error:?}"))
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The next part of `body`, or `None` at its end.
#[cfg(target_arch = "wasm32")]
async fn read_chunk(
    body: &web_sys::ReadableStreamDefaultReader,
) -> Result<Option<wasm_bindgen::JsValue>, String> {
    use wasm_bindgen::JsCast;

    let read = wasm_bindgen_futures::JsFuture::from(body.read())
        .await
        .map_err(|error| format!("{error:?}"))?;
    let read: web_sys::ReadableStreamReadResult = read.unchecked_into();
    Ok((read.get_done() != Some(true)).then(|| read.get_value()))
}

/// Ends after [`STALL_SECONDS`].
#[cfg(target_arch = "wasm32")]
async fn silence(window: &web_sys::Window) {
    let mut timer = None;
    let ended = js_sys::Promise::new(&mut |resolve, _| {
        let milliseconds = STALL_SECONDS * 1000;
        let started = window
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, milliseconds as i32);
        timer = started.ok().map(|id| Timer {
            window,
            id,
            resolve,
        });
    });
    let _ = wasm_bindgen_futures::JsFuture::from(ended).await;
    drop(timer);
}

/// A running timeout. Its promise settles on drop too, since a pending one keeps its callbacks.
#[cfg(target_arch = "wasm32")]
struct Timer<'a> {
    window: &'a web_sys::Window,
    id: i32,
    resolve: js_sys::Function,
}

#[cfg(target_arch = "wasm32")]
impl Drop for Timer<'_> {
    fn drop(&mut self) {
        self.window.clear_timeout_with_handle(self.id);
        let _ = self.resolve.call0(&wasm_bindgen::JsValue::NULL);
    }
}

/// How long a download may go without data.
#[cfg(any(test, target_arch = "wasm32"))]
const STALL_SECONDS: u32 = 30;

/// Collects what `next` gives until `None`. Fails once `silence`, started again for each, ends first.
#[cfg(any(test, target_arch = "wasm32"))]
async fn collect<C>(
    mut next: impl AsyncFnMut() -> Result<Option<C>, String>,
    mut silence: impl AsyncFnMut(),
) -> Result<Vec<C>, String> {
    use std::future::Future;
    use std::task::Poll;

    let mut chunks = Vec::new();
    loop {
        let mut chunk = std::pin::pin!(next());
        let mut silence = std::pin::pin!(silence());
        let chunk = std::future::poll_fn(|context| {
            if let Poll::Ready(chunk) = chunk.as_mut().poll(context) {
                return Poll::Ready(chunk);
            }
            silence
                .as_mut()
                .poll(context)
                .map(|()| Err(format!("no data for {STALL_SECONDS} s")))
        })
        .await?;
        match chunk {
            Some(chunk) => chunks.push(chunk),
            None => return Ok(chunks),
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Standard library
    use std::future::{pending, poll_fn, Future};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    const SILENCE_POLLS: u32 = 3;

    /// Ends on the poll after `polls` others.
    async fn wait(mut polls: u32) {
        poll_fn(|_| {
            if polls == 0 {
                return Poll::Ready(());
            }
            polls -= 1;
            Poll::Pending
        })
        .await;
    }

    /// The output of `future`; panics when 100 polls do not end it.
    fn finish<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..100 {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
        panic!("still waiting after 100 polls");
    }

    /// Collects `chunks` numbers that each take `polls`, then ends, or hangs when `stalls`.
    fn collect_numbers(chunks: u32, polls: u32, stalls: bool) -> Result<Vec<u32>, String> {
        let mut given = 0;
        let next = async || {
            if given == chunks && stalls {
                pending::<()>().await;
            }
            wait(polls).await;
            given += 1;
            Ok((given <= chunks).then_some(given))
        };
        finish(collect(next, async || wait(SILENCE_POLLS).await))
    }

    #[test]
    fn collect_no_data_at_all_fails() {
        let collected = collect_numbers(0, 0, true);
        assert_eq!(collected, Err("no data for 30 s".to_owned()));
    }

    #[test]
    fn collect_data_stops_after_2_chunks_fails() {
        let collected = collect_numbers(2, 1, true);
        assert_eq!(collected, Err("no data for 30 s".to_owned()));
    }

    #[test]
    fn collect_slow_chunks_gives_all_in_order() {
        let collected = collect_numbers(5, SILENCE_POLLS - 1, false);
        assert_eq!(collected, Ok(vec![1, 2, 3, 4, 5]));
    }

    #[test]
    fn collect_failed_chunk_gives_its_error() {
        let next = async || Err::<Option<u32>, _>("HTTP 404".to_owned());
        let collected = finish(collect(next, async || wait(SILENCE_POLLS).await));
        assert_eq!(collected, Err("HTTP 404".to_owned()));
    }
}
