//! Webcam capture. Windows: Media Foundation, written directly against the
//! `windows` crate. Other systems: not implemented yet (macOS needs
//! AVFoundation bindings, which are not part of this build).

#[cfg(windows)]
pub use self::mf::*;

#[cfg(not(windows))]
pub use self::unsupported::*;

#[cfg(not(windows))]
mod unsupported {
    pub type Result<T> = std::result::Result<T, String>;
    const MESSAGE: &str = "camera capture is not implemented on this system yet (macOS needs AVFoundation)";

    #[derive(Clone, Debug)]
    pub struct Device {
        pub index: usize,
        pub name: String,
    }

    pub struct RgbFrame {
        pub width: u32,
        pub height: u32,
        pub rgb: Vec<u8>,
        pub time_100ns: Option<i64>,
    }

    pub struct MediaFoundation;

    impl MediaFoundation {
        pub fn start() -> Result<Self> {
            Err(MESSAGE.into())
        }
    }

    pub fn list_devices() -> Result<Vec<Device>> {
        Err(MESSAGE.into())
    }

    pub struct Reader {
        pub width: u32,
        pub height: u32,
    }

    impl Reader {
        pub fn open_device(_index: usize) -> Result<Reader> {
            Err(MESSAGE.into())
        }
        pub fn open_file(_path: &std::path::Path) -> Result<Reader> {
            Err(MESSAGE.into())
        }
        pub fn read(&mut self) -> Result<Option<RgbFrame>> {
            Err(MESSAGE.into())
        }
    }
}

#[cfg(windows)]
mod mf {
    //! Webcam capture through Windows Media Foundation, written directly against
    //! the `windows` crate (no nokhwa).
    //!
    //! nokhwa-bindings-windows 0.4.x leaks about 200 bytes per frame: its
    //! `raw_bytes()` creates an `IMFSample` with `MFCreateSample()` and then
    //! lets `ReadSample` overwrite that variable without releasing it, and it
    //! never `Unlock`s the buffer it locked. Here the sample variable starts as
    //! `None`, every COM object is released by its Rust owner, and every
    //! `Lock` is paired with `Unlock` (also on errors).
    //!
    //! Media Foundation's video processor converts whatever the camera sends
    //! (YUY2, NV12, MJPG...) to RGB32, so frames come out as BGRX rows.

    use std::path::Path;

    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
    use windows::core::{HSTRING, PWSTR};

    pub type Result<T> = std::result::Result<T, String>;

    fn err(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
        move |e| format!("{what}: {e}")
    }

    /// COM and Media Foundation for the current thread; shut down on drop.
    pub struct MediaFoundation {
        com: bool,
    }

    impl MediaFoundation {
        pub fn start() -> Result<Self> {
            // S_FALSE (already initialised on this thread) is fine too.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(err("MFStartup"))?;
            Ok(Self { com })
        }
    }

