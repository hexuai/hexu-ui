//! Does the part of the GPU setup that needs no window on a thread, while the window is made.

use std::sync::{Arc, OnceLock, mpsc};
use std::thread::JoinHandle;

use epaint::mutex::Mutex;

use crate::{Renderer, RendererOptions, WgpuConfiguration, WgpuSetup};

/// The format of nearly all windows. With another one, the renderer is made again.
const LIKELY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

static MARK: OnceLock<fn(&'static str)> = OnceLock::new();

/// Calls `mark` with the name of each step of the GPU setup that is done.
pub fn on_step(mark: fn(&'static str)) {
    _ = MARK.set(mark);
}

pub fn step(name: &'static str) {
    if let Some(mark) = MARK.get() {
        mark(name);
    }
}

pub(crate) fn first_present() {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| step("first_present"));
}

pub(crate) struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub format: wgpu::TextureFormat,
    pub options: RendererOptions,
    pub renderer: Renderer,
}

pub(crate) type Made = (wgpu::Instance, Gpu);

struct Inner {
    instance_rx: Option<mpsc::Receiver<wgpu::Instance>>,
    handle: Option<JoinHandle<Option<Made>>>,
}

fn run_with_done<R>(done: fn(), f: impl FnOnce() -> R) -> R {
    struct CallOnDrop(fn());
    impl Drop for CallOnDrop {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let _done = CallOnDrop(done);
    f()
}

/// A GPU setup that a thread works on. The first painter takes the instance first, then the rest
/// once the surface exists.
#[derive(Clone)]
pub struct EarlySetup(Arc<Mutex<Inner>>);

impl EarlySetup {
    /// Starts on the setup that `config` describes. The thread calls `done` before anyone gets
    /// the result. `None` if the setup is not one that can be made without the window.
    pub fn start(config: &WgpuConfiguration, options: RendererOptions, done: fn()) -> Option<Self> {
        let WgpuSetup::CreateNew(create_new) = &config.wgpu_setup else {
            return None;
        };
        if create_new.native_adapter_selector.is_some() {
            return None;
        }
        let create_new = create_new.clone();
        let (instance_tx, instance_rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("gpu-setup".to_owned())
            .spawn(move || {
                run_with_done(done, || {
                    pollster::block_on(async {
                        let device_descriptor = create_new.device_descriptor.clone();
                        let power_preference = create_new.power_preference;
                        let instance = WgpuSetup::CreateNew(create_new).new_instance().await;
                        step("gpu_instance");
                        let _ = instance_tx.send(instance.clone());
                        let adapter = crate::request_adapter(&instance, power_preference, None, &[])
                            .await
                            .ok()?;
                        step("gpu_adapter");
                        let (device, queue) = adapter
                            .request_device(&device_descriptor(&adapter))
                            .await
                            .ok()?;
                        step("gpu_device");
                        let renderer =
                            crate::new_renderer(&adapter, &device, LIKELY_FORMAT, options);
                        step("gpu_renderer");
                        Some((
                            instance,
                            Gpu {
                                adapter,
                                device,
                                queue,
                                format: LIKELY_FORMAT,
                                options,
                                renderer,
                            },
                        ))
                    })
                })
            })
            .map(|handle| {
                Self(Arc::new(Mutex::new(Inner {
                    instance_rx: Some(instance_rx),
                    handle: Some(handle),
                })))
            })
            .ok()
    }

    /// Waits until no thread uses the driver, for a program that is about to end.
    pub fn cancel(&self) {
        drop(self.take());
    }

    /// Waits only for the `wgpu::Instance`, so surface creation can overlap with adapter/device/renderer setup.
    pub(crate) fn take_instance(&self) -> Option<wgpu::Instance> {
        let rx = self.0.lock().instance_rx.take()?;
        rx.recv().ok()
    }

    /// Waits for the setup. `None` if there is none, or if it was taken before.
    pub(crate) fn take(&self) -> Option<Made> {
        let handle = {
            let mut inner = self.0.lock();
            inner.instance_rx = None;
            inner.handle.take()?
        };
        handle.join().ok().flatten()
    }

    /// Waits for the adapter/device/renderer after `take_instance`.
    pub(crate) fn take_gpu(&self) -> Option<Gpu> {
        self.take().map(|(_, gpu)| gpu)
    }
}

#[cfg(test)]
mod tests {
    use super::run_with_done;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn run_with_done_calls_done_on_return_and_panic() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn mark_done() {
            CALLS.fetch_add(1, Ordering::Relaxed);
        }

        CALLS.store(0, Ordering::Relaxed);
        assert_eq!(run_with_done(mark_done, || 7), 7);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);

        let result = std::panic::catch_unwind(|| {
            run_with_done(mark_done, || panic!("simulated worker panic"));
        });
        assert!(result.is_err());
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);
    }
}
