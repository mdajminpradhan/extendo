//! JSON-lines log file with size-based rotation (1 MB x 5 files = ~5 MB cap).
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_BYTES: u64 = 1024 * 1024;
const KEEP: usize = 4; // extendo.log + extendo.1.log .. extendo.4.log

struct Inner {
    path: PathBuf,
    file: Option<File>,
    size: u64,
}

pub struct RotatingWriter(Mutex<Inner>);

impl RotatingWriter {
    pub fn new(dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join("extendo.log");
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        let size = file.as_ref().and_then(|f| f.metadata().ok()).map(|m| m.len()).unwrap_or(0);
        RotatingWriter(Mutex::new(Inner { path, file, size }))
    }
}

impl Inner {
    fn rotated(&self, n: usize) -> PathBuf {
        self.path.with_file_name(format!("extendo.{n}.log"))
    }

    fn rotate(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(self.rotated(KEEP));
        for n in (1..KEEP).rev() {
            let _ = std::fs::rename(self.rotated(n), self.rotated(n + 1));
        }
        let _ = std::fs::rename(&self.path, self.rotated(1));
        self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
        self.size = 0;
    }
}

impl Write for &RotatingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if g.size + buf.len() as u64 > MAX_BYTES {
            g.rotate();
        }
        if let Some(f) = g.file.as_mut() {
            f.write_all(buf)?;
        }
        g.size += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn init(dir: &Path) {
    use tracing_subscriber::EnvFilter;
    let writer: &'static RotatingWriter = Box::leak(Box::new(RotatingWriter::new(dir)));
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,str0m=warn"));
    let _ = tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_writer(move || writer)
        .try_init();
}
