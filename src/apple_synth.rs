//! Built-in General MIDI playback on macOS via Apple's DLS software synthesizer.
//!
//! macOS has no system-wide default MIDI output device (unlike the Microsoft GS
//! Wavetable Synth on Windows), so Rabit hosts Apple's `DLSSynth` Audio Unit
//! directly and routes it into the default audio output. This is the same GM
//! sound set GarageBand / QuickTime use for MIDI playback, and needs no virtual
//! MIDI cable or third-party synth.

use std::ffi::c_void;
use std::ptr;

type OSStatus = i32;
type AudioComponent = *mut c_void;
type AudioUnit = *mut c_void;

#[repr(C)]
struct AudioComponentDescription {
    component_type: u32,
    component_sub_type: u32,
    component_manufacturer: u32,
    component_flags: u32,
    component_flags_mask: u32,
}

#[repr(C)]
struct AudioUnitConnection {
    source_audio_unit: AudioUnit,
    source_output_number: u32,
    dest_input_number: u32,
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | (s[3] as u32)
}

const K_AUDIO_UNIT_TYPE_MUSIC_DEVICE: u32 = fourcc(b"aumu");
const K_AUDIO_UNIT_SUB_TYPE_DLS_SYNTH: u32 = fourcc(b"dls ");
const K_AUDIO_UNIT_TYPE_OUTPUT: u32 = fourcc(b"auou");
const K_AUDIO_UNIT_SUB_TYPE_DEFAULT_OUTPUT: u32 = fourcc(b"def ");
const K_AUDIO_UNIT_MANUFACTURER_APPLE: u32 = fourcc(b"appl");
const K_AUDIO_UNIT_PROPERTY_MAKE_CONNECTION: u32 = 1;
const K_AUDIO_UNIT_SCOPE_INPUT: u32 = 1;

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioComponentFindNext(
        in_component: AudioComponent,
        in_desc: *const AudioComponentDescription,
    ) -> AudioComponent;
    fn AudioComponentInstanceNew(in_component: AudioComponent, out_instance: *mut AudioUnit) -> OSStatus;
    fn AudioComponentInstanceDispose(in_instance: AudioUnit) -> OSStatus;
    fn AudioUnitInitialize(in_unit: AudioUnit) -> OSStatus;
    fn AudioUnitUninitialize(in_unit: AudioUnit) -> OSStatus;
    fn AudioUnitSetProperty(
        in_unit: AudioUnit,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        in_data: *const c_void,
        in_data_size: u32,
    ) -> OSStatus;
    fn AudioOutputUnitStart(ci: AudioUnit) -> OSStatus;
    fn AudioOutputUnitStop(ci: AudioUnit) -> OSStatus;
    fn MusicDeviceMIDIEvent(
        in_unit: AudioUnit,
        in_status: u32,
        in_data1: u32,
        in_data2: u32,
        in_offset_sample_frame: u32,
    ) -> OSStatus;
}

pub struct AppleSynth {
    synth: AudioUnit,
    output: AudioUnit,
}

// The Audio Units are only touched while the owning `Mutex` in `MidiEngine` is held.
unsafe impl Send for AppleSynth {}

fn check(status: OSStatus, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed (OSStatus {status})"))
    }
}

fn new_unit(desc: &AudioComponentDescription, what: &str) -> Result<AudioUnit, String> {
    unsafe {
        let comp = AudioComponentFindNext(ptr::null_mut(), desc);
        if comp.is_null() {
            return Err(format!("{what} is not available on this system"));
        }
        let mut unit: AudioUnit = ptr::null_mut();
        check(AudioComponentInstanceNew(comp, &mut unit), what)?;
        Ok(unit)
    }
}

impl AppleSynth {
    pub fn new() -> Result<Self, String> {
        let synth_desc = AudioComponentDescription {
            component_type: K_AUDIO_UNIT_TYPE_MUSIC_DEVICE,
            component_sub_type: K_AUDIO_UNIT_SUB_TYPE_DLS_SYNTH,
            component_manufacturer: K_AUDIO_UNIT_MANUFACTURER_APPLE,
            component_flags: 0,
            component_flags_mask: 0,
        };
        let out_desc = AudioComponentDescription {
            component_type: K_AUDIO_UNIT_TYPE_OUTPUT,
            component_sub_type: K_AUDIO_UNIT_SUB_TYPE_DEFAULT_OUTPUT,
            component_manufacturer: K_AUDIO_UNIT_MANUFACTURER_APPLE,
            component_flags: 0,
            component_flags_mask: 0,
        };

        let synth = new_unit(&synth_desc, "Apple DLS Synth")?;
        let output = match new_unit(&out_desc, "Default audio output") {
            Ok(o) => o,
            Err(e) => {
                unsafe { AudioComponentInstanceDispose(synth) };
                return Err(e);
            }
        };
        let me = Self { synth, output };

        unsafe {
            let conn = AudioUnitConnection {
                source_audio_unit: synth,
                source_output_number: 0,
                dest_input_number: 0,
            };
            check(
                AudioUnitSetProperty(
                    output,
                    K_AUDIO_UNIT_PROPERTY_MAKE_CONNECTION,
                    K_AUDIO_UNIT_SCOPE_INPUT,
                    0,
                    &conn as *const _ as *const c_void,
                    std::mem::size_of::<AudioUnitConnection>() as u32,
                ),
                "Connecting synth to audio output",
            )?;
            check(AudioUnitInitialize(synth), "Initializing Apple DLS Synth")?;
            check(AudioUnitInitialize(output), "Initializing audio output")?;
            check(AudioOutputUnitStart(output), "Starting audio output")?;
        }
        Ok(me)
    }

    /// Sends one short MIDI channel message (1–3 bytes).
    pub fn send(&self, msg: &[u8]) {
        if msg.is_empty() || msg[0] < 0x80 || msg[0] >= 0xF0 {
            return;
        }
        let d1 = msg.get(1).copied().unwrap_or(0) as u32;
        let d2 = msg.get(2).copied().unwrap_or(0) as u32;
        unsafe {
            let _ = MusicDeviceMIDIEvent(self.synth, msg[0] as u32, d1, d2, 0);
        }
    }
}

impl Drop for AppleSynth {
    fn drop(&mut self) {
        unsafe {
            let _ = AudioOutputUnitStop(self.output);
            let _ = AudioUnitUninitialize(self.output);
            let _ = AudioUnitUninitialize(self.synth);
            let _ = AudioComponentInstanceDispose(self.output);
            let _ = AudioComponentInstanceDispose(self.synth);
        }
    }
}
