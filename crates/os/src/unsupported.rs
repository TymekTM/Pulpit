//! Stub speaker for platforms without WASAPI/PulseAudio support.

use super::{AudioDevice, OsError, Result, Speaker};

pub(crate) struct StubSpeaker;

macro_rules! stub_speaker {
    ($( fn $m:ident ( $($a:ty),* ) -> $r:ty ; )*) => {
        impl Speaker for StubSpeaker {
            $( fn $m(&mut self, $(_: $a),*) -> Result<$r> { Err(OsError::Unsupported("speaker")) } )*
        }
    };
}
stub_speaker! {
    fn volume() -> f32;
    fn muted() -> bool;
    fn set_volume(f32) -> ();
    fn devices() -> Vec<AudioDevice>;
    fn active_device() -> String;
    fn set_active_device(&str) -> ();
}
