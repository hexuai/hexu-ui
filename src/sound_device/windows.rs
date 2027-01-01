//! `waveOut` and `waveIn` of winmm. The wave mapper moves to a new default device by itself.

use super::{CUSHION, Format, GONE, MICROPHONE, SPEAKER, gone};
use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Media::Audio::{
    CALLBACK_EVENT, HWAVEIN, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_INQUEUE,
    waveInAddBuffer, waveInClose, waveInOpen, waveInPrepareHeader, waveInReset, waveInStart, waveInUnprepareHeader,
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader, waveOutWrite,
};
use windows_sys::Win32::Media::{MMSYSERR_BADDEVICEID, MMSYSERR_NODRIVER, MMSYSERR_NOERROR};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const HEADER: u32 = size_of::<WAVEHDR>() as u32;

fn check(code: u32) -> io::Result<()> {
    match code {
        MMSYSERR_NOERROR => Ok(()),
        MMSYSERR_BADDEVICEID | MMSYSERR_NODRIVER => {
            Err(io::Error::new(io::ErrorKind::NotFound, "no sound device is connected"))
        }
        code => Err(io::Error::other(format!("Windows sound error {code}"))),
    }
}

fn wave_format(format: &Format) -> WAVEFORMATEX {
    let frame = format.channels * 2;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: format.channels,
        nSamplesPerSec: format.rate,
        nAvgBytesPerSec: format.rate * u32::from(frame),
        nBlockAlign: frame,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

/// Windows sets this whenever it is done with a block.
struct Event(HANDLE);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: all arguments may be null or zero, which makes an unnamed event that resets itself.
        let handle = unsafe { CreateEventW(null(), 0, 0, null()) };
        if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(handle)) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is open, and the device that used it was closed before.
        unsafe { CloseHandle(self.0) };
    }
}

/// Blocks that go round between this program and Windows. Windows writes to them at any time, so
/// they are only reached through raw pointers.
struct Ring {
    headers: Vec<*mut WAVEHDR>,
    capacity: usize,
    next: usize,
    event: Event,
}

impl Ring {
    fn new(format: &Format) -> io::Result<Self> {
        let event = Event::new()?;
        let headers = (0..format.blocks)
            .map(|_| {
                let data = Box::into_raw(vec![0u8; format.block].into_boxed_slice());
                Box::into_raw(Box::new(WAVEHDR {
                    lpData: data.cast(),
                    dwBufferLength: format.block as u32,
                    ..WAVEHDR::default()
                }))
            })
            .collect();
        Ok(Self { headers, capacity: format.block, next: 0, event })
    }

    fn header(&self) -> *mut WAVEHDR {
        self.headers[self.next]
    }

    fn advance(&mut self) {
        self.next = (self.next + 1) % self.headers.len();
    }

    fn is_queued(header: *mut WAVEHDR) -> bool {
        // SAFETY: the header lives as long as the ring. The flags are 4 bytes at a multiple of 4,
        // since the heap aligns the header to 8 and the pointer before the flags fills its size.
        let flags = unsafe { AtomicU32::from_ptr(&raw mut (*header).dwFlags) };
        flags.load(Ordering::Acquire) & WHDR_INQUEUE != 0
    }

    /// Waits until Windows is done with a block.
    fn wait(&self, header: *mut WAVEHDR) -> io::Result<()> {
        while Self::is_queued(header) {
            // SAFETY: the event is open.
            if unsafe { WaitForSingleObject(self.event.0, GONE.as_millis() as u32) } != WAIT_OBJECT_0 {
                return Err(gone());
            }
        }
        Ok(())
    }

    fn is_idle(&self) -> bool {
        !self.headers.iter().any(|&header| Self::is_queued(header))
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        for &header in &self.headers {
            // SAFETY: both came from `Box::into_raw` in `new`, and the device was closed before.
            unsafe {
                let data = (*header).lpData;
                drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, self.capacity)));
                drop(Box::from_raw(header));
            }
        }
    }
}

