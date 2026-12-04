//! A video file as a stand-in for a webcam, decoded by the installed ffmpeg.
//!
//! Only files are opened: there is no code path to a camera device. ffmpeg
//! runs as a child process writing raw RGB24 frames to a pipe; it is killed
//! when the reader is dropped.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use crate::image_ops::Frame;

pub struct VideoReader {
    child: Child,
    stdout: ChildStdout,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

fn probe(path: &Path) -> io::Result<(u32, u32, f64)> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,r_frame_rate",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("running ffprobe (is ffmpeg installed?): {e}"),
            )
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    let fields: Vec<&str> = text.trim().split(',').collect();
    let bad = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("ffprobe gave {text:?} for {}", path.display()),
        )
    };
    let [w, h, rate] = fields.as_slice() else {
        return Err(bad());
    };
    let fps = match rate.split_once('/') {
        Some((n, d)) => n
            .parse::<f64>()
            .ok()
            .zip(d.parse::<f64>().ok())
            .map(|(n, d)| n / d),
        None => rate.parse().ok(),
    };
    Ok((
        w.parse().map_err(|_| bad())?,
        h.parse().map_err(|_| bad())?,
        fps.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(30.0),
    ))
}

impl VideoReader {
    /// Open a video file, scaled so its longer side is at most `max_side`.
    pub fn open(path: &Path, max_side: u32) -> io::Result<Self> {
        if !path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not a file", path.display()),
            ));
        }
        let (w, h, fps) = probe(path)?;
        let scale = (max_side as f64 / w.max(h) as f64).min(1.0);
        let even = |v: u32| (((v as f64 * scale) / 2.0).round() as u32 * 2).max(2);
        let (width, height) = (even(w), even(h));
        let mut child = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(path)
            .args([
                "-an",
                "-vf",
                &format!("scale={width}:{height}"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("running ffmpeg: {e}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("ffmpeg has no stdout"))?;
        Ok(Self {
            child,
            stdout,
            width,
            height,
            fps,
        })
    }

    /// Next frame, or `None` at the end of the video.
    pub fn next_frame(&mut self) -> io::Result<Option<Frame>> {
        let mut frame = Frame::black(self.width, self.height);
        match self.stdout.read_exact(&mut frame.rgb) {
            Ok(()) => Ok(Some(frame)),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl Drop for VideoReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
