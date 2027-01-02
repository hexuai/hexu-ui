//! One bounded mixer per visible office. No independent timers or event listeners.
use crate::sound::pcm;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Mute,
    Sfx,
    Ambient,
}

impl Mode {
    pub fn next(self) -> Self {
        match self {
            Self::Mute => Self::Sfx,
            Self::Sfx => Self::Ambient,
            Self::Ambient => Self::Mute,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mute => "Mute",
            Self::Sfx => "SFX",
            Self::Ambient => "Ambient",
        }
    }
}

// Priority for simultaneous changes. A hundred completions play one chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Cue {
    Click,
    Coffee,
    Keys,
    Tool,
    Build,
    Delegate,
    Done,
    Attention,
}

#[derive(Default)]
struct Gate {
    ready: [f64; 8],
    variation: usize,
}

impl Gate {
    fn take(&mut self, cue: Cue, now: f64) -> Option<&'static str> {
        let ready = &mut self.ready[cue as usize];
        if *ready > now {
            return None;
        }
        let (clip, wait) = match cue {
            Cue::Click => ("click", 0.1),
            Cue::Coffee => ("coffee", 45.),
            Cue::Keys => {
                let v = self.variation;
                self.variation = (v + 1) % 3;
                (["keys-a", "keys-b", "keys-c"][v], [4.8, 7.4, 5.7][v])
            }
            Cue::Tool => ("tool", 2.4),
            Cue::Build => ("build", 4.),
            Cue::Delegate => ("delegate", 3.),
            Cue::Done => ("done", 4.),
            Cue::Attention => ("attention", 3.),
        };
        *ready = now + wait;
        Some(clip)
    }
}

#[cfg(not(target_arch = "wasm32"))]
type Output = crate::sound::effects::Effects;

#[cfg(target_arch = "wasm32")]
type Output = web_sys::AudioContext;

#[derive(Default)]
pub(super) struct Audio {
    pub mode: Mode,
    playing: Mode,
    gate: Gate,
    output: Option<Output>,
    #[cfg(not(target_arch = "wasm32"))]
    last: f64,
}

impl Audio {
    pub fn sync(&mut self, enabled: bool, now: f64) {
        let mode = if enabled && !cfg!(test) { self.mode } else { Mode::Mute };
        if self.playing != mode {
            self.stop();
            self.playing = mode;
            self.gate = Gate::default();
            self.gate.ready[Cue::Keys as usize] = now + 2.;
            self.gate.ready[Cue::Coffee as usize] = now + 18.;
            if mode == Mode::Ambient {
                self.play("room", now);
            }
            #[cfg(target_arch = "wasm32")]
            if mode == Mode::Sfx {
                self.play("click", now);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.output.as_ref().is_some_and(Output::has_failed) {
            self.stop();
            self.mode = Mode::Mute;
        } else if mode == Mode::Sfx && now - self.last > 3. {
            self.stop();
        }
    }

    pub fn trigger(&mut self, cue: Cue, now: f64) {
        if self.playing != Mode::Mute
            && let Some(clip) = self.gate.take(cue, now)
        {
            self.play(clip, now);
        }
    }

    fn stop(&mut self) {
        #[cfg(target_arch = "wasm32")]
        if let Some(output) = self.output.take() {
            let _ = output.close();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.output = None;
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn play(&mut self, name: &str, now: f64) {
        let sample = crate::sound::effects::Sample::new(pcm::office(name), 0., 1., 1.);
        self.output.get_or_insert_with(Output::start).play(if name == "room" { sample.looping() } else { sample });
        self.last = now;
    }

    #[cfg(target_arch = "wasm32")]
    fn play(&mut self, name: &str, _now: f64) {
        // The user's mode click unlocks Web Audio. A context owns all sources,
        // so closing it also stops any queued one-shots and the room loop.
        if self.output.is_none() {
            self.output = Output::new().ok();
        }
        let Some(ctx) = &self.output else { return };
        let _ = ctx.resume();
        let data: Vec<f32> =
            pcm::office(name).as_chunks::<2>().0.iter().map(|&p| f32::from(i16::from_le_bytes(p)) / 32768.).collect();
        let Ok(buffer) = ctx.create_buffer(1, data.len() as u32, 24000.) else { return };
        let Ok(source) = ctx.create_buffer_source() else { return };
        if buffer.copy_to_channel(&data, 0).is_err() || source.connect_with_audio_node(&ctx.destination()).is_err() {
            return;
        }
        source.set_buffer(Some(&buffer));
        source.set_loop(name == "room");
        let _ = source.start();
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldowns_rotate_typing_and_never_mask_attention() {
        let mut gate = Gate::default();
        assert_eq!(gate.take(Cue::Keys, 1.), Some("keys-a"));
        assert_eq!(gate.take(Cue::Keys, 2.), None);
        assert_eq!(gate.take(Cue::Attention, 2.), Some("attention"));
        assert_eq!(gate.take(Cue::Attention, 4.), None);
        assert_eq!(gate.take(Cue::Keys, 8.), Some("keys-b"));
        assert_eq!(gate.take(Cue::Keys, 16.), Some("keys-c"));
        assert_eq!(gate.take(Cue::Keys, 22.), Some("keys-a"));
    }

    #[test]
    fn mute_never_starts_a_player_or_queues_a_cue() {
        let mut a = Audio::default();
        a.mode = Mode::Ambient;
        a.sync(false, 0.);
        a.trigger(Cue::Done, 10.);
        assert!(a.output.is_none());
        assert_eq!(a.gate.ready, [0.; 8]);
    }
}
