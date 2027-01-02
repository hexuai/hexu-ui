//! Web Audio API streaming synthesizer for `crate::sound::Player` on `wasm32-unknown-unknown`.
//!
//! Renders `Synth` audio blocks into `AudioBufferSourceNode`s only while the player is active.
//! When stopped or dropped, clears its interval and closes the `AudioContext` cleanly.

use crate::band::Band;
use crate::sound::Synth;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{AudioContext, AudioContextState};

const SAMPLE_RATE: f32 = 48_000.0;
const CHUNK_FRAMES: usize = 2_880; // 60 ms at 48 kHz
const PUMP_INTERVAL_MS: i32 = 45;
const SCHEDULE_AHEAD_SECS: f64 = 0.14;

struct WebAudioPump {
    band: Arc<Band>,
    synth: Synth,
    audio_ctx: AudioContext,
    clock: f64,
    next_time: f64,
    frames: Vec<[f32; 2]>,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl WebAudioPump {
    fn new(band: Arc<Band>, audio_ctx: AudioContext) -> Self {
        let clock = band.now();
        let next_time = audio_ctx.current_time() + 0.05;
        Self {
            band,
            synth: Synth::new(),
            audio_ctx,
            clock,
            next_time,
            frames: vec![[0.0; 2]; CHUNK_FRAMES],
            left: vec![0.0; CHUNK_FRAMES],
            right: vec![0.0; CHUNK_FRAMES],
        }
    }

    fn tick(&mut self, stopping: bool) -> bool {
        if self.audio_ctx.state() == AudioContextState::Suspended {
            let _ = self.audio_ctx.resume();
            return !stopping;
        }
        if self.audio_ctx.state() == AudioContextState::Closed {
            return false;
        }

        let now_audio = self.audio_ctx.current_time();
        if self.next_time < now_audio + 0.01 {
            self.next_time = now_audio + 0.02;
        }

        while self.next_time < now_audio + SCHEDULE_AHEAD_SECS {
            let band_now = self.band.now();
            if band_now - self.clock > 0.25 {
                self.clock = band_now;
            }
            let mut score = self.band.score_at(self.clock);
            if stopping {
                score.gain = 0.0;
            }
            self.synth.render(self.clock, score, &mut self.frames);
            self.clock += CHUNK_FRAMES as f64 / f64::from(SAMPLE_RATE);

            let mut peak = 0.0_f32;
            for (i, [l, r]) in self.frames.iter().copied().enumerate() {
                self.left[i] = l;
                self.right[i] = r;
                peak = peak.max(l.abs()).max(r.abs());
            }
            self.band.set_level(peak);

            if let Ok(buffer) =
                self.audio_ctx
                    .create_buffer(2, CHUNK_FRAMES as u32, SAMPLE_RATE)
            {
                let _ = buffer.copy_to_channel(&self.left, 0);
                let _ = buffer.copy_to_channel(&self.right, 1);
                if let Ok(source) = self.audio_ctx.create_buffer_source() {
                    source.set_buffer(Some(&buffer));
                    let dest = self.audio_ctx.destination();
                    if source.connect_with_audio_node(&dest).is_ok() {
                        let _ = source.start_with_when(self.next_time);
                    }
                }
            }
            self.next_time += CHUNK_FRAMES as f64 / f64::from(SAMPLE_RATE);

            if stopping && peak < 1e-3 {
                self.band.set_level(0.0);
                let _ = self.audio_ctx.close();
                return false;
            }
        }
        true
    }
}

/// Starts a Web Audio playback loop bound to `stop` and `failed` flags.
pub fn start_band_player(band: Arc<Band>, stop: Arc<AtomicBool>, failed: Arc<AtomicBool>) {
    let Some(window) = web_sys::window() else {
        failed.store(true, Ordering::Relaxed);
        return;
    };
    let Ok(audio_ctx) = AudioContext::new() else {
        failed.store(true, Ordering::Relaxed);
        return;
    };

    let pump = Rc::new(RefCell::new(WebAudioPump::new(band, audio_ctx)));
    let interval_id = Rc::new(RefCell::new(None::<i32>));
    let closure_holder: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));

    let pump_cb = Rc::clone(&pump);
    let interval_cb = Rc::clone(&interval_id);
    let holder_cb = Rc::clone(&closure_holder);
    let win_cb = window.clone();

    let tick_closure = Closure::wrap(Box::new(move || {
        let stopping = stop.load(Ordering::Relaxed);
        let keep_going = pump_cb.borrow_mut().tick(stopping);
        if !keep_going {
            if let Some(id) = interval_cb.borrow_mut().take() {
                win_cb.clear_interval_with_handle(id);
            }
            let _ = holder_cb.borrow_mut().take();
        }
    }) as Box<dyn FnMut()>);

    match window.set_interval_with_callback_and_timeout_and_arguments_0(
        tick_closure.as_ref().unchecked_ref(),
        PUMP_INTERVAL_MS,
    ) {
        Ok(id) => {
            *interval_id.borrow_mut() = Some(id);
            *closure_holder.borrow_mut() = Some(tick_closure);
        }
        Err(_) => {
            failed.store(true, Ordering::Relaxed);
        }
    }
}
