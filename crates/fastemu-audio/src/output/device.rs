//! The system audio device through cpal: WASAPI on Windows, CoreAudio on
//! macOS, ALSA on Linux and AAudio on Android.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use crate::engine::Engine;

/// How long to wait before opening the device again after it went away.
const RETRY: Duration = Duration::from_secs(1);
/// Frames of scratch the audio callback starts with; it only grows if
/// the device asks for bigger buffers.
const INITIAL_FRAMES: usize = 4096;

/// What the output opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
}

/// Why the audio device could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputError {
    /// The system has no default output device.
    NoDevice,
    /// The device refused the stream.
    Device(String),
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => f.write_str("no audio output device"),
            Self::Device(why) => write!(f, "the audio device failed: {why}"),
        }
    }
}

impl std::error::Error for OutputError {}

/// How an [`AudioOutput`] runs its stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputOptions {
    /// Pauses the device's stream once nothing has played for this long,
    /// and starts it again when a sound starts, so a quiet game keeps no
    /// audio thread busy. The first sound after a pause is as late as the
    /// device is to start a stream. `None`, the default, keeps the stream
    /// running.
    pub pause_when_quiet: Option<Duration>,
}

enum Control {
    /// The stream broke (the device went away); open it again.
    Rebuild,
    /// Nothing played for the quiet time: pause the stream.
    Quiet,
    /// A sound started: start the stream again if it is paused.
    Wake,
    Stop,
}

/// What the stream's callback, the output thread and the engine's waker
/// share about a pause for quiet.
#[derive(Default)]
struct QuietPause {
    /// Set as the output thread pauses the stream; the first sound that
    /// starts after it clears it and wakes the thread.
    paused: AtomicBool,
    /// Set when the stream starts again, so the callback counts the quiet
    /// anew.
    restarted: AtomicBool,
}

/// Plays the engine's mix on the default output device.
///
/// A thread owns the stream, since cpal streams cannot move between
/// threads on every platform. If the device goes away, the output opens
/// the new default device; meanwhile nothing renders, so apps that need
/// time to keep moving can fall back to [`NullOutput`](crate::NullOutput)
/// when [`AudioOutput::open`] fails. Dropping it closes the stream.
pub struct AudioOutput {
    engine: Engine,
    control: mpsc::Sender<Control>,
    thread: Option<JoinHandle<()>>,
    info: OutputInfo,
    last_error: Arc<Mutex<Option<String>>>,
}

impl AudioOutput {
    /// Opens the default output device at its preferred rate, sets the
    /// engine to that rate, and starts playing.
    pub fn open(engine: &Engine) -> Result<Self, OutputError> {
        Self::open_with(engine, OutputOptions::default())
    }

    /// [`AudioOutput::open`], run as `options` say.
    pub fn open_with(engine: &Engine, options: OutputOptions) -> Result<Self, OutputError> {
        let (control, commands) = mpsc::channel();
        let (ready, opened) = mpsc::channel();
        let last_error = Arc::new(Mutex::new(None));
        let quiet = Arc::new(QuietPause::default());
        let thread = {
            let engine = engine.clone();
            let control = control.clone();
            let last_error = Arc::clone(&last_error);
            let quiet = Arc::clone(&quiet);
            thread::Builder::new()
                .name("fastemu-audio-output".into())
                .spawn(move || {
                    let output = Output {
                        engine: &engine,
                        control: &control,
                        last_error: &last_error,
                        options,
                        quiet: &quiet,
                    };
                    run(&output, &commands, &ready);
                })
                .map_err(|err| OutputError::Device(err.to_string()))?
        };
        match opened.recv() {
            Ok(Ok(info)) => {
                if options.pause_when_quiet.is_some() {
                    let control = control.clone();
                    engine.set_output_waker(Some(Arc::new(move || {
                        if quiet.paused.swap(false, Ordering::AcqRel) {
                            let _ = control.send(Control::Wake);
                        }
                    })));
                }
                Ok(Self {
                    engine: engine.clone(),
                    control,
                    thread: Some(thread),
                    info,
                    last_error,
                })
            }
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(OutputError::Device("the output thread stopped".into()))
            }
        }
    }

    /// The device and format first opened.
    pub fn info(&self) -> &OutputInfo {
        &self.info
    }

    /// The last error the device reported, such as an underrun or the
    /// device going away.
    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.engine.set_output_waker(None);
        let _ = self.control.send(Control::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the output thread and the streams it opens work with.
struct Output<'a> {
    engine: &'a Engine,
    control: &'a mpsc::Sender<Control>,
    last_error: &'a Arc<Mutex<Option<String>>>,
    options: OutputOptions,
    quiet: &'a Arc<QuietPause>,
}

