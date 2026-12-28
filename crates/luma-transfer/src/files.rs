use super::*;
use std::io::{Seek, SeekFrom};

const BLOCK: usize = 256 * 1024;
pub const MAX_TEXT: usize = 4 * 1024 * 1024;
pub const MAX_IMAGE: usize = 128 * 1024 * 1024;
const MAX_DEPTH: usize = 48;
const MAX_ENTRIES: usize = 100_000;
const MAX_NAME: usize = 240;
// Only filenames generated locally by unique() can carry a " (999)" suffix.
const MAX_SAVED_NAME: usize = MAX_NAME + 6;

#[derive(Serialize, Deserialize)]
enum Entry {
    File(String, u64),
    Folder(String),
    End,
    Text,
    Done,
}

fn frame_size(size: usize) -> io::Result<[u8; 4]> {
    Ok(u32::try_from(size)
        .map_err(|_| err("消息过长"))?
        .to_be_bytes())
}
pub fn write_frame(w: &mut dyn Write, bytes: &[u8]) -> io::Result<()> {
    w.write_all(&frame_size(bytes.len())?)?;
    w.write_all(bytes)
}
fn read_size(r: &mut (impl Read + ?Sized), limit: usize) -> io::Result<usize> {
    let mut n = [0; 4];
    r.read_exact(&mut n)?;
    let size = u32::from_be_bytes(n) as usize;
    if size > limit {
        return Err(err("超出消息上限"));
    }
    Ok(size)
}
pub fn read_frame(r: &mut (impl Read + ?Sized), limit: usize) -> io::Result<Vec<u8>> {
    let mut data = vec![0; read_size(r, limit)?];
    r.read_exact(&mut data)?;
    Ok(data)
}
fn header(packet: &mut Vec<u8>, item: &Entry) -> io::Result<()> {
    // Reserve the length prefix and reuse one allocation across the tree.
    packet.clear();
    packet.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut *packet, item)?;
    let size = frame_size(packet.len() - 4)?;
    packet[..4].copy_from_slice(&size);
    Ok(())
}
// Validate the same open source and its pathname before releasing the digest
// that permits the receiver to publish the file. This also covers time asleep.
pub(super) fn unchanged(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
        {
            return false;
        }
    }
    after.is_file()
        && before.len() == after.len()
        && before.modified().ok() == after.modified().ok()
        && before.created().ok() == after.created().ok()
}
pub fn valid_received_name(name: &str) -> bool {
    valid(name, MAX_SAVED_NAME).is_ok()
}
fn valid(name: &str, limit: usize) -> io::Result<()> {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if name.is_empty()
        || name.len() > limit
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| {
            c.is_control()
                || r#"\/:*?"<>|"#.contains(c)
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        || matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || (base.starts_with("COM") || base.starts_with("LPT"))
            && base.chars().count() == 4
            && base.ends_with([
                '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³',
            ])
    {
        return Err(err("文件名不兼容 Windows 或 macOS"));
    }
    Ok(())
}
fn unique(
    root: &Path,
    name: &str,
    mut create: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    valid(name, MAX_NAME)?;
    let p = Path::new(name);
    for n in 0..1000 {
        let path = if n == 0 {
            root.join(name)
        } else {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
            root.join(format!("{stem} ({n}){}", &name[stem.len()..]))
        };
        match create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(err("同名文件过多"))
}

type BitmapEncoder = Box<dyn FnOnce(&[u8]) -> io::Result<Vec<u8>> + Send + Sync>;
pub enum Payload {
    Bitmap(Vec<u8>, BitmapEncoder),
    Paths(Vec<PathBuf>),
    Image(Vec<u8>),
    Text(String),
}
impl Payload {
    /// Queue the original bitmap before running platform conversion. This
    /// fixes its recipient and applies the same limits and cancellation as PNG.
    pub fn bitmap(
        bytes: Vec<u8>,
        encode: impl FnOnce(&[u8]) -> io::Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        Self::Bitmap(bytes, Box::new(encode))
    }
}
// The transport can check that a staged file has not been edited or replaced
// during a disconnected interval, without stat calls for every data block.
pub trait InboxStream: Read {
    fn initial(&mut self) -> Checkpoint {
        Checkpoint::default()
    }
    fn position(&self) -> u64 {
        0
    }
    fn persist(&mut self, _cp: &Checkpoint) -> io::Result<()> {
        Ok(())
    }
    fn save(&mut self, cp: &mut Checkpoint) -> io::Result<()> {
        cp.cursor = self.position();
        self.persist(cp)
    }
    fn keep(&self) -> bool {
        false
    }
    fn stage(&mut self, _path: Option<&Path>) {}
}
#[cfg(test)]
impl InboxStream for &[u8] {}

pub struct Pump<'a> {
    buf: Vec<u8>,

    updated: Instant,
    sampled: u64,
    report: &'a mut dyn FnMut(&str, u64, u64, f64) -> io::Result<()>,
}
impl<'a> Pump<'a> {
    pub fn new(report: &'a mut dyn FnMut(&str, u64, u64, f64) -> io::Result<()>) -> Self {
        Self {
            buf: Vec::new(),
            sampled: 0,

            updated: Instant::now() - Duration::from_secs(1),
            report,
        }
    }
    fn tick(&mut self, name: &str, n: u64, total: u64) -> io::Result<()> {
        if self.updated.elapsed() >= Duration::from_millis(100) {
            let rate = self.sampled as f64 / self.updated.elapsed().as_secs_f64() / 1e6;
            (self.report)(name, n, total, rate)?;
            self.sampled = 0;
            self.updated = Instant::now();
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn send(&mut self, w: &mut dyn Write, body: Payload) -> io::Result<()> {
        self.send_from(w, &Plan::prepare(body, || Ok(()))?, 0)
    }
    // A warm receiver may be anywhere, even inside a header or digest.
    // Seek over whole records and rebuild at most one partial hash segment.
    pub fn send_from(&mut self, w: &mut dyn Write, body: &Plan, mut skip: u64) -> io::Result<()> {
        let mut packet = vec![];
        match body {
            Plan::Text(text) => {
                header(&mut packet, &Entry::Text)?;
                packet.extend_from_slice(&frame_size(text.len())?);
                suffix(w, &mut skip, &packet)?;
                suffix(w, &mut skip, text)?;
            }
            Plan::Image(bytes) => {
                header(
                    &mut packet,
                    &Entry::File("Luma.png".into(), bytes.len() as u64),
                )?;
                suffix(w, &mut skip, &packet)?;
                self.file_data(
                    w,
                    &mut skip,
                    &mut io::Cursor::new(bytes),
                    "Luma.png",
                    bytes.len() as u64,
                    |_| Ok(()),
                )?;
            }
            Plan::Files(entries) => {
                for entry in entries {
                    header(&mut packet, &entry.item)?;
                    suffix(w, &mut skip, &packet)?;
                    if let Entry::File(name, size) = &entry.item {
                        if skip_complete(&mut skip, *size) {
                            continue;
                        }
                        let (path, stamp) =
                            entry.source.as_ref().ok_or_else(|| err("任务清单不完整"))?;
                        let verify = |file: &fs::File| {
                            let meta = path.symlink_metadata()?;
                            if !meta.is_file()
                                || Stamp::of(&meta)? != *stamp
                                || !unchanged(&meta, &file.metadata()?)
                            {
                                return Err(err("源文件已更改，请重新发送"));
                            }
                            Ok(())
                        };
                        let mut f = fs::File::open(path)?;
                        verify(&f)?;
                        self.file_data(w, &mut skip, &mut f, name, *size, verify)?;
                    }
                }
            }
        }
        header(&mut packet, &Entry::Done)?;
        suffix(w, &mut skip, &packet)?;
        if skip != 0 {
            return Err(err("无效的断点位置"));
        }
        w.flush()
    }
    fn file_data<R: Read + Seek>(
        &mut self,
        w: &mut dyn Write,
        skip: &mut u64,
        r: &mut R,
        name: &str,
        size: u64,
        verify: impl Fn(&R) -> io::Result<()>,
    ) -> io::Result<()> {
        if skip_complete(skip, size) {
            return Ok(());
        }
        let whole = *skip / (SEGMENT + 32);
        let mut pos = whole * SEGMENT;
        *skip -= whole * (SEGMENT + 32);
        r.seek(SeekFrom::Start(pos))?;
        self.buf.resize(BLOCK, 0);
        self.tick(name, pos, size)?;
        loop {
            let end = (pos + SEGMENT).min(size);
            let mut hash = blake3::Hasher::new();
            while pos < end {
                let len = (end - pos).min(BLOCK as u64) as usize;
                let data = &mut self.buf[..len];
                r.read_exact(data)?;
                hash.update(data);
                suffix(w, skip, data)?;
                pos += len as u64;
                self.sampled += len as u64;
                self.tick(name, pos, size)?;
            }
            if pos == size {
                verify(r)?;
            }
            suffix(w, skip, hash.finalize().as_bytes())?;
            if pos == size {
                return Ok(());
            }
        }
    }
    pub fn receive(&mut self, r: &mut impl InboxStream, root: &Path) -> io::Result<Receipt> {
        let mut cp = r.initial();
        let result = self.receive_inner(r, root, &mut cp);
        if result.is_err() && !r.keep() {
            cp.discard(root)
        }
        result
    }
    fn receive_inner(
        &mut self,
        r: &mut impl InboxStream,
        root: &Path,
        cp: &mut Checkpoint,
    ) -> io::Result<Receipt> {
        let mut dir = cp.directory(root)?;
        let mut header = [0; 2048];
        loop {
            if cp.part.is_some() {
                self.finish_file(r, &dir, cp)?;
                continue;
            }
            let len = read_size(r, header.len())?;
            r.read_exact(&mut header[..len])?;
            let item: Entry = serde_json::from_slice(&header[..len])?;
            if matches!(item, Entry::Done)
                && cp.stack.is_empty()
                && (cp.receipt.items > 0 || cp.receipt.text.is_some())
            {
                return Ok(std::mem::take(&mut cp.receipt));
            }
            if cp.receipt.text.is_some() {
                return Err(err("文本帧异常"));
            }
            if matches!(item, Entry::End) && !cp.stack.is_empty() {
                cp.stack.pop();
                dir.pop();
                r.save(cp)?;
                continue;
            }
            if cp.receipt.items >= MAX_ENTRIES || cp.stack.len() > MAX_DEPTH {
                return Err(err("文件数量或层级超限"));
            }
            match item {
                Entry::Text if cp.receipt.items == 0 => {
                    let text =
                        String::from_utf8(read_frame(r, MAX_TEXT)?).map_err(io::Error::other)?;
                    if text.is_empty() || text.contains('\0') {
                        return Err(err("无效文本"));
                    }
                    cp.receipt.text = Some(text);
                }
                Entry::Folder(name) => {
                    self.tick(&name, 0, 0)?;
                    dir = unique(&dir, &name, |p| fs::create_dir(p))?;
                    cp.record(&dir);
                    cp.stack.push((basename(&dir)?, FileId::at(&dir)?.1));
                    r.save(cp)?;
                }
                Entry::File(name, size) => {
                    valid(&name, MAX_NAME)?;
                    if size > i64::MAX as u64 {
                        return Err(err("文件过大"));
                    }
                    let (f, path) = tempfile::Builder::new()
                        .prefix(".luma-")
                        .suffix(".part")
                        .tempfile_in(&dir)?
                        .keep()?;
                    cp.part = Some(Partial {
                        name,
                        size,
                        staging: basename(&path)?,
                        identity: FileId::opened(&f)?.1,
                        pos: 0,
                        last: None,
                        chain: [0; 32],
                        version: None,
                        publishing: None,
                    });
                    drop(f);
                    r.save(cp)?;
                }
                _ => return Err(err("无效的传输结构")),
            }
        }
    }
    fn finish_file(
        &mut self,
        r: &mut impl InboxStream,
        dir: &Path,
        cp: &mut Checkpoint,
    ) -> io::Result<()> {
        let part = cp.part.as_ref().unwrap();
        let tmp = part.path(dir)?;
        if let Some(target) = &part.publishing {
            valid(target, MAX_SAVED_NAME)?;
            let final_path = dir.join(target);
            // A crash after no-clobber publication but before the next record
            // must not create an extra numbered copy.
            if !tmp.try_exists()? {
                let (meta, id) = FileId::at(&final_path)?;
                if !part.owns(&meta, &id) || meta.len() != part.size {
                    return Err(err("已保存文件已更改"));
                }
                cp.part = None;
                cp.record(&final_path);
                r.save(cp)?;
                return Ok(());
            }
        }
        let (meta, id) = FileId::at(&tmp)?;
        if !part.owns(&meta, &id) {
            return Err(err("断点临时文件已被替换"));
        }
        let mut f = fs::OpenOptions::new().read(true).write(true).open(&tmp)?;
        let (meta, id) = FileId::opened(&f)?;
        if !part.owns(&meta, &id) || meta.len() < part.pos || meta.len() > part.size {
            return Err(err("断点文件大小异常"));
        }
        let size = part.size;
        let name = part.name.clone();
        let mut pos = part.pos;
        self.buf.resize(BLOCK, 0);
        if let Some(last) = part.last {
            // Normal quits save the exact metadata after closing. A crash
            // may leave an uncommitted tail or a modified prefix. Check the
            // whole retained prefix only when that metadata disagrees.
            let quick = part.version.as_ref() == Some(&Version::of(&meta)?);
            let mut cursor = if quick {
                pos.saturating_sub(1) / SEGMENT * SEGMENT
            } else {
                0
            };
            f.seek(SeekFrom::Start(cursor))?;
            let mut chain = [0; 32];
            loop {
                let end = (cursor + SEGMENT).min(pos);
                let mut hash = blake3::Hasher::new();
                while cursor < end {
                    let n = (end - cursor).min(BLOCK as u64) as usize;
                    f.read_exact(&mut self.buf[..n])?;
                    hash.update(&self.buf[..n]);
                    cursor += n as u64;
                    self.tick(&name, pos, size)?;
                }
                let digest = *hash.finalize().as_bytes();
                chain = chain_digest(&chain, &digest);
                if cursor == pos {
                    if digest != last || (!quick && chain != part.chain) {
                        return Err(err("断点数据已更改"));
                    }
                    break;
                }
            }
        }
        if meta.len() != pos {
            f.set_len(pos)?
        }
        f.seek(SeekFrom::Start(pos))?;
        r.stage(Some(&tmp));
        let transfer = (|| -> io::Result<()> {
            self.tick(&name, pos, size)?;
            while pos < size || cp.part.as_ref().unwrap().last.is_none() {
                let mut hash = blake3::Hasher::new();
                let end = (pos + SEGMENT).min(size);
                while pos < end {
                    let len = (end - pos).min(BLOCK as u64) as usize;
                    let block = &mut self.buf[..len];
                    r.read_exact(block)?;
                    hash.update(block);
                    f.write_all(block)?;
                    pos += len as u64;
                    self.sampled += len as u64;
                    self.tick(&name, pos, size)?;
                }
                let mut digest = [0; 32];
                r.read_exact(&mut digest)?;
                if hash.finalize().as_bytes() != &digest {
                    return Err(err("文件分段校验失败"));
                }
                let part = cp.part.as_mut().unwrap();
                part.pos = pos;
                part.last = Some(digest);
                part.chain = chain_digest(&part.chain, &digest);
                cp.cursor = r.position();
                if pos < size && (pos == SEGMENT || pos % (4 * SEGMENT) == 0) {
                    part.version = Some(Version::of(&f.metadata()?)?);
                    r.persist(cp)?
                }
            }
            Ok(())
        })();
        if let Err(e) = transfer {
            if r.keep() {
                // Only a complete segment (including its validated digest)
                // advances the durable wire cursor. Discard read-ahead on quit.
                let part = cp.part.as_mut().unwrap();
                f.set_len(part.pos)?;
                f.sync_data()?;
                drop(f);
                let (meta, id) = FileId::at(&tmp)?;
                if part.owns(&meta, &id) && meta.len() == part.pos {
                    part.version = Some(Version::of(&meta)?);
                    r.persist(cp)?;
                }
            }
            return Err(e);
        }
        drop(f);
        r.stage(None);
        let (saved, id) = FileId::at(&tmp)?;
        if !cp.part.as_ref().unwrap().owns(&saved, &id) || saved.len() != size {
            return Err(err("临时文件已更改，无法保存"));
        }
        let target = unique(dir, &name, |p| {
            if p.try_exists()? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            cp.part.as_mut().unwrap().publishing = Some(basename(p)?);
            r.save(cp)?;
            let path = tempfile::TempPath::try_from_path(&tmp)?;
            if let Err(e) = path.persist_noclobber(p) {
                let _ = e.path.keep();
                return Err(e.error);
            }
            Ok(())
        })?;
        cp.part = None;
        cp.record(&target);
        r.save(cp)?;
        Ok(())
    }
}
fn chain_digest(previous: &[u8; 32], digest: &[u8; 32]) -> [u8; 32] {
    *blake3::Hasher::new()
        .update(previous)
        .update(digest)
        .finalize()
        .as_bytes()
}
const SEGMENT: u64 = 4 * 1024 * 1024;
fn skip_complete(skip: &mut u64, size: u64) -> bool {
    let encoded = size + 32 * size.div_ceil(SEGMENT).max(1);
    if *skip >= encoded {
        *skip -= encoded;
        true
    } else {
        false
    }
}
fn suffix(w: &mut dyn Write, skip: &mut u64, bytes: &[u8]) -> io::Result<()> {
    let n = (*skip).min(bytes.len() as u64) as usize;
    *skip -= n as u64;
    w.write_all(&bytes[n..])
}
fn basename(p: &Path) -> io::Result<String> {
    p.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .ok_or_else(|| err("无法读取文件名"))
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct FileId {
    created: Option<i128>,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<(u32, u64)>,
}
impl FileId {
    fn of(m: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            created: m.created().ok().map(timestamp),
            #[cfg(unix)]
            inode: (m.dev(), m.ino()),
            #[cfg(windows)]
            index: None,
        }
    }
    // A receiver changes its own staged files and directories. Some Windows
    // filesystems report the write time as creation time. Prefer a persistent
    // volume/file index, keeping timestamp matching for older checkpoints.
    fn opened(f: &fs::File) -> io::Result<(fs::Metadata, Self)> {
        let meta = f.metadata()?;
        let id = Self::of(&meta);
        #[cfg(windows)]
        let id = {
            use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
                FILE_ATTRIBUTE_REPARSE_POINT,
            };
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(err("接收路径包含重解析点"));
            }
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // f borrows a live handle and info is writable until the call returns.
            let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) };
            let number = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
            Self {
                index: (ok != 0 && number != 0).then_some((info.dwVolumeSerialNumber, number)),
                ..id
            }
        };
        Ok((meta, id))
    }
    fn at(path: &Path) -> io::Result<(fs::Metadata, Self)> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            };
            let f = fs::OpenOptions::new()
                .access_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            Self::opened(&f)
        }
        #[cfg(not(windows))]
        {
            let meta = path.symlink_metadata()?;
            let id = Self::of(&meta);
            Ok((meta, id))
        }
    }
    fn matches(&self, current: &Self) -> bool {
        #[cfg(windows)]
        {
            if self.index.is_some() {
                return self.index == current.index;
            }
            self.created.is_some() && self.created == current.created
        }
        #[cfg(not(windows))]
        {
            self == current
        }
    }
}
fn timestamp(t: std::time::SystemTime) -> i128 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Version {
    size: u64,
    modified: i128,
    #[cfg(unix)]
    changed: (i64, i64),
}
impl Version {
    fn of(m: &fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            size: m.len(),
            modified: timestamp(m.modified()?),
            #[cfg(unix)]
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Stamp {
    identity: FileId,
    version: Version,
}
impl Stamp {
    fn of(m: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            identity: FileId::of(m),
            version: Version::of(m)?,
        })
    }
}
#[derive(Serialize, Deserialize)]
pub struct Source {
    item: Entry,
    source: Option<(PathBuf, Stamp)>,
}
pub enum Plan {
    Files(Vec<Source>),
    Image(Vec<u8>),
    Text(Vec<u8>),
}
impl Plan {
    pub fn prepare(body: Payload, check: impl Fn() -> io::Result<()>) -> io::Result<Self> {
        match body {
            Payload::Text(t) => Ok(Self::Text(t.into_bytes())),
            Payload::Image(v) => Ok(Self::Image(v)),
            Payload::Bitmap(v, convert) => {
                let png = convert(&v)?;
                if png.is_empty() || png.len() > MAX_IMAGE {
                    return Err(err("图片转换失败或超过 128 MiB"));
                }
                Ok(Self::Image(png))
            }
            Payload::Paths(paths) => {
                let mut list = vec![];
                let mut n = 0;
                for path in paths {
                    Self::scan(path, 0, &mut n, &mut list, &check)?
                }
                Ok(Self::Files(list))
            }
        }
    }
    fn scan(
        path: PathBuf,
        depth: usize,
        n: &mut usize,
        list: &mut Vec<Source>,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        check()?;
        *n += 1;
        if depth > MAX_DEPTH || *n > MAX_ENTRIES {
            return Err(err("文件夹层级或数量超限"));
        }
        let name = basename(&path)?;
        valid(&name, MAX_NAME)?;
        let meta = path.symlink_metadata()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(err("不支持重解析点"));
            }
        }
        if meta.is_dir() {
            list.push(Source {
                item: Entry::Folder(name),
                source: None,
            });
            for e in fs::read_dir(&path)? {
                Self::scan(e?.path(), depth + 1, n, list, check)?;
            }
            list.push(Source {
                item: Entry::End,
                source: None,
            });
        } else if meta.is_file() {
            list.push(Source {
                item: Entry::File(name, meta.len()),
                source: Some((path, Stamp::of(&meta)?)),
            });
        } else {
            return Err(err("不支持符号链接或特殊文件"));
        }
        Ok(())
    }
    pub fn encode(self) -> io::Result<Vec<u8>> {
        let (tag, mut bytes) = match self {
            Self::Files(v) => (0, serde_json::to_vec(&v)?),
            Self::Image(v) => (1, v),
            Self::Text(v) => (2, v),
        };
        // Reserve the type byte and authentication tag without growing a
        // full clipboard image to twice its original capacity.
        bytes.reserve_exact(17);
        bytes.push(tag);
        Ok(bytes)
    }
    pub fn decode(mut bytes: Vec<u8>) -> io::Result<Self> {
        match bytes.pop() {
            Some(0) => Ok(Self::Files(serde_json::from_slice(&bytes)?)),
            Some(1) => Ok(Self::Image(bytes)),
            Some(2) => Ok(Self::Text(bytes)),
            _ => Err(err("未知任务类型")),
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Receipt {
    pub first: String,
    pub items: usize,
    // Old checkpoints counted all descendants. Don't guess their root count.
    #[serde(default)]
    roots: Option<usize>,
    pub text: Option<String>,
}
impl Receipt {
    pub fn single_item(&self) -> Option<String> {
        (self.roots == Some(1) && valid_received_name(&self.first)).then(|| self.first.clone())
    }

    pub fn message(&self, name: &str) -> String {
        match self.roots {
            Some(1) => format!("已收到 · {}", self.first),
            Some(n) => format!("已收到 {n} 个项目 · {name}"),
            None => format!("已收到来自 {name} 的文件"),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Partial {
    name: String,
    size: u64,
    staging: String,
    identity: FileId,
    pos: u64,
    last: Option<[u8; 32]>,
    chain: [u8; 32],
    version: Option<Version>,
    publishing: Option<String>,
}
impl Partial {
    fn path(&self, dir: &Path) -> io::Result<PathBuf> {
        valid(&self.staging, MAX_NAME)?;
        if !self.staging.starts_with(".luma-") || !self.staging.ends_with(".part") {
            return Err(err("无效临时文件"));
        }
        Ok(dir.join(&self.staging))
    }
    fn owns(&self, m: &fs::Metadata, id: &FileId) -> bool {
        m.is_file() && self.identity.matches(id)
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Checkpoint {
    pub cursor: u64,
    stack: Vec<(String, FileId)>,
    receipt: Receipt,
    part: Option<Partial>,
}
impl Checkpoint {
    pub fn progress(&self) -> i32 {
        self.part
            .as_ref()
            .filter(|p| p.size != 0)
            .map_or(-1, |p| ((p.pos as u128 * 100) / p.size as u128) as i32)
    }
    fn record(&mut self, path: &Path) {
        if self.receipt.items == 0 {
            self.receipt.roots = Some(0);
        }
        if self.stack.is_empty() {
            if let Some(roots) = &mut self.receipt.roots {
                *roots += 1;
            }
        }
        self.receipt.items += 1;
        if self.receipt.first.is_empty() {
            self.receipt.first = path.file_name().unwrap().to_string_lossy().into_owned()
        }
    }
    fn directory(&self, root: &Path) -> io::Result<PathBuf> {
        let mut p = root.to_owned();
        for (name, id) in &self.stack {
            valid(name, MAX_SAVED_NAME)?;
            p.push(name);
            let (meta, current) = FileId::at(&p)?;
            if !meta.is_dir() || !id.matches(&current) {
                return Err(err("接收目录已变动"));
            }
        }
        Ok(p)
    }
    pub fn discard(&self, root: &Path) {
        if let Some(part) = &self.part {
            if let Ok(path) = self.directory(root).and_then(|d| part.path(&d)) {
                if FileId::at(&path).is_ok_and(|(m, id)| part.owns(&m, &id)) {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn windows_checkpoint_matches_stable_file_ids_and_legacy_timestamps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("temp");
    let mut f = fs::File::create_new(&path).unwrap();
    let (_, original) = FileId::opened(&f).unwrap();
    f.write_all(b"data").unwrap();
    drop(f);
    let (_, current) = FileId::at(&path).unwrap();
    assert!(original.matches(&current));
    let old = serde_json::json!({"created": current.created});
    let legacy: FileId = serde_json::from_value(old).unwrap();
    assert!(legacy.matches(&current));
    // A saved index cannot silently degrade to a timestamp comparison.
    if original.index.is_some() {
        assert!(!original.matches(&legacy));
        let renamed = dir.path().join("renamed");
        fs::rename(&path, &renamed).unwrap();
        assert!(original.matches(&FileId::at(&renamed).unwrap().1));
        fs::write(&path, b"other").unwrap();
        let (_, mut other) = FileId::at(&path).unwrap();
        other.created = original.created;
        assert!(!original.matches(&other));
    }
}
