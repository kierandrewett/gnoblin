//! The frame-callback and presentation-feedback clients the frame tests share: a callback answered adds one to the count its
//! user data holds, and feedback that says a frame was presented adds the time to the list its user data holds.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_callback;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};

use super::App;

/// How many frame callbacks a client has been answered.
pub type Answers = Arc<AtomicU32>;

/// The times, in milliseconds on the compositor's monotonic clock, a client's feedback said its frames were presented.
pub type Presented = Arc<Mutex<Vec<u64>>>;

impl Dispatch<wl_callback::WlCallback, Answers> for App {
    fn event(
        _: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        answers: &Answers,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            answers.fetch_add(1, Ordering::SeqCst);
        }
    }
}

wayland_client::delegate_noop!(App: ignore wp_presentation::WpPresentation);

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, Presented> for App {
    fn event(
        _: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        presented: &Presented,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation_feedback::Event::Presented {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
            ..
        } = event
        {
            let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
            presented
                .lock()
                .expect("the lock is not poisoned")
                .push(seconds * 1000 + u64::from(tv_nsec) / 1_000_000);
        }
    }
}

/// Everything one presentation feedback was told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// `presented`: the time in nanoseconds on the compositor's monotonic clock, the output's refresh counter, and the
    /// flags (`vsync` 1, `hw_clock` 2, `hw_completion` 4, `zero_copy` 8).
    Presented { nanos: u128, sequence: u64, flags: u32 },
    /// `discarded`: the frame was never shown.
    Discarded,
}

/// What each of a client's feedback objects was told, in order.
pub type Feedback = Arc<Mutex<Vec<Told>>>;

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, Feedback> for App {
    fn event(
        _: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        told: &Feedback,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let heard = match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                seq_hi,
                seq_lo,
                flags,
                ..
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                Told::Presented {
                    nanos: u128::from(seconds) * 1_000_000_000 + u128::from(tv_nsec),
                    sequence: (u64::from(seq_hi) << 32) | u64::from(seq_lo),
                    flags: match flags {
                        WEnum::Value(kind) => kind.bits(),
                        WEnum::Unknown(bits) => bits,
                    },
                }
            }
            wp_presentation_feedback::Event::Discarded => Told::Discarded,
            _ => return,
        };
        told.lock().expect("the lock is not poisoned").push(heard);
    }
}