fn run(
    output: &Output<'_>,
    commands: &mpsc::Receiver<Control>,
    ready: &mpsc::Sender<Result<OutputInfo, OutputError>>,
) {
    let mut stream = match open_stream(output) {
        Ok((stream, info)) => {
            let _ = ready.send(Ok(info));
            Some(stream)
        }
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    // Whether the stream is paused for quiet.
    let mut paused = false;
    loop {
        // With no stream, wake up now and then to try again.
        let command = if stream.is_some() {
            commands.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            commands.recv_timeout(RETRY)
        };
        match command {
            Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Control::Rebuild) | Err(RecvTimeoutError::Timeout) => {
                stream = None;
                paused = false;
                output.quiet.paused.store(false, Ordering::Release);
                match open_stream(output) {
                    Ok((new, _)) => stream = Some(new),
                    Err(err) => record(output.last_error, err.to_string()),
                }
            }
            Ok(Control::Quiet) => {
                let Some(stream) = &stream else { continue };
                if paused {
                    continue;
                }
                // Set before the last look, so a sound that starts from
                // here on wakes the stream: its wake comes next.
                output.quiet.paused.store(true, Ordering::Release);
                if output.engine.is_quiet() && stream.pause().is_ok() {
                    paused = true;
                } else {
                    output.quiet.paused.store(false, Ordering::Release);
                }
            }
            Ok(Control::Wake) => {
                let Some(stream) = &stream else { continue };
                if !paused {
                    continue;
                }
                match stream.play() {
                    Ok(()) => {
                        paused = false;
                        output.quiet.restarted.store(true, Ordering::Release);
                    }
                    Err(err) => record(output.last_error, err.to_string()),
                }
            }
        }
    }
}

fn record(last_error: &Mutex<Option<String>>, message: String) {
    *last_error.lock().unwrap_or_else(PoisonError::into_inner) = Some(message);
}

fn open_stream(output: &Output<'_>) -> Result<(Stream, OutputInfo), OutputError> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or(OutputError::NoDevice)?;
    let supported = device
        .default_output_config()
        .map_err(|err| OutputError::Device(err.to_string()))?;
    let config = supported.config();
    output.engine.set_sample_rate(config.sample_rate);
    let format = supported.sample_format();
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &config, output),
        SampleFormat::F64 => build::<f64>(&device, &config, output),
        SampleFormat::I16 => build::<i16>(&device, &config, output),
        SampleFormat::I32 => build::<i32>(&device, &config, output),
        SampleFormat::U16 => build::<u16>(&device, &config, output),
        SampleFormat::U8 => build::<u8>(&device, &config, output),
        SampleFormat::I8 => build::<i8>(&device, &config, output),
        other => Err(OutputError::Device(format!(
            "unsupported sample format {other}"
        ))),
    }?;
    stream
        .play()
        .map_err(|err| OutputError::Device(err.to_string()))?;
    let info = OutputInfo {
        device: device.to_string(),
        sample_rate: config.sample_rate,
        channels: config.channels,
        sample_format: format.to_string(),
    };
    Ok((stream, info))
}

/// Counts the frames rendered with nothing to hear, and says once when
/// they reach the quiet time.
struct QuietCount {
    limit: u64,
    frames: u64,
    told: bool,
}

impl QuietCount {
    fn new(options: OutputOptions, sample_rate: u32) -> Option<Self> {
        let after = options.pause_when_quiet?;
        let limit = (after.as_secs_f64() * f64::from(sample_rate)) as u64;
        Some(Self {
            limit,
            frames: 0,
            told: false,
        })
    }

