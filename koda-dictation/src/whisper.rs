//! Whisper as the [`Recognizer`], on the Mac's GPU.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperError,
    WhisperState, WhisperVadContext, WhisperVadContextParams, WhisperVadParams,
};

use crate::dictation::{RATE, Recognizer, only_speech};

/// Threads for what the GPU doesn't do, which is little. More of them only wait
/// for each other where the processors are busy: with eight, the first words came
/// after a minute beside a large build.
const THREADS: i32 = 2;

pub struct Whisper {
    state: WhisperState,
    /// Finds speech. Whisper gets nothing else: where nobody speaks it makes up
    /// words. (Its own switch for that, `enable_vad`, does nothing with a
    /// `WhisperState`.)
    detector: WhisperVadContext,
}

impl Whisper {
    /// Load both files, and read a moment of silence so that the first words
    /// don't wait for the GPU's programs.
    pub fn load(model: &str, detector: &str) -> Result<Self, WhisperError> {
        // whisper.cpp's messages go nowhere: they could hold what was said.
        whisper_rs::install_logging_hooks();
        let mut on = WhisperContextParameters::default();
        on.flash_attn(true);
        let state = WhisperContext::new_with_params(model, on)?.create_state()?;
        let mut on = WhisperVadContextParams::new();
        on.set_n_threads(THREADS);
        let mut whisper = Self {
            state,
            detector: WhisperVadContext::new(detector, on)?,
        };
        whisper.state.full(params(&[]), &vec![0.0; RATE])?;
        Ok(whisper)
    }
}

/// As whisper.cpp's own server sets them.
fn params(words: &[String]) -> FullParams<'static, 'static> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 2 });
    params.set_language(Some("en"));
    params.set_n_threads(THREADS);
    params.set_no_context(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    if !words.is_empty() {
        // A null byte would panic there.
        params.set_initial_prompt(&format!("{}.", words.join(", ")).replace('\0', ""));
    }
    params
}

impl Recognizer for Whisper {
    fn read(&mut self, sound: &[f32], words: &[String], stop: &AtomicBool) -> Option<String> {
        let sound = only_speech(sound, &self.speech(sound)?);
        // Less than a tenth of a second is refused, and holds no word.
        if sound.len() < RATE / 10 {
            return Some(String::new());
        }
        let mut params = params(words);
        // SAFETY: `stopped` reads an `AtomicBool`, which is what `stop` points
        // to, and `stop` outlives the call to `full` below, the only one that
        // calls it. (whisper-rs's own `set_abort_callback_safe` gives its
        // callback a pointer of another type.)
        unsafe {
            params.set_abort_callback(Some(stopped));
            params.set_abort_callback_user_data(std::ptr::from_ref(stop).cast_mut().cast());
        }
        self.state.full(params, &sound).ok()?;
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let mut text = String::new();
        for piece in self.state.as_iter() {
            text.push_str(&piece.to_str_lossy().ok()?);
        }
        Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    fn speech(&mut self, sound: &[f32]) -> Option<Vec<(usize, usize)>> {
        let found = self
            .detector
            .segments_from_samples(WhisperVadParams::new(), sound);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a place in under a minute of sound"
        )]
        let at = |hundredths: f32| ((hundredths.max(0.0) as usize) * RATE / 100).min(sound.len());
        Some(
            found
                .ok()?
                .map(|one| (at(one.start), at(one.end)))
                .collect(),
        )
    }
}

/// Whether whisper.cpp should give up.
unsafe extern "C" fn stopped(stop: *mut c_void) -> bool {
    // SAFETY: `read` gives a pointer to an `AtomicBool` that lives long enough.
    unsafe { &*stop.cast::<AtomicBool>() }.load(Ordering::Relaxed)
}
