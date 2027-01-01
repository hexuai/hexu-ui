//! Audio Queue Services. A queue without a named device moves to a new default device by itself.

use super::{CUSHION, Format, GONE, MICROPHONE, SPEAKER, gone};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::ffi::{CStr, c_char, c_void};
use std::io;
use std::ptr::{null, null_mut};

type QueueRef = *mut c_void;

/// `AudioStreamBasicDescription`.
#[repr(C)]
struct StreamDescription {
    rate: f64,
    format: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

/// `AudioQueueBuffer`.
#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *mut c_void,
    size: u32,
    user: *mut c_void,
    packet_capacity: u32,
    packets: *mut c_void,
    packet_count: u32,
}

type OutputCallback = extern "C" fn(*mut c_void, QueueRef, *mut Buffer);
type InputCallback = extern "C" fn(*mut c_void, QueueRef, *mut Buffer, *const c_void, u32, *const c_void);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: *const StreamDescription,
        callback: OutputCallback,
        user: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
        flags: u32,
        queue: *mut QueueRef,
    ) -> i32;
    fn AudioQueueNewInput(
        format: *const StreamDescription,
        callback: InputCallback,
        user: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
        flags: u32,
        queue: *mut QueueRef,
    ) -> i32;
    fn AudioQueueAllocateBuffer(queue: QueueRef, size: u32, buffer: *mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(queue: QueueRef, buffer: *mut Buffer, packets: u32, descriptions: *const c_void) -> i32;
    fn AudioQueueStart(queue: QueueRef, time: *const c_void) -> i32;
    fn AudioQueueDispose(queue: QueueRef, immediate: u8) -> i32;
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: *const c_void;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

fn check(status: i32) -> io::Result<()> {
    if status == 0 { Ok(()) } else { Err(io::Error::other(format!("macOS sound error {status}"))) }
}

/// Whether the user or an administrator keeps this app from the microphone. macOS then gives silence
/// and no error. It asks the user by itself when nobody has decided.
fn is_microphone_denied() -> bool {
    const RESTRICTED: isize = 1;
    const DENIED: isize = 2;
    const CLASS: &CStr = c"AVCaptureDevice";
    const METHOD: &CStr = c"authorizationStatusForMediaType:";
    // SAFETY: this class method takes an `NSString` and returns an `NSInteger`.
    let status = unsafe {
        let send: extern "C" fn(*mut c_void, *const c_void, *const c_void) -> isize =
            std::mem::transmute(objc_msgSend as *const ());
        send(objc_getClass(CLASS.as_ptr()), sel_registerName(METHOD.as_ptr()), AVMediaTypeAudio)
    };
    matches!(status, RESTRICTED | DENIED)
}

/// A buffer of the queue that macOS is done with.
struct Done(*mut Buffer);

// SAFETY: a buffer is used by one side at a time, and the channel hands it over.
unsafe impl Send for Done {}

struct Queue {
    queue: QueueRef,
    /// Given to the callbacks, and freed after the last of them.
    sender: *mut Sender<Done>,
    done: Receiver<Done>,
    blocks: usize,
}

// SAFETY: Audio Queue Services may be called from any thread.
unsafe impl Send for Queue {}

fn hand_over(user: *mut c_void, buffer: *mut Buffer) {
    // SAFETY: `user` is the sender of this queue, which lives until the queue is gone.
    let sender = unsafe { &*user.cast::<Sender<Done>>() };
    // There is room for every buffer of the queue.
    let _ = sender.try_send(Done(buffer));
}

extern "C" fn played(user: *mut c_void, _: QueueRef, buffer: *mut Buffer) {
    hand_over(user, buffer);
}

extern "C" fn recorded(
    user: *mut c_void,
    _: QueueRef,
    buffer: *mut Buffer,
    _: *const c_void,
    _: u32,
    _: *const c_void,
) {
    hand_over(user, buffer);
}

impl Queue {
    fn new(
        format: &Format,
        create: impl FnOnce(*const StreamDescription, *mut c_void, *mut QueueRef) -> i32,
    ) -> io::Result<Self> {
        const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
        const SIGNED_AND_PACKED: u32 = 4 | 8;
        let frame = u32::from(format.channels) * 2;
        let description = StreamDescription {
            rate: f64::from(format.rate),
            format: LINEAR_PCM,
            flags: SIGNED_AND_PACKED,
            bytes_per_packet: frame,
            frames_per_packet: 1,
            bytes_per_frame: frame,
            channels: u32::from(format.channels),
            bits: 16,
            reserved: 0,
        };
        let (sender, done) = bounded(format.blocks);
        let mut this =
            Self { queue: null_mut(), sender: Box::into_raw(Box::new(sender)), done, blocks: format.blocks };
        check(create(&description, this.sender.cast(), &mut this.queue))?;
        Ok(this)
    }

    fn allocate(&self, format: &Format) -> io::Result<*mut Buffer> {
        let mut buffer = null_mut();
        // SAFETY: the queue is open and owns the buffer.
        check(unsafe { AudioQueueAllocateBuffer(self.queue, format.block as u32, &mut buffer) })?;
        Ok(buffer)
    }

    fn enqueue(&self, buffer: *mut Buffer) -> io::Result<()> {
        // SAFETY: the buffer belongs to this queue, and macOS is done with it.
        check(unsafe { AudioQueueEnqueueBuffer(self.queue, buffer, 0, null()) })
    }

    fn start(&self) -> io::Result<()> {
        // SAFETY: the queue is open, and no time means now.
        check(unsafe { AudioQueueStart(self.queue, null()) })
    }

    fn wait(&self) -> io::Result<*mut Buffer> {
        self.done.recv_timeout(GONE).map(|Done(buffer)| buffer).map_err(|_| gone())
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // SAFETY: disposing at once frees the buffers and returns after the last callback, so nothing
        // uses the sender afterwards.
        unsafe {
            if !self.queue.is_null() {
                AudioQueueDispose(self.queue, 1);
            }
            drop(Box::from_raw(self.sender));
        }
    }
}

pub struct Speaker {
    queue: Queue,
    is_started: bool,
}

impl Speaker {
    pub fn open() -> io::Result<Self> {
        let queue = Queue::new(&SPEAKER, |format, user, queue| {
            // SAFETY: macOS copies the format, and without a run loop it calls back on its own thread.
            unsafe { AudioQueueNewOutput(format, played, user, null(), null(), 0, queue) }
        })?;
        for _ in 0..SPEAKER.blocks {
            hand_over(queue.sender.cast(), queue.allocate(&SPEAKER)?);
        }
        Ok(Self { queue, is_started: false })
    }

    /// Queues up to one block, and returns how many bytes fit.
    fn queue(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let buffer = self.queue.wait()?;
        let taken = bytes.len().min(SPEAKER.block);
        // SAFETY: macOS is done with the buffer, whose data has the size of a block.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), (*buffer).data.cast(), taken);
            (*buffer).size = taken as u32;
        }
        self.queue.enqueue(buffer)?;
        Ok(taken)
    }
}