    /// Takes `frames` more frames, `quiet` or not, and returns whether
    /// the quiet time was just reached.
    fn add(&mut self, frames: u64, quiet: bool) -> bool {
        if !quiet {
            self.restart();
            return false;
        }
        self.frames = self.frames.saturating_add(frames);
        if self.told || self.frames < self.limit {
            return false;
        }
        self.told = true;
        true
    }

    fn restart(&mut self) {
        self.frames = 0;
        self.told = false;
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    output: &Output<'_>,
) -> Result<Stream, OutputError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let engine = output.engine.clone();
    let mut mix = vec![0.0f32; INITIAL_FRAMES * 2];
    let control = output.control.clone();
    let quiet_control = output.control.clone();
    let last_error = Arc::clone(output.last_error);
    let quiet = Arc::clone(output.quiet);
    let mut count = QuietCount::new(output.options, config.sample_rate);
    device
        .build_output_stream::<T, _, _>(
            *config,
            move |data: &mut [T], _| {
                // The stream's thread (or an extern callback of the
                // platform) must never unwind: a panic is a buffer of
                // silence.
                let played = catch_unwind(AssertUnwindSafe(|| {
                    let frames = data.len() / channels;
                    if mix.len() < frames * 2 {
                        mix.resize(frames * 2, 0.0);
                    }
                    let mix = &mut mix[..frames * 2];
                    engine.render(mix);
                    for (out, pair) in data.chunks_mut(channels).zip(mix.as_chunks::<2>().0) {
                        write_frame(out, *pair);
                    }
                    if let Some(count) = &mut count {
                        if quiet.restarted.swap(false, Ordering::AcqRel) {
                            count.restart();
                        }
                        if count.add(frames as u64, engine.is_quiet()) {
                            let _ = quiet_control.send(Control::Quiet);
                        }
                    }
                }));
                if played.is_err() {
                    data.fill(T::EQUILIBRIUM);
                }
            },
            move |err| {
                let broken = matches!(
                    err.kind(),
                    ErrorKind::StreamInvalidated | ErrorKind::DeviceNotAvailable
                );
                record(&last_error, err.to_string());
                if broken {
                    let _ = control.send(Control::Rebuild);
                }
            },
            None,
        )
        .map_err(|err| OutputError::Device(err.to_string()))
}

/// Writes one stereo frame to a device frame: mono devices get the
/// average, wider ones get silence past the front pair.
fn write_frame<T>(out: &mut [T], [left, right]: [f32; 2])
where
    T: Sample + FromSample<f32>,
{
    match out {
        [mono] => *mono = T::from_sample(f32::midpoint(left, right)),
        [l, r, rest @ ..] => {
            *l = T::from_sample(left);
            *r = T::from_sample(right);
            rest.fill(T::EQUILIBRIUM);
        }
        [] => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_fit_any_channel_count() {
        let mut mono = [0i16; 1];
        write_frame(&mut mono, [0.5, -0.5]);
        assert_eq!(mono, [0]);
        let mut quad = [7u8; 4];
        write_frame(&mut quad, [1.0, -1.0]);
        assert_eq!(quad, [255, 0, 128, 128]);
        let mut stereo = [0.0f32; 2];
        write_frame(&mut stereo, [0.25, 0.75]);
        assert_eq!(stereo, [0.25, 0.75]);
    }

    #[test]
    fn the_quiet_time_is_told_once_and_counts_again_after_a_sound() {
        assert!(QuietCount::new(OutputOptions::default(), 48_000).is_none());
        let options = OutputOptions {
            pause_when_quiet: Some(Duration::from_millis(10)),
        };
        // 10 ms at 48 kHz: 480 frames.
        let mut count = QuietCount::new(options, 48_000).unwrap();
        assert!(!count.add(256, true));
        assert!(count.add(256, true));
        assert!(!count.add(256, true), "told once");
        // A sound starts the count again.
        assert!(!count.add(256, false));
        assert!(!count.add(256, true));
        assert!(count.add(256, true));
        // So does a restart of the stream.
        count.restart();
        assert!(!count.add(256, true));
        assert!(count.add(256, true));
    }
}
