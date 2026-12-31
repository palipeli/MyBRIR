//! Sound files by macOS's own decoders, from memory and piece by piece: WAV, AIFF, FLAC, MP3, AAC, ALAC
//! and what else this macOS knows.

use std::{ffi::c_void, ptr::null_mut, sync::Arc};

use crate::hal::{check, Error, Result};

/// Wherever they are.
pub type Bytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Format {
    rate: f64,
    id: u32,
    flags: u32,
    packet_bytes: u32,
    packet_frames: u32,
    frame_bytes: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct Buffers {
    count: u32,
    /// The buffer has a pointer in it and so begins at 8.
    _gap: u32,
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

type Read = unsafe extern "C" fn(*mut c_void, i64, u32, *mut c_void, *mut u32) -> i32;
type Size = unsafe extern "C" fn(*mut c_void) -> i64;

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioFileOpenWithCallbacks(client: *mut c_void, read: Read, write: *const c_void, size: Size, set_size: *const c_void, hint: u32, file: *mut *mut c_void) -> i32;
    fn AudioFileClose(file: *mut c_void) -> i32;
    fn ExtAudioFileWrapAudioFileID(file: *mut c_void, writing: u8, out: *mut *mut c_void) -> i32;
    fn ExtAudioFileGetProperty(file: *mut c_void, id: u32, size: *mut u32, data: *mut c_void) -> i32;
    fn ExtAudioFileSetProperty(file: *mut c_void, id: u32, size: u32, data: *const c_void) -> i32;
    fn ExtAudioFileRead(file: *mut c_void, frames: *mut u32, to: *mut Buffers) -> i32;
    fn ExtAudioFileSeek(file: *mut c_void, frame: i64) -> i32;
    fn ExtAudioFileDispose(file: *mut c_void) -> i32;
}

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

unsafe extern "C" fn read(client: *mut c_void, at: i64, count: u32, to: *mut c_void, done: *mut u32) -> i32 {
    let bytes = (*(client as *const Bytes)).as_ref().as_ref();
    let from = (at.max(0) as usize).min(bytes.len());
    let n = (count as usize).min(bytes.len() - from);
    std::ptr::copy_nonoverlapping(bytes[from..].as_ptr(), to as *mut u8, n);
    *done = n as u32;
    0
}

unsafe extern "C" fn size(client: *mut c_void) -> i64 {
    (*(client as *const Bytes)).as_ref().as_ref().len() as i64
}

/// An open file that gives stereo at a rate of our choice. One channel goes to both sides, of more than
/// two the first two are taken.
pub struct Decoder {
    file: *mut c_void,
    ext: *mut c_void,
    /// Read by the callbacks.
    bytes: *mut Bytes,
    /// Of the file.
    pub own_rate: f64,
    pub rate: f64,
    pub channels: usize,
    frames: i64,
    wide: Vec<f32>,
}

// SAFETY: used by one thread at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    /// `name`: only its ending is used, as a hint. `rate` 0: the file's own.
    pub fn open(bytes: Bytes, name: &str, rate: f64) -> Result<Decoder> {
        let hint = match name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
            "mp3" => code(b"MPG3"),
            "wav" => code(b"WAVE"),
            "flac" => code(b"flac"),
            "m4a" | "mp4" => code(b"m4af"),
            "aac" => code(b"adts"),
            "aif" | "aiff" => code(b"AIFF"),
            _ => 0,
        };
        // From here on dropping it takes back what was made.
        let mut d = Decoder { file: null_mut(), ext: null_mut(), bytes: Box::into_raw(Box::new(bytes)), own_rate: 0.0, rate, channels: 0, frames: 0, wide: Vec::new() };
        // SAFETY: the callbacks have the types asked for, and their client lives as long as the file; the
        // properties are of the types that Apple documents.
        unsafe {
            check(AudioFileOpenWithCallbacks(d.bytes.cast(), read, std::ptr::null(), size, std::ptr::null(), hint, &mut d.file), "open the sound file")?;
            check(ExtAudioFileWrapAudioFileID(d.file, 0, &mut d.ext), "read the sound file")?;
            let mut own = Format::default();
            check(ExtAudioFileGetProperty(d.ext, code(b"ffmt"), &mut (size_of::<Format>() as u32), (&raw mut own).cast()), "the file's format")?;
            if own.channels == 0 || own.rate <= 0.0 {
                return Err(Error { what: "the file's format", status: -1 });
            }
            (d.own_rate, d.channels) = (own.rate, own.channels as usize);
            d.set_rate(if rate > 0.0 { rate } else { own.rate })?;
            check(ExtAudioFileGetProperty(d.ext, code(b"#frm"), &mut 8, (&raw mut d.frames).cast()), "the file's length")?;
        }
        Ok(d)
    }

    /// From now on at this rate; to be followed by `seek`.
    pub fn set_rate(&mut self, rate: f64) -> Result<()> {
        let c = self.channels as u32;
        // 32-bit floats, native and packed, all channels in one buffer.
        let wanted = Format { rate, id: code(b"lpcm"), flags: 1 | 8, packet_bytes: 4 * c, packet_frames: 1, frame_bytes: 4 * c, channels: c, bits: 32, reserved: 0 };
        // SAFETY: the file is open, and the property is of this type.
        check(unsafe { ExtAudioFileSetProperty(self.ext, code(b"cfmt"), size_of::<Format>() as u32, (&raw const wanted).cast()) }, "decode the sound file")?;
        self.rate = rate;
        Ok(())
    }

    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.own_rate
    }

    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        let frame = ((seconds.max(0.0) * self.own_rate) as i64).min(self.frames);
        // SAFETY: the file is open.
        check(unsafe { ExtAudioFileSeek(self.ext, frame) }, "move in the sound file")
    }

    /// Fills `to` with left and right in turn. Returns the frames; 0 at the end.
    pub fn read(&mut self, to: &mut [f32]) -> Result<usize> {
        let (c, want) = (self.channels, to.len() / 2);
        self.wide.resize(want * c, 0.0);
        let mut frames = want as u32;
        let mut b = Buffers { count: 1, _gap: 0, channels: c as u32, bytes: (4 * want * c) as u32, data: self.wide.as_mut_ptr().cast() };
        // SAFETY: the buffer is as large as said.
        check(unsafe { ExtAudioFileRead(self.ext, &mut frames, &mut b) }, "decode the sound file")?;
        for (from, to) in self.wide.chunks_exact(c).zip(to.chunks_exact_mut(2)).take(frames as usize) {
            (to[0], to[1]) = (from[0], from[(c > 1) as usize]);
        }
        Ok(frames as usize)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: each was made here, once.
        unsafe {
            if !self.ext.is_null() {
                ExtAudioFileDispose(self.ext);
            }
            if !self.file.is_null() {
                AudioFileClose(self.file);
            }
            drop(Box::from_raw(self.bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of 16-bit WAV, 440 Hz left, silence right.
    fn wav(rate: u32) -> Bytes {
        let mut w = Vec::new();
        let data = rate * 4;
        w.extend(b"RIFF");
        w.extend((36 + data).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1u16, 2].iter().flat_map(|x| x.to_le_bytes()));
        w.extend([rate, rate * 4].iter().flat_map(|x| x.to_le_bytes()));
        w.extend([4u16, 16].iter().flat_map(|x| x.to_le_bytes()));
        w.extend(b"data");
        w.extend(data.to_le_bytes());
        for i in 0..rate {
            let x = (i as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() * 0.5;
            w.extend(((x * 32767.0) as i16).to_le_bytes());
            w.extend(0i16.to_le_bytes());
        }
        Arc::new(w)
    }

    #[test]
    fn decodes_at_another_rate_and_seeks() {
        let mut d = Decoder::open(wav(44100), "x.wav", 48000.0).unwrap();
        assert!((d.seconds() - 1.0).abs() < 1e-9 && d.own_rate == 44100.0);
        let mut all = Vec::new();
        let mut part = vec![0.0; 2 * 1000];
        loop {
            let n = d.read(&mut part).unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&part[..2 * n]);
        }
        assert!((all.len() as i64 / 2 - 48000).abs() < 64, "{}", all.len() / 2);
        let sine = |i: usize| (i as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() as f32 * 0.5;
        let worst = (2000..46000).map(|i| (all[2 * i] - sine(i)).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "{worst}");
        assert!(all.iter().skip(1).step_by(2).all(|x| x.abs() < 1e-4));
        d.seek(0.5).unwrap();
        let n = d.read(&mut part).unwrap();
        assert!((200..n - 200).all(|i| (part[2 * i] - sine(24000 + i)).abs() < 0.02));
        assert!(Decoder::open(Arc::new(b"no sound at all"), "x.mp3", 0.0).is_err());
    }
}
