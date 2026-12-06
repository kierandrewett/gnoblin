//! Example 46: a frame-time logger, from a per-frame hook that runs on the compositor thread.
//!
//! A frame hook runs before each frame of an output is composed and after it reached the screen, with the frame's timing: how long
//! the compositor took to draw it, the time since the frame before and the output's refresh period. This plugin measures the first
//! `SAMPLE` frames of every output: it asks for each next frame until it has them (a hook's `true` before a compose draws the output
//! again even when nothing on it changed), then logs their mean interval and draw time and the frames that were missed. After that it
//! asks for nothing and logs each missed frame of an output as it happens.
//!
//! The hook keeps its sums behind a lock only the compositor thread takes, and posts each line to the plugin thread, because it runs
//! inside the compositor's frame. Every line it logs starts with `frame-time:`. Build it with
//! `cargo build -p gnoblin-example-native-frame-time` and enable it with
//! `native-frame-time { watch true }`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin::Gnoblin;
use gnoblin::hooks::{FrameInfo, FramePhase};

/// How many presented frames of each output are measured.
const SAMPLE: u64 = 120;

/// One output's measurement.
#[derive(Clone, Copy, Default)]
struct Sample {
    frames: u64,
    interval_ns: u64,
    draw_ns: u64,
    missed: u64,
    reported: bool,
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Res<()> {
    let poster = g.host().poster();
    let samples: Arc<Mutex<HashMap<u64, Sample>>> = Arc::default();
    g.host().frame_hook(None, move |frame: &FrameInfo<'_>| {
        let mut samples = samples.lock().unwrap_or_else(PoisonError::into_inner);
        let sample = samples.entry(frame.output).or_default();
        match frame.phase {
            // Draw the next frame too while the sample is not full.
            FramePhase::BeforeCompose => !sample.reported,
            FramePhase::Presented => {
                if sample.reported {
                    if frame.missed {
                        let (name, sequence, interval) = (frame.name.to_owned(), frame.sequence, frame.interval_ns);
                        let _ = poster.post(move |g| {
                            g.log(&format!(
                                "frame-time: {name} missed a frame: frame {sequence} came {:.2} ms after the one before",
                                interval as f64 / 1e6
                            ));
                        });
                    }
                    return false;
                }
                sample.frames += 1;
                sample.interval_ns += frame.interval_ns;
                sample.draw_ns += frame.draw_ns;
                sample.missed += u64::from(frame.missed);
                if sample.frames >= SAMPLE {
                    sample.reported = true;
                    let (name, done, refresh) = (frame.name.to_owned(), *sample, frame.refresh_ns);
                    // A post fails only once this generation has retired.
                    let _ = poster.post(move |g| {
                        let mean = |total: u64| total as f64 / done.frames as f64 / 1e6;
                        g.log(&format!(
                            "frame-time: {name}: {} frames, mean interval {:.2} ms, mean draw {:.2} ms, refresh {:.2} ms, {} missed",
                            done.frames,
                            mean(done.interval_ns),
                            mean(done.draw_ns),
                            refresh as f64 / 1e6,
                            done.missed
                        ));
                    });
                }
                false
            }
        }
    })?;
    g.log("frame-time: running");
    Ok(())
}
