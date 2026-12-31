//! Only a successful Luma write creates a receipt. Never enumerate the user's pictures.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn identity(m: &fs::Metadata) -> io::Result<String> {
    let modified = m
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    #[cfg(unix)]
    let id = {
        use std::os::unix::fs::MetadataExt;
        format!("{}-{}", m.dev(), m.ino())
    };
    #[cfg(windows)]
    let id = {
        use std::os::windows::fs::MetadataExt;
        m.creation_time().to_string()
    };
    Ok(format!("{id}:{}:{modified}", m.len()))
}
fn new_file(p: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(p)
}

/// Encode tightly packed RGB8 without writing a file or creating a receipt.
pub fn encode_png(rgb: &[u8], w: u32, h: u32) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(rgb).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    Ok(data)
}

#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub tracked: bool,
}
/// The stamp is the local yyyyMMdd-HHmmss supplied by the host. Clock changes cannot overwrite a file.
pub fn save_png(root: &Path, receipts: &Path, stamp: &str, data: &[u8]) -> io::Result<Saved> {
    if !root.is_absolute()
        || !receipts.is_absolute()
        || !valid_stamp(stamp)
        || !data.starts_with(b"\x89PNG\r\n\x1a\n")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid PNG or destination",
        ));
    }
    fs::create_dir_all(root)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    for i in 0..32 {
        let name = format!("Luma-{stamp}-{:09}.png", (nonce + i) % 1_000_000_000);
        let path = root.join(&name);
        let mut file = match new_file(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if let Err(e) = file.write_all(data).and_then(|_| file.flush()) {
            drop(file);
            let _ = fs::remove_file(&path); // own incomplete creation only
            return Err(e);
        }
        // Windows finalizes write times when the last writing handle is closed.
        drop(file);
        // Retention bookkeeping is optional. A failure here must not lose the screenshot.
        let track = || -> io::Result<()> {
            fs::create_dir_all(receipts)?;
            let key = identity(&fs::symlink_metadata(&path)?)?;
            let mut receipt = new_file(&receipts.join(format!("{name}.v1")))?;
            write!(receipt, "{}\n{key}", now_secs())
        };
        return Ok(Saved {
            tracked: track().is_ok(),
            path,
        });
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Cannot reserve a unique screenshot name",
    ))
}
fn valid_stamp(s: &str) -> bool {
    s.len() == 15
        && s.bytes().enumerate().all(|(i, b)| {
            if i == 8 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}
fn valid_name(s: &str) -> bool {
    s.len() == 34
        && s.is_ascii()
        && s.starts_with("Luma-")
        && valid_stamp(&s[5..20])
        && &s[20..21] == "-"
        && s[21..30].bytes().all(|b| b.is_ascii_digit())
        && s.ends_with(".png")
}

#[repr(C)]
#[derive(Default, Debug)]
pub struct Sweep {
    pub next_secs: u64,
    pub moved: u32,
    pub failures: u32,
}
impl Sweep {
    fn next(&mut self, delay: u64) {
        if self.next_secs == 0 || delay < self.next_secs {
            self.next_secs = delay.max(1);
        }
    }
    fn retry(&mut self) {
        self.failures += 1;
        self.next(300);
    }
}

pub fn sweep(root: &Path, receipts: &Path, ttl: u64, recycle: impl FnMut(&Path) -> bool) -> Sweep {
    sweep_unless_cancelled(root, receipts, ttl, || false, recycle)
}
/// Recheck the current retention policy both between entries and just before
/// handing an owned screenshot to the host's trash implementation.
pub fn sweep_unless_cancelled(
    root: &Path,
    receipts: &Path,
    ttl: u64,
    cancelled: impl Fn() -> bool,
    recycle: impl FnMut(&Path) -> bool,
) -> Sweep {
    sweep_at(root, receipts, ttl, now_secs(), cancelled, recycle)
}
fn sweep_at(
    root: &Path,
    receipts: &Path,
    ttl: u64,
    now: u64,
    cancelled: impl Fn() -> bool,
    mut recycle: impl FnMut(&Path) -> bool,
) -> Sweep {
    let mut report = Sweep::default();
    if ttl == 0 || !root.is_absolute() || !receipts.is_absolute() {
        return report;
    }
    let files = match fs::read_dir(receipts) {
        Ok(files) => files,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return report,
        Err(_) => {
            report.retry();
            return report;
        }
    };
    for item in files {
        if cancelled() {
            break;
        }
        let Ok(item) = item else {
            report.retry();
            continue;
        };
        let path = item.path();
        let Some(name) = item
            .file_name()
            .to_str()
            .and_then(|s| s.strip_suffix(".v1"))
            .filter(|s| valid_name(s))
            .map(str::to_owned)
        else {
            continue;
        };
        if !item.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if !item.metadata().is_ok_and(|m| m.len() < 256) {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            report.retry();
            continue;
        };
        let Some((ts, original)) = content.split_once('\n') else {
            continue;
        };
        let Ok(created) = ts.parse::<u64>() else {
            continue;
        };
        let due = created.saturating_add(ttl);
        if due > now {
            report.next(due - now);
            continue;
        }
        let candidate = root.join(&name);
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_file(path);
                continue;
            }
            Err(_) => {
                report.retry();
                continue;
            }
        };
        if !meta.file_type().is_file() || identity(&meta).as_deref().ok() != Some(original) {
            // Renamed, replaced, linked or edited by the user: relinquish ownership.
            let _ = fs::remove_file(path);
            continue;
        }
        // Reading the receipt and file metadata can outlive a change of retention policy.
        if cancelled() {
            break;
        }
        if recycle(&candidate) {
            report.moved += 1;
            let _ = fs::remove_file(path);
        } else {
            report.retry();
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            // Parallel tests can start in the same clock tick.
            Self(std::env::temp_dir().join(format!(
                "luma-{}-{:?}-{}",
                std::process::id(),
                std::thread::current().id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )))
        }
        fn root(&self) -> PathBuf {
            self.0.join("pics")
        }
        fn records(&self) -> PathBuf {
            self.0.join("private/records")
        }
        fn save(&self) -> PathBuf {
            let s = save_png(
                &self.root(),
                &self.records(),
                "20261227-225959",
                b"\x89PNG\r\n\x1a\nexample",
            )
            .unwrap();
            assert!(s.tracked);
            s.path
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn retention_clock_and_scope() {
        let t = Temp::new();
        let p = t.save();
        let other = t.root().join("Luma-20261227-225959-000000001.png");
        fs::copy(&p, &other).unwrap();
        let stamp = fs::read_to_string(
            fs::read_dir(t.records())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
        )
        .unwrap();
        let ts = stamp.lines().next().unwrap().parse::<u64>().unwrap();
        assert_eq!(
            sweep_at(&t.root(), &t.records(), 0, ts + 99, || false, |_| panic!()).next_secs,
            0
        );
        assert_eq!(
            sweep_at(&t.root(), &t.records(), 60, ts + 20, || false, |_| panic!()).next_secs,
            40
        );
        let retry = sweep_at(&t.root(), &t.records(), 60, ts + 60, || false, |_| false);
        assert_eq!((retry.failures, retry.next_secs), (1, 300));
        let done = sweep_at(
            &t.root(),
            &t.records(),
            60,
            ts + 62,
            || false,
            |f| {
                assert_eq!(f, p);
                fs::rename(f, t.0.join("trash")).is_ok()
            },
        );
        assert_eq!(done.moved, 1);
        assert!(other.exists());
        assert!(!p.exists());
    }
    #[test]
    fn cancelled_sweep_leaves_remaining_screenshots_and_receipts_intact() {
        let t = Temp::new();
        for _ in 0..3 {
            t.save();
        }
        let cancelled = std::cell::Cell::new(false);
        let report = sweep_at(
            &t.root(),
            &t.records(),
            1,
            u64::MAX,
            || cancelled.get(),
            |p| {
                fs::rename(p, t.0.join("recycled")).unwrap();
                cancelled.set(true);
                true
            },
        );
        assert_eq!((report.moved, report.failures), (1, 0));
        assert_eq!(fs::read_dir(t.root()).unwrap().count(), 2);
        assert_eq!(fs::read_dir(t.records()).unwrap().count(), 2);
        let later = sweep_at(
            &t.root(),
            &t.records(),
            1,
            u64::MAX,
            || false,
            |p| fs::rename(p, t.0.join(p.file_name().unwrap())).is_ok(),
        );
        assert_eq!(later.moved, 2);
    }
    #[test]
    fn changes_protect_files() {
        let t = Temp::new();
        let edited = t.save();
        let renamed = t.save();
        fs::write(&edited, "edited").unwrap();
        fs::rename(renamed, t.root().join("keep.png")).unwrap();
        #[cfg(unix)]
        {
            let link = t.save();
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&edited, link).unwrap();
        }
        assert_eq!(
            sweep_at(&t.root(), &t.records(), 1, u64::MAX, || false, |_| panic!()).moved,
            0
        );
        assert_eq!(fs::read_to_string(edited).unwrap(), "edited");
    }
    #[test]
    fn saves_even_when_receipts_directory_is_unavailable() {
        let t = Temp::new();
        let records = t.records();
        fs::create_dir_all(records.parent().unwrap()).unwrap();
        fs::write(&records, "unrelated file").unwrap();
        let data = b"\x89PNG\r\n\x1a\nexample";
        let saved = save_png(&t.root(), &records, "20261227-225959", data).unwrap();
        assert!(!saved.tracked);
        assert_eq!(fs::read(&saved.path).unwrap(), data);
        assert_eq!(fs::read_to_string(&records).unwrap(), "unrelated file");
        fs::remove_file(&records).unwrap();
        fs::create_dir(&records).unwrap();
        assert_eq!(
            sweep_at(&t.root(), &records, 1, u64::MAX, || false, |_| panic!()).moved,
            0
        );
        assert!(saved.path.exists());
    }
    #[test]
    fn rejects_non_png_and_paths() {
        let t = Temp::new();
        assert!(save_png(&t.root(), &t.records(), "20261227-225959", b"data").is_err());
        assert!(!valid_name("Luma-20261227-225959-00000/123.png"));
        assert!(!valid_stamp("../file-232323"));
    }
}