pub struct Speaker {
    device: HWAVEOUT,
    ring: Ring,
}

impl Speaker {
    pub fn open() -> io::Result<Self> {
        let ring = Ring::new(&SPEAKER)?;
        let mut device = null_mut();
        // SAFETY: Windows copies the format, and the event outlives the device.
        let code = unsafe {
            waveOutOpen(&mut device, WAVE_MAPPER, &wave_format(&SPEAKER), ring.event.0 as usize, 0, CALLBACK_EVENT)
        };
        check(code)?;
        let speaker = Self { device, ring };
        for &header in &speaker.ring.headers {
            // SAFETY: the header and its data stay where they are until `drop`.
            check(unsafe { waveOutPrepareHeader(speaker.device, header, HEADER) })?;
        }
        Ok(speaker)
    }

    /// Queues up to one block, and returns how many bytes fit.
    fn queue(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let header = self.ring.header();
        self.ring.wait(header)?;
        let taken = bytes.len().min(self.ring.capacity);
        // SAFETY: Windows is done with the block, whose data has `capacity` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), (*header).lpData, taken);
            (*header).dwBufferLength = taken as u32;
            check(waveOutWrite(self.device, header, HEADER))?;
        }
        self.ring.advance();
        Ok(taken)
    }
}

impl io::Write for Speaker {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.ring.is_idle() {
            for _ in 0..CUSHION {
                self.queue(&[0; SPEAKER.block])?;
            }
        }
        self.queue(bytes)
    }

    /// Waits until everything was played.
    fn flush(&mut self) -> io::Result<()> {
        self.ring.headers.iter().try_for_each(|&header| self.ring.wait(header))
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        // SAFETY: the device is open. The reset gives all blocks back before they are freed.
        unsafe {
            waveOutReset(self.device);
            for &header in &self.ring.headers {
                waveOutUnprepareHeader(self.device, header, HEADER);
            }
            waveOutClose(self.device);
        }
    }
}

pub struct Microphone {
    device: HWAVEIN,
    ring: Ring,
    /// How much of the block at hand was read.
    read: usize,
}

impl Microphone {
    pub fn open() -> io::Result<Self> {
        let ring = Ring::new(&MICROPHONE)?;
        let mut device = null_mut();
        // SAFETY: as in `Speaker::open`.
        let code = unsafe {
            waveInOpen(&mut device, WAVE_MAPPER, &wave_format(&MICROPHONE), ring.event.0 as usize, 0, CALLBACK_EVENT)
        };
        check(code)?;
        let microphone = Self { device, ring, read: 0 };
        for &header in &microphone.ring.headers {
            // SAFETY: the header and its data stay where they are until `drop`.
            unsafe {
                check(waveInPrepareHeader(microphone.device, header, HEADER))?;
                check(waveInAddBuffer(microphone.device, header, HEADER))?;
            }
        }
        // SAFETY: the device is open.
        check(unsafe { waveInStart(microphone.device) })?;
        Ok(microphone)
    }
}

impl io::Read for Microphone {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let header = self.ring.header();
            self.ring.wait(header)?;
            // SAFETY: Windows is done with the block and recorded this many bytes in it.
            let block = unsafe {
                std::slice::from_raw_parts((*header).lpData.cast_const(), (*header).dwBytesRecorded as usize)
            };
            let taken = out.len().min(block.len() - self.read);
            out[..taken].copy_from_slice(&block[self.read..self.read + taken]);
            self.read += taken;
            if self.read == block.len() {
                // SAFETY: the block is prepared, and nothing refers to its data any more.
                check(unsafe { waveInAddBuffer(self.device, header, HEADER) })?;
                self.read = 0;
                self.ring.advance();
            }
            if taken > 0 {
                return Ok(taken);
            }
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        // SAFETY: the device is open. The reset gives all blocks back before they are freed.
        unsafe {
            waveInReset(self.device);
            for &header in &self.ring.headers {
                waveInUnprepareHeader(self.device, header, HEADER);
            }
            waveInClose(self.device);
        }
    }
}
