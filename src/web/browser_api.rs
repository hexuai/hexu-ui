//! Browser platform capabilities for `wasm32-unknown-unknown`:
//! Blob file downloads, `localStorage` config persistence, `<input type="file">` picking,
//! async Web Clipboard read/write, and browser `paste` image capture.

/// A file chosen through `<input type="file">` or pasted via browser clipboard.
#[derive(Clone, Debug)]
pub struct PickedBrowserFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// LocalStorage key used to persist browser UI preferences and saved remotes.
pub const CONFIG_STORAGE_KEY: &str = "hexu.ui.config.v1";

/// Maximum file size accepted from browser file pickers or clipboard image paste (32 MiB).
pub const MAX_BROWSER_FILE_BYTES: usize = 32 * 1024 * 1024;

/// What to tell the user about a file that is too large to read into the page.
pub fn size_refusal(name: &str, bytes: f64) -> Option<String> {
    (bytes > MAX_BROWSER_FILE_BYTES as f64)
        .then(|| format!("{name} is larger than {} MiB", MAX_BROWSER_FILE_BYTES / (1024 * 1024)))
}

/// Sanitizes a filename before passing it to `<a download="...">`.
pub fn sanitize_download_name(raw: &str, fallback: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim_matches('_');
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// Returns true when a MIME type or filename represents a raster image supported by the composer.
pub fn is_browser_image(name: &str, mime: &str) -> bool {
    let lower_mime = mime.trim().to_ascii_lowercase();
    if matches!(
        lower_mime.as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif"
    ) {
        return true;
    }
    crate::clipboard::is_image_path(std::path::Path::new(name))
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::{CONFIG_STORAGE_KEY, PickedBrowserFile, sanitize_download_name, size_refusal};
    use crate::toast::Toast;
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen_futures::{JsFuture, spawn_local};
    use web_sys::{
        Blob, BlobPropertyBag, ClipboardEvent, Event, HtmlAnchorElement, HtmlInputElement, Url,
    };

    thread_local! {
        static INCOMING_FILES: RefCell<Vec<PickedBrowserFile>> = const { RefCell::new(Vec::new()) };
    }

    /// Enqueues files arriving from async browser paste/clipboard callbacks for the next UI frame.
    pub fn enqueue_incoming_files(files: Vec<PickedBrowserFile>) {
        if files.is_empty() {
            return;
        }
        INCOMING_FILES.with(|q| q.borrow_mut().extend(files));
    }

    /// Drains all queued incoming browser files.
    pub fn drain_incoming_files() -> Vec<PickedBrowserFile> {
        INCOMING_FILES.with(|q| std::mem::take(&mut *q.borrow_mut()))
    }

    /// Reads files that the user chose, and says which ones it could not take.
    pub async fn read_files(
        files: Vec<web_sys::File>,
        unnamed: &str,
        ctx: &egui::Context,
    ) -> Vec<PickedBrowserFile> {
        let mut read = Vec::with_capacity(files.len());
        for file in files {
            let name = match file.name() {
                name if name.trim().is_empty() => unnamed.to_owned(),
                name => name,
            };
            if let Some(reason) = size_refusal(&name, file.size()) {
                crate::browser::request_toast(ctx, Toast::warning("File not added").detail(reason));
                continue;
            }
            let buffer = JsFuture::from(file.array_buffer()).await;
            let Some(buffer) = buffer.ok().and_then(|value| value.dyn_into::<js_sys::ArrayBuffer>().ok()) else {
                let reason = format!("The browser could not read {name}");
                crate::browser::request_toast(ctx, Toast::warning("File not added").detail(reason));
                continue;
            };
            let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
            read.push(PickedBrowserFile { name, mime: file.type_(), bytes });
        }
        read
    }

    /// Triggers a real browser file download using a `Blob` and `<a download>`.
    pub fn download_bytes(filename: &str, mime: &str, bytes: &[u8]) -> Result<(), String> {
        let window = web_sys::window().ok_or_else(|| "Browser window unavailable".to_owned())?;
        let document = window
            .document()
            .ok_or_else(|| "Browser document unavailable".to_owned())?;
        let body = document
            .body()
            .ok_or_else(|| "Browser document body unavailable".to_owned())?;

        let safe_name = sanitize_download_name(filename, "hexu-export.bin");
        let array = js_sys::Uint8Array::from(bytes);
        let parts = js_sys::Array::new();
        parts.push(&array.buffer());

        let bag = BlobPropertyBag::new();
        bag.set_type(mime);
        let blob = Blob::new_with_buffer_source_sequence_and_options(&parts, &bag)
            .map_err(|err| format!("Could not create download Blob: {err:?}"))?;
        let object_url = Url::create_object_url_with_blob(&blob)
            .map_err(|err| format!("Could not create object URL: {err:?}"))?;

        let anchor: HtmlAnchorElement = document
            .create_element("a")
            .map_err(|err| format!("Could not create anchor: {err:?}"))?
            .dyn_into()
            .map_err(|_| "Created element was not an anchor".to_owned())?;
        anchor.set_href(&object_url);
        anchor.set_download(&safe_name);
        let _ = anchor.set_attribute("rel", "noopener");
        let _ = anchor.set_attribute("style", "display:none");

        let _ = body.append_child(&anchor);
        anchor.click();
        let _ = body.remove_child(&anchor);

        // Defer revocation so headless/desktop browsers finish initiating the download first.
        let url_to_revoke = object_url.clone();
        let revoke = Closure::once_into_js(move || {
            let _ = Url::revoke_object_url(&url_to_revoke);
        });
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            revoke.as_ref().unchecked_ref(),
            5_000,
        );
        Ok(())
    }

    /// Loads persisted JSON config from `window.localStorage` if available.
    pub fn load_config_json() -> Option<String> {
        let storage = web_sys::window()?.local_storage().ok()??;
        storage.get_item(CONFIG_STORAGE_KEY).ok()?
    }

    /// Persists JSON config into `window.localStorage`, ignoring quota/privacy errors.
    pub fn save_config_json(json: &str) {
        if let Some(window) = web_sys::window()
            && let Ok(Some(storage)) = window.local_storage()
        {
            let _ = storage.set_item(CONFIG_STORAGE_KEY, json);
        }
    }

    /// Opens a browser `<input type="file">` picker and delivers selected file bytes asynchronously.
    pub fn pick_files(
        multiple: bool,
        accept: Option<&str>,
        ctx: egui::Context,
        on_files: impl FnOnce(Vec<PickedBrowserFile>) + 'static,
    ) {
        let Some(window) = web_sys::window() else { return };
        let Some(document) = window.document() else { return };
        let Some(body) = document.body() else { return };
        let Ok(elem) = document.create_element("input") else { return };
        let Ok(input) = elem.dyn_into::<HtmlInputElement>() else { return };

        input.set_type("file");
        input.set_multiple(multiple);
        if let Some(accept) = accept {
            input.set_accept(accept);
        }
        let _ = input.set_attribute("style", "display:none");
        let _ = body.append_child(&input);

        let callback_slot = Rc::new(RefCell::new(Some(on_files)));
        let input_for_change = input.clone();
        let body_for_change = body.clone();
        let cb_for_change = Rc::clone(&callback_slot);

        let on_change = Closure::once(move |_event: Event| {
            let files_list = input_for_change.files();
            let _ = body_for_change.remove_child(&input_for_change);
            let Some(callback) = cb_for_change.borrow_mut().take() else { return };
            let Some(files_list) = files_list else {
                callback(Vec::new());
                return;
            };
            let mut handles = Vec::new();
            for idx in 0..files_list.length() {
                if let Some(file) = files_list.get(idx) {
                    handles.push(file);
                }
            }
            spawn_local(async move { callback(read_files(handles, "file", &ctx).await) });
        });

        let _ = input.add_event_listener_with_callback(
            "change",
            on_change.as_ref().unchecked_ref(),
        );
        on_change.forget();
        input.click();
    }

    /// Guard keeping the document-level browser `paste` listener alive while the web app runs.
    pub struct PasteListenerGuard {
        target: web_sys::EventTarget,
        closure: Closure<dyn FnMut(ClipboardEvent)>,
    }

    impl Drop for PasteListenerGuard {
        fn drop(&mut self) {
            let _ = self.target.remove_event_listener_with_callback(
                "paste",
                self.closure.as_ref().unchecked_ref(),
            );
        }
    }

    /// Listens for browser `paste` events containing files/images (complementing eframe's text paste).
    pub fn install_clipboard_paste_listener(
        ctx: egui::Context,
        on_files: impl Fn(Vec<PickedBrowserFile>) + 'static,
    ) -> Option<PasteListenerGuard> {
        let document = web_sys::window()?.document()?;
        let target: web_sys::EventTarget = document.into();
        let on_files = Rc::new(on_files);
        let closure = Closure::wrap(Box::new(move |event: ClipboardEvent| {
            let Some(data) = event.clipboard_data() else { return };
            let Some(files) = data.files() else { return };
            if files.length() == 0 {
                return;
            }
            let mut handles = Vec::new();
            for idx in 0..files.length() {
                if let Some(file) = files.get(idx) {
                    handles.push(file);
                }
            }
            if handles.is_empty() {
                return;
            }
            // Prevent default only when clipboard contains binary files/images with no plain text.
            let has_text = data
                .get_data("text/plain")
                .ok()
                .is_some_and(|t| !t.is_empty());
            if !has_text {
                event.prevent_default();
            }
            let (cb, ctx) = (Rc::clone(&on_files), ctx.clone());
            spawn_local(async move {
                let picked = read_files(handles, "clipboard-image.png", &ctx).await;
                if !picked.is_empty() {
                    cb(picked);
                }
            });
        }) as Box<dyn FnMut(ClipboardEvent)>);

        target
            .add_event_listener_with_callback("paste", closure.as_ref().unchecked_ref())
            .ok()?;
        Some(PasteListenerGuard { target, closure })
    }

    /// Reads an image asynchronously from `navigator.clipboard.read()` when triggered by a click.
    pub fn read_clipboard_image_async(
        on_done: impl FnOnce(Result<Vec<PickedBrowserFile>, String>) + 'static,
    ) {
        spawn_local(async move {
            let outcome = read_clipboard_image_future().await;
            on_done(outcome);
        });
    }

    async fn read_clipboard_image_future() -> Result<Vec<PickedBrowserFile>, String> {
        let window = web_sys::window().ok_or_else(|| "Browser window unavailable".to_owned())?;
        let nav = window.navigator();
        let clipboard = js_sys::Reflect::get(&nav, &JsValue::from_str("clipboard"))
            .map_err(|_| "Browser clipboard API is unavailable".to_owned())?;
        if clipboard.is_undefined() || clipboard.is_null() {
            return Err("Browser clipboard API requires HTTPS or localhost.".to_owned());
        }
        let read_fn = js_sys::Reflect::get(&clipboard, &JsValue::from_str("read"))
            .ok()
            .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
            .ok_or_else(|| "Use Ctrl+V / Cmd+V to paste images in this browser.".to_owned())?;

        let promise = read_fn
            .call0(&clipboard)
            .map_err(|_| "Clipboard read was blocked by the browser.".to_owned())?
            .dyn_into::<js_sys::Promise>()
            .map_err(|_| "Clipboard read did not return a Promise.".to_owned())?;
        let items_val = JsFuture::from(promise)
            .await
            .map_err(|_| "Clipboard permission denied. Press Ctrl+V / Cmd+V directly.".to_owned())?;
        let items: js_sys::Array = items_val
            .dyn_into()
            .map_err(|_| "Clipboard returned unexpected data.".to_owned())?;

        let mut out = Vec::new();
        for item in items.iter() {
            let Ok(types_val) = js_sys::Reflect::get(&item, &JsValue::from_str("types")) else {
                continue;
            };
            let Ok(types) = types_val.dyn_into::<js_sys::Array>() else {
                continue;
            };
            let wanted = ["image/png", "image/webp", "image/jpeg", "image/gif"]
                .into_iter()
                .find(|&mime| {
                    types
                        .iter()
                        .any(|t| t.as_string().as_deref() == Some(mime))
                });
            let Some(mime) = wanted else { continue };
            let Ok(get_type_val) = js_sys::Reflect::get(&item, &JsValue::from_str("getType")) else {
                continue;
            };
            let Ok(get_type) = get_type_val.dyn_into::<js_sys::Function>() else {
                continue;
            };
            let Ok(blob_promise_val) = get_type.call1(&item, &JsValue::from_str(mime)) else {
                continue;
            };
            let Ok(blob_promise) = blob_promise_val.dyn_into::<js_sys::Promise>() else {
                continue;
            };
            let Ok(blob_val) = JsFuture::from(blob_promise).await else { continue };
            let Ok(blob) = blob_val.dyn_into::<Blob>() else { continue };
            if let Some(reason) = size_refusal("The image", blob.size()) {
                return Err(reason);
            }
            if let Ok(buf_val) = JsFuture::from(blob.array_buffer()).await
                && let Ok(buf) = buf_val.dyn_into::<js_sys::ArrayBuffer>()
            {
                let ext = match mime {
                    "image/jpeg" => "jpg",
                    "image/webp" => "webp",
                    "image/gif" => "gif",
                    _ => "png",
                };
                out.push(PickedBrowserFile {
                    name: format!("clipboard-image.{ext}"),
                    mime: mime.to_owned(),
                    bytes: js_sys::Uint8Array::new(&buf).to_vec(),
                });
            }
        }
        Ok(out)
    }

    /// Best-effort async write of plain text via `navigator.clipboard.writeText`.
    pub fn write_clipboard_text_async(text: &str) {
        let Some(window) = web_sys::window() else { return };
        let nav = window.navigator();
        let Ok(clipboard) = js_sys::Reflect::get(&nav, &JsValue::from_str("clipboard")) else {
            return;
        };
        if clipboard.is_undefined() || clipboard.is_null() {
            return;
        }
        if let Ok(write_fn) = js_sys::Reflect::get(&clipboard, &JsValue::from_str("writeText"))
            && let Ok(func) = write_fn.dyn_into::<js_sys::Function>()
            && let Ok(promise_val) = func.call1(&clipboard, &JsValue::from_str(text))
            && let Ok(promise) = promise_val.dyn_into::<js_sys::Promise>()
        {
            spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
        }
    }

    /// Best-effort async write of a PNG image via `navigator.clipboard.write([new ClipboardItem(...)])`.
    pub fn write_clipboard_png_async(png_bytes: &[u8]) -> bool {
        let Some(window) = web_sys::window() else { return false };
        let nav = window.navigator();
        let Ok(clipboard) = js_sys::Reflect::get(&nav, &JsValue::from_str("clipboard")) else {
            return false;
        };
        if clipboard.is_undefined() || clipboard.is_null() {
            return false;
        }
        let Ok(write_fn) = js_sys::Reflect::get(&clipboard, &JsValue::from_str("write")) else {
            return false;
        };
        let Ok(write_fn) = write_fn.dyn_into::<js_sys::Function>() else {
            return false;
        };
        let Ok(ctor_val) = js_sys::Reflect::get(&window, &JsValue::from_str("ClipboardItem")) else {
            return false;
        };
        let Ok(ctor) = ctor_val.dyn_into::<js_sys::Function>() else {
            return false;
        };

        let array = js_sys::Uint8Array::from(png_bytes);
        let parts = js_sys::Array::new();
        parts.push(&array.buffer());
        let bag = BlobPropertyBag::new();
        bag.set_type("image/png");
        let Ok(blob) = Blob::new_with_buffer_source_sequence_and_options(&parts, &bag) else {
            return false;
        };
        let map = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&map, &JsValue::from_str("image/png"), &blob);
        let ctor_args = js_sys::Array::of1(&map);
        let Ok(item) = js_sys::Reflect::construct(&ctor, &ctor_args) else {
            return false;
        };
        let items = js_sys::Array::of1(&item);
        if let Ok(promise_val) = write_fn.call1(&clipboard, &items)
            && let Ok(promise) = promise_val.dyn_into::<js_sys::Promise>()
        {
            spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
            return true;
        }
        false
    }
}

#[cfg(target_arch = "wasm32")]
pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_strip_paths_and_unsafe_chars() {
        assert_eq!(
            sanitize_download_name("../../trace/my profile (1).json", "fallback.json"),
            "my_profile__1_.json"
        );
        assert_eq!(sanitize_download_name("...", "fallback.json"), "fallback.json");
        assert_eq!(
            sanitize_download_name("hexu-profile.folded", "fallback.folded"),
            "hexu-profile.folded"
        );
    }

    #[test]
    fn a_file_that_is_too_large_is_refused_with_its_name() {
        let limit = MAX_BROWSER_FILE_BYTES as f64;
        assert_eq!(size_refusal("a.bin", limit), None);
        assert_eq!(size_refusal("a.bin", limit + 1.0).as_deref(), Some("a.bin is larger than 32 MiB"));
    }

    #[test]
    fn browser_image_detection_handles_mime_and_extension() {
        assert!(is_browser_image("clipboard", "image/png"));
        assert!(is_browser_image("shot.webp", "application/octet-stream"));
        assert!(!is_browser_image("notes.md", "text/markdown"));
    }
}