impl io::Write for Speaker {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.queue.done.len() == self.queue.blocks {
            for _ in 0..CUSHION {
                self.queue(&[0; SPEAKER.block])?;
            }
        }
        let taken = self.queue(bytes)?;
        if !self.is_started {
            self.queue.start()?;
            self.is_started = true;
        }
        Ok(taken)
    }

    /// Waits until everything was played.
    fn flush(&mut self) -> io::Result<()> {
        let all = (0..self.queue.blocks).map(|_| self.queue.wait()).collect::<io::Result<Vec<_>>>()?;
        for buffer in all {
            hand_over(self.queue.sender.cast(), buffer);
        }
        Ok(())
    }
}

pub struct Microphone {
    queue: Queue,
    /// The buffer at hand, and how much of it was read.
    current: Option<(*mut Buffer, usize)>,
}

impl Microphone {
    pub fn open() -> io::Result<Self> {
        if is_microphone_denied() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "allow it in System Settings, Privacy & Security, Microphone",
            ));
        }
        let queue = Queue::new(&MICROPHONE, |format, user, queue| {
            // SAFETY: as in `Speaker::open`.
            unsafe { AudioQueueNewInput(format, recorded, user, null(), null(), 0, queue) }
        })?;
        for _ in 0..MICROPHONE.blocks {
            queue.enqueue(queue.allocate(&MICROPHONE)?)?;
        }
        queue.start()?;
        Ok(Self { queue, current: None })
    }
}

impl io::Read for Microphone {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let (buffer, read) = match self.current.take() {
                Some(current) => current,
                None => (self.queue.wait()?, 0),
            };
            // SAFETY: macOS is done with the buffer and recorded this many bytes in it.
            let block = unsafe { std::slice::from_raw_parts((*buffer).data.cast::<u8>(), (*buffer).size as usize) };
            let taken = out.len().min(block.len() - read);
            out[..taken].copy_from_slice(&block[read..read + taken]);
            if read + taken == block.len() {
                self.queue.enqueue(buffer)?;
            } else {
                self.current = Some((buffer, read + taken));
            }
            if taken > 0 {
                return Ok(taken);
            }
        }
    }
}
