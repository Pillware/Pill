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
/// `access-control-allow-origin`. Errors name the URL and what failed: window, fetch, status, body.
#[cfg(target_arch = "wasm32")]
pub async fn download(url: &str) -> Result<Download, String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    // Step 1: Send the request and turn a missing window, a failed fetch or a
    // bad status into an error message.
    let window = web_sys::window().ok_or_else(|| format!("{url}: the page has no window"))?;
    let raw_response = JsFuture::from(window.fetch_with_str(url))
        .await
        .map_err(|error| format!("{url}: {error:?}"))?;
    let response: web_sys::Response = raw_response
        .dyn_into()
        .map_err(|_| format!("{url}: the fetch did not answer with a response"))?;
    if !response.ok() {
        return Err(format!("{url}: HTTP {}", response.status()));
    }

    // Step 2: Wait for the whole body.
    let body = response
        .blob()
        .map_err(|error| format!("{url}: {error:?}"))?;
    let body = JsFuture::from(body)
        .await
        .map_err(|error| format!("{url}: {error:?}"))?;
    Ok(Download(body.unchecked_into()))
}