    impl Drop for MediaFoundation {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                if self.com {
                    CoUninitialize();
                }
            }
        }
    }

    /// One video capture device.
    #[derive(Clone, Debug)]
    pub struct Device {
        pub index: usize,
        pub name: String,
    }

    fn attributes(count: u32) -> Result<IMFAttributes> {
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, count) }.map_err(err("MFCreateAttributes"))?;
        attributes.ok_or_else(|| "MFCreateAttributes returned nothing".into())
    }

    /// The camera activation objects (does not open any camera).
    fn activations() -> Result<Vec<IMFActivate>> {
        let filter = attributes(1)?;
        unsafe { filter.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID) }
            .map_err(err("SetGUID"))?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        unsafe { MFEnumDeviceSources(&filter, &mut list, &mut count) }.map_err(err("MFEnumDeviceSources"))?;
        let mut out = Vec::with_capacity(count as usize);
        if !list.is_null() {
            for i in 0..count as usize {
                // Take ownership of each element so it is released exactly once.
                if let Some(activate) = unsafe { (*list.add(i)).take() } {
                    out.push(activate);
                }
            }
            unsafe { CoTaskMemFree(Some(list as *const _)) };
        }
        Ok(out)
    }

    fn friendly_name(activate: &IMFActivate) -> String {
        let mut text = PWSTR::null();
        let mut length = 0u32;
        if unsafe { activate.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut text, &mut length) }.is_err() {
            return "camera".into();
        }
        let name = unsafe { text.to_string() }.unwrap_or_else(|_| "camera".into());
        unsafe { CoTaskMemFree(Some(text.0 as *const _)) };
        name
    }

    /// List cameras by name. Enumerating does not open or start any camera.
    pub fn list_devices() -> Result<Vec<Device>> {
        Ok(activations()?
            .iter()
            .enumerate()
            .map(|(index, a)| Device { index, name: friendly_name(a) })
            .collect())
    }

    /// An RGB frame (rows top to bottom).
    pub struct RgbFrame {
        pub width: u32,
        pub height: u32,
        pub rgb: Vec<u8>,
        /// Presentation time in 100 ns units, when the source gave one.
        pub time_100ns: Option<i64>,
    }

    /// A source reader delivering RGB32.
    pub struct Reader {
        reader: IMFSourceReader,
        /// Kept so the camera can be shut down explicitly.
        source: Option<IMFMediaSource>,
        pub width: u32,
        pub height: u32,
        stride: i32,
    }

    const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    fn reader_attributes() -> Result<IMFAttributes> {
        let a = attributes(2)?;
        // Let Media Foundation convert to RGB32 for us.
        unsafe { a.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }.map_err(err("video processing"))?;
        Ok(a)
    }

    impl Reader {
        /// Open camera `index` (this turns the camera on).
        pub fn open_device(index: usize) -> Result<Reader> {
            let activate = activations()?.into_iter().nth(index).ok_or("no such camera")?;
            let source: IMFMediaSource = unsafe { activate.ActivateObject() }.map_err(err("ActivateObject"))?;
            let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, &reader_attributes()?) }
                .map_err(err("MFCreateSourceReaderFromMediaSource"))?;
            Self::configure(reader, Some(source))
        }

        /// Open a video file through the same reader (used to test this code
        /// path without a camera).
        pub fn open_file(path: &Path) -> Result<Reader> {
            let url = HSTRING::from(path.as_os_str());
            let reader = unsafe { MFCreateSourceReaderFromURL(&url, &reader_attributes()?) }
                .map_err(err("MFCreateSourceReaderFromURL"))?;
            Self::configure(reader, None)
        }

        fn configure(reader: IMFSourceReader, source: Option<IMFMediaSource>) -> Result<Reader> {
            let wanted = unsafe { MFCreateMediaType() }.map_err(err("MFCreateMediaType"))?;
            unsafe {
                wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err("major type"))?;
                wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(err("subtype"))?;
                reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).map_err(err("deselect"))?;
                reader.SetStreamSelection(STREAM, true).map_err(err("select video"))?;
                reader.SetCurrentMediaType(STREAM, None, &wanted).map_err(err("SetCurrentMediaType RGB32"))?;
            }
            let current = unsafe { reader.GetCurrentMediaType(STREAM) }.map_err(err("GetCurrentMediaType"))?;
            let size = unsafe { current.GetUINT64(&MF_MT_FRAME_SIZE) }.map_err(err("frame size"))?;
            let (width, height) = ((size >> 32) as u32, size as u32);
            let stride = unsafe { current.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
                .map(|s| s as i32)
                .unwrap_or(width as i32 * 4);
            Ok(Reader { reader, source, width, height, stride })
        }

        /// Next frame (blocks until the camera delivers one). `Ok(None)` at the
        /// end of a file.
        pub fn read(&mut self) -> Result<Option<RgbFrame>> {
            loop {
                let mut flags = 0u32;
                let mut time = 0i64;
                // Must start as None: ReadSample writes an owned sample here.
                let mut sample: Option<IMFSample> = None;
                unsafe { self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)) }
                    .map_err(err("ReadSample"))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    let current = unsafe { self.reader.GetCurrentMediaType(STREAM) }.map_err(err("media type changed"))?;
                    if let Ok(size) = unsafe { current.GetUINT64(&MF_MT_FRAME_SIZE) } {
                        self.width = (size >> 32) as u32;
                        self.height = size as u32;
                    }
                    self.stride = unsafe { current.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
                        .map(|s| s as i32)
                        .unwrap_or(self.width as i32 * 4);
                }
                let Some(sample) = sample else { continue }; // stream tick or gap
                let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(err("ConvertToContiguousBuffer"))?;
                let mut data = std::ptr::null_mut::<u8>();
                let mut length = 0u32;
                unsafe { buffer.Lock(&mut data, None, Some(&mut length)) }.map_err(err("Lock"))?;
                let frame = self.convert(data, length as usize, time);
                // Always unlock, whatever convert() found.
                unsafe { buffer.Unlock() }.map_err(err("Unlock"))?;
                return frame.map(Some);
            }
        }

        /// BGRX rows (bottom-up when the stride is negative) to RGB, top-down.
        fn convert(&self, data: *const u8, length: usize, time: i64) -> Result<RgbFrame> {
            let (w, h) = (self.width as usize, self.height as usize);
            let pitch = self.stride.unsigned_abs() as usize;
            if data.is_null() || pitch < w * 4 || length < pitch * h {
                return Err(format!("unexpected buffer: {length} bytes for {w}x{h}, stride {}", self.stride));
            }
            let bytes = unsafe { std::slice::from_raw_parts(data, length) };
            let mut rgb = vec![0u8; w * h * 3];
            for y in 0..h {
                let src_row = if self.stride < 0 { h - 1 - y } else { y };
                let src = &bytes[src_row * pitch..src_row * pitch + w * 4];
                let dst = &mut rgb[y * w * 3..(y + 1) * w * 3];
                for (d, s) in dst.as_chunks_mut::<3>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                }
            }
            Ok(RgbFrame { width: self.width, height: self.height, rgb, time_100ns: (time > 0).then_some(time) })
        }
    }

    impl Drop for Reader {
        fn drop(&mut self) {
            if let Some(source) = self.source.take() {
                // Turns the camera light off right away.
                let _ = unsafe { source.Shutdown() };
            }
        }
    }
}
