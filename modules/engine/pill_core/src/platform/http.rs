//! Downloading a file over HTTP: the browser's `fetch` on the web; native has no HTTP client.
//! # Responsibilities: `get` a URL's body as one buffer

/// Downloads the body at `url`, relative to the page; a cross-origin URL needs the server's
/// `access-control-allow-origin`. Errors name the URL and what failed: window, fetch, status, body.
#[cfg(target_arch = "wasm32")]
pub async fn get(url: &str) -> Result<Vec<u8>, String> {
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

    // Step 2: Read the whole body as one buffer.
    let array_buffer = JsFuture::from(
        response
            .array_buffer()
            .map_err(|error| format!("{url}: {error:?}"))?,
    )
    .await
    .map_err(|error| format!("{url}: {error:?}"))?;
    Ok(js_sys::Uint8Array::new(&array_buffer).to_vec())
}
